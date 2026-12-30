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

/// The name Windows shows above the app's notifications. GPUI stores the same
/// value, but only with the first notification, when a window with this
/// identifier is already open.
#[cfg(windows)]
pub fn register_name(id: &str, name: &str) {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let key = wide(&format!(r"Software\Classes\AppUserModelId\{id}"));
    let (value, name) = (wide("DisplayName"), wide(name));
    // SAFETY: every string is NUL terminated, and the size is that of `name`
    // in bytes.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            REG_SZ,
            name.as_ptr().cast(),
            std::mem::size_of_val(name.as_slice()) as u32,
        )
    };
    if result != 0 {
        eprintln!("notification name: error {result}");
    }
}
