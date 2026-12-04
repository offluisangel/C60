#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "windows", test))]
mod windows;

pub struct Backdrop {
    alpha: bool,
}

impl Backdrop {
    pub fn detect() -> Self {
        #[cfg(target_os = "linux")]
        let alpha = linux::detect();
        #[cfg(not(target_os = "linux"))]
        let alpha = cfg!(target_os = "windows");

        Self { alpha }
    }

    pub fn supports_alpha(&self) -> bool {
        self.alpha
    }

    pub fn apply(&self, frame: &eframe::Frame, requested: bool) -> bool {
        #[cfg(target_os = "linux")]
        {
            linux::apply(frame, self.alpha, requested)
        }

        #[cfg(target_os = "windows")]
        {
            windows::apply(frame, requested)
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (frame, requested);
            false
        }
    }
}
