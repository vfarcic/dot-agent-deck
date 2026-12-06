//! `cargo xtask docs-eval` (issue #2664): does the published documentation
//! answer what users ask?
//!
//! It builds the branch's docs site in-process (the same build as
//! `cargo xtask site`), then asks a cheap model (Claude Haiku by default) each
//! question of the committed set in `xtask/docs-eval/questions.toml`, with
//! only the agent-facing half of that built site in front of it (the `llms`
//! files and the Markdown pages, see [`agent_view`]): the model starts from
//! `llms.txt` and reads whatever pages it chooses with `Read`, `Glob` and
//! `Grep`. Each answer
//! is graded mechanically against the question's expected tokens, and the run
//! records the score, the files each answer read, the bytes its tools returned
//! and the tokens it spent.
//!
//! It reaches a real model on the developer's own credential, so it is
//! local-only like lane 2 (CLAUDE.md rule 5) and no workflow runs it.
//! `docs/develop/docs-eval.md` is the maintainer page.

pub mod agent;
pub mod grade;
pub mod questions;
pub mod report;
pub mod transcript;

#[cfg(test)]
mod regression_tests;

#[cfg(test)]
mod security_tests;

/// A temporary directory made mode 0700 explicitly, whatever the umask: a
/// work base under it must pass the ancestor checks in [`prepare_base`],
/// which refuse a group-writable parent such as a `tempdir` made under a
/// `0002` umask.
#[cfg(test)]
fn private_tempdir() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    tmp
}

use agent::AuthChoice;
use report::{PageSize, QuestionResult, Report, RunInfo};
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use xtask_site::published_docs;

/// The committed question set, relative to the workspace root.
pub const QUESTIONS: &str = "xtask/docs-eval/questions.toml";

const USAGE: &str = "usage: cargo xtask docs-eval [--filter <page-or-id>]... [--concurrency <n>] \
[--timeout <secs>] [--model <model>] [--out <dir>] [--work-dir <dir>] [--keep-work] \
[--auth auto|oauth|api-key] [--questions <file>] [--source <checkout>] [--require-score <pct>] [--list]

Asks a model the committed docs questions with only the branch's built docs site
in front of it, and grades the answers. Reaches a real model on your own
credential: local-only, never run in CI. See docs/develop/docs-eval.md.

  --filter <f>       only questions whose id or page starts with <f> (repeatable)
  --concurrency <n>  questions in flight at once (default 4)
  --timeout <secs>   per-question limit on the whole run, exit and output included; a run
                     past it is killed with its process group and graded wrong (default 300,
                     at most 86400)
  --model <model>    the claude --model value (default haiku)
  --out <dir>        where results.json, summary.md and transcripts/ go
                     (default target/docs-eval/<timestamp>)
  --work-dir <dir>   the base under which each run makes a fresh private directory for the
                     site and the isolated HOME; must be outside the checkout, not on a tmpfs,
                     owned by you, not group- or other-writable, and not a symlink (created
                     mode 0700 when missing; default /var/tmp/dad-docs-eval-<user>)
  --keep-work        keep the run's built site afterwards (the credential HOME is removed
                     either way)
  --auth <a>         auto (default: your Claude Code login, else ANTHROPIC_API_KEY),
                     oauth, or api-key
  --questions <f>    another question file (default xtask/docs-eval/questions.toml)
  --source <dir>     build the site from another checkout's docs/ (default: this checkout)
  --require-score <pct>
                     exit non-zero when fewer than <pct> percent of the questions pass
  --list             print the selected questions and exit, without a model

Exits non-zero when any question's run errored, timed out or lost its transcript, when
the run was cancelled (Ctrl+C or SIGTERM), or when the score is below --require-score;
results.json and summary.md are written first.";

/// The largest `--timeout`, in seconds: a day. Anything longer is a typo, and
/// an unbounded value could overflow the deadline arithmetic.
pub const MAX_TIMEOUT_SECS: u64 = 86_400;

/// Parsed command line.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub filters: Vec<String>,
    pub concurrency: usize,
    pub timeout: Duration,
    pub model: String,
    pub out: Option<PathBuf>,
    pub work_dir: Option<PathBuf>,
    pub keep_work: bool,
    pub auth: AuthChoice,
    pub questions: Option<PathBuf>,
    /// A checkout whose `docs/` the site is built from instead of this one's.
    pub source: Option<PathBuf>,
    /// The lowest passing score, in percent, that still exits successfully.
    pub require_score: Option<f64>,
    pub list: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            filters: Vec::new(),
            concurrency: 4,
            timeout: Duration::from_secs(300),
            model: "haiku".into(),
            out: None,
            work_dir: None,
            keep_work: false,
            auth: AuthChoice::Auto,
            questions: None,
            source: None,
            require_score: None,
            list: false,
        }
    }
}

