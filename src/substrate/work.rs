//! PRD #2662 M5b: the project an agent in Substrate works on, and its work.
//!
//! An agent in an actor has none of this machine's files, so a start that
//! names a git repository gives it a checkout of the repository's current
//! commit: the agent's host clones the remote over HTTPS, and the commits
//! the remote does not have travel in a git bundle ([`plan`]). Uncommitted
//! changes stay here (design MD-O6): a work tree can hold generated secrets,
//! and copying it into a cluster would do so without anyone saying so.
//!
//! This module is the deck's half that needs git and nothing of the link:
//! what to send ([`plan`]), and where the agent's work is kept once it comes
//! back. It is built from the repository alone, so it is testable without a
//! host.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::agent_link::frame::Checkout;

/// The largest bundle of commits a start sends when `checkout.max_bundle` is
/// not set.
pub const DEFAULT_MAX_BUNDLE: u64 = 256 << 20;

/// What a start for a directory gives the agent.
#[derive(Debug)]
pub enum Seed {
    /// No checkout, and why: the agent starts in an empty folder.
    Empty(NoCheckout),
    Checkout(Box<CheckoutPlan>),
}

/// Why a directory gives no checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoCheckout {
    /// It is not inside a git repository.
    NotGit,
    /// Its repository has no commit yet.
    NoCommit,
}

/// What an agent started in Substrate for a directory gets of it, for the New
/// agent form to say before the start.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectPreview {
    /// The directory is in a git repository with a commit, which the agent
    /// gets a checkout of.
    pub checkout: bool,
    /// The files with uncommitted changes, which stay on the deck's machine;
    /// `None` where they could not be counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<u32>,
}

impl ProjectPreview {
    /// The form's line under **Run in: Substrate**, in both clients; `None`
    /// when the agent gets everything there is.
    pub fn note(&self) -> Option<String> {
        if !self.checkout {
            return Some(
                "No git commit in this directory: the agent starts in an empty folder".into(),
            );
        }
        match self.uncommitted {
            Some(0) => None,
            Some(1) => Some("Uncommitted changes stay on this machine (1 file)".into()),
            Some(n) => Some(format!(
                "Uncommitted changes stay on this machine ({n} files)"
            )),
            None => Some("Uncommitted changes stay on this machine".into()),
        }
    }
}

/// [`ProjectPreview`] of `dir`. Blocking: it runs git, for at most
/// [`PREVIEW_LIMIT`] per command, and takes no lock in the repository. A
/// repository git cannot read is `None`: the start itself says why.
pub fn preview(dir: &Path) -> Option<ProjectPreview> {
    let mut out = Vec::new();
    let none = ProjectPreview {
        checkout: false,
        uncommitted: None,
    };
    let args = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
    match run(dir, &args, &mut out, 64 << 10, PREVIEW_LIMIT).ok()? {
        Ran::Done { ok: true, .. } => {}
        // Quiet about a repository with no commit, and not about no repository.
        Ran::Done { stderr, .. }
            if stderr.is_empty() || stderr.contains("not a git repository") =>
        {
            return Some(none);
        }
        _ => return None,
    }
    // The whole repository's files, as the checkout is the whole repository.
    // No fsmonitor: it is a program the repository's settings name.
    let args = [
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain",
        "--no-renames",
        "--untracked-files=all",
    ];
    let mut out = Vec::new();
    let uncommitted = match run(dir, &args, &mut out, 4 << 20, PREVIEW_LIMIT) {
        // A name with a line end in it is quoted, so a line is a file.
        Ok(Ran::Done { ok: true, .. }) => {
            u32::try_from(out.iter().filter(|b| **b == b'\n').count()).ok()
        }
        _ => None,
    };
    Some(ProjectPreview {
        checkout: true,
        uncommitted,
    })
}

/// How long the form waits for each git command of [`preview`].
const PREVIEW_LIMIT: Duration = Duration::from_secs(5);

/// A checkout to send: what the host is told, and the bundle it is sent.
#[derive(Debug)]
pub struct CheckoutPlan {
    pub spec: Checkout,
    /// The commits the remote does not have, as a git bundle in a file that
    /// has no name left, so it goes with this plan whatever happens.
    pub bundle: Option<std::fs::File>,
    /// The repository's work tree here, where the agent's work comes back.
    pub repo: PathBuf,
}

/// A remote's URL as an actor reaches it ([`remote_for_actor`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorRemote {
    Https {
        url: String,
        host: String,
    },
    /// A path on this machine, or something else the gateway does not carry.
    Unreachable,
}

/// The checkout a start in `cwd` gives its agent in Substrate, or `None` for
/// an empty folder: no directory named, one that is not there (the start
/// then goes as it did), or one [`plan`] has no checkout for. Blocking.
pub fn for_start(
    cwd: Option<&str>,
    settings: &super::settings::SubstrateSettings,
    allow: &[String],
) -> Result<Option<CheckoutPlan>, String> {
    let Some(dir) = cwd.map(Path::new).filter(|dir| dir.is_dir()) else {
        return Ok(None);
    };
    Ok(match plan(dir, settings.max_bundle(), allow)? {
        Seed::Checkout(mut plan) => {
            // In e2e builds only, and only when the test names a stub.
            if let Some(stub) = super::egress::e2e_stub()
                && let Some(url) = &plan.spec.url
            {
                plan.spec.url = super::egress::stub_url(url, &stub);
            }
            Some(*plan)
        }
        Seed::Empty(why) => {
            tracing::info!(dir = %dir.display(), ?why, "Substrate: an agent starts without a project");
            None
        }
    })
}

/// `url`, a git remote's, as an agent in an actor reaches it: over HTTPS,
/// the one way through the gateway (it carries no SSH), without its user and
/// password, its query and its fragment, each of which can hold a token. A
/// token in the remote's URL is this machine's, and no route of its own into
/// an actor: the gateway adds the deck's git token. What is left is the host
/// and the path: a server that takes a token as part of the path has it there.
pub fn remote_for_actor(url: &str) -> ActorRemote {
    let unreachable = ActorRemote::Unreachable;
    let url = url.split(['?', '#']).next().unwrap_or_default();
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return unreachable;
    }
    let (authority, path, keep_port) = if let Some((scheme, rest)) = url.split_once("://") {
        let Some((authority, path)) = rest.split_once('/') else {
            return unreachable;
        };
        match scheme.to_ascii_lowercase().as_str() {
            // An HTTPS port is part of where the remote is; another scheme's
            // port is not the HTTPS one.
            "https" => (authority, path, true),
            // The first is git's own protocol, whose name is the program's,
            // which only that module spells.
            crate::git_env::GIT | "http" | "ssh" | "git+ssh" | "ssh+git" => {
                (authority, path, false)
            }
            _ => return unreachable,
        }
    } else {
        // The scp spelling, `[user@]host:path`: git reads it only when no
        // slash comes before the first colon. A second colon right after it
        // is a transport helper (`ext::…`), which runs a program.
        let Some((authority, path)) = url.split_once(':') else {
            return unreachable;
        };
        if authority.contains('/') || path.starts_with(':') {
            return unreachable;
        }
        (authority, path.trim_start_matches('/'), false)
    };
    let authority = authority.rsplit('@').next().unwrap_or_default();
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host = host.to_ascii_lowercase();
    let well_formed = !host.is_empty()
        && !host.starts_with(['-', '.'])
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && port.is_none_or(|p| p.parse::<u16>().is_ok())
        && !path.is_empty();
    if !well_formed {
        return unreachable;
    }
    let port = match port.filter(|_| keep_port) {
        Some(port) => format!(":{port}"),
        None => String::new(),
    };
    ActorRemote::Https {
        url: format!("https://{host}{port}/{path}"),
        host,
    }
}

