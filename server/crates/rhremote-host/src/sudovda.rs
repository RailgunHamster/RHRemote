//! Pure Rust controller for the SudoVDA (SudoMaker Virtual Display Adapter) UMDF driver.
//! Communicates over SetupAPI + Win32 DeviceIoControl using the protocol defined in
//! `sudovda-ioctl.h` / `sudovda.h`, maintains the driver watchdog ping thread, and
//! re-enables a disabled `root\sudomaker\sudovda` adapter via `pnputil` when needed.

use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    mem::size_of,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_Get_DevNode_Status, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL,
            CM_PROB_FAILED_POST_START, CR_SUCCESS, DN_HAS_PROBLEM,
            DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
            SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
            SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        },
        Foundation::{CloseHandle, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LUID},
        Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1},
        Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::{
            IO::DeviceIoControl,
            Registry::{HKEY_LOCAL_MACHINE, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ},
        },
    },
    core::{GUID, PCWSTR, w},
};

pub const SUVDA_HARDWARE_ID: &str = "root\\sudomaker\\sudovda";

// {e5bcc234-1e0c-418a-a0d4-ef8b7501414d}
pub const SUVDA_INTERFACE_GUID: GUID = GUID::from_u128(0xe5bcc234_1e0c_418a_a0d4_ef8b7501414d);

// Stable monitor identity owned exclusively by RHRemote-Sunshine.
// {72687265-6d6f-7465-9b41-5375646f5644}
pub const RHREMOTE_MONITOR_GUID: GUID = GUID::from_u128(0x72687265_6d6f_7465_9b41_5375646f5644);

const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

const FILE_DEVICE_UNKNOWN: u32 = 0x0000_0022;
const METHOD_BUFFERED: u32 = 0;
const FILE_ANY_ACCESS: u32 = 0;

