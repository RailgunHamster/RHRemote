//! Use physical panel pixels, not the scaled Retina drawing surface.
//! Resolve the desktop once before transport policy, host preparation and video.
use rhremote_core::Profile;
use std::ffi::c_void;

type Ref = *const c_void;
const NATIVE_MODE: u32 = 0x0200_0000; // IOGraphicsTypes.h kDisplayModeNativeFlag

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayCopyDisplayMode(display: u32) -> Ref;
    fn CGDisplayCopyAllDisplayModes(display: u32, options: Ref) -> Ref;
    fn CGDisplayModeGetPixelWidth(mode: Ref) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: Ref) -> usize;
    fn CGDisplayModeGetIOFlags(mode: Ref) -> u32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    fn CFRelease(value: Ref);
}

fn choose_size(current: (usize, usize), native: Option<(usize, usize)>) -> (usize, usize) {
    match native {
        Some((w, h)) if w > 0 && h > 0 => {
            if (current.0 < current.1) != (w < h) { (h, w) } else { (w, h) }
        }
        _ => current,
    }
}

fn screen_pixels() -> Result<(usize, usize), String> {
    // SAFETY: each Copy returns one owned reference. Array entries are borrowed
    // only until the array is released. No screen contents are accessed.
    unsafe {
        let display = CGMainDisplayID();
        let mode = CGDisplayCopyDisplayMode(display);
        if mode.is_null() {
            return Err("无法读取主屏幕分辨率，请手动指定宽高".into());
        }
        let current = (CGDisplayModeGetPixelWidth(mode), CGDisplayModeGetPixelHeight(mode));
        CFRelease(mode);
        let modes = CGDisplayCopyAllDisplayModes(display, std::ptr::null());
        let mut native = None;
        if !modes.is_null() {
            for i in 0..CFArrayGetCount(modes) {
                let m = CFArrayGetValueAtIndex(modes, i);
                if !m.is_null() && CGDisplayModeGetIOFlags(m) & NATIVE_MODE != 0 {
                    native = Some((CGDisplayModeGetPixelWidth(m), CGDisplayModeGetPixelHeight(m)));
                    break;
                }
            }
            CFRelease(modes);
        }
        Ok(choose_size(current, native))
    }
}

pub(super) fn resolve(mut profile: Profile, window_stream: bool) -> Result<Profile, String> {
    if !window_stream && profile.resolution_mode.follows_screen() {
        let (w, h) = screen_pixels()?;
        profile.width = w.try_into().map_err(|_| "主屏幕宽度超出范围")?;
        profile.height = h.try_into().map_err(|_| "主屏幕高度超出范围")?;
        profile.validate().map_err(|_| {
            format!("无法串流主屏幕的 {w} × {h} 分辨率，请在连接设置中手动指定有效的偶数宽高")
        })?;
    }
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mac_retina_native_pixels_before_scaled_backing() {
        assert_eq!(choose_size((3420, 2214), Some((2880, 1864))), (2880, 1864));
        assert_eq!(choose_size((2160, 3840), Some((3840, 2160))), (2160, 3840));
        assert_eq!(choose_size((2560, 1440), None), (2560, 1440));
        assert_eq!(choose_size((1920, 1080), Some((0, 0))), (1920, 1080));
    }
    #[test]
    fn mac_manual_and_window_launch_keep_profile() {
        let mut p = Profile { width: 3840, height: 2160, ..Profile::default() };
        let win = resolve(p.clone(), true).unwrap();
        assert_eq!((win.width, win.height), (3840, 2160));
        p.resolution_mode = rhremote_core::ResolutionMode::Manual;
        let manual = resolve(p, false).unwrap();
        assert_eq!((manual.width, manual.height), (3840, 2160));
    }
}
