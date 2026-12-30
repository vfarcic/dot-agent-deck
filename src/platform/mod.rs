//! Platform abstraction seam (PRD #42 — Foundation, M1).
//!
//! Hides every Unix-specific mechanism behind a `cfg`-dispatched API so a
//! native Windows backend can be added alongside the Unix one without
//! scattering `#[cfg(...)]` through call sites. Each submodule follows the
//! same shape:
//!
//! - `mod.rs` — a `cfg`-dispatched public API (`#[cfg(unix)] pub use unix::*;`
//!   / `#[cfg(windows)] pub use windows::*;`), so each platform compiles
//!   exactly one backend.
//! - `unix.rs` (`#[cfg(unix)]`) — lifts today's behavior **verbatim** (M1 is a
//!   behavior-preserving refactor on Unix).
//! - `windows.rs` (`#[cfg(windows)]`) — the Windows backend. At M1 these are
//!   compiling stubs (return errors, not panics); the real implementations
//!   land in PRD #163.
//!
//! M1 populated the **non-socket** mechanisms (`paths`, `shell`, `detach`,
//! `lock`, `proc`, `fsperm`). M2 adds the IPC/socket transport (`ipc`) and
//! peer-credential PID discovery (`peercred`), porting the 8 socket files onto
//! them so the Unix build is byte-for-byte unchanged and the Windows
//! named-pipe build compiles.

#[cfg(windows)]
pub(crate) mod boot;
/// PRD #164 item 6: the console calls `dot-agent-deck wrap` makes on Windows.
#[cfg(windows)]
pub mod console;
pub mod detach;
/// PRD #2829: which folders a DLL is loaded from on Windows.
pub mod dll_search;
pub mod exe_lookup;
pub mod fsperm;
#[cfg(windows)]
pub(crate) mod held_dir;
pub(crate) mod helper;
pub mod ipc;
pub mod lock;
#[cfg(windows)]
pub(crate) mod pane_console;
pub mod paths;
pub mod peercred;
pub mod proc;
/// PRD #2829: what the desktop app's installer recorded about itself.
#[cfg(windows)]
pub(crate) mod registry;
/// PRD #164: a second local account, for Windows tests on the CI runner.
#[cfg(all(test, windows))]
pub(crate) mod second_account;
pub mod shell;
/// PRD #2828: the standard streams of a process that hands a message over.
pub mod stdio;
/// PRD #164: reading a Task Scheduler task's owner and permissions.
#[cfg(windows)]
pub(crate) mod task_scheduler;
/// PRD #741 M3 — the attach transport seam: boxed, splittable halves whose
/// write half carries the half-close-on-drop contract the protocol depends on.
pub mod transport;
/// PRD #1666 part 3, round 5: verified directory handles, shared by the receipt
/// spool and the retained-report store.
pub mod trusted_dir;
pub(crate) mod tty_state;
