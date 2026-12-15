//! Recognising a copy Scoop installed on Windows, and the commands that move
//! one to another release (PRD #164, D3-a).
//!
//! Scoop keeps an app at `<root>\apps\<app>\<version>\`, with
//! `<root>\apps\<app>\current` a junction to the version in use, and runs it
//! through a shim, `<root>\shims\<name>.exe`, which starts the `current` file.
//! There is one root per user and one for `--global` installs.
//!
//! Everything here works on the text of a Windows path rather than on
//! [`Path`]'s components, so the rules are tested on every host.

use std::path::{Path, PathBuf};

use super::Host;

/// The two Scoop manifests a release publishes (`Taskfile.yml`'s
/// `scoop-manifest`, with `release.yml`'s channel name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoopManifest {
    Stable,
    Beta,
}

impl ScoopManifest {
    pub fn name(self) -> &'static str {
        match self {
            Self::Stable => "dot-agent-deck",
            Self::Beta => "dot-agent-deck-beta",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Self::Stable, Self::Beta]
            .into_iter()
            .find(|manifest| manifest.name().eq_ignore_ascii_case(name))
    }
}

/// A folder Scoop installs under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoopRoot {
    pub path: PathBuf,
    /// Whether it holds the `--global` installs.
    pub global: bool,
}

