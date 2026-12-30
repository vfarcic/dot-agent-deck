//! Adds up the memory of a page that runs in more than one process, as on Windows.

/// What `OpenProcess` fails with for a number no process has. Microsoft documents
/// it for the number 0 only, so a test in `windows.rs` checks the rest.
pub(crate) const NO_SUCH_PROCESS: u32 = 87; // ERROR_INVALID_PARAMETER

/// What one process of a page adds to its memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Share {
    Bytes(u64),
    /// It is over, and holds nothing.
    Ended,
    /// It may run, and what it holds is not known.
    Unread,
}

/// What a process that was opened and then read says.
#[derive(Clone, Copy)]
pub(crate) struct Read {
    pub(crate) bytes: Option<u64>,
    /// Asked after the bytes, so that it covers a process that ended meanwhile.
    pub(crate) ended: bool,
}

/// `opened` is what was read of the process, or the error it could not be opened
/// with. Any error but the one says nothing about whether the process runs.
pub(crate) fn share(opened: Result<Read, Option<u32>>) -> Share {
    match opened {
        Err(Some(NO_SUCH_PROCESS)) | Ok(Read { ended: true, .. }) => Share::Ended,
        Ok(Read {
            bytes: Some(bytes), ..
        }) => Share::Bytes(bytes),
        Err(_) | Ok(_) => Share::Unread,
    }
}

/// What a page takes: the process it has as long as it runs, and those that come
/// and go. `None` when one of those given may run and was not read. One that is not
/// given is not noticed here.
pub(crate) fn total(own: Share, others: impl IntoIterator<Item = Share>) -> Option<u64> {
    let Share::Bytes(own) = own else { return None };
    others.into_iter().try_fold(own, |sum, other| match other {
        Share::Bytes(bytes) => Some(sum + bytes),
        Share::Ended => Some(sum),
        Share::Unread => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCESS_DENIED: u32 = 5;

    fn read(bytes: Option<u64>, ended: bool) -> Share {
        share(Ok(Read { bytes, ended }))
    }

    #[test]
    fn a_process_that_ended_is_told_from_one_that_cannot_be_read() {
        assert_eq!(read(Some(7), false), Share::Bytes(7));
        assert_eq!(share(Err(Some(NO_SUCH_PROCESS))), Share::Ended);
        assert_eq!(read(None, true), Share::Ended);
        assert_eq!(read(Some(7), true), Share::Ended);
        assert_eq!(share(Err(Some(ACCESS_DENIED))), Share::Unread);
        assert_eq!(share(Err(None)), Share::Unread);
        assert_eq!(read(None, false), Share::Unread);
    }

    #[test]
    fn only_a_process_that_ended_counts_as_nothing() {
        let own = Share::Bytes(1);
        assert_eq!(total(own, []), Some(1));
        assert_eq!(total(own, [Share::Bytes(2), Share::Ended]), Some(3));
        assert_eq!(total(own, [Share::Bytes(2), Share::Unread]), None);
        assert_eq!(total(Share::Ended, [Share::Bytes(2)]), None);
        assert_eq!(total(Share::Unread, []), None);
    }
}