/// Parse the arguments after `docs-eval`. `Ok(None)` is `--help`.
pub fn parse_args(args: &[String]) -> Result<Option<Options>, String> {
    let mut o = Options::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--filter" => o.filters.push(value("--filter")?),
            "--concurrency" => {
                o.concurrency = value("--concurrency")?
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("--concurrency needs a positive number")?;
            }
            "--timeout" => {
                let secs: u64 = value("--timeout")?
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_TIMEOUT_SECS).contains(n))
                    .ok_or_else(|| {
                        format!("--timeout needs a number of seconds from 1 to {MAX_TIMEOUT_SECS}")
                    })?;
                o.timeout = Duration::from_secs(secs);
            }
            "--model" => o.model = value("--model")?,
            "--out" => o.out = Some(PathBuf::from(value("--out")?)),
            "--work-dir" => o.work_dir = Some(PathBuf::from(value("--work-dir")?)),
            "--keep-work" => o.keep_work = true,
            "--auth" => {
                o.auth = match value("--auth")?.as_str() {
                    "auto" => AuthChoice::Auto,
                    "oauth" => AuthChoice::OAuth,
                    "api-key" => AuthChoice::ApiKey,
                    other => {
                        return Err(format!("--auth {other:?}: expected auto, oauth or api-key"));
                    }
                }
            }
            "--questions" => o.questions = Some(PathBuf::from(value("--questions")?)),
            "--source" => o.source = Some(PathBuf::from(value("--source")?)),
            "--require-score" => {
                let pct: f64 = value("--require-score")?
                    .parse()
                    .ok()
                    .filter(|p: &f64| p.is_finite() && (0.0..=100.0).contains(p))
                    .ok_or("--require-score needs a percentage from 0 to 100")?;
                o.require_score = Some(pct);
            }
            "--list" => o.list = true,
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    Ok(Some(o))
}

