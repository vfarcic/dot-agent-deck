//! `phone-net`: the one process of the deck that talks to the internet for
//! paired phones, and the lockdown it runs in (PRD #3113).
//!
//! The order is in the types. [`prepare`] cleans up what the process
//! inherited, [`Prepared::confine`] locks it down and checks that, and only
//! then is there a [`Confined`]. Whatever opens a network socket has to ask
//! for one. Each [`Refusal`] ends the process ([`Refusal::exit`]). [`run`] is
//! the whole of it, and [`pipe`] what it and the daemon say to each other.

mod refusal;
pub use refusal::Refusal;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod endpoint;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod lockdown;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod main_loop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod pipe;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod selfcheck;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod spawn;

#[cfg(all(feature = "test-controls", target_os = "macos"))]
pub use lockdown::Check;
#[cfg(all(
    feature = "test-controls",
    any(target_os = "linux", target_os = "macos")
))]
pub use lockdown::Layers;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use main_loop::run;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use process::*;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use spawn::{Pipe, command, spawn};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod process {
    use std::io::{PipeReader, PipeWriter};
    use std::time::Duration;

    use tokio::runtime::{Builder, Runtime};

    use crate::Refusal;
    use crate::lockdown::{self, Layers};
    use crate::pipe::Lockdown;

    /// What the daemon says. Two anonymous pipes and not a socket: `bind` and
    /// `connect` on a local socket look up a path, whatever becomes of it.
    pub const FROM_DAEMON: i32 = 3;
    /// What the daemon hears.
    pub const TO_DAEMON: i32 = 4;

    /// Which TCP connections the process can still make.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Tcp {
        /// None. On Linux it cannot make a TCP socket, and on macOS the
        /// connection is refused.
        Refused,
        /// To the relay's port: on Linux at any address, this computer's own
        /// included, and on macOS not on this computer.
        RelayPort,
        /// To any port: this kernel's Landlock is below level 4.
        AnyPort,
    }

    /// What was applied. The daemon gets it with `ready`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Applied {
        /// The Landlock level, which is 0 on macOS.
        pub landlock: u8,
        pub tcp: Tcp,
    }

    /// A process without an environment and with no descriptor but the pipes.
    /// It is not confined yet.
    #[derive(Debug)]
    pub struct Prepared {
        from_daemon: PipeReader,
        to_daemon: PipeWriter,
    }

    /// A process that is locked down and has checked it.
    #[derive(Debug)]
    pub struct Confined {
        from_daemon: PipeReader,
        to_daemon: PipeWriter,
        applied: Applied,
        relay_port: Option<u16>,
        runtime: Runtime,
    }

    /// The one runtime of the process, made before the lockdown. It runs on
    /// the thread there is.
    ///
    /// iroh also needs a thread that may wait, for closing its sockets among
    /// others, and tokio panics when it cannot start one. So there can be one,
    /// the lockdown starts it ([`start_waiting_thread`]), and it never ends.
    pub(crate) fn new_runtime() -> Result<Runtime, Refusal> {
        const FOR_EVER: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
        Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .thread_keep_alive(FOR_EVER)
            .build()
            .map_err(|_| Refusal::Runtime)
    }

    /// Starts the second thread of the runtime, which runs `first` and then
    /// waits for work.
    pub(crate) fn start_waiting_thread(
        runtime: &Runtime,
        first: impl FnOnce() -> Result<(), Refusal> + Send + 'static,
    ) -> Result<(), Refusal> {
        // `spawn_blocking` panics where there can be no thread.
        let started = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(runtime.handle().spawn_blocking(first))
        }));
        match started {
            Ok(Ok(result)) => result,
            _ => Err(Refusal::Threads),
        }
    }

    /// The first thing `phone-net` does.
    ///
    /// # Safety
    ///
    /// The process was started for this, and nothing ran in it before. It
    /// takes over [`FROM_DAEMON`] and [`TO_DAEMON`], closes every other
    /// descriptor and replaces the standard ones, and clears the environment.
    /// So no other value may own a descriptor, nothing may hold a pointer into
    /// the environment, and it is called once. A second thread is refused
    /// before any of that happens.
    pub unsafe fn prepare() -> Result<Prepared, Refusal> {
        // SAFETY: the caller's promise is the same.
        let (from_daemon, to_daemon) = unsafe { lockdown::prepare()? };
        Ok(Prepared {
            from_daemon: from_daemon.into(),
            to_daemon: to_daemon.into(),
        })
    }

    impl Prepared {
        /// To read [`Lockdown`] from.
        pub fn from_daemon(&self) -> &PipeReader {
            &self.from_daemon
        }

        /// Makes the runtime, locks the process down for good, and checks that
        /// it is. It must have one thread. It then has two, and can start no
        /// other. The local sockets that tokio has can no longer be named,
        /// connected, duplicated or passed on.
        pub fn confine(self, wanted: &Lockdown) -> Result<Confined, Refusal> {
            self.apply(wanted, Layers::ALL)
        }

        /// A lockdown with parts left out, which is not one.
        #[cfg(feature = "test-controls")]
        pub fn confine_in_part(
            self,
            wanted: &Lockdown,
            layers: Layers,
        ) -> Result<Confined, Refusal> {
            self.apply(wanted, layers)
        }

        /// The runtime alone, for what the lockdown has to refuse.
        #[cfg(feature = "test-controls")]
        pub fn runtime_without_lockdown(&self) -> Result<Runtime, Refusal> {
            new_runtime()
        }

        fn apply(self, wanted: &Lockdown, layers: Layers) -> Result<Confined, Refusal> {
            let runtime = new_runtime()?;
            let applied = lockdown::confine(wanted, layers, &runtime)?;
            Ok(Confined {
                from_daemon: self.from_daemon,
                to_daemon: self.to_daemon,
                applied,
                relay_port: wanted.relay_port,
                runtime,
            })
        }
    }

    impl Confined {
        pub fn from_daemon(&self) -> &PipeReader {
            &self.from_daemon
        }

        pub fn runtime(&self) -> &Runtime {
            &self.runtime
        }

        pub(crate) fn relay_port(&self) -> Option<u16> {
            self.relay_port
        }

        pub(crate) fn into_parts(self) -> (Runtime, PipeReader, PipeWriter) {
            (self.runtime, self.from_daemon, self.to_daemon)
        }

        pub fn applied(&self) -> Applied {
            self.applied
        }
    }
}
