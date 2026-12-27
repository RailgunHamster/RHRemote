//! Resolve one Windows desktop launch before route policy, video or host preparation.
//! Never change the saved manual dimensions when following the local screen.
use rhremote_core::Profile;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    SetThreadDpiAwarenessContext,
};
use windows::{
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
    core::{BOOL, PCWSTR},
};

// Worker threads may inherit DPI virtualization. MonitorFromPoint and
// GetMonitorInfoW must use the same pixel coordinates as the SDL output.
struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    fn enter() -> Result<Self, String> {
        // The guard never leaves this synchronous monitor query.
        let old = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if old.0.is_null() {
            return Err("无法读取本机屏幕的物理像素坐标".into());
        }
        Ok(Self(old))
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        unsafe { let _ = SetThreadDpiAwarenessContext(self.0); }
    }
}

struct ClientWindow {
    pid: u32,
    hwnd: HWND,
}

unsafe extern "system" fn find_window(hwnd: HWND, param: LPARAM) -> BOOL {
    // EnumWindows invokes us synchronously with the address of our stack value.
    unsafe {
        let client = &mut *(param.0 as *mut ClientWindow);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == client.pid
            && IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER).is_err()
            && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize == 0
        {
            client.hwnd = hwnd;
            return BOOL(0);
        }
        BOOL(1)
    }
}

fn client_monitor() -> HMONITOR {
    let launcher = std::env::var("RHREMOTE_LAUNCHER_PID")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let owners = [std::process::id(), launcher];
    unsafe {
        let foreground = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(foreground, Some(&mut pid));
        if pid != 0 && owners.contains(&pid) {
            return MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST);
        }
        for pid in owners.into_iter().filter(|pid| *pid != 0) {
            let mut client = ClientWindow {
                pid,
                hwnd: HWND::default(),
            };
            let _ = EnumWindows(
                Some(find_window),
                LPARAM(&mut client as *mut ClientWindow as isize),
            );
            if !client.hwnd.0.is_null() {
                return MonitorFromWindow(client.hwnd, MONITOR_DEFAULTTONEAREST);
            }
        }
        MonitorFromWindow(foreground, MONITOR_DEFAULTTOPRIMARY)
    }
}

fn origin(value: &str) -> Option<POINT> {
    let (x, y) = value.split_once(',')?;
    Some(POINT {
        x: x.trim().parse().ok()?,
        y: y.trim().parse().ok()?,
    })
}

fn with_screen(mut profile: Profile, width: u32, height: u32) -> Result<Profile, String> {
    if profile.resolution_mode.follows_screen() {
        profile.width = width;
        profile.height = height;
        profile.validate().map_err(|_| {
            format!(
                "无法串流当前屏幕的 {width} × {height} 分辨率，请在连接设置中手动指定有效的偶数宽高"
            )
        })?;
    }
    Ok(profile)
}

pub(super) fn resolve(profile: Profile, window_stream: bool) -> Result<(Profile, String), String> {
    if window_stream {
        return Ok((profile, String::new()));
    }
    let _pixels = PhysicalPixels::enter()?;
    let forced = std::env::var("RHREMOTE_CLIENT_DISPLAY_ORIGIN").unwrap_or_default();
    let monitor = if forced.is_empty() {
        client_monitor()
    } else {
        let point = origin(&forced).ok_or("指定的本机屏幕坐标无效")?;
        unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) }
    };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        if forced.is_empty() && !profile.resolution_mode.follows_screen() {
            return Ok((profile, String::new()));
        }
        return Err("无法定位本机屏幕，请检查屏幕是否已连接".into());
    }
    let rect = info.monitorInfo.rcMonitor;
    let position = format!("{},{}", rect.left, rect.top);
    if !forced.is_empty() && forced != position {
        return Err("本机屏幕位置已变化，请重新选择".into());
    }
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    if profile.resolution_mode.follows_screen()
        && !unsafe {
            EnumDisplaySettingsW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
        }
        .as_bool()
    {
        return Err("无法读取本机屏幕的实际分辨率，请在连接设置中手动指定".into());
    }
    Ok((
        with_screen(profile, mode.dmPelsWidth, mode.dmPelsHeight)?,
        position,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhremote_core::{ResolutionMode, network};

    #[test]
    fn native_pixels_drive_route_budget_without_overwriting_the_manual_choice() {
        let saved = Profile {
            width: 1280,
            height: 720,
            bitrate_auto: true,
            ..Profile::default()
        };
        let live = with_screen(saved.clone(), 3840, 2160).unwrap();
        assert_eq!((live.width, live.height), (3840, 2160));
        let budget =
            |p: &Profile| network::policy_for_route(p, "192.168.1.1", Some("lan")).bitrate_mbps;
        assert_eq!(
            budget(&live),
            budget(&Profile {
                width: 3840,
                height: 2160,
                ..saved.clone()
            })
        );
        assert_eq!((saved.width, saved.height), (1280, 720));
        let manual = Profile {
            resolution_mode: ResolutionMode::Manual,
            ..saved.clone()
        };
        assert_eq!(with_screen(manual.clone(), 3840, 2160).unwrap(), manual);
        assert_eq!(
            resolve(saved.clone(), true).unwrap(),
            (saved, String::new())
        );
    }

    #[test]
    fn monitor_query_restores_the_callers_dpi_context() {
        use windows::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_UNAWARE, GetThreadDpiAwarenessContext,
        };
        unsafe {
            let saved = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
            assert!(!saved.0.is_null());
            let _restore = PhysicalPixels(saved);
            {
                let _pixels = PhysicalPixels::enter().unwrap();
                assert!(AreDpiAwarenessContextsEqual(
                    GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                ).as_bool());
            }
            assert!(AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_UNAWARE,
            ).as_bool());
        }
    }

    #[test]
    fn monitors_can_have_negative_origins_and_portrait_pixels() {
        assert_eq!(origin("-3840,0").unwrap().x, -3840);
        assert!(origin("1,2,3").is_none());
        assert!(origin("x,100").is_none());
        assert!(with_screen(Profile::default(), 1440, 2560).is_ok());
        for (width, height) in [(0, 0), (2559, 1440), (8192, 8192)] {
            assert!(with_screen(Profile::default(), width, height).is_err());
        }
    }
}
