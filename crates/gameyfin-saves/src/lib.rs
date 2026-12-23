//! Wraps Ludusavi, adding exact game identification and portable backups.

pub mod api;
pub mod config;
pub mod error;
pub mod ludusavi;
pub mod platform;
pub mod resolve;
pub mod runner;
pub mod staging;

pub use config::ConfigBuilder;
pub use error::{SaveError, SaveResult};
pub use ludusavi::{GameQuery, Ludusavi};
pub use platform::SavePlatform;
pub use resolve::{resolve, Candidate, GameIdentity, TitleMatch};
pub use runner::ProcessRunner;
