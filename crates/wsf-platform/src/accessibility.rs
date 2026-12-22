//! What the OS asks of every program for the person at the screen: less
//! movement and stronger contrast. GPUI does not read either.

/// The two settings the app follows. All off where the OS cannot say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Accessibility {
    pub reduced_motion: bool,
    pub high_contrast: bool,
}

/// Windows: "Animation effects", and contrast themes.
#[cfg(windows)]
pub async fn accessibility() -> Accessibility {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        SystemParametersInfoW,
    };
    use windows::core::BOOL;

    let read_only = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let mut animated = BOOL(1);
    // SAFETY: the action writes one BOOL, which outlives the call.
    let known = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animated).cast()),
            read_only,
        )
    };
    let size = size_of::<HIGHCONTRASTW>() as u32;
    let mut contrast = HIGHCONTRASTW {
        cbSize: size,
        ..Default::default()
    };
    // SAFETY: the action fills the structure, whose size it is told twice and
    // which outlives the call. The name it points to is not read.
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size,
            Some((&raw mut contrast).cast()),
            read_only,
        )
    };
    Accessibility {
        reduced_motion: known.is_ok() && !animated.as_bool(),
        high_contrast: asked.is_ok() && contrast.dwFlags.contains(HCF_HIGHCONTRASTON),
    }
}

/// macOS: "Reduce motion" and "Increase contrast".
#[cfg(target_os = "macos")]
pub async fn accessibility() -> Accessibility {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    Accessibility {
        reduced_motion: workspace.accessibilityDisplayShouldReduceMotion(),
        high_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
    }
}

/// Linux: the settings portal. A desktop without it, or with an older one,
/// says nothing.
#[cfg(target_os = "linux")]
pub async fn accessibility() -> Accessibility {
    use ashpd::desktop::settings::{Contrast, ReducedMotion, Settings};
    let Ok(settings) = Settings::new().await else {
        return Accessibility::default();
    };
    Accessibility {
        reduced_motion: matches!(
            settings.reduced_motion().await,
            Ok(ReducedMotion::ReducedMotion)
        ),
        high_contrast: matches!(settings.contrast().await, Ok(Contrast::High)),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub async fn accessibility() -> Accessibility {
    Accessibility::default()
}
