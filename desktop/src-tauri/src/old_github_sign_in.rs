//! Upgrade cleanup, kept for data older versions left behind: the app used to
//! show pull requests in a page of its own, with its own GitHub sign-in (PRD
//! #1401, removed in issue #3015). Nothing uses that sign-in now, so it is
//! deleted at every start; a start that finds none does nothing.
//!
//! Where it is depends on the platform the older version ran on:
//!
//! - Linux and Windows: the page's own directory, [`PROFILE_DIR`].
//! - macOS 14 and later: a WebKit data store of its own, [`DATA_STORE_ID`].
//! - macOS before 14 had no separate stores, so the page shared the app's.
//!   Only GitHub's cookies are deleted there: the rest is the app's own state.
//!   A Mac upgraded to 14 since can hold both, so both are looked for.

#[cfg(any(not(target_os = "macos"), test))]
use std::path::Path;

/// The page's directory under the app's data directory.
#[cfg(any(not(target_os = "macos"), test))]
const PROFILE_DIR: &str = "pr-browser";

/// The page's data store. The older versions' value: it must not change.
#[cfg(target_os = "macos")]
const DATA_STORE_ID: [u8; 16] = *b"dad-pr-browser-1";

/// Deletes the old sign-in in the background. A failure is printed, and the
/// next start tries again.
pub fn delete_in_background(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = delete(&app).await {
            eprintln!(
                "dot-agent-deck-desktop: the old in-app GitHub sign-in was not deleted: {error}"
            );
        }
    });
}

#[cfg(not(target_os = "macos"))]
async fn delete(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let data = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || delete_directory(&data))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// Deletes [`PROFILE_DIR`] under `app_data_dir`, and nothing else in it.
#[cfg(any(not(target_os = "macos"), test))]
fn delete_directory(app_data_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(app_data_dir.join(PROFILE_DIR)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(target_os = "macos")]
async fn delete(app: &tauri::AppHandle) -> Result<(), String> {
    let store = delete_data_store(app).await;
    let app = app.clone();
    let cookies = tauri::async_runtime::spawn_blocking(move || delete_cookies(&app))
        .await
        .map_err(|error| error.to_string())
        .and_then(|deleted| deleted);
    store.and(cookies)
}

#[cfg(target_os = "macos")]
async fn delete_data_store(app: &tauri::AppHandle) -> Result<(), String> {
    // The calls below do not exist before macOS 14.
    let has_own_stores = tauri::async_runtime::spawn_blocking(|| {
        std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .is_some_and(|version| macos_major_at_least(&version, 14))
    })
    .await
    .map_err(|error| error.to_string())?;
    if !has_own_stores {
        return Ok(());
    }
    let stores = app
        .fetch_profile_identifiers()
        .await
        .map_err(|error| error.to_string())?;
    if stores.contains(&DATA_STORE_ID) {
        app.remove_profile(DATA_STORE_ID)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn delete_cookies(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let Some(main) = app.get_webview_window("main") else {
        return Ok(());
    };
    for cookie in main.cookies().map_err(|error| error.to_string())? {
        if cookie.domain().is_some_and(is_github_domain) {
            main.delete_cookie(cookie)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// Whether a cookie's domain is github.com or under it.
#[cfg(any(target_os = "macos", test))]
fn is_github_domain(domain: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    domain == "github.com" || domain.ends_with(".github.com")
}

/// `"14.2.1"` → at least 14. Anything unreadable is not.
#[cfg(any(target_os = "macos", test))]
fn macos_major_at_least(version: &str, major: u32) -> bool {
    version
        .trim()
        .split('.')
        .next()
        .and_then(|first| first.parse::<u32>().ok())
        .is_some_and(|found| found >= major)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scenario: start the app over a data directory an older version left a GitHub sign-in in, twice. The sign-in is gone, the app's other files are untouched, and the second start finds nothing to do.
    #[test]
    fn the_old_sign_in_is_deleted_and_nothing_beside_it() {
        let data = tempfile::tempdir().unwrap();
        let profile = data.path().join("pr-browser");
        std::fs::create_dir_all(profile.join("storage")).unwrap();
        std::fs::write(profile.join("cookies"), "user_session").unwrap();
        std::fs::write(data.path().join("kept"), "the app's own").unwrap();

        delete_directory(data.path()).unwrap();
        assert!(!profile.exists());
        assert!(data.path().join("kept").exists());

        delete_directory(data.path()).unwrap();
    }

    #[test]
    fn only_githubs_cookies_are_taken_from_a_shared_store() {
        for github in ["github.com", ".github.com", "gist.github.com", "GitHub.com"] {
            assert!(is_github_domain(github), "{github}");
        }
        for other in ["evilgithub.com", "github.com.evil.example", "localhost", ""] {
            assert!(!is_github_domain(other), "{other}");
        }
    }

    #[test]
    fn only_macos_14_and_later_has_separate_stores() {
        assert!(macos_major_at_least("14.0", 14));
        assert!(macos_major_at_least("15.3.1\n", 14));
        assert!(!macos_major_at_least("13.6.7", 14));
        assert!(!macos_major_at_least("", 14));
        assert!(!macos_major_at_least("garbage", 14));
    }
}