/// `cargo xtask docs-eval` entry point. `root` is the workspace root.
pub fn run(root: &Path, args: &[String]) -> ExitCode {
    let options = match parse_args(args) {
        Ok(Some(o)) => o,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("xtask docs-eval: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run_with(root, &options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask docs-eval: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_with(root: &Path, o: &Options) -> Result<(), String> {
    let questions_path = o.questions.clone().unwrap_or_else(|| root.join(QUESTIONS));
    let text = std::fs::read_to_string(&questions_path)
        .map_err(|e| format!("cannot read {}: {e}", questions_path.display()))?;
    let all = questions::parse(&text)?;
    // The docs graded: this checkout's, or `--source`'s.
    let source = o.source.clone().unwrap_or_else(|| root.to_path_buf());
    let docs_dir = source.join("docs");
    let pages = published_docs::read(&docs_dir).map_err(|e| e.to_string())?;
    let slugs: Vec<String> = pages.iter().map(|p| p.slug.clone()).collect();
    if let Err(e) = questions::check_coverage(&all, &slugs) {
        eprintln!("docs-eval: warning: the question set and docs/published.toml disagree:\n{e}");
    }
    let selected: Vec<questions::Question> = all
        .into_iter()
        .filter(|q| questions::selected(q, &o.filters))
        .collect();
    if selected.is_empty() {
        return Err("no question matches the filter".into());
    }
    let questions_total = selected.len();
    if o.list {
        for q in &selected {
            println!("{}\t{}\t{}", q.id, q.page, q.question);
        }
        return Ok(());
    }

    let started = chrono::Utc::now();
    let stamp = started.format("%Y%m%dT%H%M%SZ").to_string();
    let out = o
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/docs-eval").join(&stamp));
    let base = o.work_dir.clone().unwrap_or_else(default_work_base);
    if source != root && absolute(&base).starts_with(absolute(&source)) {
        return Err(format!(
            "--work-dir {} is inside the --source checkout; the model would see its CLAUDE.md",
            base.display()
        ));
    }
    check_platform_mount(&base)?;
    install_cancellation();
    let cancelled = &CANCELLED;

    // The site the model reads, built in memory from the docs graded; only
    // its agent-facing half is written out (see `agent_view`).
    let provenance = SourceSnapshot::capture(|| git_state(&source));
    let config = xtask_site::SiteConfig::from_workspace(&source);
    let site = xtask_site::build(&config)?;
    let base_url = config.base_url.as_str();
    let (page_sizes, published_bytes) = page_sizes(&site, &pages);
    let transcripts = out.join("transcripts");

    let auth = Cell::new(None);
    let mut results = Vec::new();
    with_workspace(
        &base,
        root,
        &out,
        o.keep_work,
        || which("claude").ok_or_else(|| "the `claude` CLI is not on PATH".to_string()),
        |home| {
            if cancelled.load(Ordering::SeqCst) {
                return Err("cancelled before the credential was copied".into());
            }
            auth.set(Some(agent::seed_home(home, o.auth)?));
            Ok(())
        },
        |claude, site_dir, home| {
            let auth = auth.get().ok_or("no credential was seeded")?;
            if cancelled.load(Ordering::SeqCst) {
                return Err("cancelled before the first question".into());
            }
            std::fs::create_dir_all(&transcripts)
                .map_err(|e| format!("cannot create {}: {e}", transcripts.display()))?;
            write_agent_view(&site, site_dir)?;
            let site_dir = site_dir.canonicalize().map_err(|e| e.to_string())?;
            println!(
                "docs-eval: {} question(s), model {}, {} at a time, {:?} auth, site {}, results {}",
                selected.len(),
                o.model,
                o.concurrency,
                auth,
                site_dir.display(),
                out.display()
            );
            results = ask_all(
                selected,
                o,
                claude,
                &site_dir,
                home,
                auth,
                base_url,
                &transcripts,
                cancelled,
            );
            Ok(())
        },
    )?;

    let (commit, dirty, source_changed) = provenance.finish();
    let mut report = Report::new(
        RunInfo {
            started: started.to_rfc3339(),
            model: o.model.clone(),
            commit,
            docs_dirty: dirty,
        },
        results,
        &slugs,
        page_sizes,
        published_bytes,
    );
    report.source_changed = source_changed;
    if source_changed {
        eprintln!(
            "docs-eval: warning: the HEAD or the dirty state of docs/ in {} observed at the end \
             differs from what was observed before the site was built; do not use this run as \
             before/after evidence",
            source.display()
        );
    }
    conclude(
        &report,
        &out,
        o.require_score,
        cancelled.load(Ordering::SeqCst),
        questions_total,
    )
}

/// Write the reports, then decide the run's result: a cancellation error when
/// `cancelled` (naming the reports, or why they could not be written), else a
/// write failure, else [`check_report`]'s verdict. "wrote" is printed only
/// after both reports were written.
fn conclude(
    report: &Report,
    out: &Path,
    require_score: Option<f64>,
    cancelled: bool,
    questions_total: usize,
) -> Result<(), String> {
    let written = write_reports(report, out);
    println!("{}", report.score_line());
    if written.is_ok() {
        println!("docs-eval: wrote {}", out.display());
    }
    if cancelled {
        let reports = match &written {
            Ok(()) => format!("partial reports in {}", out.display()),
            Err(e) => format!("the partial reports could not be written: {e}"),
        };
        return Err(format!(
            "cancelled by SIGINT or SIGTERM with {} of {} question(s) recorded; the running \
             agents were killed and the credential HOME removed ({reports})",
            report.total, questions_total,
        ));
    }
    written?;
    check_report(report, out, require_score)
}

/// Set by SIGINT or SIGTERM once [`install_cancellation`] has run. The signal
/// handler only stores into it; the workers poll it, stop taking questions,
/// kill and reap their running agent's process group, and the ordinary
/// return path then removes the credential HOME.
static CANCELLED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_cancel_signal(_signal: libc::c_int) {
    // Async-signal-safe: a lock-free atomic store and nothing else.
    CANCELLED.store(true, Ordering::SeqCst);
}

/// Route SIGINT and SIGTERM to [`CANCELLED`]. `SA_RESETHAND` restores the
/// default action after the first one, so a second Ctrl+C ends the process at
/// once (and then cleanup cannot be promised). Not installed on other
/// platforms, where Ctrl+C ends the process without cleanup.
fn install_cancellation() {
    #[cfg(unix)]
    {
        // SAFETY: the handler only performs an atomic store, which is
        // async-signal-safe; the sigaction struct is zero-initialised and its
        // mask emptied before use.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_cancel_signal as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_RESETHAND;
            libc::sigemptyset(&mut action.sa_mask);
            for signal in [libc::SIGINT, libc::SIGTERM] {
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }
}

/// Ask every question in `selected`, `o.concurrency` at a time, writing each
/// transcript into `transcripts` as it finishes. A worker stops taking
/// questions once it observes `cancelled` before taking the next one; a run
/// already started, or started just as the flag was set, is killed when it
/// next polls the flag (see [`agent::run_claude_cancellable`]).
#[allow(clippy::too_many_arguments)]
fn ask_all(
    selected: Vec<questions::Question>,
    o: &Options,
    claude: &Path,
    site_dir: &Path,
    home: &Path,
    auth: agent::Auth,
    base_url: &str,
    transcripts: &Path,
    cancelled: &AtomicBool,
) -> Vec<QuestionResult> {
    let total = selected.len();
    let queue = Arc::new(Mutex::new(selected.into_iter().collect::<VecDeque<_>>()));
    let results = Arc::new(Mutex::new(Vec::<QuestionResult>::new()));
    std::thread::scope(|s| {
        for _ in 0..o.concurrency.min(total) {
            let queue = Arc::clone(&queue);
            let results = Arc::clone(&results);
            s.spawn(move || {
                loop {
                    if cancelled.load(Ordering::SeqCst) {
                        break;
                    }
                    let Some(q) = queue.lock().expect("queue lock").pop_front() else {
                        break;
                    };
                    let run = agent::run_claude_cancellable(
                        claude,
                        site_dir,
                        home,
                        auth,
                        &o.model,
                        &agent::prompt(&q.question, base_url),
                        o.timeout,
                        cancelled,
                    );
                    let result = record_run(&q, &run, site_dir, transcripts, |path, text| {
                        std::fs::write(path, text)
                    });
                    let mut done = results.lock().expect("results lock");
                    done.push(result);
                    let r = done.last().expect("just pushed");
                    println!(
                        "[{}/{total}] {} {} ({} file(s), {} tokens{}, {} bytes, {:.0}s){}",
                        done.len(),
                        if r.correct { "PASS" } else { "FAIL" },
                        r.id,
                        r.files_read.len(),
                        r.usage.total(),
                        if r.usage_incomplete {
                            " (incomplete)"
                        } else {
                            ""
                        },
                        r.bytes_read,
                        run.duration.as_secs_f64(),
                        r.error
                            .as_ref()
                            .map(|e| format!(" — {e}"))
                            .unwrap_or_default()
                    );
                }
            });
        }
    });
    std::mem::take(&mut *results.lock().expect("results lock"))
}

/// Write one run's raw transcript (`<id>.jsonl`) and, when it has any, its
/// stderr (`<id>.stderr`) with `write`, then grade it. Both writes are
/// attempted; a failed one keeps the grade but is added to the result's
/// `error`, so the report shows it and the run exits non-zero: a release-gate
/// run must not pass without the evidence it promises.
fn record_run(
    q: &questions::Question,
    run: &agent::Run,
    site: &Path,
    transcripts: &Path,
    mut write: impl FnMut(&Path, &str) -> std::io::Result<()>,
) -> QuestionResult {
    let mut lost = Vec::new();
    let mut attempt = |path: PathBuf, text: &str| {
        if let Err(e) = write(&path, text) {
            lost.push(format!("cannot write {}: {e}", path.display()));
        }
    };
    attempt(transcripts.join(format!("{}.jsonl", q.id)), &run.stdout);
    if !run.stderr.trim().is_empty() {
        attempt(transcripts.join(format!("{}.stderr", q.id)), &run.stderr);
    }
    let mut result = grade_run(q, run, site);
    if !lost.is_empty() {
        let lost = lost.join("; ");
        result.error = Some(match result.error.take() {
            Some(e) => format!("{e}; {lost}"),
            None => lost,
        });
    }
    result
}

/// Run `run` in a fresh private directory of its own under `base`, holding
/// `site/` and a credential `home/`, and clean up after it.
///
/// - Refused before anything is created: a `base` inside `checkout` (Claude
///   Code would read the checkout's `CLAUDE.md` from above the site), and a
///   symlink at `base/home` or `base/site` (the layout before runs got their
///   own directory; it is not followed).
/// - `resolve` finds the prerequisites (the `claude` CLI) before any
///   credential is copied; its error is returned as is.
/// - `base` itself is created mode 0700 when missing. On Unix, before any
///   credential is copied, it must be a real directory (not a symlink), owned
///   by the effective user and not group- or other-writable, and each
///   directory above its canonical path must be owned by root or the
///   effective user and, if group- or other-writable, sticky (`/var/tmp`).
///   Otherwise another local user (a member of a shared group included) could
///   rename the base or the run directory and swap in a tree or a symlink of
///   their own, turning the cleanup below into a deletion elsewhere.
/// - `base` is canonicalised once, and the checks, the allocation and the
///   cleanup all use that path, so a symlink in an intermediate component of
///   the supplied path is resolved once and not followed again.
/// - The run directory is `base/run-<time>-<pid>-<n>`, created with
///   `create_dir` so two invocations never share one, mode 0700.
/// - `seed` writes the credential into `home`; `run` gets the resolved CLI,
///   `site` and `home`.
/// - Afterwards `home` is removed, and unless `keep_work` the whole run
///   directory is too, on success, on a returned error and when `seed` or
///   `run` panics (a drop guard); a removal failure is returned (or, while
///   unwinding, printed). A process killed outright (SIGKILL, power loss)
///   runs no cleanup and can leave the run directory behind. The removal
///   targets only the run's own directory, so unrelated files under `base`,
///   and an `out` directory there, survive.
pub fn with_workspace<R, S, F>(
    base: &Path,
    checkout: &Path,
    out: &Path,
    keep_work: bool,
    resolve: R,
    seed: S,
    run: F,
) -> Result<(), String>
where
    R: FnOnce() -> Result<PathBuf, String>,
    S: FnOnce(&Path) -> Result<(), String>,
    F: FnOnce(&Path, &Path, &Path) -> Result<(), String>,
{
    with_workspace_owner(base, checkout, out, keep_work, resolve, seed, run, |path| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            path.symlink_metadata()
                .map(|m| m.uid())
                .map_err(|e| e.to_string())
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Ok(0)
        }
    })
}

/// [`with_workspace`] with the owner lookup for `base` injected, so a test can
/// present a foreign owner without `chown`. `owner` is called once, with
/// `base`, after `base` exists and before any credential is copied.
#[allow(clippy::too_many_arguments)]
fn with_workspace_owner<R, S, F>(
    base: &Path,
    checkout: &Path,
    out: &Path,
    keep_work: bool,
    resolve: R,
    seed: S,
    run: F,
    owner: impl FnOnce(&Path) -> Result<u32, String>,
) -> Result<(), String>
where
    R: FnOnce() -> Result<PathBuf, String>,
    S: FnOnce(&Path) -> Result<(), String>,
    F: FnOnce(&Path, &Path, &Path) -> Result<(), String>,
{
    if absolute(base).starts_with(absolute(checkout)) {
        // Claude Code discovers CLAUDE.md files in the directories above its
        // working directory, so a site inside the checkout would put the
        // project's own instructions in front of the model.
        return Err(format!(
            "--work-dir {} is inside the checkout; the model would see its CLAUDE.md",
            base.display()
        ));
    }
    for name in ["home", "site"] {
        let path = base.join(name);
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(format!(
                "{} is a symlink; refusing to use a work dir that holds one",
                path.display()
            ));
        }
    }
    let cli = resolve()?;
    // Everything from here on uses the canonical path the checks ran on, so a
    // symlink in an intermediate component of `base` that its owner later
    // repoints cannot redirect allocation or cleanup.
    let base = prepare_base(base, owner)?;
    let dir = allocate_run_dir(&base)?;
    let mut guard = RunDirGuard {
        home: dir.join("home"),
        site: dir.join("site"),
        dir,
        out: out.to_path_buf(),
        keep_work,
        armed: true,
    };
    let (site, home) = (guard.site.clone(), guard.home.clone());
    let result = make_private_dir(&site)
        .and_then(|()| make_private_dir(&home))
        .and_then(|()| seed(&home))
        .and_then(|()| run(&cli, &site, &home));
    let cleanup = guard.clean();
    match (result, cleanup.is_empty()) {
        (Err(e), true) => Err(e),
        (Err(e), false) => Err(format!("{e}; {}", cleanup.join("; "))),
        (Ok(()), true) => Ok(()),
        (Ok(()), false) => Err(cleanup.join("; ")),
    }
}

