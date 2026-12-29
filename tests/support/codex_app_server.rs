//! The `codex app-server` stand-in, where a deck under test can reach it.

use std::path::Path;
use std::sync::OnceLock;

/// A directory to put on a deck's `PATH` that holds the `codex-synthetic`
/// stand-in as `codex`. It is a copy outside the checkout: the harness drops
/// every `PATH` entry inside the checkout (`common::contain_path`), so the
/// fixture's own directory would leave the deck without a `codex` and its
/// hooks untrusted.
pub fn dir() -> &'static Path {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = crate::common::harness_temp_root().join("codex-app-server");
        std::fs::create_dir_all(&dir).expect("create the stand-in's directory");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"));
        std::fs::copy(
            fixture.join("tests/fixtures/codex-synthetic/codex"),
            dir.join("codex"),
        )
        .expect("copy the codex stand-in");
        dir
    })
}

/// Fails unless the deck recorded trust for its Codex hooks in `home`, which
/// it can do only when it reached the stand-in.
pub fn assert_hooks_trusted(home: &Path) {
    let config = home.join(".codex/config.toml");
    let wait = std::time::Duration::from_secs(15);
    if let Err(e) = crate::common::wait_for_file_containing(&config, "trusted_hash", wait) {
        panic!(
            "the deck never recorded trust for its Codex hooks: did it reach the \
             `codex app-server` stand-in? {e}"
        );
    }
}
