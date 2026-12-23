//! Whether this computer has the `kubectl` and `helm` the settings screen
//! runs, and in words a person can act on when it does not.
//!
//! Without `kubectl` nothing on the screen can run. Without `helm` 3.14 or
//! later, **Install** becomes **Prepare and show the command**: the rest
//! still runs, and the user runs the command, or commits it, themselves. A `kubectl` too far
//! behind the cluster is the check's to say, since only the cluster knows its
//! own version ([`kubectl_skew`]).

use std::ffi::OsString;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cluster_deck_cli::outside_name;

/// The oldest `helm` the install runs, the floor the design for adding a
/// deck chose; an older one gets **Prepare and show the command**.
pub const HELM_AT_LEAST: (u64, u64) = (3, 14);

/// How long a version question may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// A tool the settings screen runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Kubectl,
    Helm,
}

/// What this computer has of a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ToolState {
    /// Found, and new enough; its version as it printed it.
    Found { version: String },
    /// Not found on `PATH` (or, for kubectl, at `DOT_AGENT_DECK_KUBECTL`).
    Missing,
    /// Found, but older than the screen needs.
    TooOld { version: String },
    /// Found, but its version could not be read; it is used anyway.
    Unread { why: String },
}

impl ToolState {
    /// Whether the screen may run it.
    pub fn usable(&self) -> bool {
        matches!(self, ToolState::Found { .. } | ToolState::Unread { .. })
    }
}

impl Tool {
    /// The program run for it.
    pub fn program(self) -> OsString {
        match self {
            Tool::Kubectl => crate::cluster_link::kubectl::kubectl_program(),
            Tool::Helm => OsString::from("helm"),
        }
    }

    /// Ask this computer's copy for its version. Runs the program, so call
    /// it off any thread that draws.
    pub fn state(self) -> ToolState {
        let args: &[&str] = match self {
            Tool::Kubectl => &["version", "--client", "--output=json"],
            Tool::Helm => &["version", "--short"],
        };
        match version_output(&self.program(), args) {
            Err(ToolRun::Missing) => ToolState::Missing,
            Err(ToolRun::Failed(why)) => ToolState::Unread { why },
            Ok(out) => self.judge(&out),
        }
    }

    /// The state for what `version` printed.
    fn judge(self, out: &str) -> ToolState {
        let version = match self {
            Tool::Kubectl => serde_json::from_str::<serde_json::Value>(out)
                .ok()
                .and_then(|v| v["clientVersion"]["gitVersion"].as_str().map(String::from)),
            Tool::Helm => out.split_whitespace().next().map(String::from),
        };
        let Some(version) = version else {
            return ToolState::Unread {
                why: "its version answer could not be read".into(),
            };
        };
        let shown = outside_name(&version);
        match (self, major_minor(&version)) {
            (Tool::Helm, Some(found)) if found < HELM_AT_LEAST => {
                ToolState::TooOld { version: shown }
            }
            (_, Some(_)) => ToolState::Found { version: shown },
            (_, None) => ToolState::Unread {
                why: format!("its version {shown} could not be read"),
            },
        }
    }

    /// What both clients say about this state, when it stops something.
    pub fn problem(self, state: &ToolState) -> Option<String> {
        let (major, minor) = HELM_AT_LEAST;
        match (self, state) {
            (_, ToolState::Found { .. } | ToolState::Unread { .. }) => None,
            (Tool::Kubectl, ToolState::Missing) => Some(format!(
                "{} Nothing on this screen can run without it: see https://kubernetes.io/docs/tasks/tools/.",
                crate::cluster_link::kubectl::KUBECTL_MISSING
            )),
            (Tool::Kubectl, ToolState::TooOld { .. }) => None,
            (Tool::Helm, ToolState::Missing) => Some(format!(
                "helm was not found, so the button prepares the cluster and shows the command and the values file instead, to run or commit. To install from here, install helm {major}.{minor} or later (https://helm.sh/docs/intro/install/) and open this screen again."
            )),
            (Tool::Helm, ToolState::TooOld { version }) => Some(format!(
                "helm {version} is older than {major}.{minor}, so the button prepares the cluster and shows the command and the values file instead, to run or commit. To install from here, upgrade helm and open this screen again."
            )),
        }
    }

    /// The line both clients show when the tool is ready, such as
    /// "helm v3.16.2 found: Install runs it".
    pub fn found_line(self, state: &ToolState) -> Option<String> {
        let name = match self {
            Tool::Kubectl => "kubectl",
            Tool::Helm => "helm",
        };
        let does = match self {
            Tool::Kubectl => "Check, Install and the list of decks run it",
            Tool::Helm => "Install runs it",
        };
        match state {
            ToolState::Found { version } => Some(format!("{name} {version} found: {does}")),
            ToolState::Unread { why } => Some(format!("{name} found, but {why}: {does}")),
            _ => None,
        }
    }
}

