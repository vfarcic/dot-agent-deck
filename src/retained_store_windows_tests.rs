//! The retained-report store's takeover of ended runs on native Windows
//! (PRD #2828), where a folder that is still open cannot be removed.

use std::path::Path;
use std::time::Instant;

use super::*;

fn open(root: &Path) -> std::sync::Arc<RetainedStore> {
    RetainedStore::open(
        root,
        StoreConfig {
            max_bytes: 1 << 20,
            max_files: 16,
            fallback_slots: DEFAULT_FALLBACK_SLOTS,
        },
        Now {
            wall: 1_800_000_000,
            mono: Instant::now(),
        },
    )
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Scenario: Two runs end and leave their folders; from the first, the
/// inventory is gone too, which is how a version that could not remove the
/// folder left it. The next run must remove both folders and their locks, and
/// keep only its own.
#[test]
fn the_folders_of_ended_runs_are_removed_at_the_next_start() {
    let root = crate::test_temp::tempdir().unwrap();
    let files = root.path().join(ROOT).join(FILES);
    let runs = root.path().join(ROOT).join(RUNS);
    // A folder and a lock with nothing running behind them, which is all an
    // earlier version left.
    let leave = || {
        let store = open(root.path());
        assert!(store.unusable.is_none(), "{:?}", store.unusable);
        let run = store.run_id.clone();
        drop(store);
        run
    };
    let first = leave();
    let left_folder = files.join(&first);
    let second = leave();
    if !left_folder.exists() {
        // As the deck creates it: it takes over no folder that is not its
        // owner's alone.
        assert!(crate::platform::fsperm::create_dir_owner_only(&left_folder).unwrap());
        std::fs::write(runs.join(lock_name(&first)), b"").unwrap();
    }
    let _ = std::fs::remove_file(runs.join(inventory_name(&first)));

    let store = open(root.path());
    assert_eq!(
        names_in(&files),
        std::slice::from_ref(&store.run_id),
        "the folders of {first} and {second} are still there; the runs are {:?}",
        names_in(&runs)
    );
    for ended in [&first, &second] {
        assert!(
            !runs.join(lock_name(ended)).exists(),
            "the lock of {ended} is still there"
        );
    }
}
