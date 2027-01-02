//! Which folders this process loads a DLL from (PRD #2829).
//!
//! Windows looks for a DLL that is loaded by its bare name in the working
//! directory and on `PATH` too, after the program's own folder and its own. The
//! deck is started in project folders, so a cloned repository holding a DLL of
//! the right name would have had it run as the user.
//!
//! The rule is this process's alone. Programs it starts, agents among them, do
//! not inherit it.

/// Load a DLL named without a folder from this program's own folder and from
/// Windows' `System32`, and from nowhere else. The first thing each of the
/// deck's programs does. Does nothing on other systems.
///
/// The DLLs a program is linked against are loaded before it runs, so this
/// does not reach those; Windows looks in the program's folder and its own for
/// them first.
pub fn restrict() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
            SetDefaultDllDirectories,
        };
        // SAFETY: the call takes flags alone and changes only this process.
        let done = unsafe {
            SetDefaultDllDirectories(
                LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if done == 0 {
            eprintln!(
                "dot-agent-deck: cannot restrict where DLLs are loaded from: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}
