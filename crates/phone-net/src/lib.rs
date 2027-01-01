//! `phone-net`: the one process of the deck that talks to the internet for
//! paired phones, and the lockdown it runs in (PRD #3113).
//!
//! The order is in the types. [`prepare`] cleans up what the process
//! inherited, [`Prepared::confine`] locks it down and checks that, and only
//! then is there a [`Confined`]. Whatever opens a network socket has to ask
//! for one. Each [`Refusal`] ends the process ([`Refusal::exit`]).

mod refusal;
pub use refusal::Refusal;

#[cfg(unix)]
mod lockdown;
#[cfg(target_os = "linux")]
mod selfcheck;
#[cfg(unix)]
mod spawn;

#[cfg(unix)]
pub use process::*;
#[cfg(unix)]
pub use spawn::{Pipe, command, spawn};

#[cfg(unix)]
mod process {
    use std::io::{PipeReader, PipeWriter};
    use std::path::Path;

    use crate::{Refusal, lockdown};

    /// What the daemon says. Two anonymous pipes and not a socket: `bind` and
    /// `connect` on a local socket look up a path, whatever becomes of it.
    pub const FROM_DAEMON: i32 = 3;
    /// What the daemon hears.
    pub const TO_DAEMON: i32 = 4;

    /// What the lockdown has to know. The daemon sends it through the pipe.
    #[derive(Clone, Copy, Debug)]
    pub struct Start<'a> {
        /// The deck's state directory. The self-check tries to open it.
        pub state_dir: &'a Path,
        /// The relay's TCP port. `None` is direct mode, which needs no TCP.
        pub relay_port: Option<u16>,
    }

    /// Which TCP connections the process can still make.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Tcp {
        /// None: it cannot make a TCP socket.
        Refused,
        /// To the relay's port, at any address, this computer's own included.
        RelayPort,
        /// To any port: this kernel's Landlock is below level 4.
        AnyPort,
    }

    /// What was applied. The daemon gets it with `ready`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Applied {
        pub landlock: u8,
        pub tcp: Tcp,
    }

    /// Parts of the lockdown, so that tests can see what each one refuses.
    #[derive(Clone, Copy, Debug)]
    pub struct Layers {
        /// The highest Landlock level to use; 0 leaves Landlock out.
        pub landlock_at_most: u8,
        pub seccomp: bool,
        /// A system call that seccomp leaves open, for the self-check to find.
        pub hole: Option<libc::c_long>,
    }

    impl Layers {
        pub(crate) const ALL: Self = Self {
            landlock_at_most: u8::MAX,
            seccomp: true,
            hole: None,
        };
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
        /// To read [`Start`] from.
        pub fn from_daemon(&self) -> &PipeReader {
            &self.from_daemon
        }

        /// Locks the process down, for good, and checks that it is. It must
        /// have one thread, and cannot start another later. Local sockets that
        /// are open now, as tokio's are, can no longer be named, connected,
        /// duplicated or passed on.
        pub fn confine(self, start: &Start) -> Result<Confined, Refusal> {
            self.apply(start, Layers::ALL)
        }

        /// A lockdown with parts left out, which is not one.
        #[cfg(feature = "test-controls")]
        pub fn confine_in_part(self, start: &Start, layers: Layers) -> Result<Confined, Refusal> {
            self.apply(start, layers)
        }

        fn apply(self, start: &Start, layers: Layers) -> Result<Confined, Refusal> {
            let applied = lockdown::confine(start, layers)?;
            Ok(Confined {
                from_daemon: self.from_daemon,
                to_daemon: self.to_daemon,
                applied,
            })
        }
    }

    impl Confined {
        pub fn from_daemon(&self) -> &PipeReader {
            &self.from_daemon
        }

        pub fn to_daemon(&self) -> &PipeWriter {
            &self.to_daemon
        }

        pub fn applied(&self) -> Applied {
            self.applied
        }
    }
}
