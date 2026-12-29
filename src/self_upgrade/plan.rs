//! What to offer for one installed copy and a newer release, and every word a
//! client shows about it.
//!
//! [`plan`] is pure. Both clients render [`UpgradePlan::lines`] as they are, so
//! the TUI, the desktop app and `dot-agent-deck upgrade` say the same thing
//! (CLAUDE.md rule 22). Nothing here acts: a plan is shown, and only
//! [`super::execute::execute`] carries out one the user confirmed.

use std::path::{Path, PathBuf};

use super::detect::{
    CopyKind, HomebrewFormula, InstallMethod, Installation, Platform, SourceReason,
};
use super::scoop::{self, ScoopManifest};
use super::verify::ProvenanceCheck;
use super::{
    CLI_BINARY, DESKTOP_APP_BUNDLE, DESKTOP_DEB_PACKAGE, Host, UPGRADE_COMMAND, shell_word,
};

/// What [`plan`] needs to know about the client that will show the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanOptions {
    /// The folder each upgrade creates its own private, randomly named staging
    /// directory in ([`super::execute::execute`]). It must be a directory the
    /// user owns that nobody else can write to; an upgrade refuses it
    /// otherwise. Because the staging directory's name is only known once it
    /// exists, a plan cannot name the staged file: the install command is shown
    /// once the download is verified.
    pub staging_root: PathBuf,
    /// Whether this client can raise a graphical privilege prompt
    /// (`pkexec`) itself. The desktop app on Linux can; a terminal client
    /// cannot without fighting its own screen, so it shows the command.
    pub can_prompt_for_privilege: bool,
    /// Whether build provenance can be checked on this machine
    /// ([`ProvenanceCheck::detect`]), decided before the plan is shown so the
    /// plan says which it will be, and carried into the plan so an upgrade
    /// keeps that promise.
    pub provenance: ProvenanceCheck,
}

impl PlanOptions {
    /// The folder upgrades stage their downloads in: `upgrade` under the deck's
    /// state directory.
    pub fn default_staging_root() -> PathBuf {
        crate::platform::paths::state_dir().join("upgrade")
    }

    /// The defaults for a terminal client: staging under the deck's state
    /// directory, no privilege prompt, and provenance as `gh` on `host`
    /// allows. Runs `gh auth status`.
    pub fn terminal(host: &dyn Host) -> Self {
        Self {
            staging_root: Self::default_staging_root(),
            can_prompt_for_privilege: false,
            provenance: ProvenanceCheck::detect(host),
        }
    }
}

/// One line of a plan or a result: prose, or a command the user runs. A client
/// shows a command as code and may offer to copy it; [`PlanLine::Command`]
/// carries the exact command, never shortened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanLine {
    Text(String),
    Command(String),
}

impl PlanLine {
    /// The line as a terminal prints it: a command indented by two spaces.
    pub fn render(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Command(command) => format!("  {command}"),
        }
    }
}

/// Render `items` as the lines a terminal prints.
pub fn render_lines(items: &[PlanLine]) -> Vec<String> {
    items.iter().map(PlanLine::render).collect()
}

/// What every client calls the resource collector in a plan's headline and
/// question (issue #2465).
pub const COLLECTOR_LABEL: &str = "Resource collector (dot-agent-deck-collector)";

/// What a client offers for one copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanAction {
    /// The copy already runs the latest release.
    UpToDate,
    /// The deck does not change this install; the plan's text says what the
    /// user does instead.
    NotifyOnly,
    /// The user runs `command` themselves.
    ShowCommand { command: String },
    /// `brew upgrade <formula>`.
    BrewUpgrade {
        brew: PathBuf,
        formula: HomebrewFormula,
    },
    /// Download `asset`, verify it, and atomically replace `target`.
    ReplaceBinary { target: PathBuf, asset: String },
    /// Download `asset` and verify it into a private staging directory; the
    /// user then runs the `sudo install …` command shown once it is verified,
    /// because `target` is not writable — or, with `pkexec`, the client
    /// installs it behind a privilege prompt.
    StagedInstall {
        target: PathBuf,
        asset: String,
        pkexec: Option<PathBuf>,
    },
    /// Download the `.deb` and verify it into a private staging directory, and
    /// install it with `pkexec apt-get install` when `pkexec` is set, otherwise
    /// show the `sudo apt install …` command once it is verified.
    InstallDeb {
        asset: String,
        pkexec: Option<PathBuf>,
    },
    /// Download the `.dmg`, verify the app inside it, and swap it for `app`.
    SwapApp {
        app: PathBuf,
        asset: String,
        team_id: String,
    },
    /// Download the Windows installer and verify it, then run it over the app in
    /// `dir`, which it replaces while the app and the daemon keep running.
    RunInstaller { dir: PathBuf, asset: String },
    /// The app cannot be replaced from here; the user downloads `url`.
    ManualDownload { url: String },
    /// The downloaded CLI is up to date, but the release resource collector
    /// beside it, `target`, reports the older `current` (issue #2465):
    /// download `asset`, verify it, and replace `target` when its folder is
    /// `writable`, or stage it and show the command that installs it.
    /// [`super::collector::offer`] sets it at check time, since finding it
    /// runs the collector's `--version`; [`plan`] itself never does.
    UpgradeCollector {
        target: PathBuf,
        current: String,
        asset: String,
        writable: bool,
    },
}

/// A copy, the release it could move to, and what to offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradePlan {
    pub installation: Installation,
    /// The newer release's version, without a leading `v`.
    pub latest: String,
    pub action: PlanAction,
    /// Whether build provenance will be checked, as the plan said.
    pub provenance: ProvenanceCheck,
    /// A newer stable release, without a leading `v`, that this copy's
    /// formula cannot reach: set only for a copy on the `dot-agent-deck-beta`
    /// formula or Scoop manifest ([`on_beta_package`]), when a stable release is newer than both the copy and the
    /// prerelease it is offered. The plan says how to switch formulas
    /// ([`BETA_TO_STABLE_COMMAND`]).
    pub stable_switch: Option<String>,
}

/// The releases a client found, which every copy on the machine is planned
/// against, each on its own channel ([`plan`]).
///
/// The `dot-agent-deck-beta` Homebrew formula only ever receives prereleases
/// (`release.yml`'s "Detect channel"), so `brew upgrade dot-agent-deck-beta`
/// cannot reach a stable release: a copy on it is offered [`Self::prerelease`]
/// in place and told about a newer stable release separately. A copy on the
/// stable channel is offered [`Self::stable`], and a prerelease copy the
/// highest of the three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Releases {
    /// The newest release on the running copy's channel, without a leading
    /// `v`: the highest version, stable included, on the prerelease channel,
    /// and the newest stable release on the stable channel.
    pub latest: String,
    /// The newest stable release, without a leading `v`, when the lookup
    /// read it: what a copy on the stable channel is offered, whichever
    /// channel the running copy follows.
    pub stable: Option<String>,
    /// The newest prerelease, without a leading `v`, when the lookup read it;
    /// `None` when it did not or none is published.
    pub prerelease: Option<String>,
}

impl From<&str> for Releases {
    /// What a lookup that found only `latest` knows: a prerelease `latest` is
    /// also the newest prerelease known, and a stable one the newest stable.
    fn from(latest: &str) -> Self {
        let latest = latest.strip_prefix('v').unwrap_or(latest).to_string();
        let prerelease = is_prerelease(&latest).then(|| latest.clone());
        let stable = (!is_prerelease(&latest)).then(|| latest.clone());
        Self {
            latest,
            stable,
            prerelease,
        }
    }
}

/// Whether `version` carries a SemVer prerelease suffix.
fn is_prerelease(version: &str) -> bool {
    crate::version::ReleaseChannel::of_version(version)
        == crate::version::ReleaseChannel::Prerelease
}

/// Whether `installation` was installed from the `dot-agent-deck-beta`
/// Homebrew formula or Scoop manifest, which carry prereleases only.
pub fn on_beta_package(installation: &Installation) -> bool {
    matches!(
        installation.method,
        InstallMethod::Homebrew {
            formula: HomebrewFormula::Beta,
            ..
        } | InstallMethod::Scoop {
            manifest: ScoopManifest::Beta,
            ..
        }
    )
}

/// What moves a copy from the `dot-agent-deck-beta` formula to the stable one.
/// The two formulas conflict (`docs/installation.md`), so the beta one is
/// uninstalled first.
pub const BETA_TO_STABLE_COMMAND: &str =
    "brew uninstall dot-agent-deck-beta && brew install vfarcic/tap/dot-agent-deck";

/// What stops the daemon on this machine, and its agents with it.
const STOP_DAEMON_COMMAND: &str = "dot-agent-deck daemon stop";

/// Where a `scoop` command for `method` is run, when it matters.
fn scoop_terminal(method: &InstallMethod) -> &'static str {
    match method {
        InstallMethod::Scoop { global: true, .. } => {
            " in a terminal opened with Run as administrator"
        }
        _ => "",
    }
}

/// How a copy on Scoop's beta manifest moves to the stable one.
fn scoop_switch(global: bool) -> Vec<PlanLine> {
    let terminal = scoop_terminal(&InstallMethod::Scoop {
        manifest: ScoopManifest::Beta,
        global,
    });
    let mut lines = vec![
        PlanLine::Text(
            "To switch to the stable manifest, quit the TUI and stop the daemon, which also stops its agents:".to_string(),
        ),
        PlanLine::Command(STOP_DAEMON_COMMAND.to_string()),
        PlanLine::Text(format!("Then run{terminal}:")),
    ];
    lines.extend(scoop::beta_to_stable_commands(global).map(PlanLine::Command));
    lines
}

/// The URL a release asset downloads from in a browser.
pub fn release_asset_url(version: &str, asset: &str) -> String {
    format!(
        "{}/v{version}/{asset}",
        crate::repo_identity::RELEASE_DOWNLOAD_BASE
    )
}

impl Releases {
    /// The newest stable release known.
    fn newest_stable(&self) -> Option<String> {
        self.stable
            .clone()
            .or_else(|| (!is_prerelease(&self.latest)).then(|| self.latest.clone()))
    }

    /// The newest prerelease known.
    fn newest_prerelease(&self) -> Option<String> {
        self.prerelease
            .clone()
            .or_else(|| is_prerelease(&self.latest).then(|| self.latest.clone()))
    }

    /// The highest version known, a prerelease included.
    fn highest(&self) -> String {
        [self.newest_stable(), self.newest_prerelease()]
            .into_iter()
            .flatten()
            .fold(self.latest.clone(), |highest, version| {
                if super::is_newer(&highest, &version) {
                    version
                } else {
                    highest
                }
            })
    }
}

