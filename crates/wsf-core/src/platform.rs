//! Platform detection. Adapter traits arrive with Phase 2 (see DECISIONS.md D8).

use serde::{Deserialize, Serialize};

use crate::protocol::sanitize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformInfo {
    /// `std::env::consts::OS`
    pub os: String,
    /// `std::env::consts::ARCH`
    pub arch: String,
    /// Linux: `XDG_SESSION_TYPE` (wayland, x11)
    pub session: Option<String>,
    /// Linux: `XDG_CURRENT_DESKTOP`
    pub desktop: Option<String>,
}

impl PlatformInfo {
    pub fn detect() -> PlatformInfo {
        let env = |key| {
            cfg!(target_os = "linux")
                .then(|| std::env::var(key).ok())
                .flatten()
                .filter(|v| !v.is_empty())
        };
        PlatformInfo {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            session: env("XDG_SESSION_TYPE"),
            desktop: env("XDG_CURRENT_DESKTOP"),
        }
    }

    /// Applies [`sanitize`] to every field. Used on values from the network.
    pub(crate) fn sanitized(self) -> PlatformInfo {
        PlatformInfo {
            os: sanitize(&self.os),
            arch: sanitize(&self.arch),
            session: self.session.as_deref().map(sanitize),
            desktop: self.desktop.as_deref().map(sanitize),
        }
    }
}

impl std::fmt::Display for PlatformInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.os, self.arch)?;
        for extra in [&self.session, &self.desktop].into_iter().flatten() {
            write!(f, " {extra}")?;
        }
        Ok(())
    }
}
