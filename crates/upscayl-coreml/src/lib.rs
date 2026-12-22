mod export;

pub use export::export_model;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod runtime;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod session;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use runtime::{CoreMlPulse, pulse};

#[cfg(test)]
mod tests;