/// The Scoop roots of the machine `host` is, in Scoop's own order of
/// preference: `$SCOOP`, else `scoop` in the user's profile; and
/// `$SCOOP_GLOBAL`, else `%ProgramData%\scoop`. The default is kept beside the
/// variable, since an app installed before it was set is still there. A root
/// set only in Scoop's configuration file is not read; [`has_receipt`] covers
/// an install under one.
pub fn roots(host: &dyn Host) -> Vec<ScoopRoot> {
    let var = |name: &str| {
        host.env(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let under = |dir: PathBuf| PathBuf::from(format!(r"{}\scoop", dir.display()));
    let user = [var("SCOOP"), host.home().map(under)];
    let program_data = var("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let global = [var("SCOOP_GLOBAL"), Some(under(program_data))];
    let tagged = |paths: [Option<PathBuf>; 2], global: bool| {
        paths
            .into_iter()
            .flatten()
            .map(move |path| ScoopRoot { path, global })
    };
    tagged(user, false).chain(tagged(global, true)).collect()
}

/// Whether the folder holding `exe` carries the two files Scoop writes into
/// every version it installs: `scoop-install.json` and `scoop-manifest.json`,
/// which an older Scoop named `install.json` and `manifest.json` (it still reads
/// those).
pub fn has_receipt(host: &dyn Host, exe: &Path) -> bool {
    exe.parent().is_some_and(|dir| {
        ["install.json", "manifest.json"].iter().all(|file| {
            host.exists(&dir.join(format!("scoop-{file}"))) || host.exists(&dir.join(file))
        })
    })
}

/// The manifest `exe` was installed from, and whether globally, when Scoop
/// installed it: a file under `apps\<app>\<version>\` (or `current`), or a
/// shim, in one of `roots`; or, with `receipt` ([`has_receipt`]), a file in
/// that layout under any other folder, which is taken to be a user install.
pub fn install_of(exe: &Path, roots: &[ScoopRoot], receipt: bool) -> Option<(ScoopManifest, bool)> {
    let exe = components(exe);
    for root in roots {
        let folder = components(&root.path);
        if folder.is_empty() || exe.len() <= folder.len() {
            continue;
        }
        let (head, rest) = exe.split_at(folder.len());
        if !head
            .iter()
            .zip(&folder)
            .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
        {
            continue;
        }
        let manifest = match rest {
            [apps, app, _version, _file, ..] if apps.eq_ignore_ascii_case("apps") => {
                ScoopManifest::from_name(app)
            }
            [shims, file] if shims.eq_ignore_ascii_case("shims") => {
                ScoopManifest::from_name(file.rsplit_once('.').map_or(file, |(stem, _)| stem))
            }
            _ => None,
        };
        if let Some(manifest) = manifest {
            return Some((manifest, root.global));
        }
    }
    match exe.as_slice() {
        [.., apps, app, _version, _file] if receipt && apps.eq_ignore_ascii_case("apps") => {
            Some((ScoopManifest::from_name(app)?, false))
        }
        _ => None,
    }
}

/// `path`'s parts, split at either separator, without a `\\?\` prefix.
fn components(path: &Path) -> Vec<String> {
    let text = path.to_string_lossy();
    crate::platform::paths::without_verbatim_prefix(&text)
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn flag(global: bool) -> &'static str {
    if global { "--global " } else { "" }
}

/// `scoop update <manifest>`.
pub fn update_command(manifest: ScoopManifest, global: bool) -> String {
    format!("scoop update {}{}", flag(global), manifest.name())
}

/// What moves a copy from the beta manifest to the stable one, a command per
/// line: the two install the same command name, so the beta one goes first.
pub fn beta_to_stable_commands(global: bool) -> [String; 2] {
    let flag = flag(global);
    [
        format!("scoop uninstall {flag}{}", ScoopManifest::Beta.name()),
        format!("scoop install {flag}{}", ScoopManifest::Stable.name()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_upgrade::test_host::FakeHost;

    fn machine() -> FakeHost {
        FakeHost::new().home(r"C:\Users\u")
    }

    fn found(host: &FakeHost, exe: &str) -> Option<(ScoopManifest, bool)> {
        install_of(Path::new(exe), &roots(host), false)
    }

    #[test]
    fn scoop_001_a_user_install_through_its_version_current_or_shim() {
        for exe in [
            r"C:\Users\u\scoop\apps\dot-agent-deck\0.50.0\dot-agent-deck-windows-amd64.exe",
            r"C:\Users\u\scoop\apps\dot-agent-deck\current\dot-agent-deck-windows-amd64.exe",
            r"\\?\C:\Users\u\scoop\apps\dot-agent-deck\0.50.0\dot-agent-deck-windows-arm64.exe",
            r"c:\users\U\Scoop\Apps\dot-agent-deck\current\dot-agent-deck.exe",
            r"C:/Users/u/scoop/apps/dot-agent-deck/current/dot-agent-deck.exe",
            r"C:\Users\u\scoop\shims\dot-agent-deck.exe",
        ] {
            assert_eq!(
                found(&machine(), exe),
                Some((ScoopManifest::Stable, false)),
                "{exe}"
            );
        }
    }

    #[test]
    fn scoop_002_the_scoop_variable_names_the_root_and_the_default_still_counts() {
        let host = machine().env("SCOOP", r"D:\tools\scoop\");
        for exe in [
            r"D:\tools\scoop\apps\dot-agent-deck\current\dot-agent-deck.exe",
            r"D:\tools\scoop\shims\dot-agent-deck.exe",
            r"C:\Users\u\scoop\apps\dot-agent-deck\0.50.0\dot-agent-deck.exe",
        ] {
            assert_eq!(found(&host, exe), Some((ScoopManifest::Stable, false)));
        }
        assert_eq!(
            found(
                &machine(),
                r"D:\tools\scoop\apps\dot-agent-deck\current\dot-agent-deck.exe"
            ),
            None,
            "without the variable or a receipt that folder is not known to be Scoop's"
        );
    }

    #[test]
    fn scoop_003_a_global_install_by_default_and_by_variable() {
        let exe = r"C:\ProgramData\scoop\apps\dot-agent-deck\current\dot-agent-deck.exe";
        assert_eq!(found(&machine(), exe), Some((ScoopManifest::Stable, true)));
        let host = machine()
            .env("ProgramData", r"E:\PD")
            .env("SCOOP_GLOBAL", r"E:\apps\scoop");
        for exe in [
            r"E:\PD\scoop\apps\dot-agent-deck\current\dot-agent-deck.exe",
            r"E:\apps\scoop\shims\dot-agent-deck.exe",
        ] {
            assert_eq!(found(&host, exe), Some((ScoopManifest::Stable, true)));
        }
    }

    #[test]
    fn scoop_004_the_beta_manifest() {
        assert_eq!(
            found(
                &machine(),
                r"C:\Users\u\scoop\apps\dot-agent-deck-beta\0.51.0-rc.1\dot-agent-deck.exe"
            ),
            Some((ScoopManifest::Beta, false))
        );
    }

    #[test]
    fn scoop_005_a_direct_exe_or_another_app_is_not_scoop() {
        for exe in [
            r"C:\Users\u\bin\dot-agent-deck.exe",
            r"C:\Users\u\Downloads\dot-agent-deck-windows-amd64.exe",
            r"C:\Users\u\scoop\dot-agent-deck.exe",
            r"C:\Users\u\scoop\apps\other\current\dot-agent-deck.exe",
            r"C:\Users\u\scoop\persist\dot-agent-deck\dot-agent-deck.exe",
            r"C:\Users\u\scoop-old\apps\dot-agent-deck\current\dot-agent-deck.exe",
        ] {
            assert_eq!(found(&machine(), exe), None, "{exe}");
        }
    }

    #[test]
    fn scoop_006_a_receipt_marks_an_install_under_a_root_only_scoops_config_names() {
        let exe = Path::new(r"F:\s\apps\dot-agent-deck\0.50.0\dot-agent-deck.exe");
        assert_eq!(install_of(exe, &[], false), None);
        assert_eq!(
            install_of(exe, &[], true),
            Some((ScoopManifest::Stable, false))
        );
        assert_eq!(
            install_of(Path::new(r"F:\bin\dot-agent-deck.exe"), &[], true),
            None,
            "the files alone, outside Scoop's layout, are not an install"
        );
    }

    /// Both names Scoop has given the two files (ScoopInstaller/Scoop#6732
    /// added the prefix), and neither file alone. `/` separators, so the host
    /// running the test can split the path.
    #[test]
    fn scoop_008_a_receipt_is_both_files_under_either_name() {
        let dir = "/s/apps/dot-agent-deck/0.50.0";
        let receipt = |files: &[&str]| {
            let mut host = machine();
            for file in files {
                host.files.insert(PathBuf::from(format!("{dir}/{file}")));
            }
            has_receipt(&host, &PathBuf::from(format!("{dir}/dot-agent-deck.exe")))
        };
        assert!(receipt(&["scoop-install.json", "scoop-manifest.json"]));
        assert!(receipt(&["install.json", "manifest.json"]));
        assert!(!receipt(&["scoop-install.json"]));
        assert!(!receipt(&["manifest.json"]));
    }

    #[test]
    fn scoop_007_the_commands_name_the_manifest_and_the_scope() {
        assert_eq!(
            update_command(ScoopManifest::Stable, false),
            "scoop update dot-agent-deck"
        );
        assert_eq!(
            update_command(ScoopManifest::Beta, true),
            "scoop update --global dot-agent-deck-beta"
        );
        assert_eq!(
            beta_to_stable_commands(false),
            [
                "scoop uninstall dot-agent-deck-beta",
                "scoop install dot-agent-deck"
            ]
        );
    }
}
