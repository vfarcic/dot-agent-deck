//! The end of a pane's output when its program ends, on Windows (PRD #2828).
//!
//! A Unix terminal's reader gets the end of the output once the program and
//! whatever shares its terminal are gone, and the deck takes that as the
//! agent's exit. A Windows pseudoconsole keeps its output open for as long as
//! it exists, whether or not a program is left in it, so a pane whose agent
//! ended by itself looked as if it were still running. [`end_with_child`]
//! closes the pseudoconsole when the program ends: what the program had
//! printed is delivered first, then the reader gets the end of the output, and
//! from there the two platforms share one path.
//!
//! The program the pane was started with decides, not what it left behind: a
//! background program still attached to the pane's console is told that the
//! console is closing, as when the pane is closed.

use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, OwnedHandle};
use std::sync::{Arc, Mutex, PoisonError};

use portable_pty::{Child, MasterPty, PtySize};

type Console = Mutex<Option<Box<dyn MasterPty + Send>>>;

/// Take the console out of `console`, if it is still there, and close it. Not
/// under the lock: before Windows 11 24H2, closing waits until the pane's
/// reader has taken what was still to be delivered.
fn close(console: &Console) {
    let taken = console
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    drop(taken);
}

/// A pane's master whose pseudoconsole may have been closed already.
struct PaneConsole {
    console: Arc<Console>,
    size: Mutex<PtySize>,
}

impl Drop for PaneConsole {
    fn drop(&mut self) {
        // The watcher may be holding the other reference.
        close(&self.console);
    }
}

impl PaneConsole {
    fn with<T>(
        &self,
        act: impl FnOnce(&(dyn MasterPty + Send)) -> anyhow::Result<T>,
    ) -> Option<anyhow::Result<T>> {
        let console = self.console.lock().unwrap_or_else(PoisonError::into_inner);
        console.as_deref().map(act)
    }
}

impl MasterPty for PaneConsole {
    /// Resizing the pane of an ended program succeeds and only records the
    /// size, as it does on Unix.
    fn resize(&self, size: PtySize) -> anyhow::Result<()> {
        self.with(|console| console.resize(size))
            .unwrap_or(Ok(()))?;
        *self.size.lock().unwrap_or_else(PoisonError::into_inner) = size;
        Ok(())
    }

    fn get_size(&self) -> anyhow::Result<PtySize> {
        Ok(*self.size.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn std::io::Read + Send>> {
        self.with(|console| console.try_clone_reader())
            .unwrap_or_else(|| Err(anyhow::anyhow!("the pane's program has ended")))
    }

    fn take_writer(&self) -> anyhow::Result<Box<dyn std::io::Write + Send>> {
        self.with(|console| console.take_writer())
            .unwrap_or_else(|| Err(anyhow::anyhow!("the pane's program has ended")))
    }
}

/// `master`, whose output ends when `child` does.
///
/// Take the reader and the writer from `master` first: for a program that has
/// already ended, the result may have neither left to give. Where the program
/// cannot be watched the pane works as before and its end goes unnoticed until
/// the pane is closed, which is logged.
pub(crate) fn end_with_child(
    master: Box<dyn MasterPty + Send>,
    child: &(dyn Child + Send + Sync),
) -> Box<dyn MasterPty + Send> {
    let size = master.get_size().unwrap_or_default();
    let console = Arc::new(Mutex::new(Some(master)));
    let watched = child
        .as_raw_handle()
        .ok_or_else(|| std::io::Error::other("the program has no process handle"))
        // SAFETY: `child` owns the handle and is borrowed for this call, which
        // duplicates it; the duplicate is the watcher's own.
        .and_then(|handle| unsafe { BorrowedHandle::borrow_raw(handle) }.try_clone_to_owned())
        .and_then(|process| {
            let console = Arc::clone(&console);
            std::thread::Builder::new()
                .name("pane-exit".into())
                .spawn(move || {
                    wait_for_exit(&process);
                    close(&console);
                })
        });
    if let Err(error) = watched {
        tracing::warn!(
            pid = ?child.process_id(),
            %error,
            "cannot watch a pane's program; the deck will not notice when it ends by itself"
        );
    }
    Box::new(PaneConsole {
        console,
        size: Mutex::new(size),
    })
}

fn wait_for_exit(process: &OwnedHandle) {
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    // SAFETY: the handle is owned by the caller and stays open for the call.
    // It has every right the process was created with, so the wait cannot be
    // refused; a wait that failed would close the pane's console early.
    unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
}
