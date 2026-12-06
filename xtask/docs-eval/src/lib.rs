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

// Proposed seams for function-level regression tests. Production deliberately
// remains unchanged for the RED handoff; the coder must implement and wire them.
pub fn with_workspace<R, S, F>(
    _base: &std::path::Path,
    _checkout: &std::path::Path,
    _out: &std::path::Path,
    _keep_work: bool,
    _resolve: R,
    _seed: S,
    _run: F,
) -> Result<(), String>
where
    R: FnOnce() -> Result<std::path::PathBuf, String>,
    S: FnOnce(&std::path::Path) -> Result<(), String>,
    F: FnOnce(&std::path::Path, &std::path::Path, &std::path::Path) -> Result<(), String>,
{
    todo!("missing owned workspace and credential lifetime boundary")
}

pub fn write_and_check(
    _report: &report::Report,
    _out: &std::path::Path,
    _require_score: Option<f64>,
) -> Result<(), String> {
    todo!("missing report persistence and failure status boundary")
}

pub fn check_work_mount(_path: &std::path::Path, _mountinfo: &str) -> Result<(), String> {
    todo!("missing disk-backed work directory check")
}

use agent::AuthChoice;
use report::{PageSize, QuestionResult, Report, RunInfo};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use xtask_site::published_docs;

/// The committed question set, relative to the workspace root.
pub const QUESTIONS: &str = "xtask/docs-eval/questions.toml";

const USAGE: &str = "usage: cargo xtask docs-eval [--filter <page-or-id>]... [--concurrency <n>] \
[--timeout <secs>] [--model <model>] [--out <dir>] [--work-dir <dir>] [--keep-work] \
[--auth auto|oauth|api-key] [--questions <file>] [--list]

Asks a model the committed docs questions with only the branch's built docs site
in front of it, and grades the answers. Reaches a real model on your own
credential: local-only, never run in CI. See docs/develop/docs-eval.md.

  --filter <f>       only questions whose id or page starts with <f> (repeatable)
  --concurrency <n>  questions in flight at once (default 4)
  --timeout <secs>   per-question limit; a run past it is killed and graded wrong (default 300)
  --model <model>    the claude --model value (default haiku)
  --out <dir>        where results.json, summary.md and transcripts/ go
                     (default target/docs-eval/<timestamp>)
  --work-dir <dir>   where the site and the isolated HOME are built; must be outside the
                     checkout (default /var/tmp/dad-docs-eval-<user>/<timestamp>)
  --keep-work        keep the work dir afterwards
  --auth <a>         auto (default: your Claude Code login, else ANTHROPIC_API_KEY),
                     oauth, or api-key
  --questions <f>    another question file (default xtask/docs-eval/questions.toml)
  --list             print the selected questions and exit, without a model";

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
                    .filter(|n| *n > 0)
                    .ok_or("--timeout needs a positive number of seconds")?;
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
    let docs_dir = root.join("docs");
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
    let work = o
        .work_dir
        .clone()
        .unwrap_or_else(|| default_work_dir(&stamp));
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if absolute(&work).starts_with(&canonical_root) {
        // Claude Code discovers CLAUDE.md files in the directories above its
        // working directory, so a site inside the checkout would put the
        // project's own instructions in front of the model.
        return Err(format!(
            "--work-dir {} is inside the checkout; the model would see its CLAUDE.md",
            work.display()
        ));
    }
    let site_dir = work.join("site");
    let home = work.join("home");
    let transcripts = out.join("transcripts");
    for dir in [&home, &transcripts] {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }

    // The site the model reads: built from this checkout's docs/, and only
    // its agent-facing half (see `agent_view`).
    let config = xtask_site::SiteConfig::from_workspace(root);
    let site = xtask_site::build(&config)?;
    write_agent_view(&site, &site_dir)?;
    let base_url = config.base_url.as_str();
    let site_dir = site_dir.canonicalize().map_err(|e| e.to_string())?;
    let (page_sizes, published_bytes) = page_sizes(&site, &pages);

    let auth = agent::seed_home(&home, o.auth)?;
    let claude = which("claude").ok_or("the `claude` CLI is not on PATH")?;
    println!(
        "docs-eval: {} question(s), model {}, {} at a time, {:?} auth, site {}, results {}",
        selected.len(),
        o.model,
        o.concurrency,
        auth,
        site_dir.display(),
        out.display()
    );

    let total = selected.len();
    let queue = Arc::new(Mutex::new(selected.into_iter().collect::<VecDeque<_>>()));
    let results = Arc::new(Mutex::new(Vec::<QuestionResult>::new()));
    std::thread::scope(|s| {
        for _ in 0..o.concurrency.min(total) {
            let queue = Arc::clone(&queue);
            let results = Arc::clone(&results);
            let (claude, site_dir, home, transcripts) = (&claude, &site_dir, &home, &transcripts);
            s.spawn(move || {
                loop {
                    let Some(q) = queue.lock().expect("queue lock").pop_front() else {
                        break;
                    };
                    let run = agent::run_claude(
                        claude,
                        site_dir,
                        home,
                        auth,
                        &o.model,
                        &agent::prompt(&q.question, base_url),
                        o.timeout,
                    );
                    let _ =
                        std::fs::write(transcripts.join(format!("{}.jsonl", q.id)), &run.stdout);
                    if !run.stderr.trim().is_empty() {
                        let _ = std::fs::write(
                            transcripts.join(format!("{}.stderr", q.id)),
                            &run.stderr,
                        );
                    }
                    let result = grade_run(&q, &run, site_dir);
                    let mut done = results.lock().expect("results lock");
                    done.push(result);
                    let r = done.last().expect("just pushed");
                    println!(
                        "[{}/{total}] {} {} ({} file(s), {} tokens, {} bytes, {:.0}s){}",
                        done.len(),
                        if r.correct { "PASS" } else { "FAIL" },
                        r.id,
                        r.files_read.len(),
                        r.usage.total(),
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

    let results = std::mem::take(&mut *results.lock().expect("results lock"));
    let (commit, dirty) = git_state(root);
    let report = Report::new(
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
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    std::fs::write(out.join("results.json"), json).map_err(|e| e.to_string())?;
    std::fs::write(out.join("summary.md"), report.markdown()).map_err(|e| e.to_string())?;
    if !o.keep_work {
        let _ = std::fs::remove_dir_all(&work);
    }
    println!("{}", report.score_line());
    println!("docs-eval: wrote {}", out.display());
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

fn default_work_dir(stamp: &str) -> PathBuf {
    let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
    let base = if cfg!(unix) {
        // Disk-backed: `/tmp` is a tmpfs on many machines (CLAUDE.md rule 14).
        PathBuf::from("/var/tmp")
    } else {
        std::env::temp_dir()
    };
    base.join(format!("dad-docs-eval-{user}")).join(stamp)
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

fn git_state(root: &Path) -> (String, bool) {
    let head = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    let dirty = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain", "--", "docs"])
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
        let stdout = r#"{"type":"result","is_error":false,"result":"yes","usage":{}}"#.to_string();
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
