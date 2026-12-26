use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prepare {
    pub mode: String,
    #[serde(default)]
    pub display_id: String,
    pub width: u32,
    pub height: u32,
}
impl Prepare {
    pub fn validate(&self) -> Result<(), String> {
        if !["auto", "virtual", "physical"].contains(&self.mode.as_str())
            || self.display_id.len() > 512
            || self.width < 320
            || self.height < 320
            || self.width > 8192
            || self.height > 8192
            || self.width % 2 != 0
            || self.height % 2 != 0
            || u64::from(self.width) * u64::from(self.height) > 64_000_000
        {
            return Err("Invalid display request".into());
        }
        Ok(())
    }
}
pub fn install_helpers() -> Result<PathBuf, Box<dyn std::error::Error>> {
    #[cfg(target_os="linux")]
    {return Ok(std::env::current_exe()?.parent().ok_or("Executable directory missing")?.join("RHRemoteDisplay"));}
    #[cfg(not(target_os="linux"))]
    Ok(std::env::current_exe()?
        .parent()
        .ok_or("Executable directory missing")?
        .join("scripts/display.ps1"))
}
#[cfg(target_os="linux")]
pub fn run(helper:&Path,request:Value)->Result<Value,String>{crate::displays_linux::run(helper,request)}
#[cfg(not(target_os="linux"))]
fn run_worker(root: &Path, request: &Value) -> Result<Value, String> {
    let id = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let input = root.join(format!("request-{id}.json"));
    let output = root.join(format!("response-{id}.json"));
    fs::write(
        &input,
        serde_json::to_vec(request).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let result = crate::console::worker(&input, &output);
    #[cfg(not(windows))]
    let result: Result<(), String> = Err("Windows host required".into());
    let parsed = result.and_then(|_| {
        let bytes = fs::read(&output).map_err(|e| e.to_string())?;
        if bytes.len() > 131072 {
            return Err("Display response too large".into());
        }
        serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())
    });
    let _ = fs::remove_file(input);
    let _ = fs::remove_file(output);
    parsed
}
#[cfg(not(target_os="linux"))]
pub fn run(helper: &Path, request: Value) -> Result<Value, String> {
    run_for_peer(helper, request, None, &[])
}

#[cfg(windows)]
fn retry_after_driver_failure<T>(
    mut prepare: impl FnMut() -> Result<T, String>,
    failed: impl FnOnce() -> Option<String>,
    recover: impl FnOnce(&str) -> Result<(), String>,
) -> Result<T, String> {
    let result = prepare();
    if result.is_ok() {
        return result;
    }
    let Some(id) = failed() else {
        return result;
    };
    recover(&id)?;
    prepare()
}

