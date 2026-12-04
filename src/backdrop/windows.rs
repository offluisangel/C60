#[cfg(target_os = "windows")]
pub(super) fn apply(frame: &eframe::Frame, requested: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DWM_SYSTEMBACKDROP_TYPE, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DwmSetWindowAttribute,
    };

    let Ok(handle) = frame.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return false;
    };

    apply_backdrop(requested, |acrylic| {
        let kind: DWM_SYSTEMBACKDROP_TYPE = if acrylic {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_NONE
        };
        unsafe {
            DwmSetWindowAttribute(
                window.hwnd.get() as HWND,
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                (&raw const kind).cast(),
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            )
        }
    })
}

fn apply_backdrop(requested: bool, mut set_backdrop: impl FnMut(bool) -> i32) -> bool {
    if requested && set_backdrop(true) >= 0 {
        return true;
    }
    let _ = set_backdrop(false);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_acrylic_only_when_requested_and_dwm_accepts_it() {
        for (requested, status, expected, expected_calls) in [
            (true, 0, true, &[true][..]),
            (true, 1, true, &[true]),
            (true, -1, false, &[true, false]),
            (false, 0, false, &[false]),
            (false, -1, false, &[false]),
        ] {
            let mut calls = Vec::new();
            let effective = apply_backdrop(requested, |acrylic| {
                calls.push(acrylic);
                status
            });
            assert_eq!(calls, expected_calls);
            assert_eq!(effective, expected);
        }
    }
}