/// Removes a run's credential HOME, and unless `keep_work` its whole run
/// directory, when [`RunDirGuard::clean`] is called or, failing that, when it
/// is dropped (a panic unwinding through [`with_workspace`]).
struct RunDirGuard {
    dir: PathBuf,
    site: PathBuf,
    home: PathBuf,
    out: PathBuf,
    keep_work: bool,
    armed: bool,
}

impl RunDirGuard {
    /// Clean up now and say what could not be removed.
    fn clean(&mut self) -> Vec<String> {
        self.armed = false;
        let mut problems = Vec::new();
        if let Err(e) = std::fs::remove_dir_all(&self.home)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            problems.push(format!(
                "cannot remove the credential HOME {}: {e}",
                self.home.display()
            ));
        }
        if !self.keep_work {
            if absolute(&self.out).starts_with(absolute(&self.dir)) {
                problems.push(format!(
                    "kept {} because the results are inside it",
                    self.dir.display()
                ));
            } else if let Err(e) = std::fs::remove_dir_all(&self.dir) {
                problems.push(format!("cannot remove {}: {e}", self.dir.display()));
            }
        }
        problems
    }
}

impl Drop for RunDirGuard {
    fn drop(&mut self) {
        if self.armed {
            for problem in self.clean() {
                eprintln!("docs-eval: {problem}");
            }
        }
    }
}