/// Decide what to offer `installation` for `releases`. Pure.
///
/// Each copy is planned on its OWN channel ([`super::release_channel`]),
/// whichever channel the running copy follows. A copy on the stable channel
/// is offered the newest stable release, never a prerelease its install
/// cannot deliver (the stable Homebrew formula receives none). A copy whose
/// own version is a prerelease is offered the highest release known. A copy
/// on the `dot-agent-deck-beta` formula or Scoop manifest is offered its
/// package manager's upgrade only for the newest prerelease newer than it; a stable release newer than both is
/// noticed with the command that switches formulas, and when no newer
/// prerelease exists that notice is the whole plan.
pub fn plan(
    installation: &Installation,
    releases: &Releases,
    options: &PlanOptions,
) -> UpgradePlan {
    let current = installation.version.as_str();
    let (latest, stable_switch) = if on_beta_package(installation) {
        let prerelease = releases
            .newest_prerelease()
            .filter(|prerelease| super::is_newer(current, prerelease));
        let stable = releases.newest_stable().filter(|stable| {
            super::is_newer(current, stable)
                && prerelease
                    .as_deref()
                    .is_none_or(|prerelease| super::is_newer(prerelease, stable))
        });
        match (prerelease, stable) {
            (Some(prerelease), stable) => (prerelease, stable),
            (None, Some(stable)) => (stable.clone(), Some(stable)),
            (None, None) => (releases.latest.clone(), None),
        }
    } else if is_prerelease(current) {
        (releases.highest(), None)
    } else {
        // No stable release known (the lookup read none): nothing to offer.
        (
            releases
                .newest_stable()
                .unwrap_or_else(|| current.to_string()),
            None,
        )
    };
    let action = if !super::is_newer(current, &latest) {
        PlanAction::UpToDate
    } else if stable_switch.as_deref() == Some(latest.as_str()) {
        PlanAction::NotifyOnly
    } else {
        action_for(installation, &latest, options)
    };
    UpgradePlan {
        installation: installation.clone(),
        latest,
        action,
        provenance: options.provenance.clone(),
        stable_switch,
    }
}

fn action_for(installation: &Installation, latest: &str, options: &PlanOptions) -> PlanAction {
    let platform = installation.platform;
    let cli_asset = platform.map(|p| p.cli_asset().to_string());
    let desktop_asset = platform.and_then(|p| p.desktop_asset()).map(str::to_string);
    let pkexec = || {
        installation
            .tools
            .pkexec
            .clone()
            .filter(|_| options.can_prompt_for_privilege)
    };

    match &installation.method {
        InstallMethod::Nix
        | InstallMethod::Source { .. }
        | InstallMethod::NoWindowsBuilds
        | InstallMethod::SystemPackage { .. } => PlanAction::NotifyOnly,
        // Only a `brew` inside the formula's own prefix upgrades it, and
        // detection put that one in `tools.brew` when it exists
        // ([`super::detect::inspect`]). Any other `brew` — none, or another
        // prefix's — leaves the command for the user.
        InstallMethod::Homebrew { formula, prefix } => match &installation.tools.brew {
            Some(brew) if brew.starts_with(prefix) => PlanAction::BrewUpgrade {
                brew: brew.clone(),
                formula: *formula,
            },
            _ => PlanAction::ShowCommand {
                command: format!("brew upgrade {}", formula.name()),
            },
        },
        // Shown, never run: Scoop skips an app while any process runs from
        // its folder, and the copy that would run the command is one.
        InstallMethod::Scoop { manifest, global } => PlanAction::ShowCommand {
            command: scoop::update_command(*manifest, *global),
        },
        InstallMethod::DownloadedWritable { binary } => match cli_asset {
            Some(asset) => PlanAction::ReplaceBinary {
                target: binary.clone(),
                asset,
            },
            None => PlanAction::NotifyOnly,
        },
        // Windows has no `sudo` to show a command for. An elevated terminal
        // can write the folder, so the same upgrade replaces the file there.
        InstallMethod::DownloadedNonWritable { binary }
            if platform.is_some_and(Platform::is_windows) =>
        {
            PlanAction::ShowCommand {
                command: shown_path_on(binary, true).map_or_else(
                    || UPGRADE_COMMAND.to_string(),
                    |path| format!("{} upgrade", crate::hook_binary::powershell_program(path)),
                ),
            }
        }
        InstallMethod::DownloadedNonWritable { binary } => match cli_asset {
            Some(asset) => PlanAction::StagedInstall {
                target: binary.clone(),
                asset,
                pkexec: pkexec(),
            },
            None => PlanAction::NotifyOnly,
        },
        InstallMethod::DesktopDeb => match desktop_asset {
            Some(asset) => PlanAction::InstallDeb {
                asset,
                pkexec: pkexec(),
            },
            None => PlanAction::NotifyOnly,
        },
        InstallMethod::DesktopDmg {
            app,
            parent_writable,
            team_id,
        } => match (desktop_asset, team_id) {
            (Some(asset), Some(team_id)) if *parent_writable => PlanAction::SwapApp {
                app: app.clone(),
                asset,
                team_id: team_id.clone(),
            },
            (Some(asset), _) => PlanAction::ManualDownload {
                url: release_asset_url(latest, &asset),
            },
            (None, _) => PlanAction::NotifyOnly,
        },
        InstallMethod::DesktopWindows { dir, registered } => match desktop_asset {
            Some(asset) if *registered => PlanAction::RunInstaller {
                dir: dir.clone(),
                asset,
            },
            Some(asset) => PlanAction::ManualDownload {
                url: release_asset_url(latest, &asset),
            },
            None => PlanAction::NotifyOnly,
        },
    }
}

/// The longest path, in characters, a shown command names. A longer one is
/// not shown as a command at all rather than shown shortened.
pub const MAX_SHOWN_PATH_CHARS: usize = 1024;

/// Whether `c` is an invisible formatting character: the bidi controls, the
/// zero-width characters, the soft hyphen and the byte-order mark. A path
/// carrying one reads as something other than what a shell runs.
fn is_format_char(c: char) -> bool {
    crate::untrusted_text::is_bidi_format_char(c)
        || matches!(
            c,
            '\u{00AD}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200D}'
                | '\u{2060}'..='\u{2064}'
                | '\u{206A}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

/// `path` as it can appear in a shown command, or `None` when it cannot be
/// shown faithfully: not UTF-8, longer than [`MAX_SHOWN_PATH_CHARS`], or
/// carrying a control or formatting character, which a reader would not see
/// but a shell would run. A backslash is refused too, because `sha256sum -c`
/// reads one in a file name as an escape.
pub(crate) fn shown_path(path: &Path) -> Option<&str> {
    shown_path_on(path, false)
}

/// [`shown_path`] for a command without that checksum check, written for
/// Windows when `windows`, where a backslash separates folders.
pub(crate) fn shown_path_on(path: &Path, windows: bool) -> Option<&str> {
    let text = path.to_str()?;
    let clean = !text.is_empty()
        && text.chars().count() <= MAX_SHOWN_PATH_CHARS
        && !text
            .chars()
            .any(|c| c.is_control() || is_format_char(c) || (c == '\\' && !windows));
    clean.then_some(text)
}

/// `echo '<sha256>  <staged>' | sha256sum -c - && `, the checksum check a
/// shown command runs before `sudo`, so the file it installs is the one that
/// was verified even if it changed after the deck checked it. macOS has
/// `shasum -a 256` rather than `sha256sum`.
fn checksum_prefix(platform: Option<Platform>, staged: &str, sha256: &str) -> String {
    let checker = if platform.is_some_and(Platform::is_macos) {
        "shasum -a 256 -c -"
    } else {
        "sha256sum -c -"
    };
    format!(
        "echo {} | {checker} && ",
        shell_word(&format!("{sha256}  {staged}"))
    )
}

/// The command that installs the verified binary at `staged` over `target`:
/// a checksum check, then `sudo install -m 0755 <staged> <target>`, quoted for
/// a POSIX shell. `None` when either path cannot be shown faithfully
/// ([`shown_path`]); the client then shows [`manual_upgrade_line`].
pub fn install_binary_command(
    platform: Option<Platform>,
    staged: &Path,
    target: &Path,
    sha256: &str,
) -> Option<String> {
    let (staged, target) = (shown_path(staged)?, shown_path(target)?);
    Some(format!(
        "{}sudo install -m 0755 {} {}",
        checksum_prefix(platform, staged, sha256),
        shell_word(staged),
        shell_word(target)
    ))
}

/// The command that detaches the disk image mounted at `mount` with
/// `hdiutil`, forced. `None` when `mount` cannot be shown faithfully
/// ([`shown_path`]).
pub fn detach_image_command(hdiutil: &Path, mount: &Path) -> Option<String> {
    let (hdiutil, mount) = (shown_path(hdiutil)?, shown_path(mount)?);
    Some(format!(
        "{} detach -force {}",
        shell_word(hdiutil),
        shell_word(mount)
    ))
}

/// The command that installs the verified `.deb` at `staged`: a checksum
/// check, then `sudo apt install <staged>`. `None` as for
/// [`install_binary_command`].
pub fn install_deb_command(staged: &Path, sha256: &str) -> Option<String> {
    let staged = shown_path(staged)?;
    Some(format!(
        "{}sudo apt install {}",
        checksum_prefix(Some(Platform::LinuxAmd64), staged, sha256),
        shell_word(staged)
    ))
}

/// What to do when no install command can be shown for a verified download.
pub fn manual_upgrade_line(version: &str) -> String {
    format!(
        "No install command is shown, because a path in it is too long or contains characters that cannot be shown safely. Upgrade manually from {}/releases/tag/v{version}.",
        crate::repo_identity::URL
    )
}

/// What the desktop app says when its privilege prompt did not install a file
/// that was downloaded and checked, before the command that installs it.
pub const PROMPT_FAILED: &str =
    "It was downloaded and checked, but not installed. Install it with:";

/// What an install that did not complete was installing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallTarget {
    /// The binary at this path.
    Binary(PathBuf),
    /// The desktop `.deb`'s package ([`DESKTOP_DEB_PACKAGE`]).
    Package,
}

/// Why a command did not run to its end under the runner's watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interruption {
    /// It outlived its bound.
    TimedOut,
    /// The client cancelled it.
    Cancelled,
    /// Its exit could not be read.
    ExitUnread,
}

/// What was found at an install's target once the install stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// Not looked at: the install may still be writing it.
    NotChecked,
    /// The previous version, unchanged.
    Previous,
    /// The new version: the verified build, or the package installed at it.
    New,
    /// Neither the previous version nor the new one: partly written, or a
    /// package left half installed.
    Neither,
    /// Nothing is there.
    Missing,
    /// It could not be checked, for this reason.
    Unreadable(String),
}

