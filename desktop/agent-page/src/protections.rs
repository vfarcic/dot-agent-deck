//! The protections a page's view is opened with. The app gets all of them:
//! what takes one away exists only under the `test-openings` feature.

/// One thing that keeps a page in, by what a page gains without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boundary {
    /// The page's content security policy, its `sandbox` directive included.
    Policy,
    /// The policy's `sandbox` directive alone: an origin of its own, no popups.
    Sandbox,
    /// The proxy that answers nothing, for what a policy does not stop.
    DeadProxy,
    /// Refusing every navigation but the one to the page itself.
    Navigation,
    /// WebRTC, which sends UDP past a proxy, being off.
    WebRtc,
    /// Element fullscreen, with which a page covers the window, being off.
    Fullscreen,
    /// Ending the process of a page that stops answering.
    Watchdog,
    /// Ending the process of a page that is closed.
    EndOnClose,
    /// How long and how frequent a page's messages may be.
    MessageLimits,
    /// The deck's handler being the only native one in the page.
    OnlyHandler,
}

/// Which protections are on.
#[derive(Clone, Default)]
pub(crate) struct Protections {
    #[cfg(feature = "test-openings")]
    opened: Vec<Boundary>,
}

impl Protections {
    #[cfg(feature = "test-openings")]
    pub(crate) fn without(opened: &[Boundary]) -> Self {
        Self {
            opened: opened.to_vec(),
        }
    }

    #[cfg(feature = "test-openings")]
    pub(crate) fn hold(&self, boundary: Boundary) -> bool {
        !self.opened.contains(&boundary)
    }

    #[cfg(not(feature = "test-openings"))]
    pub(crate) fn hold(&self, _boundary: Boundary) -> bool {
        true
    }
}
