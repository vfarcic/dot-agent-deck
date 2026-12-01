//! Cleanup for a TUI that starts a replacement at a headless fixture's sockets.
//! The TUI's own fixture root differs from the original daemon's root, so its
//! normal Drop cannot claim those sockets. Keep that original root alive in
//! the caller and identify the replacement by the harness's socket marker.

use crate::common;
use std::path::PathBuf;

pub struct RestartedDaemon {
    root: PathBuf,
    attach: PathBuf,
}

impl RestartedDaemon {
    pub fn at(daemon: &common::DaemonProc) -> Self {
        Self {
            root: daemon
                .home
                .parent()
                .expect("fixture HOME has a parent")
                .into(),
            attach: daemon.attach_socket.clone(),
        }
    }
}

impl Drop for RestartedDaemon {
    fn drop(&mut self) {
        let outcome = common::stop_fixture_daemon(&self.root, &self.attach);
        eprintln!("replacement sandbox daemon cleanup: {outcome:?}");
    }
}
