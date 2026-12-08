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

    match apply_backdrop(requested, |acrylic| {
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
    }) {
        BackdropState::Active => true,
        BackdropState::Inactive => false,
        BackdropState::Unknown => {
            eprintln!("C60: failed to reset the Windows system backdrop after the requested state could not be applied");
            false
        }
    }
}

fn apply_backdrop(requested: bool, mut set_backdrop: impl FnMut(bool) -> i32) -> BackdropState {
    if requested && set_backdrop(true) >= 0 {
        return BackdropState::Active;
    }
    if set_backdrop(false) < 0 {
        return BackdropState::Unknown;
    }
    BackdropState::Inactive
}

enum BackdropState {
    Active,
    Inactive,
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_reset_failure_without_claiming_backdrop_is_active() {
        let mut results = [0, -1].into_iter();
        let state = apply_backdrop(true, |_| results.next().unwrap());

        assert!(matches!(state, BackdropState::Unknown));
    }

    #[test]
    fn uses_acrylic_only_when_requested_and_dwm_accepts_it() {
        for (requested, status, expected, expected_calls) in [
            (true, 0, BackdropState::Active, &[true][..]),
            (true, 1, BackdropState::Active, &[true]),
            (true, -1, BackdropState::Inactive, &[true, false]),
            (false, 0, BackdropState::Inactive, &[false]),
            (false, -1, BackdropState::Unknown, &[false]),
        ] {
            let mut calls = Vec::new();
            let effective = apply_backdrop(requested, |acrylic| {
                calls.push(acrylic);
                status
            });
            assert_eq!(calls, expected_calls);
            assert!(matches!(
                (effective, expected),
                (BackdropState::Active, BackdropState::Active)
                    | (BackdropState::Inactive, BackdropState::Inactive)
                    | (BackdropState::Unknown, BackdropState::Unknown)
            ));
        }
    }
}