/// Create `base` (mode 0700, missing parents 0700 too) when it does not
/// exist, then refuse it unless it is safe to put a credential under; see
/// [`with_workspace`] for the rules. `owner` reports `base`'s owner uid.
/// Returns `base` canonicalised: the checks run on that path, and the caller
/// allocates and cleans up through it rather than through `base`.
fn prepare_base(
    base: &Path,
    owner: impl FnOnce(&Path) -> Result<u32, String>,
) -> Result<PathBuf, String> {
    if let Err(e) = base.symlink_metadata() {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(format!("cannot inspect {}: {e}", base.display()));
        }
        if let Some(parent) = base.parent().filter(|p| !p.as_os_str().is_empty()) {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        match make_private_dir(base) {
            Ok(()) => {}
            // Someone created it meanwhile: the checks below decide.
            Err(_) if base.symlink_metadata().is_ok() => {}
            Err(e) => return Err(e),
        }
    }
    let meta = base
        .symlink_metadata()
        .map_err(|e| format!("cannot inspect {}: {e}", base.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "the work dir {} is a symlink; pass a real directory",
            base.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!(
            "the work dir {} is not a directory",
            base.display()
        ));
    }
    let canonical = base
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", base.display()))?;
    let uid = owner(base)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // The canonical path must name the directory just inspected; it has
        // no symlink in it, so every check below is about that directory.
        let resolved = canonical
            .symlink_metadata()
            .map_err(|e| format!("cannot inspect {}: {e}", canonical.display()))?;
        if !resolved.is_dir() || (resolved.dev(), resolved.ino()) != (meta.dev(), meta.ino()) {
            return Err(format!(
                "the work dir {} changed while it was being checked; try again",
                base.display()
            ));
        }
        // SAFETY: geteuid takes no arguments and cannot fail.
        let me = unsafe { libc::geteuid() };
        if uid != me {
            return Err(format!(
                "the work dir {} is owned by uid {uid}, not by you (uid {me}); pass a \
                 --work-dir of your own",
                base.display()
            ));
        }
        let mode = resolved.permissions().mode() & 0o7777;
        if mode & 0o022 != 0 {
            return Err(format!(
                "the work dir {} is group- or other-writable (mode {mode:o}); run `chmod 700 {}` \
                 or pass another --work-dir",
                base.display(),
                base.display()
            ));
        }
        check_ancestors(base, &canonical, me)?;
    }
    #[cfg(not(unix))]
    let _ = uid;
    Ok(canonical)
}

/// Refuse a `base` with a directory above its canonical path that another
/// user could rename entries in: one owned by neither root nor `me`, or one
/// that is group- or other-writable without the sticky bit. A shared group
/// is not trusted: any member could rename the base and put their own tree in
/// its place.
#[cfg(unix)]
fn check_ancestors(base: &Path, canonical: &Path, me: u32) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    for dir in canonical.ancestors().skip(1) {
        let meta = dir
            .symlink_metadata()
            .map_err(|e| format!("cannot inspect {}: {e}", dir.display()))?;
        let mode = meta.permissions().mode();
        let foreign = meta.uid() != 0 && meta.uid() != me;
        let unprotected = mode & 0o022 != 0 && mode & 0o1000 == 0;
        if foreign || unprotected || !meta.is_dir() {
            return Err(format!(
                "the work dir {} sits under {} (owner uid {}, mode {:o}), where another user \
                 could replace it; pass a --work-dir under a directory only you or root can \
                 change (not group-writable), or under a sticky one such as /var/tmp",
                base.display(),
                dir.display(),
                meta.uid(),
                mode & 0o7777
            ));
        }
    }
    Ok(())
}