/// The folder name for a checkout of `url`, or of the repository at `top`:
/// the last part of either, kept to letters, digits, `.`, `_` and `-`.
pub fn checkout_name(url: Option<&str>, top: &Path) -> String {
    let last = match url {
        Some(url) => {
            let last = url.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            last.strip_suffix(".git").unwrap_or(last).to_string()
        }
        None => top
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    let name: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(100)
        .collect();
    // Never hidden, never read as an option, never `.` or `..`.
    let name = name.trim_start_matches(['.', '-']);
    if name.is_empty() {
        "project".to_string()
    } else {
        name.to_string()
    }
}

/// How long one git command that only reads refs and settings may take.
const READ_LIMIT: Duration = Duration::from_secs(30);
/// How long making the bundle may take.
const BUNDLE_LIMIT: Duration = Duration::from_secs(300);

/// What a start for `dir` gives the agent. `allow` is the agent's network
/// list, empty where nothing restricts it. Blocking: it runs git.
///
/// The repository may move while this reads it, so the commit and branch are
/// read again after the bundle is made, and the whole is made again when they
/// changed: the bundle always holds the commit the host is told to check out.
pub fn plan(dir: &Path, max_bundle: u64, allow: &[String]) -> Result<Seed, String> {
    let mut top = Vec::new();
    let top = match run(
        dir,
        &["rev-parse", "--show-toplevel"],
        &mut top,
        64 << 10,
        READ_LIMIT,
    )? {
        Ran::Done { ok: true, .. } => String::from_utf8_lossy(&top).trim_end().to_string(),
        Ran::Done { stderr, .. } if stderr.contains("not a git repository") => {
            return Ok(Seed::Empty(NoCheckout::NotGit));
        }
        // A repository git will not read (another user's, a broken one, a
        // bare one) is not an empty folder: say so instead of starting there.
        Ran::Done { stderr, .. } => {
            return Err(format!(
                "git cannot read the project at {}: {stderr}. Nothing was started.",
                dir.display()
            ));
        }
        Ran::TooLarge => return Err("git printed too much for the project's folder".into()),
    };
    let repo = PathBuf::from(&top);
    let subdir = read(dir, &["rev-parse", "--show-prefix"])?
        .map(|p| p.trim_end_matches('/').to_string())
        .filter(|p| !p.is_empty());
    for _ in 0..3 {
        let Some(commit) = head(dir)? else {
            return Ok(Seed::Empty(NoCheckout::NoCommit));
        };
        let branch = branch(dir)?;
        let remote = chosen_remote(dir, branch.as_deref(), allow)?;
        let (url, basis) = match &remote {
            Some((name, ActorRemote::Https { url, host })) => {
                if !allow.is_empty() && !super::egress::allowed_by(allow, host) {
                    return Err(format!(
                        "the project's remote is on {host}, which this agent's network does not \
                         allow: add it to git_hosts in the Substrate settings (or to the role's \
                         network). Nothing was started."
                    ));
                }
                (Some(url.clone()), Some(name.clone()))
            }
            _ => (None, None),
        };
        if url.is_none()
            && read(dir, &["rev-parse", "--is-shallow-repository"])?.as_deref() == Some("true")
        {
            return Err(
                "the project is a shallow clone with no remote an agent in Substrate can reach, \
                 so it cannot be sent whole: run git fetch --unshallow, or add an https or ssh \
                 remote. Nothing was started."
                    .into(),
            );
        }
        let bundle = bundle_of(dir, basis.as_deref(), max_bundle)?;
        if head(dir)?.as_deref() != Some(commit.as_str()) || self::branch(dir)? != branch {
            continue;
        }
        let name = checkout_name(url.as_deref(), &repo);
        return Ok(Seed::Checkout(Box::new(CheckoutPlan {
            spec: Checkout {
                name,
                url,
                commit,
                branch,
                bundle: bundle.as_ref().map(|(_, bytes)| *bytes),
                subdir,
            },
            bundle: bundle.map(|(file, _)| file),
            repo,
        })));
    }
    Err(
        "the project's commit kept changing while the deck read it; start the agent again once \
         it settles. Nothing was started."
            .into(),
    )
}

/// The git folder of the repository at `dir`: its work tree's own, for a
/// linked one.
pub(super) fn git_dir(dir: &Path) -> Result<PathBuf, String> {
    read(dir, &["rev-parse", "--absolute-git-dir"])?
        .map(PathBuf::from)
        .ok_or_else(|| format!("{} cannot be read as a git repository", dir.display()))
}

fn head(dir: &Path) -> Result<Option<String>, String> {
    read(dir, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
}

fn branch(dir: &Path) -> Result<Option<String>, String> {
    read(dir, &["symbolic-ref", "--short", "--quiet", "HEAD"])
}

/// The remote a checkout is cloned from, with its name: the one the branch
/// follows, else `origin`, else the first one, whichever the gateway can
/// reach and the agent's network `allow`s (empty where nothing restricts
/// it). When the network allows none the gateway can reach, the first of
/// those, which [`plan`] refuses naming its host; the first choice when the
/// gateway can reach none.
fn chosen_remote(
    dir: &Path,
    branch: Option<&str>,
    allow: &[String],
) -> Result<Option<(String, ActorRemote)>, String> {
    let all = read(dir, &["remote"])?.unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    if let Some(branch) = branch {
        names.extend(read(
            dir,
            &["config", "--get", &format!("branch.{branch}.remote")],
        )?);
    }
    names.push("origin".into());
    names.extend(all.lines().map(str::to_string));
    names.retain(|name| all.lines().any(|known| known == name));
    let (mut first, mut refused) = (None, None);
    for name in names {
        let Some(url) = read(dir, &["remote", "get-url", "--", &name])? else {
            continue;
        };
        let url = url.lines().next().unwrap_or_default().to_string();
        let remote = remote_for_actor(&url);
        match &remote {
            ActorRemote::Https { host, .. }
                if allow.is_empty() || super::egress::allowed_by(allow, host) =>
            {
                return Ok(Some((name, remote)));
            }
            ActorRemote::Https { .. } => {
                refused.get_or_insert((name, remote));
            }
            _ => {
                first.get_or_insert((name, remote));
            }
        }
    }
    Ok(refused.or(first))
}

/// The commits of `HEAD` that remote `basis` does not have (all of them
/// without one), as a bundle and its size; `None` when there are none.
fn bundle_of(
    dir: &Path,
    basis: Option<&str>,
    max: u64,
) -> Result<Option<(std::fs::File, u64)>, String> {
    let known = basis.map(|name| format!("--remotes={name}"));
    let mut range = vec!["HEAD"];
    if let Some(known) = &known {
        range.extend(["--not", known]);
    }
    let list = |flags: &[&str]| {
        let mut args = vec!["rev-list"];
        args.extend(flags);
        args.extend(&range);
        read(dir, &args)
    };
    if list(&["--max-count=1"])?.is_none_or(|one| one.is_empty()) {
        return Ok(None);
    }
    // On the repository's own disk, where the system's folder for such files
    // is often memory; that one all the same when this one cannot be written.
    let mut file = git_dir(dir)
        .and_then(|at| tempfile::tempfile_in(at).map_err(|e| e.to_string()))
        .or_else(|_| tempfile::tempfile())
        .map_err(|e| format!("cannot keep the project's commits on the deck's machine: {e}"))?;
    let mut args = vec!["bundle", "create", "--quiet", "-"];
    args.extend(&range);
    match run(dir, &args, &mut file, max, BUNDLE_LIMIT)? {
        Ran::Done {
            ok: true, bytes, ..
        } => {
            use std::io::Seek as _;
            file.rewind()
                .map_err(|e| format!("the project's commits could not be read back: {e}"))?;
            Ok(Some((file, bytes)))
        }
        Ran::Done { stderr, .. } => Err(format!(
            "git could not bundle the project's commits: {stderr}. Nothing was started."
        )),
        Ran::TooLarge => {
            // What the objects take on this disk, close to the bundle's size.
            let size = list(&["--objects", "--disk-usage"])
                .ok()
                .flatten()
                .and_then(|bytes| bytes.parse::<u64>().ok())
                .filter(|bytes| *bytes > max)
                .map(|bytes| format!("about {}, which is ", mib(bytes)))
                .unwrap_or_default();
            Err(format!(
                "the project's commits that its remote does not have are {size}over the limit of \
                 {}: push them, or raise checkout.max_bundle in the Substrate settings. Nothing \
                 was started.",
                mib(max)
            ))
        }
    }
}

/// `bytes` in whole MiB, rounded up; a size below one is given in bytes.
pub(crate) fn mib(bytes: u64) -> String {
    if bytes < 1 << 20 {
        return format!("{bytes} bytes");
    }
    format!("{} MiB", bytes.div_ceil(1 << 20))
}

/// PRD #2662 M5b (audit A23-2): what ends the git commands run on one
/// thread, beside each command's own limit: its owner going away (the
/// agent's pane closed) and a deadline for all of them together.
#[derive(Debug, Clone)]
pub struct Bound {
    pub stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub until: std::time::Instant,
}

thread_local! {
    /// The [`Bound`] of the git commands this thread runs now ([`within`]).
    static BOUND: std::cell::RefCell<Option<Bound>> = const { std::cell::RefCell::new(None) };
}

/// What a git command whose owner went away says.
pub const STOPPED: &str = "the agent's pane closed, so the deck stopped reading its work back";

/// How often a git command under a [`Bound`] looks at whether its owner went
/// away.
const STOP_TICK: Duration = Duration::from_millis(100);

/// Run `f` with every git command it runs on this thread under `bound`: one
/// started once the owner went away is not run, one running then is
/// stopped, and none runs past `until`.
pub fn within<T>(bound: &Bound, f: impl FnOnce() -> T) -> T {
    /// The bound before, back however `f` ends.
    struct Restore(Option<Bound>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            BOUND.with(|b| *b.borrow_mut() = before);
        }
    }
    let before = BOUND.with(|b| b.borrow_mut().replace(bound.clone()));
    let _restore = Restore(before);
    f()
}

/// Audit A22-6, A23-4: how many returns are read into the deck's
/// repositories at once, daemon-wide ([`IMPORTS`]).
pub const IMPORTS_AT_ONCE: usize = 2;

/// The slots of [`IMPORTS`].
pub static IMPORTS: Slots = Slots::new(IMPORTS_AT_ONCE);

/// At most `most` holders at once ([`Slots::take`]).
pub struct Slots {
    taken: std::sync::Mutex<usize>,
    freed: std::sync::Condvar,
    most: usize,
}

/// One of [`Slots`], given back when dropped.
pub struct Slot<'a>(&'a Slots);

