pub mod injector;
#[cfg(windows)]
pub use injector::NotTyped;
pub use injector::{DeliveryOutcome, DeliverySteps, PasteInjector};
