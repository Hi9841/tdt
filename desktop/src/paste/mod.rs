#[cfg(not(target_os = "macos"))]
pub mod injector;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
pub mod injector;
#[cfg(any(windows, target_os = "macos"))]
pub use injector::NotTyped;
pub use injector::{DeliveryOutcome, DeliverySteps, PasteInjector};