impl Slots {
    pub const fn new(most: usize) -> Self {
        Self {
            taken: std::sync::Mutex::new(0),
            freed: std::sync::Condvar::new(),
            most,
        }
    }

    /// A slot, once one is free. Under a [`Bound`] ([`within`]) the wait
    /// ends when the owner goes away or the deadline passes, as a git
    /// command does; it holds no lock while it waits.
    pub fn take(&self) -> Result<Slot<'_>, String> {
        use std::sync::atomic::Ordering;
        let bound = BOUND.with(|b| b.borrow().clone());
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if bound
                .as_ref()
                .is_some_and(|b| b.stop.load(Ordering::SeqCst))
            {
                return Err(STOPPED.into());
            }
            if *taken < self.most {
                *taken += 1;
                return Ok(Slot(self));
            }
            let left = bound
                .as_ref()
                .map(|b| b.until.saturating_duration_since(std::time::Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                return Err(
                    "other agents' work was being read back for all the time this \
                            return had"
                        .into(),
                );
            }
            let tick = left.map_or(STOP_TICK, |left| left.min(STOP_TICK));
            taken = self
                .freed
                .wait_timeout(taken, tick)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut taken = self.0.taken.lock().unwrap_or_else(|e| e.into_inner());
        *taken = taken.saturating_sub(1);
        self.0.freed.notify_one();
    }
}

/// What the deck's memory limit did to a git command (audit A26-2, A26-4,
/// A27-2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Memory {
    /// Each of its git processes could allocate no more than the setting
    /// (Linux's data limit), so an allocation that failed can be the
    /// setting's doing.
    pub per_process: bool,
    /// The deck's watch stopped it: its processes together held this many
    /// bytes, past the setting.
    pub stopped_at: Option<u64>,
    /// The deck's watch stopped it because it could not read how much
    /// memory its processes held, and why.
    pub unmeasured: Option<String>,
}

/// One look at the memory of a git command's process group: each process
/// counted and the bytes it holds, or why that memory could not be read.
pub(crate) type Look = Result<Vec<(u32, u64)>, String>;

/// How the watch looks at the group a leader leads ([`group_memory`], or a
/// test's own).
pub(crate) type Sampler = std::sync::Arc<dyn Fn(u32) -> Look + Send + Sync>;

#[cfg(test)]
thread_local! {
    /// The sampler the watches of this thread's git commands use, in place
    /// of [`group_memory`].
    static SAMPLER: std::cell::RefCell<Option<Sampler>> = const { std::cell::RefCell::new(None) };
}

/// Run `work` with `sampler` as the watch's look at its git commands'
/// memory.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn looking_with<T>(sampler: Sampler, work: impl FnOnce() -> T) -> T {
    /// The sampler before, back however `work` ends.
    struct Restore(Option<Sampler>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            SAMPLER.with(|s| *s.borrow_mut() = before);
        }
    }
    let before = SAMPLER.with(|s| s.borrow_mut().replace(sampler));
    let _restore = Restore(before);
    work()
}

/// The sampler for this thread's git commands.
fn sampler() -> Sampler {
    #[cfg(test)]
    if let Some(sampler) = SAMPLER.with(|s| s.borrow().clone()) {
        return sampler;
    }
    std::sync::Arc::new(group_memory)
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    /// Linux's data limit is not set for the git commands this thread runs,
    /// so the deck's watch alone holds them, as on macOS.
    static NO_DATA_LIMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `work` with only the deck's watch on its git commands' memory.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn without_data_limit<T>(work: impl FnOnce() -> T) -> T {
    /// The setting before, back however `work` ends.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            NO_DATA_LIMIT.with(|off| off.set(self.0));
        }
    }
    let _restore = Restore(NO_DATA_LIMIT.with(|off| off.replace(true)));
    work()
}

/// Run `work`: macOS has no data limit, so the deck's watch alone holds its
/// git commands' memory already.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn without_data_limit<T>(work: impl FnOnce() -> T) -> T {
    work()
}

/// Whether Linux's data limit is set for this thread's git commands.
#[cfg(target_os = "linux")]
fn data_limit_on() -> bool {
    #[cfg(test)]
    {
        !NO_DATA_LIMIT.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        true
    }
}

/// How one git command ended.
pub(super) enum Ran {
    Done {
        ok: bool,
        bytes: u64,
        stderr: String,
        memory: Memory,
    },
    /// It printed more than it was allowed, and was stopped.
    TooLarge,
}

/// Run git in `dir` with `args`, writing at most `max` bytes of its stdout to
/// `out`. Past `limit`, or past `max`, its process group is stopped (on
/// Windows, the git process alone).
///
/// The pipes are read on threads of their own and the child is reaped only
/// after both are at their end or its group was killed, so the group's id is
/// this command's whenever it is signalled.
pub(super) fn run_git(
    dir: &Path,
    args: &[&str],
    stdin: std::process::Stdio,
    out: &mut (dyn std::io::Write + Send),
    max: u64,
    limit: Duration,
) -> Result<Ran, String> {
    run_git_in_memory(dir, args, stdin, out, max, limit, None)
}

/// How often the deck asks to look at how much memory a git command run
/// under a limit holds ([`run_git_in_memory`]). It is a requested pace, not
/// a bound on how late a look comes: memory git takes before a look, and
/// while the watch's thread waits to run, is not seen until that look, so
/// git can go past the limit before it is stopped, further on a loaded
/// machine, and a peak between two looks can go unseen.
const MEMORY_TICK: Duration = Duration::from_millis(20);