/// Create a new, uniquely named run directory under `base`.
fn allocate_run_dir(base: &Path) -> Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("run-{stamp}-{}-{n}", std::process::id()));
        match make_private_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(_) if dir.symlink_metadata().is_ok() => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Create `dir`, which must not exist yet, readable by its owner only.
fn make_private_dir(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))
}

/// Write `results.json` and `summary.md` into `out`, then fail when any
/// question's run errored, timed out, was cancelled or lost its transcript (even one graded correct), or when the
/// score is below `require_score` percent. Wrong answers alone, with no
/// threshold, are not a failure: the score is the result.
pub fn write_and_check(
    report: &Report,
    out: &Path,
    require_score: Option<f64>,
) -> Result<(), String> {
    write_reports(report, out)?;
    check_report(report, out, require_score)
}

/// Write `results.json` and `summary.md` into `out`, creating it.
fn write_reports(report: &Report, out: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let json = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    let results = out.join("results.json");
    std::fs::write(&results, json)
        .map_err(|e| format!("cannot write {}: {e}", results.display()))?;
    let summary = out.join("summary.md");
    std::fs::write(&summary, report.markdown())
        .map_err(|e| format!("cannot write {}: {e}", summary.display()))
}

/// The gate [`write_and_check`] applies once the reports are written.
fn check_report(report: &Report, out: &Path, require_score: Option<f64>) -> Result<(), String> {
    let mut problems = Vec::new();
    if report.errors > 0 {
        problems.push(format!(
            "{} question run(s) errored, timed out, were cancelled or lost an artifact",
            report.errors
        ));
    }
    if let Some(required) = require_score {
        let score = report.score_percent();
        if score < required {
            problems.push(format!(
                "the score {score:.1}% is below the required {required}%"
            ));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} (reports in {})",
            problems.join("; "),
            out.display()
        ))
    }
}

/// Refuse a work dir on a RAM-backed filesystem (`tmpfs` or `ramfs`), given
/// the Linux mount table `mountinfo` (`/proc/self/mountinfo`'s format):
/// whatever occupies it occupies memory (CLAUDE.md rule 14). The deepest mount
/// point containing `path`, compared by whole path components, decides; at
/// equal depth the later line, which is mounted on top, wins. `path` should be
/// absolute and canonical.
pub fn check_work_mount(path: &Path, mountinfo: &str) -> Result<(), String> {
    let mut deepest: Option<(PathBuf, &str)> = None;
    for line in mountinfo.lines() {
        let Some((fields, rest)) = line.split_once(" - ") else {
            continue;
        };
        let Some(mount_point) = fields.split(' ').nth(4) else {
            continue;
        };
        let fs_type = rest.split(' ').next().unwrap_or("");
        let mount_point = PathBuf::from(unescape_mount_field(mount_point));
        let depth = mount_point.components().count();
        if path.starts_with(&mount_point)
            && deepest
                .as_ref()
                .is_none_or(|(d, _)| depth >= d.components().count())
        {
            deepest = Some((mount_point, fs_type));
        }
    }
    match deepest {
        Some((mount_point, fs_type)) if fs_type == "tmpfs" || fs_type == "ramfs" => Err(format!(
            "the work dir {} is on a {fs_type} (mounted at {}), which holds it in memory; pass a \
             disk-backed --work-dir such as /var/tmp/dad-docs-eval-$USER",
            path.display(),
            mount_point.display()
        )),
        _ => Ok(()),
    }
}

/// A mountinfo field with its octal escapes (`\040` for a space, `\011`,
/// `\012`, `\134`) decoded.
fn unescape_mount_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let code =
                (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(code);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// [`check_work_mount`] against this machine's mount table, on Linux; other
/// platforms have no `/proc/self/mountinfo` and are not checked.
fn check_platform_mount(path: &Path) -> Result<(), String> {
    if cfg!(target_os = "linux")
        && let Ok(mountinfo) = std::fs::read_to_string("/proc/self/mountinfo")
    {
        return check_work_mount(&absolute(path), &mountinfo);
    }
    Ok(())
}

/// Grade one run into its result record.
pub fn grade_run(q: &questions::Question, run: &agent::Run, site_dir: &Path) -> QuestionResult {
    let t = transcript::parse(&run.stdout, site_dir);
    let g = grade::grade(q, &t.answer);
    let error = run.error.clone().or_else(|| {
        t.is_error
            .then(|| "the agent reported an error or produced no result".to_string())
    });
    QuestionResult {
        id: q.id.clone(),
        page: q.page.clone(),
        question: q.question.clone(),
        correct: g.correct && error.is_none(),
        answer: t.answer,
        grade: g,
        files_read: t.files_read,
        tool_calls: t.tool_calls,
        bytes_read: t.bytes_read,
        usage: t.usage,
        usage_incomplete: t.usage_incomplete,
        cost_usd: t.cost_usd,
        num_turns: t.num_turns,
        duration_ms: run.duration.as_millis() as u64,
        error,
    }
}

/// Whether a built-site file is one the model gets: the `llms` files
/// (`llms.txt`, `llms-full.txt` and the `llms-<area>.txt` bundles) and the
/// Markdown pages under `docs/`. The HTML pages, the search index, the
/// stylesheets, the images and the landing page are for people and browsers;
/// an agent reads the Markdown, and giving it both would make a `Grep` find
/// each answer twice.
pub fn agent_view(path: &str) -> bool {
    let llms = !path.contains('/') && path.starts_with("llms") && path.ends_with(".txt");
    llms || (path.starts_with("docs/") && path.ends_with(".md"))
}

/// Write the files [`agent_view`] selects into `dir`, at their site paths.
pub fn write_agent_view(site: &xtask_site::Site, dir: &Path) -> Result<(), String> {
    for (path, bytes) in site.files.iter().filter(|(p, _)| agent_view(p)) {
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, bytes)
            .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    }
    Ok(())
}

