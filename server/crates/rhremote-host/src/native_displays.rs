//! Display preparation in the existing interactive Rust worker.
//! Existing owned virtual modes use a checked transaction; creation retains the helper.
//! No display eligibility or capture ordering is cached across requests.
#[path = "native_display_mode.rs"]
mod mode_change;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, mem::size_of, path::Path, time::{Duration, Instant}};
use windows::{
    Win32::{Devices::Display::*, Foundation::*, System::Registry::*},
    core::{PCWSTR, w},
};

const DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_MASK: u32 = 0x0000_0004 | 0x0000_0008 | 0x0000_0010;

fn target_usable(
    target_available: bool,
    monitor_device_path: &str,
    target_status_flags: u32,
    is_virtual: bool,
) -> bool {
    target_available
        && !monitor_device_path.trim().is_empty()
        && (is_virtual || (target_status_flags & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_MASK) == 0)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Display {
    id: String,
    name: String,
    gdi: String,
    capture_index: usize,
    available: bool,
    #[serde(rename = "virtual")]
    is_virtual: bool,
    owned: bool,
    #[serde(skip)]
    driver_virtual: bool,
    #[serde(skip)]
    target_id: u32,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    rotation: i32,
    refresh_numerator: u32,
    refresh_denominator: u32,
    primary: bool,
}
fn string(value: &[u16]) -> String {
    String::from_utf16_lossy(&value[..value.iter().position(|c| *c == 0).unwrap_or(value.len())])
}
fn header(
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    size: usize,
    adapter: LUID,
    id: u32,
) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size as u32,
        adapterId: adapter,
        id,
    }
}
fn hardware_id(adapter: &str) -> String {
    let path = adapter.strip_prefix("\\\\?\\").unwrap_or(adapter);
    let path = path
        .rsplit_once("#{")
        .map(|(p, _)| p)
        .unwrap_or(path)
        .replace('#', "\\");
    let key: Vec<u16> = format!("SYSTEM\\CurrentControlSet\\Enum\\{path}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut buffer = vec![0u16; 4096];
    let mut bytes = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            w!("HardwareID"),
            RRF_RT_REG_MULTI_SZ | RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..(bytes as usize / 2).min(buffer.len())])
        .replace('\0', " ")
        .to_ascii_lowercase()
}
#[derive(Clone, Default)]
struct OwnedSpec {
    device_id_lower: String,
    target: Option<(u32, i32, u32)>,
}

fn parse_sudovda_target(value: &Value) -> Option<(u32, i32, u32)> {
    let obj = value.as_object()?;
    let low = u32::try_from(obj.get("adapterLuidLow")?.as_u64()?).ok()?;
    let high = i32::try_from(obj.get("adapterLuidHigh")?.as_i64()?).ok()?;
    let tid = u32::try_from(obj.get("targetId")?.as_u64()?).ok()?;
    Some((low, high, tid))
}

