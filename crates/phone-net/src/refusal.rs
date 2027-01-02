/// Why the process did not start its work. It sends no text, so the daemon
/// reads this from its exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[repr(u8)]
pub enum Refusal {
    #[error("there is no lockdown for this system")]
    UnsupportedOs = 100,
    #[error("the environment was not empty")]
    Environment,
    #[error("what connects it to the daemon is not two pipes")]
    Pipe,
    #[error("the inherited descriptors could not be closed")]
    Descriptors,
    #[error("the process already had more than one thread")]
    Threads,
    #[error("a limit could not be set")]
    Limits,
    #[error("the kernel has no Landlock, or it is switched off")]
    NoLandlock,
    #[error("the Landlock rules could not be applied")]
    Landlock,
    #[error("the system call filter could not be applied")]
    Seccomp,
    #[error("what the check tries did not work before the lockdown, so it proves nothing")]
    CheckNoTarget,
    #[error("files can still be opened")]
    CheckFiles,
    #[error("local sockets can still be used")]
    CheckLocalSockets,
    #[error("other processes can still be signalled")]
    CheckSignals,
    #[error("programs can still be started")]
    CheckPrograms,
    #[error("other TCP ports can still be reached")]
    CheckTcp,
    #[error("the process runs as root or with capabilities")]
    Privileged,
    #[error("the macOS sandbox could not be applied")]
    Seatbelt,
    #[error("the runtime could not be made")]
    Runtime,
    #[error("the daemon did not say what this build understands")]
    Start,
    #[error("another program uses the port")]
    PortInUse,
    #[error("this computer does not have the address to listen at")]
    NoAddress,
    #[error("the network endpoint could not be opened")]
    Endpoint,
}

impl Refusal {
    const ALL: [Self; 22] = [
        Self::UnsupportedOs,
        Self::Environment,
        Self::Pipe,
        Self::Descriptors,
        Self::Threads,
        Self::Limits,
        Self::NoLandlock,
        Self::Landlock,
        Self::Seccomp,
        Self::CheckNoTarget,
        Self::CheckFiles,
        Self::CheckLocalSockets,
        Self::CheckSignals,
        Self::CheckPrograms,
        Self::CheckTcp,
        Self::Privileged,
        Self::Seatbelt,
        Self::Runtime,
        Self::Start,
        Self::PortInUse,
        Self::NoAddress,
        Self::Endpoint,
    ];

    pub fn exit_code(self) -> i32 {
        self as i32
    }

    pub fn from_exit_code(code: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.exit_code() == code)
    }

    /// The reason the clients show for phones being unavailable.
    pub fn availability(self) -> &'static str {
        match self {
            Self::UnsupportedOs => "unsupported_os",
            Self::NoLandlock => "kernel_too_old",
            Self::Privileged => "runs_as_root",
            // The daemon and its child are of different builds.
            Self::Start => "restart_deck",
            Self::PortInUse => "port_in_use",
            Self::NoAddress => "no_address",
            _ => "confinement_failed",
        }
    }

    /// Ends the process.
    pub fn exit(self) -> ! {
        std::process::exit(self.exit_code())
    }
}

#[cfg(test)]
mod tests {
    use super::Refusal;

    #[test]
    fn every_refusal_reads_back_from_its_exit_code() {
        for (i, refusal) in Refusal::ALL.into_iter().enumerate() {
            assert_eq!(refusal.exit_code(), 100 + i as i32);
            assert_eq!(Refusal::from_exit_code(refusal.exit_code()), Some(refusal));
        }
        for other in [0, 1, 99, 100 + Refusal::ALL.len() as i32] {
            assert_eq!(Refusal::from_exit_code(other), None);
        }
    }
}