impl Found {
    /// Whether the target is known not to be the new version, so installing
    /// it again is what the user needs.
    pub fn known_not_new(&self) -> bool {
        matches!(self, Self::Previous | Self::Neither | Self::Missing)
    }
}

/// The command that shows which version `target` holds: the binary's own
/// `--version` (by name when its path cannot be shown faithfully), or `dpkg
/// -s` for the package.
pub fn installed_version_command(target: &InstallTarget) -> String {
    match target {
        InstallTarget::Binary(path) => match shown_path(path) {
            Some(path) => format!("{} --version", shell_word(path)),
            None => format!("{CLI_BINARY} --version"),
        },
        InstallTarget::Package => format!("dpkg -s {DESKTOP_DEB_PACKAGE}"),
    }
}

/// What a client shows after a privileged install that did not complete
/// ([`super::UpgradeError::InstallUnfinished`]), after the error itself.
///
/// While it `may_still_be_running` (`Some`, saying why it was not seen to
/// finish), root may still be writing the target, so no install command is
/// offered: a second install would race the first. The user waits, then
/// checks. Once it stopped, what was `found` at the target
/// is reported, and `install` is offered only when the target is known not to
/// be the new version.
pub fn install_unfinished_lines(
    target: &InstallTarget,
    found: &Found,
    may_still_be_running: Option<Interruption>,
    install: Option<&str>,
    version: &str,
) -> Vec<PlanLine> {
    let text = |line: String| PlanLine::Text(line);
    let check = PlanLine::Command(installed_version_command(target));
    if let Some(why) = may_still_be_running {
        let why = match why {
            Interruption::TimedOut => "The install did not finish in time and may still be running",
            Interruption::Cancelled => {
                "The install was cancelled but could not be stopped and may still be running"
            }
            Interruption::ExitUnread => {
                "The install's exit could not be read and it may still be running"
            }
        };
        return vec![
            text(format!(
                "{why}, so whether v{version} was installed is not known. Do not start it again: wait a few minutes for it to finish, then check which version is installed with:"
            )),
            check,
        ];
    }
    let mut lines = vec![text(match target {
        InstallTarget::Binary(path) => format!(
            "The install did not complete, so {} may be partly written.",
            path.display()
        ),
        InstallTarget::Package => format!(
            "The install did not complete, so the {DESKTOP_DEB_PACKAGE} package may be partly installed."
        ),
    })];
    match found {
        Found::New => {
            lines.push(text(match target {
                InstallTarget::Binary(_) => format!(
                    "It matches the verified v{version}, so v{version} is installed. Check it with:"
                ),
                InstallTarget::Package => format!(
                    "The {DESKTOP_DEB_PACKAGE} package reports v{version} installed. Check it with:"
                ),
            }));
            lines.push(check);
            return lines;
        }
        Found::NotChecked => {
            lines.push(text("Check which version is installed with:".to_string()));
            lines.push(check);
            return lines;
        }
        Found::Unreadable(why) => {
            lines.push(text(format!(
                "It could not be checked ({why}). Check which version is installed with:"
            )));
            lines.push(check);
            return lines;
        }
        Found::Previous => lines.push(text(
            "It is unchanged: it still holds the previous version.".to_string(),
        )),
        Found::Neither => lines.push(text(match target {
            InstallTarget::Binary(_) => format!(
                "WARNING: it matches neither the previous version nor the verified v{version}. Do not run it."
            ),
            InstallTarget::Package => format!(
                "The {DESKTOP_DEB_PACKAGE} package is not fully installed at the previous version or at v{version}."
            ),
        })),
        Found::Missing => lines.push(text("It is missing.".to_string())),
    }
    match install {
        Some(install) => {
            lines.push(text(format!("Install v{version} with:")));
            lines.push(PlanLine::Command(install.to_string()));
        }
        None => lines.push(text(manual_upgrade_line(version))),
    }
    lines
}

impl UpgradePlan {
    /// Whether the client can carry this plan out once the user confirms.
    pub fn is_actionable(&self) -> bool {
        matches!(
            self.action,
            PlanAction::BrewUpgrade { .. }
                | PlanAction::ReplaceBinary { .. }
                | PlanAction::StagedInstall { .. }
                | PlanAction::InstallDeb { .. }
                | PlanAction::SwapApp { .. }
                | PlanAction::RunInstaller { .. }
                | PlanAction::UpgradeCollector { .. }
        )
    }

