//! Cuts a test's `git` off from the environment the tests were started in.
//!
//! **This file must stay free of `crate::` paths**, like `test_temp.rs`: the
//! library's unit tests have it as a module, and the integration tests and
//! `xtask/linkage-check` include it with `#[path]`, where `crate::` is another
//! crate's root.

use std::path::Path;
use std::process::Command;

/// Take the inherited git environment off `git`, and point its configuration at
/// nothing. Call it before setting any `GIT_*` variable of the fixture's own.
///
/// It removes *every* inherited `GIT_*` variable, because a list of names kept
/// missing some:
///
/// - `GIT_DIR` and its siblings outrank the command's directory, so a fixture
///   commits into the repository they name (issue #834);
/// - `GIT_CONFIG` names the file `git config` writes, so a fixture that sets an
///   option sets it there (issue #3123);
/// - `GIT_TEMPLATE_DIR` names the directory `git init` and `git clone` copy
///   hooks and configuration from, so a fixture runs the developer's hooks
///   (issue #3123).
///
/// `git init` then uses the template git was installed with. Git ships that one
/// with inactive sample hooks only; an installation that changed it has its own,
/// and this does not switch them off. Fixtures rely on the `.git/info/` it
/// makes; one that wants an empty repository sets `GIT_TEMPLATE_DIR` to the
/// empty string afterwards.
///
/// What is left for the caller: `HOME`, the commit identity, and a
/// `GIT_CEILING_DIRECTORIES` above the fixture. It does not switch off hooks
/// that the fixture itself installs, because some tests are about those.
///
/// `sandbox` is a directory of the test's own. Nothing is created in it.
pub fn isolate(git: &mut Command, sandbox: &Path) {
    for (name, _) in std::env::vars_os() {
        // Windows compares variable names without regard to case.
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            git.env_remove(name);
        }
    }
    let absent = sandbox.join("no-such-gitconfig");
    git.env("GIT_CONFIG_GLOBAL", &absent)
        .env("GIT_CONFIG_SYSTEM", &absent)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        // What a git too old to know this variable does anyway.
        .env("GIT_DEFAULT_REF_FORMAT", "files")
        .env("GIT_TERMINAL_PROMPT", "0");
}
