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
            eprintln!(
                "C60: failed to reset the Windows system backdrop after the requested state could not be applied"
            );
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
        let mut results = [(true, -1), (false, -1)].into_iter();
        let state = apply_backdrop(true, |acrylic| {
            let (expected_acrylic, status) = results.next().unwrap();
            assert_eq!(acrylic, expected_acrylic);
            status
        });

        assert!(matches!(state, BackdropState::Unknown));
        assert!(results.next().is_none());
    }

    #[test]
    fn uses_acrylic_only_when_requested_and_dwm_accepts_it() {
        for (requested, expected, steps) in [
            (true, BackdropState::Active, &[(true, 0)][..]),
            (true, BackdropState::Active, &[(true, 1)]),
            (true, BackdropState::Inactive, &[(true, -1), (false, 0)]),
            (false, BackdropState::Inactive, &[(false, 0)]),
            (false, BackdropState::Unknown, &[(false, -1)]),
        ] {
            let mut steps = steps.iter().copied();
            let effective = apply_backdrop(requested, |acrylic| {
                let (expected_acrylic, status) = steps.next().unwrap();
                assert_eq!(acrylic, expected_acrylic);
                status
            });
            assert!(steps.next().is_none());
            assert!(matches!(
                (effective, expected),
                (BackdropState::Active, BackdropState::Active)
                    | (BackdropState::Inactive, BackdropState::Inactive)
                    | (BackdropState::Unknown, BackdropState::Unknown)
            ));
        }
    }
}
