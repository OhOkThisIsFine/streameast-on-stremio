//! Local Stremio add-on. Platform-specific process management lives in the binary.
pub mod alignment;
#[cfg(all(target_os = "android", feature = "desktop"))]
mod android;
pub mod buffer;
pub mod catalog;
pub mod diagnostics;
pub mod engine;
pub mod fingerprint;
pub mod handoff;
pub mod media;
pub mod provider;
pub mod schedule;
#[cfg(feature = "desktop")]
pub mod server;
mod splice;
pub mod timeline;
pub mod timing;
#[cfg(feature = "desktop")]
pub mod upgrade;
mod view;
