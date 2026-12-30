//! PRD #2662 M9b: `cargo xtask images` builds DOT Deck's two images, the
//! deck's daemon and the image its agents run in, and loads them into the
//! development KinD cluster.
//!
//! It is `scripts/substrate-kind.sh image` under a cargo name, so there is one
//! way to build them: the script builds both targets of `images/Dockerfile`,
//! pushes them to the cluster's local registry, which its nodes pull from,
//! records their digests in the cluster's env file and writes them as the
//! chart's images values (`images-<cluster>.yaml` beside it). The script's
//! own environment (`DAD_SUBSTRATE_KIND_CLUSTER`, `DAD_SUBSTRATE_KIND_DIR`)
//! chooses the cluster.

use std::path::Path;
use std::process::{Command, ExitCode};

/// The script, relative to the repository root.
const SCRIPT: &str = "scripts/substrate-kind.sh";

const USAGE: &str = "usage: cargo xtask images [--e2e]

Builds the deck's daemon image and its agent image from images/Dockerfile,
pushes both to the development KinD cluster's local registry and writes them
as the chart's images values. Runs `scripts/substrate-kind.sh image`, whose
cluster must exist (`scripts/substrate-kind.sh up`). With --e2e it also builds
the deck's daemon from an e2e build, for the KinD tests that install the chart.";

/// The command `cargo xtask images` runs in `root`, with `--e2e` when `e2e`.
fn command(root: &Path, e2e: bool) -> Command {
    let mut command = Command::new("bash");
    command
        .arg(root.join(SCRIPT))
        .arg("image")
        .args(e2e.then_some("--e2e"))
        .current_dir(root);
    command
}

pub fn run(root: &Path, args: &[String]) -> ExitCode {
    let e2e = match args {
        [] => false,
        [flag] if flag == "--e2e" => true,
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match command(root, e2e).status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => {
            eprintln!("images: {SCRIPT} image failed ({status})");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("images: could not run {SCRIPT}: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command is the script's `image`, from the repository root, so the
    /// two never build the images two ways.
    #[test]
    fn images_runs_the_scripts_image_command_from_the_root() {
        let root = Path::new("/repo");
        let command = command(root, false);
        assert_eq!(command.get_program(), "bash");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, [root.join(SCRIPT).as_os_str(), "image".as_ref()]);
        assert_eq!(command.get_current_dir(), Some(root));
        let e2e = super::command(root, true);
        let args: Vec<_> = e2e.get_args().collect();
        assert_eq!(
            args,
            [
                root.join(SCRIPT).as_os_str(),
                "image".as_ref(),
                "--e2e".as_ref()
            ]
        );
    }

    /// The script names the Dockerfile both images come from, so an image
    /// built another way would have to bypass it.
    #[test]
    fn the_script_builds_both_targets_of_one_dockerfile() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let script = std::fs::read_to_string(root.join(SCRIPT)).unwrap();
        for needle in ["images/Dockerfile", "build_image agent", "build_image deck"] {
            assert!(script.contains(needle), "{SCRIPT} lacks {needle:?}");
        }
        assert!(root.join("images/Dockerfile").is_file());
    }

    /// The images compile the workspace, which refuses an older toolchain
    /// than its `rust-version`.
    #[test]
    fn the_images_are_built_with_the_workspaces_rust() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
        let manifest = read("Cargo.toml");
        let version = manifest
            .lines()
            .find_map(|line| line.strip_prefix("rust-version = \""))
            .unwrap()
            .trim_end_matches('"');
        let from = format!("\nFROM rust:{version}-trixie@sha256:");
        assert!(read("images/Dockerfile").contains(&from), "wants {from}");
    }

    /// A build that fails ends the script: nothing older is pushed and
    /// recorded in its place.
    #[cfg(unix)]
    #[test]
    fn a_failed_build_pushes_nothing() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let script = std::fs::read_to_string(root.join(SCRIPT)).unwrap();
        let start = script.find("\npush_image() {").unwrap();
        let build = start + script[start..].find("\nbuild_image() {").unwrap();
        let end = build + script[build..].find("\n}\n").unwrap() + 3;
        let run = format!(
            "set -o errexit -o nounset -o pipefail; REGISTRY_PORT=1; CHECKOUT=/nowhere\n\
             log() {{ :; }}; die() {{ echo \"$*\" >&2; exit 1; }}\n\
             docker() {{ [ \"$1\" != build ] || return 1; echo \"docker $1\" >&2; \
             echo localhost:1/r@sha256:old; }}\n{}\n\
             ref=\"$(build_image agent r v1)\"; echo \"recorded $ref\"",
            &script[start..end]
        );
        let ran = Command::new("bash").args(["-c", &run]).output().unwrap();
        let said = String::from_utf8_lossy(&ran.stderr);
        assert!(!ran.status.success() && ran.stdout.is_empty(), "{said}");
        assert!(!said.contains("docker push"), "{said}");
    }
}