/// [`run_git`], with git and the processes it starts held to `memory`
/// bytes; `None` sets no limit (audit A25-2, A26-2). Two holds, each where
/// the system has it:
///
/// - **Linux:** each process may allocate no more than `memory`
///   (`RLIMIT_DATA`, soft and hard), so an allocation past it fails at
///   once. It counts the heap and private writable mappings, where git
///   builds an object, and not the read-only mappings of pack files, which
///   a large repository's history takes many of. A lower soft or hard limit
///   the daemon was started with is kept (audit A26-3).
/// - **Linux and macOS:** a watch ([`MEMORY_TICK`]) adds up the memory the
///   command's process group holds (Linux's `RssAnon`, which leaves out
///   file-backed pages, and macOS's physical footprint) and stops the group
///   once it sees it past `memory`: a stop threshold, which git can go past
///   before the watch sees it. A look that cannot read that memory stops
///   the group too (audit A27-2).
///
/// Other systems hold nothing. [`Ran::Done`]'s `memory` says which hold was
/// in force and whether the watch stopped git.
pub(super) fn run_git_in_memory(
    dir: &Path,
    args: &[&str],
    stdin: std::process::Stdio,
    out: &mut (dyn std::io::Write + Send),
    max: u64,
    limit: Duration,
    memory: Option<u64>,
) -> Result<Ran, String> {
    use std::io::Read as _;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, Ordering};
    // The command, past the settings it is given.
    let mut named = args.iter();
    let mut shown = named.next().copied().unwrap_or_default();
    while shown == "-c" {
        shown = named.nth(1).copied().unwrap_or_default();
    }
    let bound = BOUND.with(|b| b.borrow().clone());
    let stopped = || {
        bound
            .as_ref()
            .is_some_and(|b| b.stop.load(Ordering::SeqCst))
    };
    if stopped() {
        return Err(STOPPED.into());
    }
    // The bound's deadline, when it comes first.
    let left = bound
        .as_ref()
        .map(|b| b.until.saturating_duration_since(std::time::Instant::now()));
    let by_bound = left.is_some_and(|left| left < limit);
    let limit = left.map_or(limit, |left| left.min(limit));
    if limit.is_zero() {
        return Err(format!(
            "git {shown} on the deck's machine took longer than it had"
        ));
    }
    let mut command = crate::git_env::git_at(dir);
    command
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut held = Memory::default();
    #[cfg(target_os = "linux")]
    if let Some(bytes) = memory.filter(|_| data_limit_on()) {
        held.per_process = lower_data_limit(&mut command, bytes);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run git on the deck's machine: {e}"))?;
    let leader = child.id();
    let watched = memory.filter(|_| WATCHES_MEMORY);
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let too_large = AtomicBool::new(false);
    let (ended, wait) = std::sync::mpsc::channel::<()>();
    let (watching, unwatch) = std::sync::mpsc::channel::<()>();
    let (copied, errors, late, watch) = std::thread::scope(|scope| {
        let watch = watched.map(|most| {
            let look = sampler();
            scope.spawn(move || watch_memory(leader, most, &unwatch, &*look))
        });
        let reader = scope.spawn({
            let ended = ended.clone();
            let too_large = &too_large;
            move || {
                let mut written = 0u64;
                let mut chunk = vec![0u8; 64 << 10];
                let result = loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) => break Ok(written),
                        Ok(n) if written + n as u64 > max => {
                            too_large.store(true, Ordering::SeqCst);
                            break Ok(written);
                        }
                        Ok(n) => match out.write_all(&chunk[..n]) {
                            Ok(()) => written += n as u64,
                            Err(e) => break Err(e),
                        },
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) => break Err(e),
                    }
                };
                let _ = ended.send(());
                result
            }
        });
        let errors = scope.spawn(move || {
            let mut kept = Vec::new();
            let mut stderr = stderr;
            let _ = (&mut stderr).take(16 << 10).read_to_end(&mut kept);
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            let _ = ended.send(());
            String::from_utf8_lossy(&kept).trim().to_string()
        });
        let deadline = std::time::Instant::now() + limit;
        let (mut late, mut halted, mut ended) = (false, false, 0);
        // Both pipes at their end, or a reason to stop git first.
        while ended < 2 {
            // A reader that gave up leaves git blocked on its full pipe.
            if too_large.load(Ordering::SeqCst) {
                break;
            }
            if stopped() {
                halted = true;
                break;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                late = true;
                break;
            }
            let tick = if bound.is_some() {
                left.min(STOP_TICK)
            } else {
                left
            };
            match wait.recv_timeout(tick) {
                Ok(()) => ended += 1,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if late || halted || too_large.load(Ordering::SeqCst) {
            stop(&mut child);
        }
        // The watch ends with the command.
        drop(watching);
        let watch = watch.map(|watch| watch.join().unwrap_or(Watched::Held));
        (reader.join(), errors.join(), (late, halted), watch)
    });
    let (late, halted) = late;
    let status = child.wait().map_err(|e| format!("git {shown}: {e}"))?;
    if too_large.load(Ordering::SeqCst) {
        return Ok(Ran::TooLarge);
    }
    if halted {
        return Err(STOPPED.into());
    }
    if late && by_bound {
        return Err(format!(
            "git {shown} on the deck's machine took longer than the {} s it had left",
            limit.as_secs()
        ));
    }
    if late {
        return Err(format!(
            "git {shown} on the deck's machine took longer than {} s",
            limit.as_secs()
        ));
    }
    let bytes = copied
        .map_err(|_| format!("git {shown}: its output could not be read"))?
        .map_err(|e| format!("git {shown}: its output could not be kept: {e}"))?;
    match watch {
        Some(Watched::Over(used)) => held.stopped_at = Some(used),
        Some(Watched::Unmeasured(why)) => held.unmeasured = Some(why),
        Some(Watched::Held) | None => {}
    }
    Ok(Ran::Done {
        ok: status.success() && held.stopped_at.is_none() && held.unmeasured.is_none(),
        bytes,
        stderr: errors.unwrap_or_default(),
        memory: held,
    })
}

/// Set `command`'s data limit (`RLIMIT_DATA`) to `bytes`, keeping a lower
/// limit the daemon has: whether `bytes` is the soft limit git gets, so an
/// allocation it cannot make can be the setting's doing. The limits are
/// read here, before the fork; a daemon whose limits cannot be read sets
/// none.
#[cfg(target_os = "linux")]
fn lower_data_limit(command: &mut std::process::Command, bytes: u64) -> bool {
    use std::os::unix::process::CommandExt as _;
    let mut now = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit(2) on this process, with a valid pointer to a stack
    // value.
    if unsafe { libc::getrlimit(libc::RLIMIT_DATA, &mut now) } != 0 {
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "substrate: the deck's own memory limit could not be read, so git reads work back without a per-process data limit"
        );
        return false;
    }
    let hard = bytes.min(now.rlim_max);
    let limit = libc::rlimit {
        rlim_cur: hard.min(now.rlim_cur),
        rlim_max: hard,
    };
    // SAFETY: the closure runs in the child between fork and exec, and makes
    // one setrlimit(2) call with a value it owns. POSIX does not list
    // setrlimit as async-signal-safe; on Linux, glibc's and musl's
    // setrlimit wrap the system call directly, taking no lock and
    // allocating nothing.
    unsafe {
        command.pre_exec(move || {
            if libc::setrlimit(libc::RLIMIT_DATA, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    limit.rlim_cur == bytes
}

/// Whether this system has the deck's watch on a git command's memory
/// ([`watch_memory`]).
const WATCHES_MEMORY: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// How a watch on a git command's memory ended.
enum Watched {
    /// No look the watch made saw the group past the limit or failed to
    /// read it. A peak between two looks, or before the first, is not seen,
    /// so this does not show that the command stayed within the limit.
    Held,
    /// Its processes together held this many bytes, past the limit, and the
    /// group was stopped.
    Over(u64),
    /// Their memory could not be read, for this reason, and the group was
    /// stopped.
    Unmeasured(String),
}

/// Look at the memory the process group `leader` leads holds, with `look`,
/// every [`MEMORY_TICK`] until `unwatch` ends, and stop the group once it is
/// past `most`. The leader is not reaped while this runs, so its id still
/// names the group.
fn watch_memory(
    leader: u32,
    most: u64,
    unwatch: &std::sync::mpsc::Receiver<()>,
    look: &(dyn Fn(u32) -> Look + Send + Sync),
) -> Watched {
    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = unwatch.recv_timeout(MEMORY_TICK) {
        // A look that fails ends the hold, so it stops git: it is not
        // counted as no memory (audit A27-2).
        let ended = match look(leader) {
            Ok(seen) => {
                let used = seen.iter().map(|(_, bytes)| bytes).sum::<u64>();
                (used > most).then_some(Watched::Over(used))
            }
            Err(why) => Some(Watched::Unmeasured(why)),
        };
        if let Some(ended) = ended {
            #[cfg(unix)]
            // SAFETY: kill(2) on the group the unreaped `leader` leads.
            unsafe {
                libc::kill(-(leader as libc::pid_t), libc::SIGKILL);
            }
            return ended;
        }
    }
    Watched::Held
}

/// The processes `listed` and `leader`, each once, with what `read` says
/// each holds. A process that is gone (`Ok(None)`) is left out; a listing
/// that failed, or a process whose memory could not be read, fails the look
/// (audit A27-2).
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn look_at(
    listed: Result<Vec<u32>, String>,
    leader: u32,
    mut read: impl FnMut(u32) -> Result<Option<u64>, String>,
) -> Look {
    let mut pids = vec![leader];
    for pid in listed? {
        if !pids.contains(&pid) {
            pids.push(pid);
        }
    }
    let mut seen = Vec::new();
    for pid in pids {
        if let Some(bytes) = read(pid)? {
            seen.push((pid, bytes));
        }
    }
    Ok(seen)
}

/// Whether reading a process's files failed because the process is gone.
#[cfg(target_os = "linux")]
fn gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
}

/// The memory the processes of the group `leader` leads hold: on Linux, the
/// anonymous memory resident of the leader and every process it started
/// (`RssAnon`).
#[cfg(target_os = "linux")]
pub(crate) fn group_memory(leader: u32) -> Look {
    look_at(group_of(leader), leader, anonymous)
}

/// `leader` and the processes it started, and theirs: from each thread's
/// `children`, or, where the kernel has no such file, every process whose
/// group `leader` leads. A process that is gone is left out; one whose
/// files cannot be read for another reason makes the listing fail.
#[cfg(target_os = "linux")]
fn group_of(leader: u32) -> Result<Vec<u32>, String> {
    let has_children =
        std::path::Path::new(&format!("/proc/{leader}/task/{leader}/children")).exists();
    if !has_children {
        return in_group(leader);
    }
    let unreadable = |pid: u32, e: std::io::Error| {
        format!("the processes git process {pid} started could not be listed: {e}")
    };
    let mut all = vec![leader];
    let mut next = 0;
    // Bounded: git starts a few processes, not hundreds.
    while next < all.len() && all.len() < 256 {
        let pid = all[next];
        next += 1;
        let threads = match std::fs::read_dir(format!("/proc/{pid}/task")) {
            Ok(threads) => threads,
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(unreadable(pid, e)),
        };
        for thread in threads {
            let thread = match thread {
                Ok(thread) => thread,
                Err(e) if gone(&e) => continue,
                Err(e) => return Err(unreadable(pid, e)),
            };
            let children = match std::fs::read_to_string(thread.path().join("children")) {
                Ok(children) => children,
                Err(e) if gone(&e) => continue,
                Err(e) => return Err(unreadable(pid, e)),
            };
            for child in children.split_whitespace().filter_map(|c| c.parse().ok()) {
                if !all.contains(&child) {
                    all.push(child);
                }
            }
        }
    }
    Ok(all)
}

/// Every process whose group `leader` leads, from `/proc/<pid>/stat`. A
/// process whose `stat` this user may not read is not one git started,
/// which runs as this user, and is passed over.
#[cfg(target_os = "linux")]
fn in_group(leader: u32) -> Result<Vec<u32>, String> {
    let unlisted =
        |e: std::io::Error| format!("the processes of git's group could not be listed: {e}");
    let mut all = vec![leader];
    for entry in std::fs::read_dir("/proc").map_err(unlisted)? {
        let entry = entry.map_err(unlisted)?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(e) if gone(&e) || e.kind() == std::io::ErrorKind::PermissionDenied => continue,
            Err(e) => return Err(unlisted(e)),
        };
        // After the command's name, which ends with the last `)`: its
        // state, its parent and its group.
        let group = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(2))
            .and_then(|g| g.parse::<u32>().ok());
        if group == Some(leader) && pid != leader {
            all.push(pid);
        }
    }
    Ok(all)
}