/// The size of every published page and every `llms` file in the built site,
/// and the total of the pages alone.
pub fn page_sizes(site: &xtask_site::Site, pages: &[published_docs::Page]) -> (Vec<PageSize>, u64) {
    let mut sizes = Vec::new();
    let mut total = 0;
    for page in pages {
        let bytes = site
            .files
            .get(&format!("docs/{}", page.file_name()))
            .map_or(0, |b| b.len() as u64);
        total += bytes;
        sizes.push(PageSize::new(page.slug.clone(), bytes));
    }
    for (path, b) in &site.files {
        if agent_view(path) && !path.starts_with("docs/") {
            sizes.push(PageSize::new(path.clone(), b.len() as u64));
        }
    }
    (sizes, total)
}

/// The default `--work-dir` base, `/var/tmp/dad-docs-eval-<user>` on Unix.
fn default_work_base() -> PathBuf {
    let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
    let base = if cfg!(unix) {
        // Disk-backed: `/tmp` is a tmpfs on many machines (CLAUDE.md rule 14).
        PathBuf::from("/var/tmp")
    } else {
        std::env::temp_dir()
    };
    base.join(format!("dad-docs-eval-{user}"))
}

fn absolute(path: &Path) -> PathBuf {
    let p = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    // The deepest existing ancestor, canonicalized, with the rest appended.
    let mut existing = p.clone();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => return p,
        }
    }
    let mut out = existing.canonicalize().unwrap_or(existing);
    for name in rest.into_iter().rev() {
        out.push(name);
    }
    out
}

fn which(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
}

/// The docs' provenance (HEAD, whether `docs/` is dirty), observed just
/// before the site is built and again when the run ends; a difference between
/// the two observations is reported as a source change. It identifies no
/// content: an edit to an already-dirty `docs/`, or one made during the
/// build, leaves both observations unchanged.
struct SourceSnapshot<G> {
    state: G,
    built: (String, bool),
}

impl<G: FnMut() -> (String, bool)> SourceSnapshot<G> {
    /// Observe the state now, at the site build.
    fn capture(mut state: G) -> Self {
        let built = state();
        Self { state, built }
    }

    /// The built commit and dirty flag, and whether either changed since.
    fn finish(mut self) -> (String, bool, bool) {
        let now = (self.state)();
        let changed = now != self.built;
        let (commit, dirty) = self.built;
        (commit, dirty, changed)
    }
}

/// `git -C <root> <args>` for reading the source checkout's metadata, with
/// `core.fsmonitor` (which names a program `git status` runs) turned off and
/// the system and global config files ignored. The repository's own config is
/// still read, so `--source` must be a checkout whose `.git` you trust (a
/// clean filter there can still run).
fn git_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .args(["-c", "core.fsmonitor=false"])
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
    command
}