#[cfg(not(target_os="linux"))]
pub fn run_for_peer(helper: &Path, request: Value, sunshine_port: Option<u16>, peer_id: &[u8]) -> Result<Value, String> {
    let started = std::time::Instant::now();
    if !helper.exists() {
        return Err("主机显示组件未安装".into());
    }
    let root = PathBuf::from(std::env::var_os("ProgramData").ok_or("ProgramData unavailable")?)
        .join("RHRemoteHost");
    if !root.is_dir() {
        return Err("主机显示组件尚未初始化".into());
    }
    let mut initial_req = request;
    #[cfg(windows)]
    if let Some(target) = crate::sudovda::active_target() {
        initial_req["sudovdaTarget"] = json!(target);
    }
    let mut value = run_worker(&root, &initial_req)?;
    #[cfg(windows)]
    if value["needsSudoVda"] == true {
        let width = initial_req["width"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or("Invalid virtual display width")?;
        let height = initial_req["height"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or("Invalid virtual display height")?;
        let replace_existing =
            crate::sudovda::active_target().is_some() || value["hasOwnedDisplay"] == true;
        let setup_sudovda = || -> Result<Value, String> {
            let replace = || crate::sudovda::ensure_display(width, height, 60, replace_existing);
            let ensure = if let Some(port) = sunshine_port && replace_existing {
                crate::sudovda::check_reservation(peer_id)?;
                crate::updates::windows::with_idle_streams(
                    &crate::updates::windows::root()?, port, std::time::Duration::ZERO, replace,
                )?
            } else {
                replace()?
            };
            let verify_req = json!({
                "mode": "verify-sudovda",
                "width": width,
                "height": height,
                "sudovdaTarget": ensure.target,
                "created": ensure.created,
                "adapterEnabled": ensure.adapter_enabled,
                "beforePhysicals": value["beforePhysicals"],
            });
            match run_worker(&root, &verify_req) {
                Ok(v) if v["ok"] != false => Ok(v),
                Ok(v) => {
                    if ensure.created {
                        let _ = crate::sudovda::remove_owned_display();
                    }
                    Err(v["error"]
                        .as_str()
                        .unwrap_or("SudoVDA verification failed")
                        .into())
                }
                Err(e) => {
                    if ensure.created {
                        let _ = crate::sudovda::remove_owned_display();
                    }
                    Err(e)
                }
            }
        };
        let has_real_physical = value["beforePhysicals"]
            .as_array()
            .is_some_and(|a| !a.is_empty());
        // A user-mode driver crash can leave an installed adapter offline either
        // before device open or between monitor creation and capture validation.
        // Retry the entire transaction once, only after verified idle recovery.
        let prepared = if let Some(port) = sunshine_port {
            retry_after_driver_failure(setup_sudovda, crate::sudovda::failed_sudovda, |id| {
                crate::sudovda::check_reservation(peer_id)?;
                crate::updates::windows::with_idle_streams(
                    &crate::updates::windows::root()?,
                    port,
                    std::time::Duration::ZERO,
                    || crate::sudovda::recover_failed_sudovda(id),
                )
            })
        } else {
            setup_sudovda()
        };
        value = match prepared {
            Ok(v) => v,
            Err(err)
                if initial_req["mode"] == "auto"
                    && has_real_physical
                    && !err.contains("active")
                    && !err.contains("Another client is preparing")
                    && !err.contains("handshake to retire") =>
            {
                let mut fallback_req = initial_req.clone();
                fallback_req["allowMismatchedPhysical"] = json!(true);
                run_worker(&root, &fallback_req)?
            }
            Err(err) => return Err(err),
        };
    } else if value["removeStaleOwned"] == true
        && let Some(port) = sunshine_port
        && let Ok(sunshine_root) = crate::updates::windows::root()
        && crate::updates::windows::with_idle_streams(
            &sunshine_root,
            port,
            std::time::Duration::ZERO,
            crate::sudovda::remove_stale_owned_display,
        )
        .is_ok()
    {
        value = run_worker(&root, &initial_req)?;
    }
    if value["ok"] == false {
        Err(value["error"]
            .as_str()
            .unwrap_or("Display action failed")
            .into())
    } else {
        #[cfg(windows)]
        if value["selected"]["owned"] == true {
            crate::sudovda::mark_prepared(peer_id);
        }
        value["timings"]["hostRequestMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
        Ok(value)
    }
}
#[cfg(windows)]
pub fn worker(input: &Path, output: &Path) -> Result<(), String> {
    let started = std::time::Instant::now();
    let root = PathBuf::from(std::env::var_os("ProgramData").ok_or("ProgramData unavailable")?)
        .join("RHRemoteHost");
    if input.parent() != Some(root.as_path())
        || output.parent() != Some(root.as_path())
        || input == output
    {
        return Err("Display worker paths must remain in its protected data directory".into());
    }
    if fs::metadata(input).map_err(|e| e.to_string())?.len() > 4096 {
        return Err("Display request too large".into());
    }
    let request: Value = serde_json::from_slice(&fs::read(input).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let fallback = match crate::native_displays::prepare(&request, &root) {
        Ok(Some(mut result)) => {
            result["timings"]["workerMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
            return fs::write(
                output,
                serde_json::to_vec(&result).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string());
        }
        Ok(None) => "virtual_monitor_change_required".to_string(),
        Err(error) => error,
    };
    crate::console::helper(
        &install_helpers().map_err(|e| e.to_string())?,
        input,
        output,
    )?;
    let mut result: Value = serde_json::from_slice(&fs::read(output).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    result["timings"] = json!({"workerMs":started.elapsed().as_secs_f64()*1000.0,"path":"powershell","fallback":fallback});
    fs::write(
        output,
        serde_json::to_vec(&result).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
#[cfg(windows)]
pub fn capture_order() -> Result<Value, String> {
    use windows::{
        Win32::{
            Foundation::HMODULE,
            Graphics::{Direct3D::*, Direct3D11::*, Dxgi::*},
        },
        core::Interface,
    };
    unsafe {
        use windows::Win32::System::StationsAndDesktops::*;
        let desktop = OpenInputDesktop(
            DF_ALLOWOTHERACCOUNTHOOK,
            false,
            DESKTOP_ACCESS_FLAGS(0x10000000),
        )
        .map_err(|e| e.to_string())?;
        let sync = SetThreadDesktop(desktop);
        let _ = CloseDesktop(desktop);
        sync.map_err(|e| e.to_string())?;
        let capture_started = std::time::Instant::now();
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| e.to_string())?;
        let factory_create_ms = capture_started.elapsed().as_secs_f64() * 1000.0;
        let mut names = Vec::new();
        let mut diagnostics = Vec::new();
        let (
            mut device_create_ms,
            mut device_release_ms,
            mut output_probe_ms,
            mut output_release_ms,
        ) = (0.0, 0.0, 0.0, 0.0);
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            a += 1;
            // Creating a D3D device can be expensive. An adapter without attached
            // outputs cannot contribute a capture target, so enumerate outputs first.
            let mut outputs = Vec::new();
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                o += 1;
                let desc = output.GetDesc().map_err(|e| e.to_string())?;
                if desc.AttachedToDesktop.as_bool() {
                    outputs.push(output);
                }
            }
            if outputs.is_empty() {
                continue;
            }
            let started = std::time::Instant::now();
            let mut device = None;
            let creation = D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[
                    D3D_FEATURE_LEVEL_11_1,
                    D3D_FEATURE_LEVEL_11_0,
                    D3D_FEATURE_LEVEL_10_1,
                    D3D_FEATURE_LEVEL_10_0,
                    D3D_FEATURE_LEVEL_9_3,
                    D3D_FEATURE_LEVEL_9_2,
                    D3D_FEATURE_LEVEL_9_1,
                ]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            );
            let create_ms = started.elapsed().as_secs_f64() * 1000.0;
            device_create_ms += create_ms;
            if let Err(error) = creation {
                diagnostics
                    .push(json!({"adapter":a-1,"createDevice":format!("{:08x}",error.code().0),"createDeviceMs":started.elapsed().as_millis() as u64}));
                continue;
            }
            let record = diagnostics.len();
            diagnostics.push(json!({"adapter":a-1,"attachedOutputs":outputs.len(),"createDeviceMs":create_ms,"outputs":[]}));
            let Some(device) = device else { continue };
            for output in outputs {
                let desc = output.GetDesc().map_err(|e| e.to_string())?;
                let Ok(output1) = output.cast::<IDXGIOutput1>() else {
                    continue;
                };
                let probe_started = std::time::Instant::now();
                let duplicate = output1.DuplicateOutput(&device);
                let probe_ms = probe_started.elapsed().as_secs_f64() * 1000.0;
                output_probe_ms += probe_ms;
                if duplicate.is_ok() {
                    let count = desc
                        .DeviceName
                        .iter()
                        .position(|x| *x == 0)
                        .unwrap_or(desc.DeviceName.len());
                    names.push(String::from_utf16_lossy(&desc.DeviceName[..count]));
                } else if let Err(error) = &duplicate {
                    diagnostics.push(json!({"adapter":a-1,"output":String::from_utf16_lossy(&desc.DeviceName).trim_end_matches('\0'),"duplicateOutput":format!("{:08x}",error.code().0)}));
                }
                let release_started = std::time::Instant::now();
                drop(duplicate);
                let release_ms = release_started.elapsed().as_secs_f64() * 1000.0;
                output_release_ms += release_ms;
                diagnostics[record]["outputs"].as_array_mut().unwrap().push(json!({"name":String::from_utf16_lossy(&desc.DeviceName).trim_end_matches('\0'),"probeMs":probe_ms,"releaseMs":release_ms}));
            }
            let release_started = std::time::Instant::now();
            drop(device);
            let release_ms = release_started.elapsed().as_secs_f64() * 1000.0;
            device_release_ms += release_ms;
            diagnostics[record]["releaseDeviceMs"] = json!(release_ms);
        }
        let release_started = std::time::Instant::now();
        drop(factory);
        let factory_release_ms = release_started.elapsed().as_secs_f64() * 1000.0;
        let total_ms = capture_started.elapsed().as_secs_f64() * 1000.0;
        Ok(json!({"names":names,"diagnostics":diagnostics,"timings":{
            "factoryCreateMs":factory_create_ms,"factoryReleaseMs":factory_release_ms,
            "deviceCreateMs":device_create_ms,"deviceReleaseMs":device_release_ms,
            "outputProbeMs":output_probe_ms,"outputReleaseMs":output_release_ms,
            "otherMs":(total_ms-factory_create_ms-factory_release_ms-device_create_ms-device_release_ms-output_probe_ms-output_release_ms).max(0.0),
            "totalMs":total_ms}}))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn healthy_display_or_unrelated_failure_skips_recovery() {
        assert_eq!(
            retry_after_driver_failure(|| Ok(7), || panic!("unexpected probe"), |_| panic!()),
            Ok(7)
        );
        assert_eq!(
            retry_after_driver_failure(|| Err::<(), _>("no output".into()), || None, |_| panic!()),
            Err("no output".into())
        );
    }

    #[cfg(windows)]
    #[test]
    fn device_recovery_retries_once_only_when_allowed() {
        for (allowed, fixed, expected) in [
            (false, false, Err("active stream".into())),
            (true, false, Err("verify failed".into())),
            (true, true, Ok(())),
        ] {
            let mut attempts = 0;
            let result = retry_after_driver_failure(
                || {
                    attempts += 1;
                    if attempts == 2 && fixed {
                        Ok(())
                    } else {
                        Err("verify failed".into())
                    }
                },
                || Some("device".into()),
                |id| {
                    assert_eq!(id, "device");
                    allowed.then_some(()).ok_or_else(|| "active stream".into())
                },
            );
            assert_eq!(result, expected);
            assert_eq!(attempts, if allowed { 2 } else { 1 });
        }
    }
    #[test]
    fn validates_resolution_and_rejects_arbitrary_commands() {
        assert!(
            serde_json::from_value::<Prepare>(
                json!({"mode":"virtual","width":1920,"height":1080,"command":"bad"})
            )
            .is_err()
        );
        for mode in ["auto", "virtual", "physical"] {
            assert!(
                Prepare {
                    mode: mode.into(),
                    display_id: String::new(),
                    width: 2520,
                    height: 1680
                }
                .validate()
                .is_ok()
            );
        }
        assert!(
            Prepare {
                mode: "virtual".into(),
                display_id: String::new(),
                width: 8192,
                height: 8192
            }
            .validate()
            .is_err()
        );
    }
}
