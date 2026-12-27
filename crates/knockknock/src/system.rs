//! Settings of the operating system that GPUI does not report.

/// Whether the system asks programs to leave out motion.
pub fn reduce_motion() -> bool {
    platform::reduce_motion()
}

#[cfg(target_os = "windows")]
mod platform {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };

    pub fn reduce_motion() -> bool {
        let mut animations: i32 = 1;
        // SAFETY: this query writes one BOOL through the pointer, which points
        // at a local i32 that outlives the call.
        let read = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                std::ptr::from_mut(&mut animations).cast(),
                0,
            )
        };
        read != 0 && animations == 0
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2_app_kit::NSWorkspace;

    pub fn reduce_motion() -> bool {
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod platform {
    /// GNOME's switch. Desktops without `gsettings` report no preference.
    pub fn reduce_motion() -> bool {
        std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .output()
            .is_ok_and(|out| out.stdout.starts_with(b"false"))
    }
}