fn load_owned_spec(request: &Value, root: &Path) -> OwnedSpec {
    let device_id_lower = fs::read(root.join("owned-monitor.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .filter(|v| v["driver"].as_str() == Some("sudovda"))
        .and_then(|v| v["device_id"].as_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
        .replace('#', "\\");
    OwnedSpec {
        device_id_lower,
        target: parse_sudovda_target(&request["sudovdaTarget"]),
    }
}

fn real_active_physicals(displays: &[Display]) -> Vec<Display> {
    displays
        .iter()
        .filter(|d| !d.is_virtual && d.available && !d.id.trim().is_empty())
        .cloned()
        .collect()
}

fn is_virtual_hardware(adapter_hw: &str, monitor_path: &str, monitor_name: &str) -> bool {
    let hw = adapter_hw.to_ascii_lowercase();
    let path = monitor_path.to_ascii_lowercase();
    let name = monitor_name.to_ascii_lowercase();
    [
        "sudovda",
        "sudomaker",
        "parsec",
        "iddsample",
        "virtualdisplay",
        "usbmmidd",
        "vmbus\\{da0a7802-e377-4aac-8e77-0558eb1073f8}",
        "hyperv",
        "rdpidd",
        "basicdisplay",
        "vmware",
        "vboxvideo",
        "qxl",
        "virtio",
    ]
    .iter()
    .any(|v| hw.contains(v))
        || ["msh062e", "hypervmonitor", "remote_monitor"]
            .iter()
            .any(|v| path.contains(v) || name.contains(v))
}

fn query(owned: &OwnedSpec) -> Result<Vec<Display>, String> {
    unsafe {
        for _ in 0..3 {
            let (mut np, mut nm) = (0, 0);
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm)
                .ok()
                .map_err(|e| e.to_string())?;
            // QueryDisplayConfig rejects empty buffers when the last monitor disconnects.
            if np == 0 {
                return Ok(Vec::new());
            }
            if np > 256 || nm > 1024 {
                return Err("Display topology exceeds bounded inventory".into());
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            let status = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            );
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            status.ok().map_err(|e| e.to_string())?;
            let mut result = Vec::new();
            for path in &paths[..np as usize] {
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: header(
                        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
                        path.sourceInfo.adapterId,
                        path.sourceInfo.id,
                    ),
                    ..Default::default()
                };
                let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: header(
                        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                        size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(),
                        path.targetInfo.adapterId,
                        path.targetInfo.id,
                    ),
                    ..Default::default()
                };
                let mut adapter = DISPLAYCONFIG_ADAPTER_NAME {
                    header: header(
                        DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                        size_of::<DISPLAYCONFIG_ADAPTER_NAME>(),
                        path.targetInfo.adapterId,
                        0,
                    ),
                    ..Default::default()
                };
                for h in [&mut source.header, &mut target.header, &mut adapter.header] {
                    let rc = DisplayConfigGetDeviceInfo(h);
                    if rc != 0 {
                        return Err(format!("DisplayConfigGetDeviceInfo failed: {rc}"));
                    }
                }
                let index = path.sourceInfo.Anonymous.modeInfoIdx as usize;
                let Some(mode) = modes
                    .get(index)
                    .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                else {
                    return Err("Active display source mode unavailable".into());
                };
                let mode = mode.Anonymous.sourceMode;
                let id = string(&target.monitorDevicePath);
                let target_match = owned.target.is_some_and(|(low, high, tid)| {
                    path.targetInfo.adapterId.LowPart == low
                        && path.targetInfo.adapterId.HighPart == high
                        && path.targetInfo.id == tid
                });
                let path_match = !owned.device_id_lower.is_empty()
                    && id
                        .replace('#', "\\")
                        .to_ascii_lowercase()
                        .contains(&owned.device_id_lower);
                let is_owned = if owned.target.is_some() { target_match } else { path_match };
                let friendly_name = string(&target.monitorFriendlyDeviceName);
                let hardware = hardware_id(&string(&adapter.adapterDevicePath));
                let driver_virtual = is_virtual_hardware(&hardware, &id, &friendly_name);
                let is_virtual = is_owned || driver_virtual;
                let available = target_usable(
                    path.targetInfo.targetAvailable.as_bool(),
                    &id,
                    path.targetInfo.statusFlags,
                    is_virtual,
                );
                result.push(Display {
                    id,
                    name: friendly_name,
                    gdi: string(&source.viewGdiDeviceName),
                    available,
                    is_virtual,
                    owned: is_owned,
                    driver_virtual,
                    target_id: path.targetInfo.id,
                    width: mode.width,
                    height: mode.height,
                    x: mode.position.x,
                    y: mode.position.y,
                    rotation: path.targetInfo.rotation.0,
                    refresh_numerator: path.targetInfo.refreshRate.Numerator,
                    refresh_denominator: path.targetInfo.refreshRate.Denominator,
                    primary: mode.position.x == 0 && mode.position.y == 0,
                    ..Default::default()
                });
            }
            return Ok(result);
        }
    }
    Err("Display topology changed repeatedly".into())
}
fn select<'a>(
    displays: &'a [Display],
    mode: &str,
    id: &str,
    width: u32,
    height: u32,
    allow_mismatched_physical: bool,
) -> Option<&'a Display> {
    if mode == "physical" {
        return displays.iter().find(|d| d.available && d.id == id);
    }
    if mode == "auto" {
        if let Some(display) = displays
            .iter()
            .filter(|d| d.available && !d.is_virtual && d.width == width && d.height == height)
            .min_by_key(|d| (!d.primary, d.capture_index))
        {
            return Some(display);
        }
        if let Some(display) = displays
            .iter()
            .find(|d| d.available && d.owned && d.width == width && d.height == height)
        {
            return Some(display);
        }
        if allow_mismatched_physical {
            return displays
                .iter()
                .filter(|d| d.available && !d.is_virtual)
                .min_by_key(|d| (!d.primary, d.capture_index));
        }
        return None;
    }
    displays
        .iter()
        .find(|d| d.available && d.owned && d.width == width && d.height == height)
}
type Shape<'a> = (
    &'a str,
    &'a str,
    u32,
    u32,
    i32,
    i32,
    i32,
    u32,
    u32,
    bool,
    bool,
    bool,
);
fn topology(displays: &[Display]) -> Vec<Shape<'_>> {
    let mut rows: Vec<_> = displays
        .iter()
        .map(|d| {
            (
                d.id.as_str(),
                d.gdi.as_str(),
                d.width,
                d.height,
                d.x,
                d.y,
                d.rotation,
                d.refresh_numerator,
                d.refresh_denominator,
                d.available,
                d.owned,
                d.driver_virtual,
            )
        })
        .collect();
    rows.sort_unstable();
    rows
}
fn map_capture(displays: &mut [Display], capture: &Value) -> Result<(), String> {
    let names = capture["names"]
        .as_array()
        .ok_or("Invalid capture inventory")?;
    for display in displays {
        display.capture_index = names
            .iter()
            .position(|v| v.as_str() == Some(&display.gdi))
            .map(|n| n + 1)
            .unwrap_or(0);
        display.available &= display.capture_index > 0;
    }
    Ok(())
}
fn initial_capture_index(root: &Path) -> Result<i32, String> {
    let settings: Value = fs::read(root.join("host-settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let config = settings["sunshineConfig"]
        .as_str()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default())
                .join("Sunshine/config")
        });
    let text = fs::read_to_string(config.join("sunshine.conf")).map_err(|e| e.to_string())?;
    let output = text
        .lines()
        .filter_map(|s| s.trim().split_once('='))
        .filter(|(key, _)| key.trim() == "output_name")
        .map(|(_, v)| v.trim())
        .last()
        .unwrap_or("");
    Ok(if output.is_empty() { 1 } else { 0 })
}
fn verify_sudovda(
    request: &Value,
    root: &Path,
    desktop: &str,
    started: Instant,
) -> Result<Option<Value>, String> {
    let (width, height) = mode_change::dimensions(request)?;
    let target = parse_sudovda_target(&request["sudovdaTarget"])
        .ok_or("Missing SudoVDA target identity")?;
    let created = request["created"].as_bool().unwrap_or(false);
    let adapter_enabled = request["adapterEnabled"].as_bool().unwrap_or(false);
    let before_physicals: Vec<Display> =
        serde_json::from_value(request["beforePhysicals"].clone()).unwrap_or_default();
    let owned_spec = OwnedSpec {
        device_id_lower: String::new(),
        target: Some(target),
    };

    let mut found_raw = Vec::new();
    let mut ready_target = None;
    for attempt in 0..30 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let raw = query(&owned_spec)?;
        if let Some(d) = raw
            .iter()
            .find(|d| d.owned && d.available && !d.id.trim().is_empty())
            .cloned()
        {
            found_raw = raw;
            ready_target = Some(d);
            break;
        }
    }
    let Some(target_display) = ready_target else {
        return Ok(Some(json!({
            "ok": false,
            "error": "SudoVDA virtual monitor did not appear in DisplayConfig"
        })));
    };
    if target_display.width != width || target_display.height != height {
        mode_change::resize_new_sudovda(&target_display, &found_raw, width, height)?;
    }

    let capture_started = Instant::now();
    let mut final_displays = Vec::new();
    let mut final_capture = Value::Null;
    let mut selected = None;
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(300));
        }
        let capture = crate::displays::capture_order()?;
        let mut displays = query(&owned_spec)?;
        map_capture(&mut displays, &capture)?;
        if let Some(sel) = displays
            .iter()
            .find(|d| d.owned && d.available && d.width == width && d.height == height)
            .cloned()
        {
            final_displays = displays;
            final_capture = capture;
            selected = Some(sel);
            break;
        }
    }
    let capture_ms = capture_started.elapsed().as_secs_f64() * 1000.0;
    let Some(selected) = selected else {
        return Ok(Some(json!({
            "ok": false,
            "error": "The SudoVDA virtual monitor is not eligible for capture"
        })));
    };

    for phys in &before_physicals {
        let actual = final_displays.iter().find(|d| d.id == phys.id);
        let Some(actual) = actual else {
            return Ok(Some(json!({
                "ok": false,
                "error": "A physical monitor disappeared during SudoVDA setup"
            })));
        };
        if actual.gdi != phys.gdi
            || actual.width != phys.width
            || actual.height != phys.height
            || actual.x != phys.x
            || actual.y != phys.y
            || actual.rotation != phys.rotation
            || actual.refresh_numerator != phys.refresh_numerator
            || actual.refresh_denominator != phys.refresh_denominator
        {
            return Ok(Some(json!({
                "ok": false,
                "error": "A physical monitor changed during SudoVDA setup"
            })));
        }
    }

    let owned_payload = json!({
        "driver": "sudovda",
        "device_id": selected.id,
        "target_id": selected.target_id,
    });
    fs::write(
        root.join("owned-monitor.json"),
        serde_json::to_vec(&owned_payload).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let initial_index = initial_capture_index(root)?;
    Ok(Some(json!({
        "ok": true,
        "schema": "rhremote.displays/v1",
        "displays": final_displays,
        "selected": selected,
        "created": created,
        "adapterEnabled": adapter_enabled,
        "driver": "sudovda",
        "captureDiagnostics": final_capture["diagnostics"],
        "inputDesktop": desktop,
        "initialCaptureIndex": initial_index,
        "timings": {
            "path": "native-sudovda",
            "captureMs": capture_ms,
            "captureBreakdown": final_capture["timings"],
            "nativeMs": started.elapsed().as_secs_f64() * 1000.0
        }
    })))
}