    /// What the copy is called in every message.
    pub fn label(&self) -> &'static str {
        match self.installation.copy {
            CopyKind::Cli => "dot-agent-deck CLI",
            CopyKind::Desktop => "DOT Deck (desktop app)",
        }
    }

    /// The first line: the same words as the TUI's footer badge.
    pub fn headline(&self) -> String {
        match &self.action {
            PlanAction::UpToDate
                if crate::version::is_unknown_version(&self.installation.version) =>
            {
                let advice = match self.installation.method {
                    InstallMethod::NoWindowsBuilds => "",
                    _ => " Install a release to get upgrade notices.",
                };
                format!(
                    "{} does not know which release it is (it reports v{}), so no upgrade is offered.{advice}",
                    self.label(),
                    self.installation.version
                )
            }
            PlanAction::UpToDate => format!(
                "{} is up to date (v{}).",
                self.label(),
                self.installation.version
            ),
            PlanAction::UpgradeCollector { current, .. } => format!(
                "{COLLECTOR_LABEL}: update available: v{} (current: v{current})",
                self.latest
            ),
            _ => format!(
                "{}: update available: v{} (current: v{})",
                self.label(),
                self.latest,
                self.installation.version
            ),
        }
    }

    /// The question a client asks before acting, or `None` when there is
    /// nothing to confirm.
    pub fn confirm_question(&self) -> Option<String> {
        let what = match self.action {
            PlanAction::UpgradeCollector { .. } => {
                "the resource collector (dot-agent-deck-collector)"
            }
            _ => self.label(),
        };
        self.is_actionable()
            .then(|| format!("Upgrade {what} to v{}?", self.latest))
    }

    /// The whole plan as the lines a terminal prints ([`Self::items`]
    /// rendered).
    pub fn lines(&self) -> Vec<String> {
        render_lines(&self.items())
    }

    /// The whole plan, line by line: the headline, how the copy was installed,
    /// and what upgrading does or what the user does instead.
    pub fn items(&self) -> Vec<PlanLine> {
        let mut lines = vec![PlanLine::Text(self.headline())];
        if self.installation.method == InstallMethod::NoWindowsBuilds {
            lines.push(PlanLine::Text(self.no_windows_builds_line()));
            return lines;
        }
        if self.action == PlanAction::UpToDate {
            return lines;
        }
        let latest = &self.latest;
        let installation = &self.installation;
        let exe = installation.executable.display();
        let text = PlanLine::Text;
        match (&installation.method, &self.action) {
            (InstallMethod::Nix, _) => lines.push(text(format!(
                "Installed with Nix ({exe}), so it is not changed from here. Update your flake input (for example `nix flake update`) and rebuild, or run `nix profile upgrade`."
            ))),
            (InstallMethod::Source { reason }, _) => {
                let how = match reason {
                    SourceReason::BuildTree => "it runs from a cargo build directory",
                    SourceReason::CargoInstall => "it was installed with `cargo install`",
                    SourceReason::DirtyTree => "it was built from a checkout with uncommitted changes",
                };
                lines.push(text(format!(
                    "Built from source ({how}: {exe}), so it is not replaced from here. Check out v{latest} and rebuild."
                )));
            }
            (InstallMethod::SystemPackage { package }, _) => lines.push(text(format!(
                "Installed by the system package `{package}` ({exe}), so it is not replaced from here. Upgrade that package with your package manager."
            ))),
            (InstallMethod::Scoop { .. }, PlanAction::ShowCommand { command }) => {
                lines.push(text(format!(
                    "Installed with Scoop ({exe}). Scoop does not update an app while it is running, so it is not upgraded from here. Quit the TUI, then stop the daemon, which also stops its agents:"
                )));
                lines.push(PlanLine::Command(STOP_DAEMON_COMMAND.to_string()));
                lines.push(text(format!("Then upgrade it{}:", scoop_terminal(&installation.method))));
                lines.push(PlanLine::Command(command.clone()));
                lines.push(text("If Scoop says the latest version is already installed, run `scoop update` to refresh its buckets, then try again.".to_string()));
            }
            (InstallMethod::DownloadedNonWritable { binary }, PlanAction::ShowCommand { command }) => {
                lines.push(text(format!(
                    "Downloaded binary at {}, which you cannot write to. Open PowerShell with Run as administrator and upgrade it there:",
                    binary.display()
                )));
                lines.push(PlanLine::Command(command.clone()));
            }
            (_, PlanAction::ShowCommand { command }) => {
                lines.push(text(format!(
                    "Installed with Homebrew ({exe}), but `brew` was not found. Upgrade it with:"
                )));
                lines.push(PlanLine::Command(command.clone()));
            }
            (_, PlanAction::BrewUpgrade { formula, .. }) => lines.push(text(format!(
                "Installed with Homebrew ({exe}). Upgrading runs `brew update`, which refreshes Homebrew's copy of the tap, then `brew upgrade {}`, which installs the formula's latest release.",
                formula.name()
            ))),
            (InstallMethod::Homebrew { formula, .. }, PlanAction::NotifyOnly) => {
                lines.push(text(format!(
                    "Installed with Homebrew from the `{}` formula ({exe}), which does not carry stable releases, so `brew upgrade` cannot install v{latest}. Switch to the stable formula with:",
                    formula.name()
                )));
                lines.push(PlanLine::Command(BETA_TO_STABLE_COMMAND.to_string()));
            }
            (InstallMethod::Scoop { manifest, global }, PlanAction::NotifyOnly) => {
                lines.push(text(format!(
                    "Installed with Scoop from the `{}` manifest ({exe}), which does not carry stable releases, so `scoop update` cannot install v{latest}.",
                    manifest.name()
                )));
                lines.extend(scoop_switch(*global));
            }
            (_, PlanAction::ReplaceBinary { target, asset }) => {
                lines.push(text(format!(
                    "Downloaded binary at {}. Upgrading downloads `{asset}` from release v{latest}, checks it, and replaces {}.",
                    target.display(),
                    target.display()
                )));
                lines.push(text(self.provenance_line()));
            }
            (_, PlanAction::StagedInstall { target, asset, pkexec }) => {
                lines.push(text(format!(
                    "Downloaded binary at {}, which you cannot write to.",
                    target.display()
                )));
                lines.push(text(staged_install_line(asset, latest, pkexec.is_some())));
                lines.push(text(self.provenance_line()));
            }
            (_, PlanAction::InstallDeb { asset, pkexec }) => {
                lines.push(text(format!(
                    "Installed from the DOT Deck `.deb` (package `{}`).",
                    super::DESKTOP_DEB_PACKAGE
                )));
                lines.push(text(staged_install_line(asset, latest, pkexec.is_some())));
                lines.push(text(self.provenance_line()));
            }
            (_, PlanAction::UpgradeCollector { target, current, asset, writable }) => {
                lines.push(text(format!(
                    "{} at {exe} is up to date (v{}), but the resource collector beside it, {}, runs v{current}. Upgrading it leaves the CLI as it is.",
                    self.label(),
                    installation.version,
                    target.display()
                )));
                lines.push(text(if *writable {
                    format!(
                        "Upgrading downloads `{asset}` from release v{latest}, checks it, replaces {}, and restarts the dot-agent-deck-collector.service user service when it runs that file.",
                        target.display()
                    )
                } else {
                    format!(
                        "You cannot write to its folder. Upgrading downloads `{asset}` from release v{latest} and checks it. The command to install it, which checks the checksum again before `sudo`, is shown once the download is verified."
                    )
                }));
                lines.push(text(self.provenance_line()));
            }
            (_, PlanAction::SwapApp { app, asset, .. }) => {
                lines.push(text(format!(
                    "DOT Deck at {}. Upgrading downloads `{asset}` from release v{latest}, checks its checksum, signature and notarization, and replaces the app. DOT Deck then restarts to run v{latest}.",
                    app.display()
                )));
                lines.push(text(self.provenance_line()));
            }
            (_, PlanAction::RunInstaller { dir, asset }) => {
                lines.push(text(format!(
                    "DOT Deck at {}. Upgrading downloads `{asset}` from release v{latest}, checks it, and runs it, which replaces the app. DOT Deck then restarts to run v{latest}.",
                    dir.display()
                )));
                lines.push(text(self.provenance_line()));
            }
            (InstallMethod::DesktopWindows { dir, .. }, PlanAction::ManualDownload { url }) => {
                lines.push(text(format!(
                    "This copy of DOT Deck, in {}, was not put there by DOT Deck's installer, so it is not replaced in place.",
                    dir.display()
                )));
                lines.push(text(installer_line(url)));
            }
            (InstallMethod::DesktopDmg {
                app,
                parent_writable,
                team_id,
            }, PlanAction::ManualDownload { url }) => {
                let folder = app
                    .parent()
                    .map_or_else(|| "its folder".to_string(), |dir| dir.display().to_string());
                let why = if team_id.is_none() {
                    "This copy of DOT Deck is not signed, so it is not replaced in place.".to_string()
                } else if !parent_writable {
                    format!("{folder} is not writable by you, so DOT Deck cannot be replaced from here.")
                } else {
                    "DOT Deck cannot be replaced from here.".to_string()
                };
                lines.push(text(why));
                lines.push(text(format!(
                    "Download {url}, open it, and drag {DESKTOP_APP_BUNDLE} into {folder}, replacing the old one."
                )));
            }
            _ => lines.push(text(format!(
                "No release v{latest} build exists for this platform. See {}/releases.",
                crate::repo_identity::URL
            ))),
        }
        // Issue #2064: a release collector beside a downloaded CLI moves with it.
        lines.extend(super::collector::plan_line(self));
        if let Some(stable) = self
            .stable_switch
            .as_ref()
            .filter(|_| self.action != PlanAction::NotifyOnly)
        {
            if let InstallMethod::Scoop { manifest, global } = &installation.method {
                lines.push(text(format!(
                    "Stable release v{stable} is newer still, and the `{}` manifest does not carry stable releases.",
                    manifest.name()
                )));
                lines.extend(scoop_switch(*global));
            } else {
                lines.push(text(format!(
                    "Stable release v{stable} is newer still, and the `{}` formula does not carry stable releases. To move to it, switch to the stable formula with:",
                    HomebrewFormula::Beta.name()
                )));
                lines.push(PlanLine::Command(BETA_TO_STABLE_COMMAND.to_string()));
            }
        }
        lines
    }

    /// What a copy on Windows is told, up to date or not, while no release has a
    /// Windows build ([`InstallMethod::NoWindowsBuilds`]).
    fn no_windows_builds_line(&self) -> String {
        let nothing = "No Windows builds of DOT Deck are published, so there is nothing to download or install here.";
        if self.action == PlanAction::UpToDate {
            nothing.to_string()
        } else {
            format!(
                "{nothing} To run v{} on Windows, check out its source and build it, or use the Linux build inside WSL.",
                self.latest
            )
        }
    }

    /// The plan as a terminal client shows it: [`Self::items`], and, for a
    /// CLI that is behind, what upgrading it does to the daemon on this
    /// machine ([`Self::daemon_line`]). The TUI's dialog and
    /// `dot-agent-deck upgrade` show this; the desktop app shows
    /// [`Self::items`] and says what happens to the daemon in its own flow,
    /// which restarts it from the app.
    pub fn terminal_items(&self) -> Vec<PlanLine> {
        let mut lines = self.items();
        lines.extend(self.daemon_line());
        lines
    }

    /// What upgrading this copy does to the daemon on this machine, for a
    /// terminal client: the CLI is the daemon's binary, but replacing it does
    /// not restart the daemon that is running, and the TUI's next start does,
    /// under its usual question when agents are running. `None` for the
    /// desktop app, for a copy that is up to date, for one Scoop installed,
    /// whose plan already says the daemon is stopped first, and for one on
    /// Windows while no Windows builds are published, which is not upgraded.
    pub fn daemon_line(&self) -> Option<PlanLine> {
        let moves_cli = !matches!(
            self.action,
            PlanAction::UpToDate | PlanAction::UpgradeCollector { .. }
        ) && !matches!(
            self.installation.method,
            InstallMethod::Scoop { .. } | InstallMethod::NoWindowsBuilds
        );
        (self.installation.copy == CopyKind::Cli && moves_cli).then(|| {
            PlanLine::Text(
                "Upgrading does not restart the daemon on this machine, so its agents keep running. The next time you start the TUI, it restarts a daemon running another version onto its own, asking first when agents are running on it.".to_string(),
            )
        })
    }

    /// The plan as one block of text.
    pub fn text(&self) -> String {
        self.lines().join("\n")
    }

    /// Whether build provenance will be checked, said before the user
    /// confirms. The checksum is always checked.
    fn provenance_line(&self) -> String {
        match &self.provenance {
            ProvenanceCheck::Available { .. } => "Its checksum is checked against the release's checksum file, and that file's build provenance with `gh attestation verify`.".to_string(),
            ProvenanceCheck::Unavailable { reason } => format!(
                "Its checksum is checked against the release's checksum file. Build provenance will NOT be checked: {reason}."
            ),
        }
    }
}

/// What to do where the Windows app is not upgraded from here, or could not be.
pub fn installer_line(url: &str) -> String {
    format!("Download {url} and run it.")
}

