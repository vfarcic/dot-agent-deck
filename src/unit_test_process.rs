//! Whether this process runs unit tests.
//!
//! `cfg(test)` answers that for core's own tests. The upper crate's unit tests
//! link core as an ordinary dependency, built without it, so their constructor
//! calls [`mark`]. The binary the integration tests run is built with the
//! `test-support` feature as well and never calls it, so it behaves as shipped:
//! a guard asks [`is_unit_test`], never the feature.

#[cfg(feature = "test-support")]
static MARKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This process runs the upper crate's unit tests.
#[cfg(feature = "test-support")]
pub fn mark() {
    MARKED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this process is a unit-test binary of either crate.
pub fn is_unit_test() -> bool {
    #[cfg(feature = "test-support")]
    if MARKED.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    cfg!(test)
}
