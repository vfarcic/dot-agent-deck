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
pub use spawn::{command, spawn};

#[cfg(unix)]
mod process {
    use std::os::unix::net::UnixStream;
    use std::path::Path;

    use crate::{Refusal, lockdown};

    /// The descriptor that holds the pipe to the daemon.
    pub const PIPE_FD: i32 = 3;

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

    /// A process without an environment and with no descriptor but the pipe.
    /// It is not confined yet.
    #[derive(Debug)]
    pub struct Prepared {
        pipe: UnixStream,
    }

    /// A process that is locked down and has checked it.
    #[derive(Debug)]
    pub struct Confined {
        pipe: UnixStream,
        applied: Applied,
    }

    /// The first thing `phone-net` does.
    pub fn prepare() -> Result<Prepared, Refusal> {
        let pipe = lockdown::prepare()?;
        Ok(Prepared { pipe: pipe.into() })
    }

    impl Prepared {
        /// To read [`Start`] from.
        pub fn pipe(&self) -> &UnixStream {
            &self.pipe
        }

        /// Locks the process down, for good, and checks that it is. It must
        /// have one thread.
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
                pipe: self.pipe,
                applied,
            })
        }
    }

    impl Confined {
        pub fn pipe(&self) -> &UnixStream {
            &self.pipe
        }

        pub fn applied(&self) -> Applied {
            self.applied
        }
    }
}