/// What a staged install does, before the user confirms. The staged file's
/// path is not known until the download is verified, so neither is the
/// command that installs it.
fn staged_install_line(asset: &str, latest: &str, prompt: bool) -> String {
    if prompt {
        format!(
            "Upgrading downloads `{asset}` from release v{latest}, checks it, and asks for your password to install it. If the prompt does not install it, the command to install it is shown then."
        )
    } else {
        format!(
            "Upgrading downloads `{asset}` from release v{latest} and checks it. The command to install it, which checks the checksum again before `sudo`, is shown once the download is verified."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_upgrade::detect::Tools;

    fn options() -> PlanOptions {
        PlanOptions {
            staging_root: PathBuf::from("/home/u/.local/state/dot-agent-deck/upgrade"),
            can_prompt_for_privilege: false,
            provenance: ProvenanceCheck::Unavailable {
                reason: crate::self_upgrade::verify::GH_NOT_INSTALLED.into(),
            },
        }
    }

    fn install(
        copy: CopyKind,
        exe: &str,
        platform: Platform,
        method: InstallMethod,
    ) -> Installation {
        Installation {
            copy,
            executable: PathBuf::from(exe),
            version: "0.45.0".into(),
            platform: Some(platform),
            method,
            tools: Tools::default(),
        }
    }

    fn cli(exe: &str, method: InstallMethod) -> Installation {
        install(CopyKind::Cli, exe, Platform::LinuxAmd64, method)
    }

    // ── One test per matrix row ──

    #[test]
    fn plan_001_linux_homebrew_runs_brew_upgrade_for_its_formula() {
        // The beta formula only ever carries prereleases (plan_022-024).
        for (formula, latest) in [
            (HomebrewFormula::Stable, "v0.46.0"),
            (HomebrewFormula::Beta, "v0.46.0-beta.1"),
        ] {
            let mut found = cli(
                "/home/linuxbrew/.linuxbrew/Cellar/x/0.45.0/bin/dot-agent-deck",
                InstallMethod::Homebrew {
                    formula,
                    prefix: PathBuf::from("/home/linuxbrew/.linuxbrew"),
                },
            );
            found.tools.brew = Some(PathBuf::from("/home/linuxbrew/.linuxbrew/bin/brew"));
            let plan = plan(&found, &latest.into(), &options());
            assert_eq!(
                plan.action,
                PlanAction::BrewUpgrade {
                    brew: PathBuf::from("/home/linuxbrew/.linuxbrew/bin/brew"),
                    formula,
                }
            );
            assert!(
                plan.text()
                    .contains(&format!("brew upgrade {}", formula.name()))
            );
            assert!(plan.is_actionable());
        }
    }

    #[test]
    fn plan_002_homebrew_without_brew_shows_the_command() {
        let found = cli(
            "/opt/homebrew/Cellar/dot-agent-deck/0.45.0/bin/dot-agent-deck",
            InstallMethod::Homebrew {
                formula: HomebrewFormula::Stable,
                prefix: PathBuf::from("/opt/homebrew"),
            },
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(
            plan.action,
            PlanAction::ShowCommand {
                command: "brew upgrade dot-agent-deck".into()
            }
        );
        assert!(!plan.is_actionable());
    }

    // ── Windows ──

    /// Scenario: a copy on Windows while no release has a Windows build: behind,
    /// up to date, and one that does not know its version. Each says that no
    /// Windows builds are published, offers nothing to confirm, and names no
    /// file, package or download page.
    #[test]
    fn plan_037_without_published_windows_builds_the_plan_says_so() {
        let exe = r"C:\src\dot-agent-deck\target\release\dot-agent-deck.exe";
        let mut found = windows(exe, InstallMethod::NoWindowsBuilds);
        for (version, behind) in [
            ("0.45.0", true),
            ("0.46.0", false),
            ("0.1.0+unknown", false),
        ] {
            found.version = version.into();
            let plan = plan(&found, &"0.46.0".into(), &options());
            assert!(!plan.is_actionable(), "{version}");
            assert_eq!(plan.confirm_question(), None);
            let text = render_lines(&plan.terminal_items()).join("\n");
            assert!(
                text.contains("No Windows builds of DOT Deck are published"),
                "{text}"
            );
            assert_eq!(text.contains("To run v0.46.0 on Windows"), behind, "{text}");
            for absent in [
                "scoop",
                "Scoop",
                "windows-amd64",
                "/releases",
                "Install a release",
                "agents keep running",
            ] {
                assert!(!text.contains(absent), "{absent}: {text}");
            }
        }
    }

    fn windows(exe: &str, method: InstallMethod) -> Installation {
        install(CopyKind::Cli, exe, Platform::WindowsAmd64, method)
    }

    const SCOOP_EXE: &str =
        r"C:\Users\u\scoop\apps\dot-agent-deck\0.45.0\dot-agent-deck-windows-amd64.exe";

    /// Scenario: a Scoop copy is behind. The plan is shown and never carried
    /// out, since Scoop refuses an app that is running: it says to stop the
    /// daemon, then gives Scoop's own command, with `--global` and an
    /// administrator's terminal for a machine-wide install. Nothing says the
    /// agents keep running, because the stop ends them.
    #[test]
    fn plan_032_scoop_shows_its_own_update_after_stopping_the_daemon() {
        for (global, update) in [
            (false, "scoop update dot-agent-deck"),
            (true, "scoop update --global dot-agent-deck"),
        ] {
            let found = windows(
                SCOOP_EXE,
                InstallMethod::Scoop {
                    manifest: ScoopManifest::Stable,
                    global,
                },
            );
            let plan = plan(&found, &"0.46.0".into(), &options());
            assert_eq!(
                plan.action,
                PlanAction::ShowCommand {
                    command: update.into()
                }
            );
            assert!(!plan.is_actionable());
            let commands: Vec<_> = plan
                .terminal_items()
                .into_iter()
                .filter_map(|line| match line {
                    PlanLine::Command(command) => Some(command),
                    PlanLine::Text(_) => None,
                })
                .collect();
            assert_eq!(commands, ["dot-agent-deck daemon stop", update]);
            let text = render_lines(&plan.terminal_items()).join("\n");
            assert!(text.contains("Installed with Scoop"), "{text}");
            assert!(!text.contains("Homebrew"), "{text}");
            assert!(!text.contains("agents keep running"), "{text}");
            assert_eq!(text.contains("Run as administrator"), global, "{text}");
        }
    }

    /// A global root only Scoop's configuration names gets the `--global`
    /// commands: without the flag Scoop says the app is not installed.
    #[test]
    fn plan_036_a_global_install_known_from_scoops_configuration_is_updated_globally() {
        let exe = r"E:\sg\apps\dot-agent-deck-beta\0.46.0-beta.1\dot-agent-deck-windows-amd64.exe";
        let host = crate::self_upgrade::test_host::FakeHost::new()
            .home(r"C:\Users\u")
            .text(
                r"C:\Users\u\.config\scoop\config.json",
                r#"{"global_path": "E:\\sg"}"#,
            );
        // With a receipt, which every Scoop install has.
        let (manifest, global) =
            scoop::install_of(std::path::Path::new(exe), &scoop::roots(&host), true).unwrap();
        let mut found = windows(exe, InstallMethod::Scoop { manifest, global });
        found.version = "0.46.0-beta.1".into();
        let releases = Releases {
            latest: "0.47.0".into(),
            stable: Some("0.47.0".into()),
            prerelease: Some("0.47.0-beta.1".into()),
        };
        let plan = plan(&found, &releases, &options());
        assert_eq!(
            plan.action,
            PlanAction::ShowCommand {
                command: "scoop update --global dot-agent-deck-beta".into()
            }
        );
        let text = plan.text();
        assert!(
            text.contains(
                "scoop uninstall --global dot-agent-deck-beta\n  scoop install --global dot-agent-deck"
            ),
            "{text}"
        );
    }

    #[test]
    fn plan_033_scoops_beta_manifest_follows_prereleases_and_shows_the_switch() {
        let mut found = windows(
            SCOOP_EXE,
            InstallMethod::Scoop {
                manifest: ScoopManifest::Beta,
                global: false,
            },
        );
        found.version = "0.46.0-beta.1".into();
        assert_eq!(
            crate::self_upgrade::release_channel(&found),
            crate::version::ReleaseChannel::Prerelease
        );
        let switch = "scoop uninstall dot-agent-deck-beta\n  scoop install dot-agent-deck";

        let stable = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(stable.action, PlanAction::NotifyOnly);
        assert!(stable.text().contains(switch), "{}", stable.text());
        assert!(!stable.text().contains("brew"), "{}", stable.text());

        let releases = Releases {
            latest: "0.47.0".into(),
            stable: Some("0.47.0".into()),
            prerelease: Some("0.47.0-beta.1".into()),
        };
        let both = plan(&found, &releases, &options());
        assert_eq!(
            both.action,
            PlanAction::ShowCommand {
                command: "scoop update dot-agent-deck-beta".into()
            }
        );
        assert!(both.text().contains(switch), "{}", both.text());
        assert!(!both.text().contains("brew"), "{}", both.text());
    }

    #[test]
    fn plan_034_a_direct_exe_is_replaced_in_place_with_its_platforms_asset() {
        let exe = r"C:\Users\u\bin\dot-agent-deck.exe";
        for (platform, asset) in [
            (Platform::WindowsAmd64, "dot-agent-deck-windows-amd64.exe"),
            (Platform::WindowsArm64, "dot-agent-deck-windows-arm64.exe"),
        ] {
            let found = install(
                CopyKind::Cli,
                exe,
                platform,
                InstallMethod::DownloadedWritable { binary: exe.into() },
            );
            let plan = plan(&found, &"0.46.0".into(), &options());
            assert_eq!(
                plan.action,
                PlanAction::ReplaceBinary {
                    target: exe.into(),
                    asset: asset.into()
                }
            );
            assert!(plan.is_actionable());
            let text = render_lines(&plan.terminal_items()).join("\n");
            assert!(text.contains("agents keep running"), "{text}");
            assert!(!text.contains("collector"), "{text}");
        }
    }

    #[test]
    fn plan_035_a_direct_exe_in_a_protected_folder_is_upgraded_as_administrator() {
        let exe = r"C:\Program Files\it's\dot-agent-deck.exe";
        let found = windows(
            exe,
            InstallMethod::DownloadedNonWritable { binary: exe.into() },
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(
            plan.action,
            PlanAction::ShowCommand {
                command: r"& 'C:\Program Files\it''s\dot-agent-deck.exe' upgrade".into()
            }
        );
        let text = plan.text();
        assert!(text.contains("Run as administrator"), "{text}");
        assert!(
            !text.contains("sudo") && !text.contains("Homebrew"),
            "{text}"
        );
    }

    #[test]
    fn plan_003_linux_downloaded_writable_replaces_in_place() {
        let exe = "/home/u/.local/bin/dot-agent-deck";
        for platform in [Platform::LinuxAmd64, Platform::LinuxArm64] {
            let found = install(
                CopyKind::Cli,
                exe,
                platform,
                InstallMethod::DownloadedWritable {
                    binary: PathBuf::from(exe),
                },
            );
            let plan = plan(&found, &"0.46.0".into(), &options());
            assert_eq!(
                plan.action,
                PlanAction::ReplaceBinary {
                    target: PathBuf::from(exe),
                    asset: platform.cli_asset().into(),
                }
            );
            assert!(plan.text().contains(
                "Build provenance will NOT be checked: the GitHub CLI (`gh`) is not installed."
            ));
        }
    }

    #[test]
    fn plan_004_linux_downloaded_non_writable_shows_the_command_once_verified() {
        let exe = "/usr/local/bin/dot-agent-deck";
        let found = cli(
            exe,
            InstallMethod::DownloadedNonWritable {
                binary: PathBuf::from(exe),
            },
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(
            plan.action,
            PlanAction::StagedInstall {
                target: PathBuf::from(exe),
                asset: "dot-agent-deck-linux-amd64".into(),
                pkexec: None,
            }
        );
        // The staged path is not known before the download, so the plan names
        // no command; it says when the command is shown.
        assert!(
            !plan
                .items()
                .iter()
                .any(|line| matches!(line, PlanLine::Command(_))),
            "{plan:?}"
        );
        assert!(
            plan.text()
                .contains("is shown once the download is verified"),
            "{}",
            plan.text()
        );
    }

    #[test]
    fn plan_005_non_writable_uses_pkexec_only_where_the_client_can_prompt() {
        let exe = "/usr/local/bin/dot-agent-deck";
        let mut found = cli(
            exe,
            InstallMethod::DownloadedNonWritable {
                binary: PathBuf::from(exe),
            },
        );
        found.tools.pkexec = Some(PathBuf::from("/usr/bin/pkexec"));
        let terminal = plan(&found, &"0.46.0".into(), &options());
        assert!(matches!(
            terminal.action,
            PlanAction::StagedInstall { pkexec: None, .. }
        ));
        let desktop = plan(
            &found,
            &"0.46.0".into(),
            &PlanOptions {
                can_prompt_for_privilege: true,
                ..options()
            },
        );
        assert!(matches!(
            desktop.action,
            PlanAction::StagedInstall {
                pkexec: Some(_),
                ..
            }
        ));
        assert!(desktop.text().contains("asks for your password"));
    }

    #[test]
    fn plan_006_nix_is_notify_only_with_flake_advice() {
        let found = cli(
            "/nix/store/x-dot-agent-deck/bin/dot-agent-deck",
            InstallMethod::Nix,
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(plan.action, PlanAction::NotifyOnly);
        assert!(plan.text().contains("Update your flake input"));
        assert!(plan.confirm_question().is_none());
    }

    #[test]
    fn plan_007_source_build_is_notify_only() {
        let found = cli(
            "/home/u/deck/target/release/dot-agent-deck",
            InstallMethod::Source {
                reason: SourceReason::BuildTree,
            },
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(plan.action, PlanAction::NotifyOnly);
        assert!(plan.text().contains("Built from source"));
    }

    #[test]
    fn plan_008_desktop_deb_shows_apt_command_or_pkexec() {
        let mut found = install(
            CopyKind::Desktop,
            "/usr/bin/dot-agent-deck-desktop",
            Platform::LinuxAmd64,
            InstallMethod::DesktopDeb,
        );
        let terminal = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(
            terminal.action,
            PlanAction::InstallDeb {
                asset: "dot-agent-deck-desktop-linux-amd64.deb".into(),
                pkexec: None,
            }
        );
        found.tools.pkexec = Some(PathBuf::from("/usr/bin/pkexec"));
        let desktop = plan(
            &found,
            &"0.46.0".into(),
            &PlanOptions {
                can_prompt_for_privilege: true,
                ..options()
            },
        );
        assert!(matches!(
            desktop.action,
            PlanAction::InstallDeb {
                pkexec: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn plan_009_macos_dmg_in_applications_swaps_in_place() {
        let found = install(
            CopyKind::Desktop,
            "/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck-desktop",
            Platform::MacosArm64,
            InstallMethod::DesktopDmg {
                app: PathBuf::from("/Applications/Agent Deck.app"),
                parent_writable: true,
                team_id: Some("TEAM123".into()),
            },
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(
            plan.action,
            PlanAction::SwapApp {
                app: PathBuf::from("/Applications/Agent Deck.app"),
                asset: "dot-agent-deck-desktop-macos-arm64.dmg".into(),
                team_id: "TEAM123".into(),
            }
        );
        assert!(plan.text().contains("signature and notarization"));
    }

    /// Issue #2833: this build asks a release only for the desktop asset
    /// names without `-alpha`, and releases made before the rename carry only
    /// the `-alpha-` ones. That is safe because a desktop copy is never
    /// offered a release that is not newer than itself, on either channel:
    /// a release older than this build, the only kind that can lack the new
    /// names, is up to date rather than a download. A build that does not know
    /// its own version is offered nothing at all (plan_033).
    #[test]
    fn plan_034_a_desktop_copy_asks_only_newer_releases_for_the_renamed_asset() {
        let mut found = install(
            CopyKind::Desktop,
            "/usr/bin/dot-agent-deck-desktop",
            Platform::LinuxAmd64,
            InstallMethod::DesktopDeb,
        );
        found.version = "0.53.0".into();
        for older in ["0.52.2", "0.53.0"] {
            let plan = plan(&found, &older.into(), &options());
            assert_eq!(plan.action, PlanAction::UpToDate, "release {older}");
        }
        let plan_beta = plan(
            &found,
            &Releases {
                latest: "0.52.2".into(),
                stable: Some("0.52.2".into()),
                prerelease: Some("0.53.0-beta.1".into()),
            },
            &options(),
        );
        assert_eq!(plan_beta.action, PlanAction::UpToDate);

        let newer = plan(&found, &"0.53.1".into(), &options());
        assert_eq!(
            newer.action,
            PlanAction::InstallDeb {
                asset: "dot-agent-deck-desktop-linux-amd64.deb".into(),
                pkexec: None,
            }
        );

        // plan_033 covers a copy that does not know its own version.
    }

    #[test]
    fn plan_010_macos_dmg_in_non_writable_dir_says_what_to_do() {
        let found = install(
            CopyKind::Desktop,
            "/Volumes/Shared/Agent Deck.app/Contents/MacOS/dot-agent-deck-desktop",
            Platform::MacosArm64,
            InstallMethod::DesktopDmg {
                app: PathBuf::from("/Volumes/Shared/Agent Deck.app"),
                parent_writable: false,
                team_id: Some("TEAM123".into()),
            },
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        let url = release_asset_url("0.46.0", "dot-agent-deck-desktop-macos-arm64.dmg");
        assert_eq!(plan.action, PlanAction::ManualDownload { url: url.clone() });
        let text = plan.text();
        assert!(
            text.contains("/Volumes/Shared is not writable by you"),
            "{text}"
        );
        assert!(text.contains(&url), "{text}");
        assert!(!plan.is_actionable());
    }

    #[test]
    fn plan_011_unsigned_running_app_is_not_swapped() {
        let found = install(
            CopyKind::Desktop,
            "/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck-desktop",
            Platform::MacosArm64,
            InstallMethod::DesktopDmg {
                app: PathBuf::from("/Applications/Agent Deck.app"),
                parent_writable: true,
                team_id: None,
            },
        );
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert!(matches!(plan.action, PlanAction::ManualDownload { .. }));
        assert!(plan.text().contains("not signed"));
    }

    #[test]
    fn plan_012_macos_cli_rows_match_linux() {
        // macOS (Apple silicon and Intel) CLI rows: the same actions as the
        // Linux rows for the same method, with the darwin asset.
        let exe = "/Users/u/.local/bin/dot-agent-deck";
        for platform in [Platform::MacosArm64, Platform::MacosAmd64] {
            let found = install(
                CopyKind::Cli,
                exe,
                platform,
                InstallMethod::DownloadedWritable {
                    binary: PathBuf::from(exe),
                },
            );
            assert_eq!(
                plan(&found, &"0.46.0".into(), &options()).action,
                PlanAction::ReplaceBinary {
                    target: PathBuf::from(exe),
                    asset: platform.cli_asset().into(),
                }
            );
        }
    }

    #[test]
    fn plan_013_up_to_date_offers_nothing() {
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let found = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        for latest in ["0.45.0", "v0.44.9", "garbage"] {
            let plan = plan(&found, &latest.into(), &options());
            assert_eq!(plan.action, PlanAction::UpToDate);
            assert_eq!(plan.lines().len(), 1);
        }
    }

    /// Issue #326: a copy that does not know its own version reports the
    /// `0.1.0` placeholder marked `+unknown`. Read as `0.1.0` it was offered
    /// every release, and the badge never went away; it is offered nothing,
    /// on either formula, and the headline says why.
    #[test]
    fn plan_033_a_copy_that_does_not_know_its_version_is_offered_nothing() {
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let mut found = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        found.version = "0.1.0+unknown".into();
        for releases in [
            releases("0.49.3", None),
            releases("0.50.0-beta.1", Some("0.50.0-beta.1")),
        ] {
            let planned = plan(&found, &releases, &options());
            assert_eq!(planned.action, PlanAction::UpToDate);
            assert_eq!(planned.lines().len(), 1);
            let headline = planned.headline();
            assert!(
                headline.contains("does not know which release it is (it reports v0.1.0+unknown)"),
                "{headline}"
            );
            assert!(!headline.contains("up to date"), "{headline}");
        }

        let mut beta = found.clone();
        beta.method = InstallMethod::Homebrew {
            formula: HomebrewFormula::Beta,
            prefix: PathBuf::from("/home/linuxbrew/.linuxbrew"),
        };
        let planned = plan(&beta, &releases("0.50.0-beta.1", None), &options());
        assert_eq!(planned.action, PlanAction::UpToDate);

        // A copy that genuinely runs the 0.1.0 release is still offered one.
        found.version = "0.1.0".into();
        assert_ne!(
            plan(&found, &"0.49.3".into(), &options()).action,
            PlanAction::UpToDate
        );
    }

    #[test]
    fn plan_014_headline_matches_the_tui_badge_and_paths_are_quoted() {
        let exe = "/opt/my tools/dot-agent-deck";
        let found = cli(
            exe,
            InstallMethod::DownloadedNonWritable {
                binary: PathBuf::from(exe),
            },
        );
        let plan = plan(
            &found,
            &"0.46.0".into(),
            &PlanOptions {
                provenance: ProvenanceCheck::Available {
                    gh: PathBuf::from("/usr/bin/gh"),
                },
                ..options()
            },
        );
        assert_eq!(
            plan.headline(),
            "dot-agent-deck CLI: update available: v0.46.0 (current: v0.45.0)"
        );
        let command = install_binary_command(
            plan.installation.platform,
            Path::new("/s/staged"),
            Path::new(exe),
            &"a".repeat(64),
        )
        .unwrap();
        assert!(
            command.ends_with("'/opt/my tools/dot-agent-deck'"),
            "{command}"
        );
        assert!(plan.text().contains("gh attestation verify"));
        assert!(!plan.text().contains("NOT be checked"));
        assert_eq!(
            plan.confirm_question().as_deref(),
            Some("Upgrade dot-agent-deck CLI to v0.46.0?")
        );
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// The words of `command` as a POSIX shell splits them, for the plain
    /// subset a shown command uses: unquoted words, `'…'` runs and `'\''`.
    fn shell_words(command: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut word = String::new();
        let mut in_word = false;
        let mut chars = command.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\'' => {
                    in_word = true;
                    for q in chars.by_ref() {
                        if q == '\'' {
                            break;
                        }
                        word.push(q);
                    }
                }
                '\\' => {
                    in_word = true;
                    word.extend(chars.next());
                }
                ' ' => {
                    if in_word {
                        words.push(std::mem::take(&mut word));
                        in_word = false;
                    }
                }
                c => {
                    in_word = true;
                    word.push(c);
                }
            }
        }
        if in_word {
            words.push(word);
        }
        words
    }

    #[test]
    fn plan_015_shown_commands_check_the_checksum_before_sudo() {
        let staged = Path::new(
            "/home/u/.local/state/dot-agent-deck/upgrade/v0.46.0-ab12/dot-agent-deck-linux-amd64",
        );
        let target = Path::new("/usr/local/bin/dot-agent-deck");
        let linux =
            install_binary_command(Some(Platform::LinuxAmd64), staged, target, SHA).unwrap();
        assert_eq!(
            linux,
            format!(
                "echo '{SHA}  {}' | sha256sum -c - && sudo install -m 0755 {} {}",
                staged.display(),
                staged.display(),
                target.display()
            )
        );
        let mac = install_binary_command(Some(Platform::MacosArm64), staged, target, SHA).unwrap();
        assert!(
            mac.contains("| shasum -a 256 -c - && sudo install"),
            "{mac}"
        );

        let deb = install_deb_command(staged, SHA).unwrap();
        assert_eq!(
            deb,
            format!(
                "echo '{SHA}  {}' | sha256sum -c - && sudo apt install {}",
                staged.display(),
                staged.display()
            )
        );
    }

    #[test]
    fn plan_016_shown_commands_stay_correctly_quoted() {
        let staged = Path::new("/home/o'brien/my state/up/x");
        let target = Path::new("/opt/my tools/dot-agent-deck");
        let command =
            install_binary_command(Some(Platform::LinuxAmd64), staged, target, SHA).unwrap();
        let words = shell_words(&command);
        assert_eq!(
            words,
            [
                "echo",
                &format!("{SHA}  /home/o'brien/my state/up/x"),
                "|",
                "sha256sum",
                "-c",
                "-",
                "&&",
                "sudo",
                "install",
                "-m",
                "0755",
                "/home/o'brien/my state/up/x",
                "/opt/my tools/dot-agent-deck",
            ]
        );
    }

    #[test]
    fn plan_017_no_command_for_a_path_with_control_or_format_characters() {
        let target = Path::new("/usr/local/bin/dot-agent-deck");
        for bad in [
            "/home/u/state\n/x",
            "/home/u/st\u{1b}[2Jate/x",
            "/home/u/\u{202E}etats/x",
            "/home/u/sta\u{200B}te/x",
            "/home/u/state\u{FEFF}/x",
            "/home/u/state\u{0085}/x",
            "/home/u/back\\slash/x",
        ] {
            assert_eq!(
                install_binary_command(Some(Platform::LinuxAmd64), Path::new(bad), target, SHA),
                None,
                "{bad:?}"
            );
            assert_eq!(install_deb_command(Path::new(bad), SHA), None, "{bad:?}");
            assert_eq!(
                install_binary_command(Some(Platform::LinuxAmd64), target, Path::new(bad), SHA),
                None,
                "{bad:?} as the target"
            );
        }
        assert!(manual_upgrade_line("0.46.0").contains("/releases/tag/v0.46.0"));
    }

    #[test]
    fn plan_018_a_long_path_is_shown_whole_or_not_at_all() {
        let target = Path::new("/usr/local/bin/dot-agent-deck");
        let long_dir = format!("/{}", "segment-".repeat(120));
        let long = PathBuf::from(format!("{long_dir}/dot-agent-deck-linux-amd64"));
        assert!(long.to_str().unwrap().chars().count() <= MAX_SHOWN_PATH_CHARS);
        let command =
            install_binary_command(Some(Platform::LinuxAmd64), &long, target, SHA).unwrap();
        assert!(
            command.len() > 2048,
            "longer than the desktop's message cap"
        );
        assert_eq!(shell_words(&command)[11], long.to_str().unwrap());

        let too_long = PathBuf::from(format!("/{}", "x".repeat(MAX_SHOWN_PATH_CHARS)));
        assert_eq!(
            install_binary_command(Some(Platform::LinuxAmd64), &too_long, target, SHA),
            None
        );
    }

    #[test]
    fn plan_019_the_plan_says_why_provenance_will_not_be_checked() {
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let found = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        let reason = "`gh auth status` failed: Timeout trying to log in";
        let plan = plan(
            &found,
            &"0.46.0".into(),
            &PlanOptions {
                provenance: ProvenanceCheck::Unavailable {
                    reason: reason.into(),
                },
                ..options()
            },
        );
        assert_eq!(
            plan.provenance,
            ProvenanceCheck::Unavailable {
                reason: reason.into()
            }
        );
        assert!(
            plan.text()
                .contains(&format!("Build provenance will NOT be checked: {reason}.")),
            "{}",
            plan.text()
        );
    }

    #[test]
    fn plan_020_a_beta_copy_follows_the_prerelease_channel_and_is_offered_a_newer_beta() {
        use crate::self_upgrade::{ReleaseChannel, release_channel};
        let mut brew_beta = cli(
            "/home/linuxbrew/.linuxbrew/Cellar/x/0.47.0-beta.1/bin/dot-agent-deck",
            InstallMethod::Homebrew {
                formula: HomebrewFormula::Beta,
                prefix: PathBuf::from("/home/linuxbrew/.linuxbrew"),
            },
        );
        brew_beta.version = "0.47.0-beta.1".into();
        brew_beta.tools.brew = Some(PathBuf::from("/home/linuxbrew/.linuxbrew/bin/brew"));
        assert_eq!(release_channel(&brew_beta), ReleaseChannel::Prerelease);
        let plan_beta = plan(&brew_beta, &"v0.47.0-beta.2".into(), &options());
        assert_eq!(plan_beta.latest, "0.47.0-beta.2");
        assert!(
            matches!(
                plan_beta.action,
                PlanAction::BrewUpgrade {
                    formula: HomebrewFormula::Beta,
                    ..
                }
            ),
            "{:?}",
            plan_beta.action
        );

        // A downloaded prerelease is on the same channel by its version alone.
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let mut downloaded = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        downloaded.version = "0.47.0-beta.1".into();
        assert_eq!(release_channel(&downloaded), ReleaseChannel::Prerelease);
        assert!(matches!(
            plan(&downloaded, &"0.47.0-beta.2".into(), &options()).action,
            PlanAction::ReplaceBinary { .. }
        ));
        // Even the beta formula pinned to a stable-looking version follows
        // the formula's channel.
        brew_beta.version = "0.46.0".into();
        assert_eq!(release_channel(&brew_beta), ReleaseChannel::Prerelease);
    }

    #[test]
    fn plan_021_a_stable_copy_follows_the_stable_channel() {
        use crate::self_upgrade::{ReleaseChannel, release_channel};
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let downloaded = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        assert_eq!(release_channel(&downloaded), ReleaseChannel::Stable);
        let brew_stable = cli(
            "/home/linuxbrew/.linuxbrew/Cellar/x/0.45.0/bin/dot-agent-deck",
            InstallMethod::Homebrew {
                formula: HomebrewFormula::Stable,
                prefix: PathBuf::from("/home/linuxbrew/.linuxbrew"),
            },
        );
        assert_eq!(release_channel(&brew_stable), ReleaseChannel::Stable);
    }

    // ── The beta formula is offered only what it can reach ──

    const BREW: &str = "/home/linuxbrew/.linuxbrew/bin/brew";

    /// A copy on the `dot-agent-deck-beta` formula at `version`, with `brew`
    /// found or not.
    fn brew_beta(version: &str, brew: bool) -> Installation {
        let mut found = cli(
            &format!(
                "/home/linuxbrew/.linuxbrew/Cellar/dot-agent-deck-beta/{version}/bin/dot-agent-deck"
            ),
            InstallMethod::Homebrew {
                formula: HomebrewFormula::Beta,
                prefix: PathBuf::from("/home/linuxbrew/.linuxbrew"),
            },
        );
        found.version = version.into();
        found.tools.brew = brew.then(|| PathBuf::from(BREW));
        found
    }

    fn releases(latest: &str, prerelease: Option<&str>) -> Releases {
        Releases {
            latest: latest.into(),
            stable: (!is_prerelease(latest)).then(|| latest.to_string()),
            prerelease: prerelease.map(str::to_string),
        }
    }

    fn commands(plan: &UpgradePlan) -> Vec<String> {
        plan.items()
            .into_iter()
            .filter_map(|line| match line {
                PlanLine::Command(command) => Some(command),
                PlanLine::Text(_) => None,
            })
            .collect()
    }

    #[test]
    fn plan_022_a_beta_formula_with_only_a_newer_stable_is_told_to_switch_formulas() {
        // No newer prerelease, whether the lookup listed one, listed an older
        // one, or (on the stable channel) did not read the list at all.
        for (version, releases) in [
            ("0.47.0-beta.2", releases("0.47.0", Some("0.47.0-beta.2"))),
            ("0.47.0-beta.2", releases("0.47.0", Some("0.46.0-beta.1"))),
            ("0.47.0-beta.2", releases("0.47.0", None)),
            ("0.46.0-beta.1", releases("0.47.0", Some("0.46.0-beta.1"))),
        ] {
            for brew in [true, false] {
                let plan = plan(&brew_beta(version, brew), &releases, &options());
                assert_eq!(plan.action, PlanAction::NotifyOnly, "{releases:?}");
                assert!(!plan.is_actionable());
                assert!(plan.confirm_question().is_none());
                assert_eq!(plan.latest, "0.47.0");
                assert_eq!(plan.stable_switch.as_deref(), Some("0.47.0"));
                assert_eq!(
                    plan.headline(),
                    format!("dot-agent-deck CLI: update available: v0.47.0 (current: v{version})")
                );
                let text = plan.text();
                assert!(
                    text.contains("`dot-agent-deck-beta` formula")
                        && text.contains("does not carry stable releases"),
                    "{text}"
                );
                assert!(!text.contains("brew upgrade dot-agent-deck-beta"), "{text}");
                assert_eq!(
                    commands(&plan),
                    vec![
                        "brew uninstall dot-agent-deck-beta && brew install vfarcic/tap/dot-agent-deck"
                            .to_string()
                    ]
                );
            }
        }
    }

    #[test]
    fn plan_023_a_beta_formula_with_a_newer_prerelease_and_no_newer_stable_is_brew_upgraded() {
        // The prerelease channel's lookup: the highest version is the
        // prerelease, and a stable below it (or below the copy) is not
        // mentioned.
        for (version, releases) in [
            (
                "0.47.0-beta.1",
                releases("0.47.0-beta.3", Some("0.47.0-beta.3")),
            ),
            ("0.47.0-beta.1", "v0.47.0-beta.3".into()),
            (
                "0.46.0-beta.1",
                releases("0.47.0-beta.3", Some("0.47.0-beta.3")),
            ),
        ] {
            let plan = plan(&brew_beta(version, true), &releases, &options());
            assert_eq!(
                plan.action,
                PlanAction::BrewUpgrade {
                    brew: PathBuf::from(BREW),
                    formula: HomebrewFormula::Beta,
                },
                "{releases:?}"
            );
            assert_eq!(plan.latest, "0.47.0-beta.3");
            assert_eq!(plan.stable_switch, None);
            assert_eq!(
                plan.confirm_question().as_deref(),
                Some("Upgrade dot-agent-deck CLI to v0.47.0-beta.3?")
            );
            let text = plan.text();
            assert!(text.contains("brew upgrade dot-agent-deck-beta"), "{text}");
            assert!(!text.contains("stable formula"), "{text}");
            assert!(commands(&plan).is_empty(), "{text}");
        }
        // Nothing newer at all: up to date.
        let plan = plan(
            &brew_beta("0.47.0-beta.3", true),
            &releases("0.47.0-beta.3", Some("0.47.0-beta.3")),
            &options(),
        );
        assert_eq!(plan.action, PlanAction::UpToDate);
        assert_eq!(plan.stable_switch, None);
    }

    #[test]
    fn plan_024_a_beta_formula_with_a_newer_prerelease_and_a_higher_stable_gets_both() {
        let plan = plan(
            &brew_beta("0.47.0-beta.1", true),
            &releases("0.47.0", Some("0.47.0-beta.3")),
            &options(),
        );
        assert_eq!(
            plan.action,
            PlanAction::BrewUpgrade {
                brew: PathBuf::from(BREW),
                formula: HomebrewFormula::Beta,
            }
        );
        assert_eq!(plan.latest, "0.47.0-beta.3");
        assert_eq!(plan.stable_switch.as_deref(), Some("0.47.0"));
        assert_eq!(
            plan.confirm_question().as_deref(),
            Some("Upgrade dot-agent-deck CLI to v0.47.0-beta.3?")
        );
        let text = plan.text();
        assert!(text.contains("brew upgrade dot-agent-deck-beta"), "{text}");
        assert!(
            text.contains("Stable release v0.47.0 is newer still")
                && text.contains("does not carry stable releases"),
            "{text}"
        );
        assert_eq!(
            commands(&plan),
            vec![BETA_TO_STABLE_COMMAND.to_string()],
            "{text}"
        );

        // Without `brew`, the same: the upgrade command, then the switch.
        let without_brew = super::plan(
            &brew_beta("0.47.0-beta.1", false),
            &releases("0.47.0", Some("0.47.0-beta.3")),
            &options(),
        );
        assert_eq!(
            commands(&without_brew),
            vec![
                "brew upgrade dot-agent-deck-beta".to_string(),
                BETA_TO_STABLE_COMMAND.to_string()
            ]
        );
    }

    #[test]
    fn plan_025_a_prerelease_copy_not_on_the_beta_formula_is_offered_the_highest_release() {
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let mut downloaded = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        downloaded.version = "0.47.0-beta.1".into();
        let plan = plan(
            &downloaded,
            &releases("0.47.0", Some("0.47.0-beta.3")),
            &options(),
        );
        assert_eq!(plan.latest, "0.47.0");
        assert_eq!(plan.stable_switch, None);
        assert!(matches!(plan.action, PlanAction::ReplaceBinary { .. }));
        assert!(!plan.text().contains("stable formula"));
    }

    #[test]
    fn plan_026_the_switch_command_uninstalls_the_beta_formula_before_installing_stable() {
        // The formulas conflict (`docs/installation.md`), so uninstall first.
        assert_eq!(
            BETA_TO_STABLE_COMMAND,
            format!(
                "brew uninstall {} && brew install vfarcic/tap/{}",
                HomebrewFormula::Beta.name(),
                HomebrewFormula::Stable.name()
            )
        );
    }

    /// A copy on the stable `dot-agent-deck` formula at `version`.
    fn brew_stable(version: &str) -> Installation {
        let mut found = cli(
            &format!(
                "/home/linuxbrew/.linuxbrew/Cellar/dot-agent-deck/{version}/bin/dot-agent-deck"
            ),
            InstallMethod::Homebrew {
                formula: HomebrewFormula::Stable,
                prefix: PathBuf::from("/home/linuxbrew/.linuxbrew"),
            },
        );
        found.version = version.into();
        found.tools.brew = Some(PathBuf::from(BREW));
        found
    }

    #[test]
    fn plan_029_a_stable_formula_beside_a_prerelease_app_is_offered_the_newest_stable() {
        // The running app is a prerelease, so its channel's newest release is
        // the next beta; the stable formula cannot deliver that and is planned
        // on its own channel.
        let found = Releases {
            latest: "0.48.0-beta.1".into(),
            stable: Some("0.47.0".into()),
            prerelease: Some("0.48.0-beta.1".into()),
        };
        let plan = plan(&brew_stable("0.46.0"), &found, &options());
        assert_eq!(plan.latest, "0.47.0");
        assert_eq!(
            plan.action,
            PlanAction::BrewUpgrade {
                brew: PathBuf::from(BREW),
                formula: HomebrewFormula::Stable,
            }
        );
        assert_eq!(
            plan.confirm_question().as_deref(),
            Some("Upgrade dot-agent-deck CLI to v0.47.0?")
        );

        // Already on the newest stable: up to date, never offered the beta.
        let plan = super::plan(&brew_stable("0.47.0"), &found, &options());
        assert_eq!(plan.action, PlanAction::UpToDate);
        assert!(!plan.text().contains("beta"), "{}", plan.text());

        // A downloaded stable binary is on the stable channel the same way.
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let downloaded = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        assert_eq!(
            super::plan(&downloaded, &found, &options()).latest,
            "0.47.0"
        );
    }

    #[test]
    fn plan_030_a_beta_formula_beside_a_stable_app_is_offered_the_newest_beta() {
        // The mirror: the running app is stable, the CLI on the beta formula
        // is offered the newest prerelease, and no stable switch while the
        // stable release is older than it.
        let found = Releases {
            latest: "0.47.0".into(),
            stable: Some("0.47.0".into()),
            prerelease: Some("0.48.0-beta.1".into()),
        };
        let plan = plan(&brew_beta("0.48.0-beta.0", true), &found, &options());
        assert_eq!(plan.latest, "0.48.0-beta.1");
        assert_eq!(
            plan.action,
            PlanAction::BrewUpgrade {
                brew: PathBuf::from(BREW),
                formula: HomebrewFormula::Beta,
            }
        );
        assert_eq!(plan.stable_switch, None);

        // And a downloaded prerelease copy beside a stable app is offered the
        // highest release it can reach, a prerelease included.
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let mut downloaded = cli(
            exe,
            InstallMethod::DownloadedWritable {
                binary: PathBuf::from(exe),
            },
        );
        downloaded.version = "0.48.0-beta.0".into();
        assert_eq!(
            super::plan(&downloaded, &found, &options()).latest,
            "0.48.0-beta.1"
        );
    }

    #[test]
    fn plan_028_a_brew_outside_the_formulas_prefix_is_never_run() {
        // `brew` on PATH belongs to another Homebrew prefix. The plan runs only
        // a `brew` inside the formula's own prefix, which detection resolves
        // and checks (`inspect_004`); one it could not find leaves the command
        // for the user.
        let mut found = cli(
            "/home/linuxbrew/.linuxbrew/Cellar/dot-agent-deck/0.45.0/bin/dot-agent-deck",
            InstallMethod::Homebrew {
                formula: HomebrewFormula::Stable,
                prefix: PathBuf::from("/home/linuxbrew/.linuxbrew"),
            },
        );
        found.tools.brew = Some(PathBuf::from("/opt/homebrew/bin/brew"));
        let plan = plan(&found, &"0.46.0".into(), &options());
        assert_eq!(
            plan.action,
            PlanAction::ShowCommand {
                command: "brew upgrade dot-agent-deck".into()
            }
        );
        assert!(!plan.is_actionable());
    }

    /// Scenario: a privileged install was not seen to finish and could not
    /// be stopped. The words say why — it outlived its bound, it was
    /// cancelled, or its exit could not be read — and only the first says "in
    /// time"; each offers no install command, only the check.
    #[test]
    fn plan_031_an_install_that_may_still_be_running_says_why() {
        for (why, opening) in [
            (
                Interruption::TimedOut,
                "The install did not finish in time and may still be running",
            ),
            (
                Interruption::Cancelled,
                "The install was cancelled but could not be stopped and may still be running",
            ),
            (
                Interruption::ExitUnread,
                "The install's exit could not be read and it may still be running",
            ),
        ] {
            let lines = install_unfinished_lines(
                &InstallTarget::Package,
                &Found::NotChecked,
                Some(why),
                Some("pkexec apt-get install -y /stage/x.deb"),
                "0.46.0",
            );
            assert_eq!(
                lines,
                vec![
                    PlanLine::Text(format!(
                        "{opening}, so whether v0.46.0 was installed is not known. Do not start it again: wait a few minutes for it to finish, then check which version is installed with:"
                    )),
                    PlanLine::Command(format!("dpkg -s {DESKTOP_DEB_PACKAGE}")),
                ],
                "{why:?}"
            );
            let said = format!("{lines:?}");
            assert_eq!(
                said.contains("in time"),
                why == Interruption::TimedOut,
                "{why:?}: {said}"
            );
        }
    }

    #[test]
    fn plan_027_a_platform_with_no_release_assets_is_only_told() {
        // Any OS/arch pair with no release assets, such as 32-bit Windows:
        // `Platform::current()` is `None`, so nothing is downloaded or
        // replaced, whatever the copy's folder allows.
        let exe = r"C:\Users\u\bin\dot-agent-deck.exe";
        for copy in [CopyKind::Cli, CopyKind::Desktop] {
            for method in [
                InstallMethod::DownloadedWritable {
                    binary: PathBuf::from(exe),
                },
                InstallMethod::DownloadedNonWritable {
                    binary: PathBuf::from(exe),
                },
            ] {
                let mut found = cli(exe, method);
                found.copy = copy;
                found.platform = None;
                found.tools.pkexec = Some(PathBuf::from("/usr/bin/pkexec"));
                let plan = plan(
                    &found,
                    &"0.46.0".into(),
                    &PlanOptions {
                        can_prompt_for_privilege: true,
                        ..options()
                    },
                );
                assert_eq!(plan.action, PlanAction::NotifyOnly, "{found:?}");
                assert!(!plan.is_actionable());
                assert!(
                    plan.text()
                        .contains("No release v0.46.0 build exists for this platform"),
                    "{}",
                    plan.text()
                );
            }
        }
    }

    #[test]
    fn plan_032_terminal_clients_say_what_a_cli_upgrade_does_to_the_daemon() {
        // Issue #1753: the CLI is the daemon's binary, so a terminal client's
        // plan for it says the running daemon is left alone and what the
        // TUI's next start does. The headline names the copy as the CLI, so
        // it never reads as a statement about a daemon.
        let exe = "/home/u/.local/bin/dot-agent-deck";
        let behind = plan(
            &cli(
                exe,
                InstallMethod::DownloadedWritable {
                    binary: PathBuf::from(exe),
                },
            ),
            &"0.46.0".into(),
            &options(),
        );
        assert_eq!(
            behind.headline(),
            "dot-agent-deck CLI: update available: v0.46.0 (current: v0.45.0)"
        );
        let daemon = behind.daemon_line().expect("a CLI behind says it");
        assert!(
            daemon
                .render()
                .starts_with("Upgrading does not restart the daemon on this machine"),
            "{daemon:?}"
        );
        assert_eq!(behind.terminal_items().last(), Some(&daemon));
        assert_eq!(behind.terminal_items().len(), behind.items().len() + 1);
        assert!(
            !behind.items().contains(&daemon),
            "the desktop's items stay as they were"
        );

        let current = plan(
            &cli(
                exe,
                InstallMethod::DownloadedWritable {
                    binary: PathBuf::from(exe),
                },
            ),
            &"0.45.0".into(),
            &options(),
        );
        assert_eq!(current.daemon_line(), None);
        assert_eq!(
            current.headline(),
            "dot-agent-deck CLI is up to date (v0.45.0)."
        );

        let app = plan(
            &install(
                CopyKind::Desktop,
                "/usr/bin/dot-agent-deck-desktop",
                Platform::LinuxAmd64,
                InstallMethod::DesktopDeb,
            ),
            &"0.46.0".into(),
            &options(),
        );
        assert_eq!(app.daemon_line(), None);
        assert!(
            app.headline()
                .starts_with("DOT Deck (desktop app): update available:")
        );
    }
}