pub const IOCTL_ADD_VIRTUAL_DISPLAY: u32 =
    ctl_code(FILE_DEVICE_UNKNOWN, 0x800, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_REMOVE_VIRTUAL_DISPLAY: u32 =
    ctl_code(FILE_DEVICE_UNKNOWN, 0x801, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_SET_RENDER_ADAPTER: u32 =
    ctl_code(FILE_DEVICE_UNKNOWN, 0x802, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_GET_WATCHDOG: u32 =
    ctl_code(FILE_DEVICE_UNKNOWN, 0x803, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_DRIVER_PING: u32 =
    ctl_code(FILE_DEVICE_UNKNOWN, 0x888, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_GET_PROTOCOL_VERSION: u32 =
    ctl_code(FILE_DEVICE_UNKNOWN, 0x8FF, METHOD_BUFFERED, FILE_ANY_ACCESS);

const EXPECTED_MAJOR: u8 = 0;
const MIN_MINOR: u8 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProtocolVersion {
    pub major: u8,
    pub minor: u8,
    pub incremental: u8,
    pub test_build: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualDisplayAddParams {
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    pub monitor_guid: GUID,
    pub device_name: [u8; 14],
    pub serial_number: [u8; 14],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualDisplayRemoveParams {
    pub monitor_guid: GUID,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VirtualDisplayAddOut {
    pub adapter_luid: LUID,
    pub target_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VirtualDisplaySetRenderAdapterParams {
    pub adapter_luid: LUID,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtualDisplayGetWatchdogOut {
    pub timeout: u32,
    pub countdown: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtualDisplayGetProtocolVersionOut {
    pub version: ProtocolVersion,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VirtualTarget {
    pub adapter_luid_low: u32,
    pub adapter_luid_high: i32,
    pub target_id: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct OwnedVirtualDisplay {
    last_prepared: Instant,
    target: VirtualTarget,
}

#[derive(Clone, Copy, Debug)]
pub struct EnsureResult {
    pub target: VirtualTarget,
    pub created: bool,
    pub adapter_enabled: bool,
}

struct DeviceHandle(HANDLE);

unsafe impl Send for DeviceHandle {}
unsafe impl Sync for DeviceHandle {}

impl Drop for DeviceHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = INVALID_HANDLE_VALUE;
        }
    }
}

pub fn is_protocol_compatible(version: ProtocolVersion) -> bool {
    version.major == EXPECTED_MAJOR && version.minor >= MIN_MINOR
}

fn copy_fixed_ascii(dest: &mut [u8; 14], value: &str) {
    dest.fill(0);
    let bytes = value.as_bytes();
    let len = bytes.len().min(dest.len().saturating_sub(1));
    dest[..len].copy_from_slice(&bytes[..len]);
}

pub fn build_add_params(
    width: u32,
    height: u32,
    refresh_rate: u32,
    monitor_guid: GUID,
    device_name: &str,
    serial_number: &str,
) -> VirtualDisplayAddParams {
    let mut name_buf = [0u8; 14];
    let mut serial_buf = [0u8; 14];
    copy_fixed_ascii(&mut name_buf, device_name);
    copy_fixed_ascii(&mut serial_buf, serial_number);
    VirtualDisplayAddParams {
        width,
        height,
        refresh_rate,
        monitor_guid,
        device_name: name_buf,
        serial_number: serial_buf,
    }
}

pub fn is_valid_sudovda_instance_id(instance_id: &str) -> bool {
    let Some(suffix) = instance_id
        .strip_prefix("ROOT\\DISPLAY\\")
        .or_else(|| instance_id.strip_prefix("root\\display\\"))
    else {
        return false;
    };
    !suffix.is_empty()
        && suffix.len() <= 64
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'&'))
}

fn read_reg_string(key: HKEY, value_name: PCWSTR) -> Option<String> {
    let mut buffer = vec![0u16; 2048];
    let mut bytes = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            value_name,
            RRF_RT_REG_MULTI_SZ | RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let words = (bytes as usize / 2).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..words]).to_ascii_lowercase())
}

fn read_reg_dword(key: HKEY, value_name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            value_name,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status == ERROR_SUCCESS {
        Some(value)
    } else {
        None
    }
}

fn exact_sudovda_id(hardware: &str) -> bool {
    hardware.split('\0').any(|id| id.eq_ignore_ascii_case(SUVDA_HARDWARE_ID))
}

fn sudovda_instances() -> Vec<(String, u32)> {
    let mut parent = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Enum\\ROOT\\DISPLAY"),
            Some(0),
            KEY_READ,
            &mut parent,
        )
    };
    if status != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut ids = Vec::new();
    let mut index = 0u32;
    loop {
        let mut name_buf = [0u16; 256];
        let mut len = name_buf.len() as u32;
        let enum_status = unsafe {
            RegEnumKeyExW(
                parent,
                index,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if enum_status != ERROR_SUCCESS {
            break;
        }
        index += 1;
        let sub = String::from_utf16_lossy(&name_buf[..len as usize]);
        let full_subkey: Vec<u16> = format!("SYSTEM\\CurrentControlSet\\Enum\\ROOT\\DISPLAY\\{sub}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut child = HKEY::default();
        if unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(full_subkey.as_ptr()),
                Some(0),
                KEY_READ,
                &mut child,
            )
        } != ERROR_SUCCESS
        {
            continue;
        }
        let hw = read_reg_string(child, w!("HardwareID")).unwrap_or_default();
        let flags = read_reg_dword(child, w!("ConfigFlags")).unwrap_or(0);
        unsafe {
            let _ = RegCloseKey(child);
        }
        let instance_id = format!("ROOT\\DISPLAY\\{sub}");
        if exact_sudovda_id(&hw) && is_valid_sudovda_instance_id(&instance_id) {
            ids.push((instance_id, flags));
        }
    }
    unsafe {
        let _ = RegCloseKey(parent);
    }
    ids
}

/// Only the present, exact hardware device reporting CM problem 43 is restartable.
/// Disabled devices have a separate, existing enable path. Missing drivers are not repaired here.
fn failed_instance(candidates: &[(String, u32)], problem: impl Fn(&str) -> Option<u32>) -> Option<String> {
    let [(id, flags)] = candidates else { return None };
    if flags & 1 != 0 || !is_valid_sudovda_instance_id(id) {
        return None;
    }
    (problem(id) == Some(CM_PROB_FAILED_POST_START.0)).then(|| id.clone())
}

pub(crate) fn failed_sudovda() -> Option<String> {
    failed_instance(&sudovda_instances(), |id| {
        let name: Vec<_> = id.encode_utf16().chain(Some(0)).collect();
        let mut node = 0;
        let mut flags = Default::default();
        let mut problem = Default::default();
        unsafe {
            if CM_Locate_DevNodeW(&mut node, PCWSTR(name.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS
                || CM_Get_DevNode_Status(&mut flags, &mut problem, node, 0) != CR_SUCCESS
                || flags.0 & DN_HAS_PROBLEM.0 == 0
            {
                return None;
            }
        }
        Some(problem.0)
    })
}

/// Caller holds the host's idle-stream admission gate. Never restart an active monitor.
pub(crate) fn recover_failed_sudovda(expected: &str) -> Result<(), String> {
    let mut guard = manager().lock().map_err(|_| "SudoVDA manager lock poisoned")?;
    if failed_sudovda().as_deref() != Some(expected) {
        return Err("SudoVDA status changed before recovery".into());
    }
    let now = Instant::now();
    if guard.last_restart.is_some_and(|last| now.duration_since(last) < Duration::from_secs(60)) {
        return Err("SudoVDA is still reporting device problem 43 after recovery".into());
    }
    guard.close_device();
    if failed_sudovda().as_deref() != Some(expected) {
        return Err("SudoVDA status changed while releasing the old handle".into());
    }
    guard.last_restart = Some(Instant::now());
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot unavailable")?;
    let status = Command::new(Path::new(&root).join("System32\\pnputil.exe"))
        .args(["/restart-device", expected])
        .status()
        .map_err(|e| format!("Cannot restart SudoVDA after device problem 43: {e}"))?;
    if !status.success() {
        return Err(format!("Cannot restart SudoVDA after device problem 43 ({status})"));
    }
    for _ in 0..16 {
        if let Ok(handle) = open_device() {
            check_protocol_compatible(&handle)?;
            if ping_device(&handle).is_ok() {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("SudoVDA did not recover after device problem 43".into())
}

fn open_device() -> Result<DeviceHandle, String> {
    unsafe {
        let set = SetupDiGetClassDevsW(
            Some(&SUVDA_INTERFACE_GUID),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .map_err(|e| format!("SetupDiGetClassDevsW failed: {e}"))?;
        if set.is_invalid() {
            return Err("SetupDiGetClassDevsW returned invalid handle".into());
        }
        let mut result: Result<DeviceHandle, String> =
            Err("SudoVDA device interface not present".into());
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        let mut index = 0u32;
        while SetupDiEnumDeviceInterfaces(set, None, &SUVDA_INTERFACE_GUID, index, &mut iface_data)
            .is_ok()
        {
            index += 1;
            let mut required = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(
                set,
                &iface_data,
                None,
                0,
                Some(&mut required),
                None,
            );
            if required < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 {
                continue;
            }
            let mut buf = vec![0u8; required as usize];
            #[allow(clippy::cast_ptr_alignment)]
            let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                set,
                &iface_data,
                Some(detail),
                required,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }
            let path_ptr = std::ptr::addr_of!((*detail).DevicePath).cast::<u16>();
            let handle = CreateFileW(
                PCWSTR(path_ptr),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            );
            if let Ok(h) = handle
                && !h.is_invalid()
            {
                result = Ok(DeviceHandle(h));
                break;
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        result
    }
}

fn enable_disabled_adapter_if_needed() -> Result<bool, String> {
    if open_device().is_ok() {
        return Ok(false);
    }
    let disabled: Vec<_> = sudovda_instances()
        .into_iter()
        .filter_map(|(id, flags)| (flags & 1 != 0).then_some(id))
        .collect();
    if disabled.is_empty() {
        return Err("SudoVDA virtual display driver (root\\sudomaker\\sudovda) is not installed or unavailable".into());
    }
    if disabled.len() > 1 {
        return Err("Multiple disabled SudoVDA adapters exist; refusing ambiguous enable".into());
    }
    let instance_id = &disabled[0];
    let system_root = std::env::var_os("SystemRoot").ok_or("SystemRoot unavailable")?;
    let pnputil = Path::new(&system_root).join("System32\\pnputil.exe");
    let status = Command::new(pnputil)
        .args(["/enable-device", instance_id])
        .status()
        .map_err(|e| format!("Failed to invoke pnputil for SudoVDA: {e}"))?;
    if !status.success() {
        return Err(format!(
            "Failed to enable SudoVDA virtual display adapter ({status})"
        ));
    }
    for _ in 0..16 {
        std::thread::sleep(Duration::from_millis(250));
        if open_device().is_ok() {
            return Ok(true);
        }
    }
    Err("SudoVDA virtual display adapter did not expose its interface after enabling".into())
}

fn ioctl_call<I, O>(
    handle: &DeviceHandle,
    code: u32,
    input: Option<&I>,
    output: Option<&mut O>,
) -> Result<(), String> {
    let mut bytes_returned = 0u32;
    let in_ptr = input.map(|v| (v as *const I).cast::<c_void>());
    let in_size = input.map_or(0, |_| size_of::<I>() as u32);
    let out_size = output.as_ref().map_or(0, |_| size_of::<O>() as u32);
    let out_ptr = output.map(|v| (v as *mut O).cast::<c_void>());
    unsafe {
        DeviceIoControl(
            handle.0,
            code,
            in_ptr,
            in_size,
            out_ptr,
            out_size,
            Some(&mut bytes_returned),
            None,
        )
        .map_err(|e| format!("DeviceIoControl 0x{code:08x} failed: {e}"))
    }
}

fn check_protocol_compatible(handle: &DeviceHandle) -> Result<(), String> {
    let mut out = VirtualDisplayGetProtocolVersionOut::default();
    ioctl_call::<(), _>(handle, IOCTL_GET_PROTOCOL_VERSION, None, Some(&mut out))?;
    if !is_protocol_compatible(out.version) {
        return Err(format!(
            "SudoVDA driver protocol v{}.{}.{} is incompatible (expected v{}.>={})",
            out.version.major, out.version.minor, out.version.incremental, EXPECTED_MAJOR, MIN_MINOR
        ));
    }
    Ok(())
}

fn ping_device(handle: &DeviceHandle) -> Result<(), String> {
    ioctl_call::<(), ()>(handle, IOCTL_DRIVER_PING, None, None)
}

fn get_watchdog_timeout(handle: &DeviceHandle) -> Result<u32, String> {
    let mut out = VirtualDisplayGetWatchdogOut::default();
    ioctl_call::<(), _>(handle, IOCTL_GET_WATCHDOG, None, Some(&mut out))?;
    Ok(out.timeout)
}

fn select_hardware_render_adapter(handle: &DeviceHandle) {
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return;
        };
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc): Result<DXGI_ADAPTER_DESC1, _> = adapter.GetDesc1() else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let params = VirtualDisplaySetRenderAdapterParams {
                adapter_luid: desc.AdapterLuid,
            };
            if ioctl_call::<_, ()>(handle, IOCTL_SET_RENDER_ADAPTER, Some(&params), None).is_ok() {
                break;
            }
        }
    }
}

fn add_virtual_display(
    handle: &DeviceHandle,
    width: u32,
    height: u32,
    refresh_rate: u32,
) -> Result<VirtualDisplayAddOut, String> {
    let params = build_add_params(
        width,
        height,
        refresh_rate,
        RHREMOTE_MONITOR_GUID,
        "RHRemote",
        "RHR00001",
    );
    let mut out = VirtualDisplayAddOut::default();
    ioctl_call(handle, IOCTL_ADD_VIRTUAL_DISPLAY, Some(&params), Some(&mut out))?;
    Ok(out)
}

fn remove_virtual_display(handle: &DeviceHandle) -> Result<(), String> {
    let params = VirtualDisplayRemoveParams {
        monitor_guid: RHREMOTE_MONITOR_GUID,
    };
    ioctl_call::<_, ()>(handle, IOCTL_REMOVE_VIRTUAL_DISPLAY, Some(&params), None)
}

struct WatchdogThread {
    stop: Arc<AtomicBool>,
    join: std::thread::JoinHandle<()>,
}

impl WatchdogThread {
    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.join.join();
    }
}

struct SudoVdaManager {
    last_restart: Option<Instant>,
    device: Arc<Mutex<Option<DeviceHandle>>>,
    watchdog: Option<WatchdogThread>,
    active: Option<OwnedVirtualDisplay>,
    pending_clients: Vec<(Vec<u8>, Instant)>,
}

impl SudoVdaManager {
    fn new() -> Self {
        Self {
            last_restart: None,
            device: Arc::new(Mutex::new(None)),
            watchdog: None,
            active: None,
            pending_clients: Vec::new(),
        }
    }

    fn stop_watchdog(&mut self) {
        if let Some(watchdog) = self.watchdog.take() {
            watchdog.stop();
        }
    }

    fn close_device(&mut self) {
        self.stop_watchdog();
        if let Ok(mut guard) = self.device.lock() {
            *guard = None;
        }
        self.active = None;
        self.pending_clients.clear();
    }

    fn ensure_connected(&mut self) -> Result<bool, String> {
        let already_healthy = {
            let guard = self.device.lock().map_err(|_| "SudoVDA device lock poisoned")?;
            match guard.as_ref() {
                Some(h) => ping_device(h).is_ok(),
                None => false,
            }
        };
        if already_healthy {
            return Ok(false);
        }

        self.close_device();
        let adapter_enabled = enable_disabled_adapter_if_needed()?;
        let mut handle = None;
        let mut last_err = String::new();
        for retry_ms in [20u64, 40, 80, 160, 320] {
            match open_device() {
                Ok(h) => {
                    handle = Some(h);
                    break;
                }
                Err(e) => {
                    last_err = e;
                    std::thread::sleep(Duration::from_millis(retry_ms));
                }
            }
        }
        let handle = handle.ok_or_else(|| {
            if last_err.is_empty() {
                "Failed to open SudoVDA virtual display driver".into()
            } else {
                last_err
            }
        })?;
        check_protocol_compatible(&handle)?;
        select_hardware_render_adapter(&handle);
        let timeout_sec = get_watchdog_timeout(&handle).unwrap_or(0);
        {
            let mut guard = self.device.lock().map_err(|_| "SudoVDA device lock poisoned")?;
            *guard = Some(handle);
        }

        if timeout_sec > 0 {
            let interval_ms = u64::from(timeout_sec)
                .saturating_mul(1000)
                .checked_div(3)
                .unwrap_or(1000)
                .clamp(500, 10_000);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = Arc::clone(&stop);
            let device_ref = Arc::clone(&self.device);
            let join = std::thread::spawn(move || {
                while !stop_flag.load(Ordering::SeqCst) {
                    #[cfg(windows)]
                    if crate::service::STOP.load(Ordering::SeqCst) {
                        break;
                    }
                    let ping_ok = device_ref
                        .lock()
                        .ok()
                        .and_then(|guard| guard.as_ref().map(|h| ping_device(h).is_ok()))
                        .unwrap_or(false);
                    if !ping_ok {
                        // Sleep anyway unless stopped; transient busy periods should not drop immediately.
                    }
                    let mut slept = 0u64;
                    while slept < interval_ms && !stop_flag.load(Ordering::SeqCst) {
                        let step = (interval_ms - slept).min(200);
                        std::thread::sleep(Duration::from_millis(step));
                        slept += step;
                    }
                }
            });
            self.watchdog = Some(WatchdogThread { stop, join });
        }

        Ok(adapter_enabled)
    }

    fn clear_owned_monitor_file(expected_target_id: Option<u32>) {
        if let Some(root) = std::env::var_os("ProgramData") {
            let path = Path::new(&root).join("RHRemoteHost/owned-monitor.json");
            let record = std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
            if record.is_some_and(|v| {
                v["driver"] == "sudovda"
                    && expected_target_id.is_none_or(|id| v["target_id"].as_u64() == Some(u64::from(id)))
            }) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn has_owned_monitor_file() -> bool {
        let Some(root) = std::env::var_os("ProgramData") else {
            return false;
        };
        let path = Path::new(&root).join("RHRemoteHost/owned-monitor.json");
        std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|v| v["driver"] == "sudovda")
    }

    fn ensure_display(
        &mut self,
        width: u32,
        height: u32,
        refresh_rate: u32,
        replace_existing: bool,
    ) -> Result<EnsureResult, String> {
        let adapter_enabled = self.ensure_connected()?;
        // The display worker only requests creation when the live Windows mode or
        // target is unusable. A matching cached request may refer to a detached screen.
        if self.active.is_some() {
            self.remove_owned_display()?;
            self.pending_clients.clear();
            std::thread::sleep(Duration::from_millis(150));
        } else if replace_existing {
            {
                let guard = self.device.lock().map_err(|_| "SudoVDA device lock poisoned")?;
                let handle = guard
                    .as_ref()
                    .ok_or("SudoVDA driver handle unavailable")?;
                let _ = remove_virtual_display(handle);
            }
            Self::clear_owned_monitor_file(None);
            self.pending_clients.clear();
            std::thread::sleep(Duration::from_millis(150));
        }

        let guard = self.device.lock().map_err(|_| "SudoVDA device lock poisoned")?;
        let handle = guard
            .as_ref()
            .ok_or("SudoVDA driver handle unavailable")?;

        let out = match add_virtual_display(handle, width, height, refresh_rate) {
            Ok(out) => out,
            Err(_) => {
                // Clean up a stale RHRemote monitor from an abrupt crash and retry once.
                let _ = remove_virtual_display(handle);
                std::thread::sleep(Duration::from_millis(150));
                add_virtual_display(handle, width, height, refresh_rate)?
            }
        };
        let target = VirtualTarget {
            adapter_luid_low: out.adapter_luid.LowPart,
            adapter_luid_high: out.adapter_luid.HighPart,
            target_id: out.target_id,
        };
        self.active = Some(OwnedVirtualDisplay {
            last_prepared: Instant::now(),
            target,
        });
        Ok(EnsureResult {
            target,
            created: true,
            adapter_enabled,
        })
    }

    fn remove_owned_display(&mut self) -> Result<(), String> {
        if let Some(active) = self.active {
            let guard = self.device.lock().map_err(|_| "SudoVDA device lock poisoned")?;
            let handle = guard.as_ref().ok_or("SudoVDA driver handle unavailable")?;
            remove_virtual_display(handle)?;
            self.active = None;
            Self::clear_owned_monitor_file(Some(active.target.target_id));
        }
        Ok(())
    }

    fn remove_stale_owned_display(&mut self) -> Result<(), String> {
        if self.active.is_some() {
            return self.remove_owned_display();
        }
        if Self::has_owned_monitor_file() {
            self.ensure_connected()?;
            {
                let guard = self.device.lock().map_err(|_| "SudoVDA device lock poisoned")?;
                let handle = guard.as_ref().ok_or("SudoVDA driver handle unavailable")?;
                let _ = remove_virtual_display(handle);
            }
            Self::clear_owned_monitor_file(None);
            self.pending_clients.clear();
        }
        Ok(())
    }

    fn shutdown(&mut self) {
        self.stop_watchdog();
        let _ = self.remove_owned_display();
        self.close_device();
    }
}

static MANAGER: OnceLock<Mutex<SudoVdaManager>> = OnceLock::new();

fn manager() -> &'static Mutex<SudoVdaManager> {
    MANAGER.get_or_init(|| Mutex::new(SudoVdaManager::new()))
}

pub fn active_target() -> Option<VirtualTarget> {
    manager()
        .lock()
        .ok()
        .and_then(|m| m.active.map(|d| d.target))
}

pub fn ensure_display(
    width: u32,
    height: u32,
    refresh_rate: u32,
    replace_existing: bool,
) -> Result<EnsureResult, String> {
    let mut guard = manager()
        .lock()
        .map_err(|_| "SudoVDA manager lock poisoned")?;
    guard.ensure_display(width, height, refresh_rate, replace_existing)
}

// Cover the handoff from /display/prepare to Sunshine's launch admission.
const LAUNCH_GRACE: Duration = Duration::from_secs(30);

pub fn check_reservation(peer_id: &[u8]) -> Result<(), String> {
    let guard = manager().lock().map_err(|_| "SudoVDA manager lock poisoned")?;
    if guard.pending_clients.iter().any(|(peer, at)| peer != peer_id && at.elapsed() < LAUNCH_GRACE) {
        return Err("Another client is preparing the virtual display".into());
    }
    Ok(())
}

pub fn mark_prepared(peer_id: &[u8]) {
    if let Ok(mut guard) = manager().lock()
        && let Some(active) = guard.active.as_mut()
    {
        active.last_prepared = Instant::now();
        let now = active.last_prepared;
        guard.pending_clients.retain(|(peer, at)| peer != peer_id && now.duration_since(*at) < LAUNCH_GRACE);
        guard.pending_clients.push((peer_id.to_vec(), now));
    }
}

pub fn last_prepared() -> Option<Instant> {
    manager().lock().ok()?.active.map(|display| display.last_prepared)
}

pub fn remove_owned_display() -> Result<(), String> {
    let mut guard = manager().lock().map_err(|_| "SudoVDA manager lock poisoned")?;
    guard.remove_owned_display()?;
    guard.close_device();
    Ok(())
}

pub fn remove_stale_owned_display() -> Result<(), String> {
    let mut guard = manager().lock().map_err(|_| "SudoVDA manager lock poisoned")?;
    guard.remove_stale_owned_display()?;
    guard.close_device();
    Ok(())
}

pub fn shutdown() {
    if let Ok(mut guard) = manager().lock() {
        guard.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_recovery_requires_exact_hardware_and_one_enabled_failed_device() {
        assert!(exact_sudovda_id("other\0ROOT\\SUDOMAKER\\SUDOVDA\0\0"));
        assert!(!exact_sudovda_id("ROOT\\SUDOMAKER\\SUDOVDA2\0"));
        let id = "ROOT\\DISPLAY\\0002".to_owned();
        let valid = vec![(id.clone(), 0)];
        assert_eq!(failed_instance(&valid, |_| Some(43)), Some(id.clone()));
        for problem in [None, Some(0), Some(22), Some(10), Some(31)] {
            assert!(failed_instance(&valid, |_| problem).is_none());
        }
        assert!(failed_instance(&[], |_| Some(43)).is_none());
        assert!(failed_instance(&[(id.clone(), 1)], |_| Some(43)).is_none());
        assert!(failed_instance(&[(id.clone(), 0), (id, 0)], |_| Some(43)).is_none());
        assert!(failed_instance(&[("PCI\\DISPLAY\\0001".into(), 0)], |_| Some(43)).is_none());
    }

    #[test]
    fn ioctl_codes_match_sudovda_header() {
        assert_eq!(IOCTL_ADD_VIRTUAL_DISPLAY, 0x0022_2000);
        assert_eq!(IOCTL_REMOVE_VIRTUAL_DISPLAY, 0x0022_2004);
        assert_eq!(IOCTL_SET_RENDER_ADAPTER, 0x0022_2008);
        assert_eq!(IOCTL_GET_WATCHDOG, 0x0022_200C);
        assert_eq!(IOCTL_DRIVER_PING, 0x0022_2220);
        assert_eq!(IOCTL_GET_PROTOCOL_VERSION, 0x0022_23FC);
    }

    #[test]
    fn wire_struct_sizes_match_c_abi() {
        assert_eq!(size_of::<ProtocolVersion>(), 4);
        assert_eq!(size_of::<VirtualDisplayAddParams>(), 56);
        assert_eq!(size_of::<VirtualDisplayRemoveParams>(), 16);
        assert_eq!(size_of::<VirtualDisplayAddOut>(), 12);
        assert_eq!(size_of::<VirtualDisplaySetRenderAdapterParams>(), 8);
        assert_eq!(size_of::<VirtualDisplayGetWatchdogOut>(), 8);
        assert_eq!(size_of::<VirtualDisplayGetProtocolVersionOut>(), 4);
    }

    #[test]
    fn protocol_compatibility_checks_major_and_minimum_minor() {
        assert!(is_protocol_compatible(ProtocolVersion {
            major: 0,
            minor: 2,
            incremental: 1,
            test_build: 1
        }));
        assert!(is_protocol_compatible(ProtocolVersion {
            major: 0,
            minor: 3,
            incremental: 0,
            test_build: 0
        }));
        assert!(!is_protocol_compatible(ProtocolVersion {
            major: 0,
            minor: 1,
            incremental: 9,
            test_build: 0
        }));
        assert!(!is_protocol_compatible(ProtocolVersion {
            major: 1,
            minor: 2,
            incremental: 0,
            test_build: 0
        }));
    }

    #[test]
    fn add_params_truncate_and_nul_terminate_fixed_buffers() {
        let p = build_add_params(
            2520,
            1680,
            60,
            RHREMOTE_MONITOR_GUID,
            "RHRemoteVeryLongMonitorName",
            "SERIAL_LONG_123456",
        );
        assert_eq!(p.width, 2520);
        assert_eq!(p.height, 1680);
        assert_eq!(p.refresh_rate, 60);
        assert_eq!(p.device_name[13], 0);
        assert_eq!(p.serial_number[13], 0);
        assert_eq!(&p.device_name[..13], b"RHRemoteVeryL");
        assert_eq!(&p.serial_number[..13], b"SERIAL_LONG_1");
    }

    #[test]
    fn instance_id_validation_allows_only_root_display_children() {
        assert!(is_valid_sudovda_instance_id("ROOT\\DISPLAY\\0002"));
        assert!(is_valid_sudovda_instance_id("ROOT\\DISPLAY\\0002_A&1"));
        assert!(!is_valid_sudovda_instance_id("PCI\\VEN_10DE&DEV_2684"));
        assert!(!is_valid_sudovda_instance_id("ROOT\\DISPLAY\\..\\0001"));
        assert!(!is_valid_sudovda_instance_id("ROOT\\DISPLAY\\0002;whoami"));
        assert!(!is_valid_sudovda_instance_id("ROOT\\DISPLAY\\"));
    }
}
