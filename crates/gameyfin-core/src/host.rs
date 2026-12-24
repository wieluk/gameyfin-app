//! The system the app runs on, as a value so every system's rules can be tested on any of them.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Windows,
    Linux,
    Mac,
}

impl Host {
    pub const fn current() -> Self {
        if cfg!(windows) {
            Host::Windows
        } else if cfg!(target_os = "macos") {
            Host::Mac
        } else {
            Host::Linux
        }
    }

    /// Natively, or through Proton and Wine. There is no compatibility layer for a Mac yet.
    pub const fn runs_windows_programs(self) -> bool {
        !matches!(self, Host::Mac)
    }
}