/// The anonymous memory resident of `pid`, in bytes: `None` once it is
/// gone, 0 for a process that has none (one that ended and is not reaped).
#[cfg(target_os = "linux")]
fn anonymous(pid: u32) -> Result<Option<u64>, String> {
    let status = match std::fs::read_to_string(format!("/proc/{pid}/status")) {
        Ok(status) => status,
        Err(e) if gone(&e) => return Ok(None),
        Err(e) => {
            return Err(format!(
                "the memory of git process {pid} could not be read: {e}"
            ));
        }
    };
    let Some(kb) = status
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:"))
    else {
        return Ok(Some(0));
    };
    kb.trim()
        .trim_end_matches("kB")
        .trim()
        .parse::<u64>()
        .map(|kb| Some(kb * 1024))
        .map_err(|_| format!("the memory of git process {pid} could not be read: {kb:?}"))
}

/// The memory the processes of the group `leader` leads hold: on macOS,
/// their physical footprints (`ri_phys_footprint`).
#[cfg(target_os = "macos")]
pub(crate) fn group_memory(leader: u32) -> Look {
    let mut pids = [0 as libc::pid_t; 256];
    // libproc answers a failed listing with 0, not -1, and leaves the
    // reason in errno, which it does not touch when the listing succeeds
    // (audit A28-1). So errno is cleared right before the call and read
    // right after it, with nothing between that could set it.
    // SAFETY: __error() is this thread's errno, valid to write; the buffer
    // is valid for its size in bytes, which is passed.
    let (listed, errno) = unsafe {
        *libc::__error() = 0;
        let listed = libc::proc_listpgrppids(
            leader as libc::pid_t,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as libc::c_int,
        );
        (listed, *libc::__error())
    };
    look_at(group_listing(listed, errno, &pids), leader, footprint)
}

/// The processes `proc_listpgrppids` listed in `pids`, from what it
/// answered (`listed`) and the `errno` read right after it (cleared before
/// it).
///
/// A positive count smaller than the buffer is a listing. libproc answers
/// a failed listing with 0 and the reason in `errno`. Zero with `errno`
/// still 0 is taken as a failed listing as well: the watch runs while git's
/// own process is not yet reaped, and by XNU's source the kernel keeps an
/// exited process in its group until it is reaped and lists such processes
/// too, so an empty answer is treated as accounting that is not available
/// rather than as a group with nothing in it. Taking an empty listing for an
/// answer would leave out every process git started, which is the case the
/// watch exists for (audit A28-1, review R28-1, audit A29-1).
///
/// A count that fills the whole buffer is taken as a failed listing too: the
/// kernel stops listing when the buffer is full, so members past it may have
/// been left out, and counting fewer processes than the group has would let
/// git past the setting unseen.
#[cfg(any(test, target_os = "macos"))]
fn group_listing(listed: i32, errno: i32, pids: &[i32]) -> Result<Vec<u32>, String> {
    let why = match usize::try_from(listed) {
        Ok(listed) if listed > 0 && listed < pids.len() => {
            return Ok(pids[..listed]
                .iter()
                .filter_map(|p| u32::try_from(*p).ok().filter(|p| *p > 0))
                .collect());
        }
        Ok(_) if listed > 0 => format!(
            "its buffer of {} is full, so some processes may be missing",
            pids.len()
        ),
        Ok(_) if errno == 0 => "it listed no process, not even git itself".to_string(),
        _ => std::io::Error::from_raw_os_error(errno).to_string(),
    };
    Err(format!(
        "the processes of git's group could not be listed: {why}"
    ))
}

/// The physical footprint of `pid`, in bytes; `None` once it is gone.
#[cfg(target_os = "macos")]
fn footprint(pid: u32) -> Result<Option<u64>, String> {
    // SAFETY: rusage_info_v2 is plain integers, for which zero is valid.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is a rusage_info_v2, which RUSAGE_INFO_V2 fills.
    let read = unsafe {
        libc::proc_pid_rusage(
            pid as libc::pid_t,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>(),
        )
    };
    if read == 0 {
        return Ok(Some(info.ri_phys_footprint));
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ESRCH) {
        Ok(None)
    } else {
        Err(format!(
            "the memory of git process {pid} could not be read: {e}"
        ))
    }
}

/// No watch on other systems.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn group_memory(_leader: u32) -> Look {
    Ok(Vec::new())
}

/// [`run_git`] with nothing on its stdin.
fn run(
    dir: &Path,
    args: &[&str],
    out: &mut (dyn std::io::Write + Send),
    max: u64,
    limit: Duration,
) -> Result<Ran, String> {
    run_git(dir, args, std::process::Stdio::null(), out, max, limit)
}

/// Stop `child` and, on Unix, the process group it leads. It is not reaped
/// yet, so its id still names that group.
fn stop(child: &mut std::process::Child) {
    #[cfg(unix)]
    // SAFETY: `kill(2)` on the group `process_group(0)` created, whose id is
    // the unreaped child's.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
}