pub fn prepare(request: &Value, root: &Path) -> Result<Option<Value>, String> {
    let mode = request["mode"].as_str().ok_or("Display mode missing")?;
    if !["list", "auto", "physical", "virtual", "verify-sudovda"].contains(&mode) {
        return Err("Unknown display mode".into());
    }
    let started = Instant::now();
    let desktop = crate::console::sync_input_desktop()?;
    if mode == "verify-sudovda" {
        return verify_sudovda(request, root, &desktop, started);
    }
    let owned_spec = load_owned_spec(request, root);
    let before = query(&owned_spec)?;
    let query_ms = started.elapsed().as_secs_f64() * 1000.0;
    let req_width = request["width"].as_u64().unwrap_or(0) as u32;
    let req_height = request["height"].as_u64().unwrap_or(0) as u32;
    let allow_mismatched_physical = request["allowMismatchedPhysical"] == true;
    let has_matching_physical = before
        .iter()
        .any(|d| d.available && !d.is_virtual && d.width == req_width && d.height == req_height);

    if mode == "virtual"
        || (mode == "auto" && !has_matching_physical && !allow_mismatched_physical)
    {
        let has_matching_owned = before.iter().any(|d| {
            d.available && d.owned && d.width == req_width && d.height == req_height
        });
        if !has_matching_owned || owned_spec.target.is_none() {
            return Ok(Some(json!({
                "ok": true,
                "needsSudoVda": true,
                "hasOwnedDisplay": before.iter().any(|d| d.owned),
                "beforePhysicals": real_active_physicals(&before)
            })));
        }
    }

    let capture_started = Instant::now();
    let capture = if before.is_empty() {
        json!({"names": [], "diagnostics": []})
    } else {
        crate::displays::capture_order()?
    };
    let capture_ms = capture_started.elapsed().as_secs_f64() * 1000.0;
    let mut displays = query(&owned_spec)?;
    if topology(&before) != topology(&displays) {
        return Err("Display topology changed during capture enumeration".into());
    }
    map_capture(&mut displays, &capture)?;
    let selected = if mode == "list" {
        None
    } else {
        select(
            &displays,
            mode,
            request["displayId"].as_str().unwrap_or(""),
            req_width,
            req_height,
            allow_mismatched_physical,
        )
    };
    if mode != "list" && selected.is_none() {
        if mode == "physical" {
            return Ok(Some(
                json!({"ok":false,"error":"The selected monitor is unavailable. Refresh the monitor list."}),
            ));
        }
        let raw = query(&owned_spec)?;
        return Ok(Some(json!({
            "ok": true,
            "needsSudoVda": true,
            "hasOwnedDisplay": raw.iter().any(|d| d.owned),
            "beforePhysicals": real_active_physicals(&raw)
        })));
    }
    let remove_stale_owned = mode == "auto"
        && selected.is_some_and(|d| !d.is_virtual)
        && displays.iter().any(|d| d.owned);
    let initial_index = initial_capture_index(root)?;
    Ok(Some(
        json!({"ok":true,"schema":"rhremote.displays/v1","displays":displays,"selected":selected,"created":false,"removeStaleOwned":remove_stale_owned,"captureDiagnostics":capture["diagnostics"],"inputDesktop":desktop,"initialCaptureIndex":initial_index,"timings":{"path":"native","queryMs":query_ms,"captureMs":capture_ms,"captureBreakdown":capture["timings"],"nativeMs":started.elapsed().as_secs_f64()*1000.0}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn display(id: &str, index: usize, primary: bool, owned: bool, available: bool) -> Display {
        Display {
            id: id.into(),
            capture_index: index,
            primary,
            owned,
            available,
            is_virtual: owned,
            driver_virtual: owned,
            width: 2520,
            height: 1680,
            ..Default::default()
        }
    }
    #[test]
    fn auto_prefers_matching_physical_then_matching_virtual_and_falls_back_only_when_allowed() {
        let mut phys1 = display("physical1", 2, true, false, true);
        phys1.is_virtual = false;
        phys1.driver_virtual = false;
        phys1.width = 1920;
        phys1.height = 1080;
        let mut phys2 = display("physical2", 3, false, false, true);
        phys2.is_virtual = false;
        phys2.driver_virtual = false;
        phys2.width = 1920;
        phys2.height = 1080;
        let virt = display("virtual", 1, false, true, true);
        let mut d = vec![virt, phys2, phys1];
        assert_eq!(select(&d, "auto", "", 1920, 1080, false).unwrap().id, "physical1");
        d[2].available = false;
        assert_eq!(select(&d, "auto", "", 1920, 1080, false).unwrap().id, "physical2");
        assert!(select(&d, "auto", "", 3840, 2160, false).is_none());
        assert_eq!(select(&d, "auto", "", 3840, 2160, true).unwrap().id, "physical2");
        assert_eq!(select(&d, "auto", "", 2520, 1680, false).unwrap().id, "virtual");
        d[1].available = false;
        assert!(select(&d, "auto", "", 1920, 1080, false).is_none());
        assert_eq!(select(&d, "auto", "", 2520, 1680, false).unwrap().id, "virtual");
    }
    #[test]
    fn explicit_selection_never_substitutes_a_different_display() {
        let d = vec![
            display("primary", 1, true, false, true),
            display("virtual", 2, false, true, true),
            display("removed", 3, false, false, false),
        ];
        assert_eq!(
            select(&d, "physical", "virtual", 1920, 1080, false).unwrap().id,
            "virtual"
        );
        assert!(select(&d, "physical", "removed", 1920, 1080, false).is_none());
        assert!(select(&d, "virtual", "", 1920, 1080, false).is_none());
        assert_eq!(select(&d, "virtual", "", 2520, 1680, false).unwrap().id, "virtual");
    }
    #[test]
    fn vm_and_remote_adapters_classify_as_virtual_and_exclude_from_physicals() {
        assert!(is_virtual_hardware(
            r"vmbus\{da0a7802-e377-4aac-8e77-0558eb1073f8}",
            r"\\?\DISPLAY#MSH062E#6&1a097cd8&0&UID5527112",
            "Generic Monitor (HyperVMonitor)",
        ));
        assert!(is_virtual_hardware("rdpidd_indirectdisplay", r"\\?\DISPLAY#Remote_Monitor", "Generic Monitor"));
        assert!(is_virtual_hardware("usbmmidd", "", "USB Mobile Monitor Virtual Display"));
        assert!(is_virtual_hardware(r"root\sudomaker\sudovda", r"\\?\DISPLAY#SMKD1CE", "Generic Monitor (RHRemote)"));
        assert!(!is_virtual_hardware(r"pci\ven_10de&dev_2684", r"\\?\DISPLAY#AUS32AC#5&2167997e", "Generic Monitor (XG32UQ)"));

        let mut hyperv = display("hyperv", 1, true, false, true);
        hyperv.is_virtual = is_virtual_hardware("", r"\\?\DISPLAY#MSH062E#1", "Generic Monitor (HyperVMonitor)");
        hyperv.driver_virtual = hyperv.is_virtual;
        assert!(hyperv.is_virtual);
        assert!(real_active_physicals(&[hyperv]).is_empty());
    }
    #[test]
    fn ghost_and_forced_availability_physical_monitors_are_ineligible_for_auto() {
        assert!(!target_usable(true, "", 0x11, false));
        assert!(!target_usable(true, r"\\?\DISPLAY#WES3200#...", 0x11, false));
        assert!(target_usable(true, r"\\?\DISPLAY#WES3200#...", 0x01, false));
        assert!(!target_usable(true, "", 0x01, true));
        assert!(target_usable(
            true,
            r"\\?\DISPLAY#Default_Monitor#...",
            0x01,
            true
        ));

        let ghost_physical = Display {
            id: String::new(),
            gdi: r"\\.\DISPLAY2".into(),
            capture_index: 1,
            available: target_usable(true, "", 0x11, false),
            is_virtual: false,
            owned: false,
            primary: true,
            width: 3840,
            height: 2160,
            ..Default::default()
        };
        let owned_virtual = display("owned-virtual", 2, false, true, true);
        let displays = vec![ghost_physical, owned_virtual];
        assert_eq!(
            select(&displays, "auto", "", 2520, 1680, false).unwrap().id,
            "owned-virtual"
        );
        assert!(select(&displays, "auto", "", 1920, 1080, false).is_none());
    }
    #[test]
    fn owned_spec_ignores_legacy_amyuni_records_and_matches_sudovda_target() {
        let dir = std::env::temp_dir().join(format!("rhr-owned-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        fs::write(
            dir.join("owned-monitor.json"),
            r#"{"device_id":"DISPLAY\\Default_Monitor\\1&15ecd195&0&UID256"}"#,
        )
        .unwrap();
        let req = json!({
            "mode": "virtual",
            "width": 2520,
            "height": 1680,
            "sudovdaTarget": {"adapterLuidLow": 42, "adapterLuidHigh": 0, "targetId": 777}
        });
        let spec = load_owned_spec(&req, &dir);
        assert!(spec.device_id_lower.is_empty());
        assert_eq!(spec.target, Some((42, 0, 777)));

        fs::write(
            dir.join("owned-monitor.json"),
            r#"{"driver":"sudovda","device_id":"\\\\?\\DISPLAY#SUDOMAKER#1&2&3"}"#,
        )
        .unwrap();
        let spec2 = load_owned_spec(&req, &dir);
        assert_eq!(spec2.device_id_lower, r"\\?\display\sudomaker\1&2&3");
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn real_active_physicals_excludes_virtual_and_ghost_displays() {
        let mut phys = display("phys", 1, true, false, true);
        phys.is_virtual = false;
        let virt = display("virt", 2, false, true, true);
        let mut ghost = display("", 0, false, false, false);
        ghost.is_virtual = false;
        let result = real_active_physicals(&[ghost, virt, phys]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "phys");
    }
}
