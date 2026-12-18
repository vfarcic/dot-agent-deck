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

const USAGE: &str = "usage: cargo xtask images

Builds the deck's daemon image and its agent image from images/Dockerfile,
pushes both to the development KinD cluster's local registry and writes them
as the chart's images values. Runs `scripts/substrate-kind.sh image`, whose
cluster must exist (`scripts/substrate-kind.sh up`).";

/// The command `cargo xtask images` runs in `root`.
fn command(root: &Path) -> Command {
    let mut command = Command::new("bash");
    command
        .arg(root.join(SCRIPT))
        .arg("image")
        .current_dir(root);
    command
}

pub fn run(root: &Path, args: &[String]) -> ExitCode {
    match args {
        [] => {}
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    match command(root).status() {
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
        let command = command(root);
        assert_eq!(command.get_program(), "bash");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, [root.join(SCRIPT).as_os_str(), "image".as_ref()]);
        assert_eq!(command.get_current_dir(), Some(root));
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
}