/// What git printed for a question about the repository; `None` when it
/// answered with a failure (no such thing, or not a repository).
pub(super) fn read(dir: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let mut out = Vec::new();
    match run(dir, args, &mut out, 4 << 20, READ_LIMIT)? {
        Ran::Done { ok: true, .. } => Ok(Some(String::from_utf8_lossy(&out).trim().to_string())),
        Ran::Done { .. } => Ok(None),
        Ran::TooLarge => Err(format!("git {} printed too much", args.join(" "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_env::fixture_git;
    use spec::spec;
    use std::io::Read as _;

    fn git(dir: &Path, root: &Path, args: &[&str]) -> String {
        let out = fixture_git(dir, root).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A repository at `<root>/<name>` with one commit, its id.
    fn repo(root: &Path, name: &str) -> (PathBuf, String) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, root, &["init", "-q", "-b", "main"]);
        let id = commit(&dir, root, "one.txt", "one");
        (dir, id)
    }

    fn commit(dir: &Path, root: &Path, file: &str, text: &str) -> String {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, root, &["add", "-A"]);
        git(dir, root, &["commit", "-q", "-m", file]);
        git(dir, root, &["rev-parse", "HEAD"])
    }

    /// Scenario: The New agent form asks about a folder with no git repository, a repository with no commit, a clean one, one with one uncommitted file, and one with an untracked folder of two files beside it, from inside a subfolder. The form's line says the agent starts empty for the first two, nothing for the clean one, and how many files stay on the machine for the others.
    #[spec("substrate/work/004")]
    #[test]
    fn work_004_the_note_says_what_stays_behind() {
        let root = crate::test_temp::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let note = |dir: &Path| preview(dir).expect("git answers").note();
        let empty = Some("No git commit in this directory: the agent starts in an empty folder");
        let plain = root.join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(note(&plain).as_deref(), empty);
        let unborn = root.join("unborn");
        std::fs::create_dir(&unborn).unwrap();
        git(&unborn, &root, &["init", "-q", "-b", "main"]);
        assert_eq!(note(&unborn).as_deref(), empty);

        let (dir, _) = repo(&root, "project");
        assert_eq!(note(&dir), None);
        std::fs::write(dir.join("one.txt"), "changed").unwrap();
        assert_eq!(
            note(&dir).as_deref(),
            Some("Uncommitted changes stay on this machine (1 file)")
        );
        std::fs::create_dir(dir.join("new")).unwrap();
        std::fs::write(dir.join("new/a"), "a").unwrap();
        std::fs::write(dir.join("new/b"), "b").unwrap();
        assert_eq!(
            note(&dir.join("new")).as_deref(),
            Some("Uncommitted changes stay on this machine (3 files)"),
            "a subfolder's agent gets the whole repository"
        );
        let uncounted = ProjectPreview {
            checkout: true,
            uncommitted: None,
        };
        assert_eq!(
            uncounted.note().as_deref(),
            Some("Uncommitted changes stay on this machine")
        );
    }

    /// `dir` has the remote `url`, whose `main` is at `at`.
    fn with_remote(dir: &Path, root: &Path, url: &str, at: &str) {
        git(dir, root, &["remote", "add", "origin", url]);
        git(dir, root, &["update-ref", "refs/remotes/origin/main", at]);
    }

    fn checkout(dir: &Path, allow: &[&str]) -> CheckoutPlan {
        let allow: Vec<String> = allow.iter().map(|h| h.to_string()).collect();
        match plan(dir, DEFAULT_MAX_BUNDLE, &allow).expect("a plan") {
            Seed::Checkout(plan) => *plan,
            Seed::Empty(why) => panic!("no checkout: {why:?}"),
        }
    }

    /// The bundle's header: its prerequisites (`-<id>`) and its refs.
    fn header(plan: &mut CheckoutPlan) -> Vec<String> {
        let mut bytes = Vec::new();
        plan.bundle
            .as_mut()
            .expect("a bundle")
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(plan.spec.bundle, Some(bytes.len() as u64));
        let end = bytes.windows(2).position(|w| w == b"\n\n").unwrap();
        String::from_utf8_lossy(&bytes[..end])
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Scenario: A project's remote is read as a person's git has it: SSH in both spellings, HTTPS with and without a token in it, plain HTTP, or a folder on this machine. Each one the gateway can carry becomes an https:// URL with no user, password or port of SSH's in it, and a folder is not reachable from an actor.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_remote_is_rewritten_to_https_without_credentials() {
        let https = |url: &str, host: &str| ActorRemote::Https {
            url: url.into(),
            host: host.into(),
        };
        for (given, expected) in [
            (
                "git@github.com:o/r.git",
                https("https://github.com/o/r.git", "github.com"),
            ),
            (
                "github.com:o/r.git",
                https("https://github.com/o/r.git", "github.com"),
            ),
            (
                "ssh://git@git.example.com:2222/o/r.git",
                https("https://git.example.com/o/r.git", "git.example.com"),
            ),
            (
                "git+ssh://git@GitHub.com/o/r",
                https("https://github.com/o/r", "github.com"),
            ),
            (
                "https://github.com/o/r.git",
                https("https://github.com/o/r.git", "github.com"),
            ),
            (
                "https://me:ghp_secret@github.com/o/r.git",
                https("https://github.com/o/r.git", "github.com"),
            ),
            (
                "https://git.example.com:8443/o/r.git",
                https("https://git.example.com:8443/o/r.git", "git.example.com"),
            ),
            (
                "http://git.example.com/o/r.git",
                https("https://git.example.com/o/r.git", "git.example.com"),
            ),
            (
                "git://git.example.com/o/r.git",
                https("https://git.example.com/o/r.git", "git.example.com"),
            ),
            ("/srv/git/r.git", ActorRemote::Unreachable),
            ("../r.git", ActorRemote::Unreachable),
            ("./a:b", ActorRemote::Unreachable),
            ("file:///srv/git/r.git", ActorRemote::Unreachable),
            ("ext::sh -c whoami", ActorRemote::Unreachable),
            ("https://", ActorRemote::Unreachable),
            ("https://github.com/o/r\n.git", ActorRemote::Unreachable),
            ("https://-oProxy/o/r", ActorRemote::Unreachable),
            ("", ActorRemote::Unreachable),
        ] {
            assert_eq!(remote_for_actor(given), expected, "{given:?}");
        }
        let name = |url: Option<&str>| checkout_name(url, Path::new("/home/me/my work"));
        assert_eq!(name(Some("https://github.com/o/r.git")), "r");
        assert_eq!(name(Some("https://github.com/o/r/")), "r");
        assert_eq!(name(None), "my-work");
        assert_eq!(
            checkout_name(Some("https://h/o/..git"), Path::new("/")),
            "project"
        );
        assert_eq!(checkout_name(None, Path::new("/x/-rf")), "rf");
    }

    /// Scenario: A project's remote carries a person's credentials as its user and password, in its query or in its fragment, in each spelling git takes. None of them is in what the start sends the agent's host: its URL, its folder name and the rest.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_no_credential_of_a_remotes_url_is_sent() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        for (n, given) in [
            "https://me:s3cret@github.com/o/r.git",
            "https://github.com/o/r.git?access_token=s3cret",
            "https://github.com/o/r.git#s3cret",
            "https://s3cret@github.com/o/r.git?a=s3cret&b=s3cret#s3cret",
            "https://github.com/o/r.git/?access_token=s3cret/x",
            "http://github.com/o/r.git?access_token=s3cret",
            "ssh://me:s3cret@github.com/o/r.git?t=s3cret",
            "me@github.com:o/r.git?t=s3cret",
        ]
        .into_iter()
        .enumerate()
        {
            let (dir, pushed) = repo(&root, &format!("clone{n}"));
            with_remote(&dir, &root, given, &pushed);
            let Seed::Checkout(plan) = plan(&dir, DEFAULT_MAX_BUNDLE, &[]).unwrap() else {
                panic!("{given:?} gives a checkout");
            };
            let sent = serde_json::to_string(&plan.spec).unwrap();
            assert!(!sent.contains("s3cret"), "{given:?}: {sent}");
            let url = plan.spec.url.unwrap();
            let url = url.trim_end_matches('/');
            assert_eq!(url, "https://github.com/o/r.git", "{given:?}");
            assert_eq!(plan.spec.name, "r", "{given:?}");
        }
        // Nothing is left to clone once the query is gone.
        assert_eq!(
            remote_for_actor("https://github.com/?access_token=s3cret"),
            ActorRemote::Unreachable
        );
    }

    /// Scenario: A repository cloned from GitHub over SSH gets one more commit that was never pushed, and one uncommitted file. The plan clones the remote over HTTPS at that commit and branch, and its bundle holds just the unpushed commit; once the commit is pushed there is no bundle. The uncommitted file is in neither.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_only_the_commits_the_remote_lacks_are_bundled() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, pushed) = repo(&root, "clone");
        with_remote(&dir, &root, "git@github.com:o/r.git", &pushed);
        let local = commit(&dir, &root, "two.txt", "two");
        std::fs::write(dir.join("secret.env"), "KEY=1").unwrap();

        let mut plan = checkout(&dir, &["github.com"]);
        assert_eq!(plan.repo, dir);
        assert_eq!(plan.spec.url.as_deref(), Some("https://github.com/o/r.git"));
        assert_eq!(plan.spec.commit, local);
        assert_eq!(plan.spec.branch.as_deref(), Some("main"));
        assert_eq!(plan.spec.name, "r");
        assert_eq!(plan.spec.subdir, None);
        let head = header(&mut plan);
        assert!(
            head.iter().any(|l| l.starts_with(&format!("-{pushed}"))),
            "{head:?}"
        );
        assert!(head.contains(&format!("{local} HEAD")), "{head:?}");

        git(
            &dir,
            &root,
            &["update-ref", "refs/remotes/origin/main", &local],
        );
        let plan = checkout(&dir, &["github.com"]);
        assert!(plan.bundle.is_none());
        assert_eq!(plan.spec.bundle, None);
        assert_eq!(plan.spec.commit, local);
    }

    /// Scenario: A commit is on a second remote (a fork) and not on the one the checkout is cloned from. It is still sent, since the clone does not have it.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_commit_only_another_remote_has_is_bundled() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, pushed) = repo(&root, "clone");
        with_remote(&dir, &root, "https://github.com/o/r.git", &pushed);
        let local = commit(&dir, &root, "two.txt", "two");
        git(
            &dir,
            &root,
            &["remote", "add", "fork", "https://github.com/me/r.git"],
        );
        git(
            &dir,
            &root,
            &["update-ref", "refs/remotes/fork/main", &local],
        );
        let mut plan = checkout(&dir, &[]);
        assert_eq!(plan.spec.url.as_deref(), Some("https://github.com/o/r.git"));
        assert!(header(&mut plan).contains(&format!("{local} HEAD")));
        // The branch's own upstream is the remote the checkout comes from.
        git(&dir, &root, &["config", "branch.main.remote", "fork"]);
        let plan = checkout(&dir, &[]);
        assert_eq!(
            plan.spec.url.as_deref(),
            Some("https://github.com/me/r.git")
        );
        assert!(plan.bundle.is_none());
    }

    /// Scenario: A repository with no remote, and one whose remote is a folder on this machine, each go whole into the bundle, with nothing to clone.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_repository_no_actor_can_clone_is_bundled_whole() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, first) = repo(&root, "solo");
        let last = commit(&dir, &root, "two.txt", "two");
        let mut plan = checkout(&dir, &["github.com"]);
        assert_eq!(plan.spec.url, None);
        assert_eq!(plan.spec.name, "solo");
        let head = header(&mut plan);
        assert!(!head.iter().any(|l| l.starts_with('-')), "{head:?}");
        assert!(head.contains(&format!("{last} HEAD")));

        with_remote(&dir, &root, "/srv/git/r.git", &first);
        let mut plan = checkout(&dir, &["github.com"]);
        assert_eq!(plan.spec.url, None);
        assert!(!header(&mut plan).iter().any(|l| l.starts_with('-')));
    }

    /// Scenario: The commits to send are larger than the limit: the start is refused, naming the limit and the setting that raises it, and saying nothing was started.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_bundle_over_the_limit_is_refused() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, _) = repo(&root, "big");
        // 2.5 MiB, incompressible, so the bundle is about as large.
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .take(5 << 19)
        .collect();
        std::fs::write(dir.join("noise"), noise).unwrap();
        git(&dir, &root, &["add", "-A"]);
        git(&dir, &root, &["commit", "-q", "-m", "noise"]);
        let why = plan(&dir, 1 << 20, &[]).unwrap_err();
        assert!(
            why.contains("checkout.max_bundle") && why.contains("1 MiB") && why.contains("3 MiB"),
            "{why}"
        );
        assert!(plan(&dir, 4 << 20, &[]).is_ok(), "control: under the limit");
    }

    /// Scenario: The project's remote is on a host the agent's network does not allow. The start is refused at once, naming the host and the setting, instead of the clone failing minutes later; where nothing restricts the network the same plan is made.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_remote_the_network_refuses_is_named() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, pushed) = repo(&root, "clone");
        with_remote(&dir, &root, "git@git.example.com:o/r.git", &pushed);
        let allow = vec!["github.com".to_string()];
        let why = plan(&dir, DEFAULT_MAX_BUNDLE, &allow).unwrap_err();
        assert!(
            why.contains("git.example.com") && why.contains("git_hosts"),
            "{why}"
        );
        assert!(plan(&dir, DEFAULT_MAX_BUNDLE, &["*.example.com".to_string()]).is_ok());
        assert!(plan(&dir, DEFAULT_MAX_BUNDLE, &[]).is_ok());
    }

    /// Scenario: The branch follows a remote on a host the agent's network does not allow, and a later remote, a mirror, is on one it does. The checkout is cloned from the mirror, and only the commits the mirror lacks are bundled; where the network allows the branch's own remote, that one is still chosen.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_remote_the_network_allows_is_chosen_over_one_it_refuses() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, pushed) = repo(&root, "clone");
        with_remote(&dir, &root, "git@git.example.com:o/r.git", &pushed);
        git(
            &dir,
            &root,
            &["remote", "add", "mirror", "https://github.com/o/r.git"],
        );
        git(
            &dir,
            &root,
            &["update-ref", "refs/remotes/mirror/main", &pushed],
        );
        git(&dir, &root, &["config", "branch.main.remote", "origin"]);
        let local = commit(&dir, &root, "two.txt", "two");

        let mut plan = checkout(&dir, &["github.com"]);
        assert_eq!(plan.spec.url.as_deref(), Some("https://github.com/o/r.git"));
        let head = header(&mut plan);
        let basis = format!("-{pushed} ");
        assert!(head.iter().any(|l| l.starts_with(&basis)), "{head:?}");
        assert!(head.contains(&format!("{local} HEAD")), "{head:?}");

        let plan = checkout(&dir, &["git.example.com", "github.com"]);
        assert_eq!(
            plan.spec.url.as_deref(),
            Some("https://git.example.com/o/r.git")
        );
    }

    /// Scenario: The directory chosen is a folder inside a repository, a linked worktree of it, or on a detached HEAD: the plan names the folder to start in, the commit that worktree is at, and no branch. A folder that is not a repository, and a repository with no commit, give no checkout.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_where_the_agent_starts_follows_the_directory_chosen() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, first) = repo(&root, "mono");
        std::fs::create_dir_all(dir.join("pkg/a")).unwrap();
        let second = commit(&dir, &root, "pkg/a/f.txt", "f");
        let plan_of = |d: &Path| checkout(d, &[]);
        let inside = plan_of(&dir.join("pkg/a"));
        assert_eq!(inside.spec.subdir.as_deref(), Some("pkg/a"));
        assert_eq!(inside.repo, dir);
        assert_eq!(inside.spec.commit, second);

        let linked = root.join("linked");
        git(
            &dir,
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature/x",
                linked.to_str().unwrap(),
                &first,
            ],
        );
        let linked = plan_of(&linked);
        assert_eq!(linked.spec.commit, first);
        assert_eq!(linked.spec.branch.as_deref(), Some("feature/x"));

        git(&dir, &root, &["checkout", "-q", "--detach", &first]);
        let detached = plan_of(&dir);
        assert_eq!((detached.spec.branch, detached.spec.commit), (None, first));

        let plain = root.join("plain");
        std::fs::create_dir(&plain).unwrap();
        // The scratch base may itself be inside a checkout, so the control is
        // the outcome, not which repository a lookup could climb to.
        let none = |d: &Path| match plan(d, DEFAULT_MAX_BUNDLE, &[]).unwrap() {
            Seed::Empty(why) => why,
            Seed::Checkout(p) => panic!("{p:?}"),
        };
        assert_eq!(none(&plain), NoCheckout::NotGit);
        git(&plain, &root, &["init", "-q"]);
        assert_eq!(none(&plain), NoCheckout::NoCommit);
    }

    /// Git that waits for input which never comes, under `bound`, with a
    /// limit of its own far longer than the test: how it ended, and when.
    fn waiting_git(bound: &Bound) -> (Result<Ran, String>, std::time::Duration) {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, _) = repo(&root, "project");
        let (input, _held) = std::io::pipe().unwrap();
        let began = std::time::Instant::now();
        let ran = within(bound, || {
            run_git(
                &dir,
                &["index-pack", "--stdin"],
                input.into(),
                &mut Vec::new(),
                1 << 20,
                std::time::Duration::from_secs(300),
            )
        });
        (ran, began.elapsed())
    }

    /// Scenario: Git reads an agent's work back for a pane, and the pane closes while git waits. Git is stopped within a second, and a git command started for that pane afterwards is not run.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_git_reading_an_agents_work_ends_when_its_pane_closes() {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bound = Bound {
            stop: std::sync::Arc::clone(&stop),
            until: std::time::Instant::now() + std::time::Duration::from_secs(300),
        };
        let closing = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let (ran, took) = waiting_git(&bound);
        closing.join().unwrap();
        let why = ran.err().expect("it was stopped");
        assert!(why.contains("closed"), "{why}");
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
        let (again, took) = waiting_git(&bound);
        assert!(again.is_err() && took < std::time::Duration::from_secs(1));
    }

    /// Scenario: Git reads an agent's work back with less time left for the whole return than its own command's limit. It is stopped when the return's time is up, and says so.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_git_reading_an_agents_work_shares_the_returns_time() {
        let bound = Bound {
            stop: std::sync::Arc::default(),
            until: std::time::Instant::now() + std::time::Duration::from_millis(500),
        };
        let (ran, took) = waiting_git(&bound);
        let why = ran.err().expect("it ran out of time");
        assert!(why.contains("took longer"), "{why}");
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    }

    /// Scenario: Two returns are being read into the deck's repositories, the most at once. A third waits for a slot: it gives up when its pane closes, or when its time runs out, each saying why, and gets one as soon as another return ends.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_returns_read_in_at_once_are_limited_and_a_waiting_one_ends_with_its_pane() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};
        let slots = Slots::new(2);
        let first = slots.take().unwrap();
        let _second = slots.take().unwrap();
        let soon = |stop: &Arc<AtomicBool>, secs| Bound {
            stop: Arc::clone(stop),
            until: Instant::now() + Duration::from_secs(secs),
        };

        let asked = Instant::now();
        let late = within(&soon(&Arc::default(), 1), || slots.take().map(drop)).unwrap_err();
        assert!(late.contains("all the time this return had"), "{late}");
        assert!(
            asked.elapsed() >= Duration::from_millis(900),
            "{:?}",
            asked.elapsed()
        );
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );

        let stop = Arc::new(AtomicBool::new(false));
        let asked = Instant::now();
        let stopped = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::SeqCst);
            });
            within(&soon(&stop, 60), || slots.take().map(drop)).unwrap_err()
        });
        assert_eq!(stopped, STOPPED);
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );

        let asked = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(first);
            });
            within(&soon(&Arc::default(), 60), || slots.take()).expect("a slot once one ends");
        });
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );
    }

    /// The test process's own soft `RLIMIT_DATA`, lowered while this lives,
    /// as a daemon started under a lower limit has it.
    #[cfg(target_os = "linux")]
    struct InheritedData(libc::rlimit);

    #[cfg(target_os = "linux")]
    impl InheritedData {
        fn lower_to(soft: u64) -> Self {
            let mut now = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: getrlimit(2) and setrlimit(2) on this process, with
            // valid pointers to stack values.
            unsafe {
                assert_eq!(libc::getrlimit(libc::RLIMIT_DATA, &mut now), 0);
                let lower = libc::rlimit {
                    rlim_cur: soft,
                    rlim_max: now.rlim_max,
                };
                assert_eq!(libc::setrlimit(libc::RLIMIT_DATA, &lower), 0);
            }
            Self(now)
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for InheritedData {
        fn drop(&mut self) {
            // SAFETY: as above; the soft limit goes back to what it was,
            // which the unchanged hard limit allows.
            unsafe { libc::setrlimit(libc::RLIMIT_DATA, &self.0) };
        }
    }

    /// The soft and hard data limits a git that [`run_git_in_memory`] runs
    /// under `memory` has, as the shell its alias starts reads them.
    #[cfg(target_os = "linux")]
    fn data_limits_of_git(dir: &Path, memory: u64) -> (String, String) {
        let mut out = Vec::new();
        let ran = run_git_in_memory(
            dir,
            &["-c", "alias.limits=!cat /proc/self/limits", "limits"],
            std::process::Stdio::null(),
            &mut out,
            1 << 20,
            std::time::Duration::from_secs(30),
            Some(memory),
        )
        .unwrap();
        assert!(matches!(ran, Ran::Done { ok: true, .. }), "git failed");
        let text = String::from_utf8(out).unwrap();
        let line = text
            .lines()
            .find(|line| line.starts_with("Max data size"))
            .unwrap_or_else(|| panic!("{text}"));
        let mut fields = line["Max data size".len()..].split_whitespace();
        (
            fields.next().unwrap().to_string(),
            fields.next().unwrap().to_string(),
        )
    }

    /// Scenario: The daemon runs with a soft memory limit of its own that is lower than `checkout.import_memory`. The git that reads an agent's work back keeps that lower limit, and its hard limit is the setting, so the setting never raises a limit the daemon was started under (audit A26-3).
    #[cfg(target_os = "linux")]
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_git_reading_work_back_keeps_a_lower_memory_limit_the_daemon_has() {
        let root = crate::test_temp::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (dir, _) = repo(&root, "project");
        let mut now = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit(2) with a valid pointer to a stack value.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_DATA, &mut now) }, 0);
        let setting: u64 = now.rlim_max.min(8 << 30);
        let inherited = setting / 4 * 3;
        let (soft, hard) = {
            let _lower = InheritedData::lower_to(inherited);
            data_limits_of_git(&dir, setting)
        };
        assert_eq!(soft, inherited.to_string(), "the soft limit was raised");
        assert_eq!(hard, setting.to_string());
        let (soft, hard) = data_limits_of_git(&dir, setting);
        assert_eq!(
            (soft, hard),
            (setting.to_string(), setting.to_string()),
            "with nothing lower, both are the setting"
        );
    }

    /// Scenario: Git reads an agent's work back under `checkout.import_memory`, and the deck's watch cannot read how much memory git's processes hold (the listing or a reading fails on a process that is still there). The watch stops git at once rather than counting that as no memory, and the command says why the memory could not be read (audit A27-2).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_watch_that_cannot_read_gits_memory_stops_it() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (dir, _) = repo(&root, "project");
        let (input, _held) = std::io::pipe().unwrap();
        let failing: Sampler = std::sync::Arc::new(|leader| {
            Err(format!(
                "the memory of git process {leader} could not be read: injected"
            ))
        });
        let began = std::time::Instant::now();
        let ran = looking_with(failing, || {
            run_git_in_memory(
                &dir,
                &["index-pack", "--stdin"],
                input.into(),
                &mut Vec::new(),
                1 << 20,
                std::time::Duration::from_secs(10),
                Some(1 << 30),
            )
        });
        let took = began.elapsed();
        let Ok(Ran::Done { ok, memory, .. }) = ran else {
            panic!("git was not stopped by its watch: {:?}", ran.err());
        };
        assert!(!ok);
        let why = memory
            .unmeasured
            .expect("the watch says why it stopped git");
        assert!(why.contains("injected"), "{why}");
        assert_eq!(memory.stopped_at, None);
        assert!(took < std::time::Duration::from_secs(8), "{took:?}");
    }

    /// Scenario: The deck's watch looks at the processes of a git command reading work back. A process that ended between being listed and being read is left out; a process that is still there whose memory cannot be read, or a listing that fails, makes the whole look fail instead of counting as no memory. The leader is counted once, even when it is listed again (audit A27-2, review R27-3).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_look_at_gits_memory_leaves_out_a_process_that_is_gone_and_fails_on_one_it_cannot_read()
     {
        let read = |pid: u32| match pid {
            1 => Ok(Some(10)),
            2 => Ok(None),
            3 => Ok(Some(5)),
            _ => Err(format!(
                "the memory of git process {pid} could not be read: denied"
            )),
        };
        assert_eq!(
            look_at(Ok(vec![1, 2, 3, 3]), 1, read),
            Ok(vec![(1, 10), (3, 5)])
        );
        assert_eq!(look_at(Ok(vec![]), 1, read), Ok(vec![(1, 10)]));
        let denied = look_at(Ok(vec![1, 3, 4]), 1, read).unwrap_err();
        assert!(denied.contains("process 4"), "{denied}");
        let unlisted = look_at(Err("no listing".into()), 1, read).unwrap_err();
        assert!(unlisted.contains("no listing"), "{unlisted}");
    }

    /// Scenario: macOS answers how many processes are in git's group with a count and an error code. A count of zero is how a failed listing comes back, with the error code set (audit A28-1, review R28-1), and git's own process, which stays unreaped while the watch runs, is in its group by XNU's source, so zero with no error code is taken as a failed listing too. A positive count below the buffer's size is a listing (its zero entries dropped), while a count that fills the buffer, which may have left members out, and a negative count fail as well.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_listing_of_gits_group_that_lists_nothing_fails_the_look() {
        // EPERM and ENOMEM have these numbers on Linux, macOS and Windows.
        const EPERM: i32 = 1;
        const ENOMEM: i32 = 12;
        let pids = [7, 8, 9, 0, 0];
        assert_eq!(group_listing(2, 0, &pids), Ok(vec![7, 8]));
        assert_eq!(group_listing(3, EPERM, &pids), Ok(vec![7, 8, 9]));
        // The fourth entry is inside the count and is 0, so it is dropped.
        assert_eq!(group_listing(4, 0, &pids), Ok(vec![7, 8, 9]));
        // A count that fills the buffer, or names more than it holds, may
        // have left members out.
        for full in [5, 6] {
            let full = group_listing(full, 0, &pids).unwrap_err();
            assert!(full.contains("could not be listed"), "{full}");
            assert!(full.contains("buffer of 5 is full"), "{full}");
        }
        let denied = group_listing(0, EPERM, &pids).unwrap_err();
        assert!(denied.contains("could not be listed"), "{denied}");
        assert!(
            denied.contains(&std::io::Error::from_raw_os_error(EPERM).to_string()),
            "{denied}"
        );
        let short = group_listing(0, ENOMEM, &pids).unwrap_err();
        assert!(
            short.contains(&std::io::Error::from_raw_os_error(ENOMEM).to_string()),
            "{short}"
        );
        let empty = group_listing(0, 0, &pids).unwrap_err();
        assert!(empty.contains("could not be listed"), "{empty}");
        assert!(empty.contains("not even git itself"), "{empty}");
        let negative = group_listing(-1, EPERM, &pids).unwrap_err();
        assert!(negative.contains("could not be listed"), "{negative}");
    }
}