fn git_state(root: &Path) -> (String, bool) {
    let head = git_command(root, &["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    let dirty = git_command(root, &["status", "--porcelain", "--", "docs"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| !o.stdout.is_empty());
    (head, dirty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_when_no_arguments() {
        assert_eq!(parse_args(&[]).unwrap(), Some(Options::default()));
    }

    #[test]
    fn parses_every_option() {
        let o = parse_args(&args(&[
            "--filter",
            "orchestration",
            "--filter",
            "desktop/",
            "--concurrency",
            "8",
            "--timeout",
            "60",
            "--model",
            "sonnet",
            "--out",
            "o",
            "--work-dir",
            "/var/tmp/w",
            "--keep-work",
            "--auth",
            "api-key",
            "--questions",
            "q.toml",
            "--source",
            "/srv/old",
            "--require-score",
            "95",
            "--list",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(o.filters, vec!["orchestration", "desktop/"]);
        assert_eq!(o.concurrency, 8);
        assert_eq!(o.timeout, Duration::from_secs(60));
        assert_eq!(o.model, "sonnet");
        assert_eq!(o.out, Some(PathBuf::from("o")));
        assert_eq!(o.work_dir, Some(PathBuf::from("/var/tmp/w")));
        assert!(o.keep_work && o.list);
        assert_eq!(o.auth, AuthChoice::ApiKey);
        assert_eq!(o.questions, Some(PathBuf::from("q.toml")));
        assert_eq!(o.source, Some(PathBuf::from("/srv/old")));
        assert_eq!(o.require_score, Some(95.0));
    }

    #[test]
    fn refuses_bad_values_and_unknown_flags() {
        assert!(parse_args(&args(&["--concurrency", "0"])).is_err());
        assert!(parse_args(&args(&["--timeout", "x"])).is_err());
        assert!(parse_args(&args(&["--auth", "magic"])).is_err());
        assert!(parse_args(&args(&["--filter"])).is_err());
        assert!(parse_args(&args(&["--bogus"])).is_err());
        assert_eq!(parse_args(&args(&["--help"])).unwrap(), None);
    }

    #[test]
    fn the_model_gets_the_llms_files_and_the_markdown_pages_only() {
        for path in [
            "llms.txt",
            "llms-full.txt",
            "llms-desktop.txt",
            "docs/orchestration.md",
            "docs/desktop/voice.md",
        ] {
            assert!(agent_view(path), "{path}");
        }
        for path in [
            "index.html",
            "docs/orchestration/index.html",
            "docs/desktop/index.html",
            "pagefind/pagefind.js",
            "docs/images/x.png",
            "docs-html/docs.css",
            "robots.txt",
            "sitemap.xml",
            "_redirects",
            "nested/llms.txt",
        ] {
            assert!(!agent_view(path), "{path}");
        }
    }

    /// Built from a fixture docs tree, the agent view holds the Markdown page
    /// and `llms.txt` and no HTML, and the size table names the page.
    #[test]
    fn the_agent_view_of_a_built_fixture_site_has_no_html() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        // The site build copies `docs/img/` and refuses a tree without it.
        std::fs::create_dir_all(docs.join("img")).unwrap();
        std::fs::write(
            docs.join("published.toml"),
            "[[page]]\nslug = \"intro\"\ntitle = \"Intro\"\ndescription = \"The intro.\"\n",
        )
        .unwrap();
        std::fs::write(docs.join("intro.md"), "# Intro\n\nRun `dot-agent-deck`.\n").unwrap();
        let config = xtask_site::SiteConfig {
            docs_dir: docs.clone(),
            base_url: xtask_site::DEFAULT_BASE_URL.to_string(),
        };
        let site = xtask_site::build(&config).unwrap();
        assert!(
            site.files.keys().any(|p| p.ends_with(".html")),
            "the fixture build should emit HTML for the filter to drop"
        );
        let out = tmp.path().join("view");
        write_agent_view(&site, &out).unwrap();
        assert!(out.join("llms.txt").is_file());
        assert!(out.join("docs/intro.md").is_file());
        let mut html = Vec::new();
        let mut stack = vec![out.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "html") {
                    html.push(path);
                }
            }
        }
        assert!(html.is_empty(), "{html:?}");
        let pages = published_docs::read(&docs).unwrap();
        let (sizes, total) = page_sizes(&site, &pages);
        assert!(total > 0);
        assert!(sizes.iter().any(|s| s.name == "intro" && s.bytes == total));
        assert!(sizes.iter().any(|s| s.name == "llms.txt"));
    }

    #[test]
    fn a_timed_out_run_is_wrong_even_with_a_right_answer() {
        let q = questions::parse(
            "[[question]]\nid = \"a-01\"\npage = \"a\"\nquestion = \"?\"\nall = [\"yes\"]\n",
        )
        .unwrap()
        .remove(0);
        let stdout =
            r#"{"type":"result","is_error":false,"result":"ANSWER: yes","usage":{}}"#.to_string();
        let ok = agent::Run {
            stdout: stdout.clone(),
            stderr: String::new(),
            duration: Duration::from_secs(1),
            error: None,
        };
        assert!(grade_run(&q, &ok, Path::new("/s")).correct);
        let timed_out = agent::Run {
            error: Some("timed out after 1s".into()),
            ..ok
        };
        let r = grade_run(&q, &timed_out, Path::new("/s"));
        assert!(!r.correct && r.grade.correct);
        assert_eq!(r.error.as_deref(), Some("timed out after 1s"));
    }

    /// The committed set parses and asks about every page the real manifest
    /// publishes, and nothing else.
    #[test]
    fn the_committed_questions_parse_and_cover_every_published_page() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let text = std::fs::read_to_string(root.join(QUESTIONS)).unwrap();
        let qs = questions::parse(&text).unwrap();
        let pages = published_docs::read(&root.join("docs")).unwrap();
        let slugs: Vec<String> = pages.iter().map(|p| p.slug.clone()).collect();
        questions::check_coverage(&qs, &slugs).unwrap();
    }

    /// Every expected token of the committed set still occurs somewhere in the
    /// published pages, so a trim that deletes an answer from the docs goes
    /// red here before anyone spends a credential on the eval. `none` is not
    /// checked: it lists wrong answers.
    #[test]
    fn every_expected_answer_is_still_in_the_published_docs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let text = std::fs::read_to_string(root.join(QUESTIONS)).unwrap();
        let qs = questions::parse(&text).unwrap();
        let docs = root.join("docs");
        let corpus: String = published_docs::read(&docs)
            .unwrap()
            .iter()
            .map(|p| {
                let path = published_docs::page_source(&docs, p).unwrap();
                grade::normalize(&std::fs::read_to_string(path).unwrap())
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut missing = Vec::new();
        for q in &qs {
            for s in &q.all {
                if !corpus.contains(&grade::normalize(s)) {
                    missing.push(format!("{}: all {s:?}", q.id));
                }
            }
            if !q.any.is_empty() && !q.any.iter().any(|s| corpus.contains(&grade::normalize(s))) {
                missing.push(format!("{}: none of any {:?}", q.id, q.any));
            }
            for p in &q.regex {
                if !regex::Regex::new(p).unwrap().is_match(&corpus) {
                    missing.push(format!("{}: regex {p:?}", q.id));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "expected answers missing from the published docs:\n{}",
            missing.join("\n")
        );
    }
}
