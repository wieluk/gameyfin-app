use thiserror::Error;

/// In the unit the app shows sizes in.
fn gib(bytes: &u64) -> String {
    format!("{:.1} GB", *bytes as f64 / (1u64 << 30) as f64)
}

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("not enough space on {path}: needs {}, {} free", gib(.needed), gib(.available))]
    InsufficientSpace {
        path: String,
        needed: u64,
        available: u64,
    },

    /// The server ignored a range request. Expected on Gameyfin 2.4, which has no `Range`
    /// support, so the caller starts fresh.
    #[error("server ignored the range request and restarted the transfer")]
    RangeNotHonoured,

    #[error("download finished at {actual} bytes but {expected} were expected")]
    SizeMismatch { expected: u64, actual: u64 },

    /// The caller asked for the transfer to stop. Not a failure, and the partial file and
    /// checkpoint are left for the caller to keep or discard.
    #[error("cancelled")]
    Cancelled,

    /// Stopped to continue later, keeping what arrived, including a partly unpacked folder.
    #[error("paused")]
    Paused,

    #[error("no executable found under {0}")]
    NoExecutable(String),

    #[error("{path} is not an archive this app can unpack")]
    UnsupportedArchive { path: String },

    /// A download that cannot be unpacked while it arrives, so the caller saves it as a file.
    #[error("{0}")]
    CannotStream(String),

    /// Windows requires administrator rights. A variant, not a message, so the caller can ask
    /// the user and relaunch through the shell's consent dialog.
    #[error("{program} will only run with administrator rights")]
    ElevationRequired { program: String },

    /// The server answered with its sign-in page, which a lapsed web session gets.
    #[error("the server wants you to sign in again before downloading")]
    SignInRequired,

    #[error(transparent)]
    Api(#[from] gameyfin_api::ApiError),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Http(#[from] reqwest::Error),

    #[error("{0}")]
    Other(String),
}

pub type CoreResult<T> = Result<T, CoreError>;
