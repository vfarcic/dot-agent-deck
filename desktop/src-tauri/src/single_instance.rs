//! One running app per user session (issue #3101): starting the app while it
//! already runs brings the running app's window to the front, and the second
//! process exits before it has a window.
//!
//! `tauri-plugin-single-instance` finds the running app by the bundle
//! identifier: a named mutex on Windows, a D-Bus session name on Linux, a Unix
//! socket under `/tmp` on macOS. A Mac app opened again from Finder or the Dock
//! never gets this far, because macOS brings it forward without starting a
//! second process; the check is for `open -n` and for running the binary.
//!
//! **A development build takes no part**, neither looking for a running app nor
//! being found by one, so `tauri dev` runs beside the installed app and beside
//! `tauri dev` in another worktree. It is left out rather than given an
//! identifier of its own, which would also move its data directory.
//! `tauri::is_dev()` is what `tauri dev` and a plain `cargo build` have in
//! common; `tauri build --debug`, which the driver tier runs, is not one.

use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Runtime};

/// The check, or `None` in a development build. Register it before every other
/// plugin, so that a second start leaves before they set anything up.
pub(crate) fn init<R: Runtime>() -> Option<TauriPlugin<R>> {
    if tauri::is_dev() {
        return None;
    }
    Some(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        bring_to_front(app)
    }))
}

/// Restore the window if it is minimized, then focus it: `set_focus` alone
/// leaves a minimized window where it is. There is no window yet when the
/// second start comes while this app is still starting, and the one about to
/// open comes up in front by itself.
fn bring_to_front<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Stop being the running app. Called when the app starts to quit, because its
/// window is gone by then while its terminals and tunnels can still be closing,
/// and a start in that time must open a new app rather than be handed to one
/// that is leaving.
pub(crate) fn release<R: Runtime>(app: &AppHandle<R>) {
    tauri_plugin_single_instance::destroy(app);
}

// Off Windows only, as `appearance.rs`'s `wiring` module says.
#[cfg(all(test, not(windows)))]
mod tests {
    /// Tests are compiled as a development build, as `tauri dev` is.
    #[test]
    fn single_instance_002_a_development_build_takes_no_part() {
        assert!(tauri::is_dev());
        assert!(super::init::<tauri::test::MockRuntime>().is_none());
    }
}