/// `v1.31.2`, `1.31`, `v3.16.2+g1234` as (major, minor).
pub fn major_minor(version: &str) -> Option<(u64, u64)> {
    let mut parts = version
        .trim()
        .trim_start_matches('v')
        .split(['.', '+', '-']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Kubernetes supports a `kubectl` within one minor version of its API
/// server. The words for a `kubectl` further behind than that, given the two
/// `gitVersion`s `kubectl version` prints, or none.
pub fn kubectl_skew(client: &str, server: &str) -> Option<String> {
    let (Some((c_major, c_minor)), Some((s_major, s_minor))) =
        (major_minor(client), major_minor(server))
    else {
        return None;
    };
    let behind = c_major < s_major || (c_major == s_major && c_minor + 1 < s_minor);
    behind.then(|| {
        format!(
            "your kubectl {} is more than one minor version older than the cluster's Kubernetes {}, which Kubernetes does not support: install a newer kubectl",
            outside_name(client),
            outside_name(server)
        )
    })
}

enum ToolRun {
    Missing,
    Failed(String),
}

/// What `program args` printed, within [`VERSION_TIMEOUT`].
fn version_output(program: &OsString, args: &[&str]) -> Result<String, ToolRun> {
    let run = async {
        let mut child = tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied => {
                    ToolRun::Missing
                }
                _ => ToolRun::Failed(format!("it could not be started: {e}")),
            })?;
        let out = child.stdout.take();
        let read = async {
            use tokio::io::AsyncReadExt as _;
            let mut text = Vec::new();
            if let Some(out) = out {
                let _ = out.take(64 * 1024).read_to_end(&mut text).await;
            }
            let status = child.wait().await;
            (text, status)
        };
        match tokio::time::timeout(VERSION_TIMEOUT, read).await {
            Ok((text, Ok(status))) if status.success() => {
                Ok(String::from_utf8_lossy(&text).into_owned())
            }
            Ok((_, Ok(status))) => Err(ToolRun::Failed(format!(
                "its version question exited with {status}"
            ))),
            Ok((_, Err(e))) => Err(ToolRun::Failed(format!("it did not finish: {e}"))),
            Err(_) => {
                crate::cluster_deck_cli::stop_and_wait(&mut child).await;
                Err(ToolRun::Failed(
                    "its version question did not answer in time".into(),
                ))
            }
        }
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| ToolRun::Failed(format!("it could not be started: {e}")))?
        .block_on(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_what_each_tool_prints() {
        assert_eq!(major_minor("v1.31.2"), Some((1, 31)));
        assert_eq!(major_minor("v3.16.2+g13654a5"), Some((3, 16)));
        assert_eq!(major_minor("4.0"), Some((4, 0)));
        assert_eq!(major_minor("latest"), None);
        assert_eq!(
            Tool::Helm.judge("v3.16.2+g13654a5\n"),
            ToolState::Found {
                version: "v3.16.2+g13654a5".into()
            }
        );
        assert_eq!(
            Tool::Helm.judge("v3.13.0+gabc\n"),
            ToolState::TooOld {
                version: "v3.13.0+gabc".into()
            }
        );
        assert!(matches!(
            Tool::Helm.judge("v4.0.1+gabc\n"),
            ToolState::Found { .. }
        ));
        assert_eq!(
            Tool::Kubectl.judge(r#"{"clientVersion":{"gitVersion":"v1.31.2"}}"#),
            ToolState::Found {
                version: "v1.31.2".into()
            }
        );
        assert!(matches!(
            Tool::Kubectl.judge("not json"),
            ToolState::Unread { .. }
        ));
    }

    #[test]
    fn a_missing_or_old_tool_says_what_to_do_and_a_found_one_says_what_runs_it() {
        let kubectl = Tool::Kubectl.problem(&ToolState::Missing).unwrap();
        assert!(
            kubectl.contains("Nothing on this screen can run"),
            "{kubectl}"
        );
        let helm = Tool::Helm.problem(&ToolState::Missing).unwrap();
        assert!(helm.contains("shows the command"), "{helm}");
        assert!(helm.contains("3.14 or later"), "{helm}");
        let old = Tool::Helm
            .problem(&ToolState::TooOld {
                version: "v3.12.0".into(),
            })
            .unwrap();
        assert!(old.contains("v3.12.0 is older than 3.14"), "{old}");
        let found = ToolState::Found {
            version: "v3.16.2".into(),
        };
        assert_eq!(Tool::Helm.problem(&found), None);
        assert_eq!(
            Tool::Helm.found_line(&found).unwrap(),
            "helm v3.16.2 found: Install runs it"
        );
        assert!(found.usable());
        assert!(!ToolState::Missing.usable());
    }

    #[test]
    fn a_kubectl_more_than_one_minor_behind_the_cluster_is_named() {
        assert_eq!(kubectl_skew("v1.30.1", "v1.31.0"), None);
        assert_eq!(kubectl_skew("v1.32.0", "v1.31.0"), None);
        let behind = kubectl_skew("v1.28.3", "v1.31.0").unwrap();
        assert!(
            behind.contains("v1.28.3") && behind.contains("v1.31.0"),
            "{behind}"
        );
        assert_eq!(kubectl_skew("weird", "v1.31.0"), None);
    }

    #[test]
    fn a_program_that_is_not_there_is_missing() {
        assert!(matches!(
            version_output(
                &OsString::from("/nonexistent/dad-no-such-tool"),
                &["version"]
            ),
            Err(ToolRun::Missing)
        ));
    }
}
