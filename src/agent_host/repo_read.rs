//! PRD #2662 M9f: read a repository without checking it out.
//!
//! Before a team starts from a repository, or a single agent does, the deck
//! has to know which commit its branch is at, what the project file says
//! there, and what the files that decide its agents' permissions hold. A
//! short-lived host that runs no agent reads them here, out of git's objects:
//! no file of the repository is written to a working tree, so nothing of it
//! can run. Hooks are off ([`crate::git_env::git_at`]), filters have no
//! checkout to run in, submodules are not fetched, redirects are not
//! followed, and git may use no protocol but HTTPS.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;

use sha2::{Digest as _, Sha256};

use super::repo::{git, git_bytes, git_with};
use crate::agent_link::frame::{RepositoryContents, RepositoryQuestion, WantedFiles};
use crate::project_config::CONFIG_FILE_NAME;
use crate::project_resolve::MAX_PROJECT_CONFIG_BYTES;

/// The most files one answer names. A repository with more of them that
/// decide permissions is refused rather than half read.
pub const MAX_FILES: usize = 5_000;

/// How many links one path may pass through.
const MAX_LINKS: usize = 20;

/// The bare repository `question` is answered from, inside the host's work
/// folder: the second question about a commit finds what the first fetched.
const FOLDER: &str = ".dad-read.git";

/// Answer `question` in `work`.
pub fn read(work: &Path, question: &RepositoryQuestion) -> Result<RepositoryContents, String> {
    let dir = work.join(FOLDER);
    if !dir.is_dir() {
        let at = dir.to_string_lossy();
        git(work, &["init", "--quiet", "--bare", "--", &at])?;
    }
    let (branch, commit) = match &question.commit {
        Some(commit) => (question.branch.clone(), commit.clone()),
        None => {
            let (branch, commit) = fetch(&dir, &question.url, question.branch.as_deref())?;
            (Some(branch), commit)
        }
    };
    let tree = Tree::of(&dir, &commit)?;
    if let Some(folder) = &question.folder {
        tree.no_link_on(folder)?;
    }
    let mut blobs = Blobs::open(&dir)?;
    let config = match tree.files.get(CONFIG_FILE_NAME) {
        None => None,
        Some(Entry {
            kind: Kind::File,
            id,
        }) => Some(
            String::from_utf8(blobs.whole(id, MAX_PROJECT_CONFIG_BYTES)?)
                .map_err(|_| format!("{CONFIG_FILE_NAME} is not UTF-8 text"))?,
        ),
        Some(_) => return Err(format!("{CONFIG_FILE_NAME} is not a plain file")),
    };
    let files = tree.wanted(&question.wanted, &mut blobs)?;
    let whole = git(
        &dir,
        &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
    )?;
    Ok(RepositoryContents {
        branch,
        commit,
        tree: whole,
        config,
        files,
    })
}

/// Fetch the one commit `branch` is at, the default branch when none is
/// named: the branch's name, and the commit.
fn fetch(dir: &Path, url: &str, branch: Option<&str>) -> Result<(String, String), String> {
    let branch = match branch {
        Some(branch) => branch.to_string(),
        None => {
            let said = remote(dir, url, &["ls-remote", "--symref", "--", url, "HEAD"])?;
            said.lines()
                .find_map(|line| {
                    line.strip_prefix("ref: refs/heads/")?
                        .strip_suffix("\tHEAD")
                })
                .ok_or("the repository has no default branch: name a branch")?
                .to_string()
        }
    };
    let head = format!("refs/heads/{branch}");
    let refspec = format!("+{head}:{head}");
    let args = [
        "fetch",
        "--quiet",
        "--depth=1",
        "--no-tags",
        "--no-recurse-submodules",
        "--",
        url,
        &refspec,
    ];
    remote(dir, url, &args)?;
    let commit = git(
        dir,
        &["rev-parse", "--verify", &format!("{head}^{{commit}}")],
    )?;
    Ok((branch, commit))
}

/// [`git`] for a command that talks to the repository's host, over HTTPS
/// alone. The deck has already refused any other URL; the plain HTTP a
/// stand-in for a git host speaks is let through in `e2e` builds, and a path
/// in the unit tests.
fn remote(dir: &Path, url: &str, args: &[&str]) -> Result<String, String> {
    let mut config = vec![
        "-c",
        "protocol.allow=never",
        "-c",
        "protocol.https.allow=always",
    ];
    if cfg!(feature = "e2e") && url.starts_with("http://") {
        config.extend(["-c", "protocol.http.allow=always"]);
    }
    if cfg!(test) && url.starts_with('/') {
        config.extend(["-c", "protocol.file.allow=always"]);
    }
    git_with(dir, &config, args)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Link,
    /// A submodule: git holds only its commit.
    Module,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    kind: Kind,
    id: String,
}

/// Every file of a commit.
struct Tree {
    /// Its folders, with git's id of all that is in each.
    folders: BTreeMap<String, String>,
    /// By its path.
    files: BTreeMap<String, Entry>,
    /// The paths that are not UTF-8, which nothing can be compared under.
    odd: Vec<Vec<u8>>,
}

/// Why a path among what is compared is refused.
fn not_utf_8(path: &str) -> String {
    format!(
        "{path} is not UTF-8 text, or leads to a name that is not, so what is there cannot be \
         compared: rename it in the repository"
    )
}

fn too_many_links(path: &str) -> String {
    format!(
        "{path} passes through too many links, or through one that leads back to itself: make it \
         a plain file or a shorter link"
    )
}

fn leads_out(path: &str, to: &str) -> String {
    format!(
        "{path} passes through a link to {to}, which leads out of the repository, so what is \
         there cannot be compared: make it a plain file, or a link that stays in the repository"
    )
}

/// What every path in the folder `path` starts with.
fn inside(path: &str) -> String {
    if path.is_empty() {
        String::new()
    } else {
        format!("{path}/")
    }
}

impl Tree {
    fn of(dir: &Path, commit: &str) -> Result<Self, String> {
        let listed = git_bytes(
            dir,
            &[],
            &["ls-tree", "-r", "-t", "-z", "--full-tree", commit],
        )?;
        let (mut files, mut folders, mut odd) = (BTreeMap::new(), BTreeMap::new(), Vec::new());
        for line in listed.split(|b| *b == 0).filter(|line| !line.is_empty()) {
            let tab = line.iter().position(|b| *b == b'\t');
            let (about, path) = line.split_at(tab.ok_or("git listed a file oddly")?);
            let about = String::from_utf8_lossy(about);
            let mut about = about.split(' ');
            let (mode, _, id) = (about.next(), about.next(), about.next());
            let kind = match mode {
                Some("120000") => Kind::Link,
                Some("160000") => Kind::Module,
                _ => Kind::File,
            };
            let id = id.ok_or("git listed a file oddly")?.to_string();
            match std::str::from_utf8(&path[1..]) {
                Ok(path) if mode == Some("040000") => {
                    folders.insert(path.to_string(), id);
                }
                Err(_) if mode == Some("040000") => {}
                Ok(path) => {
                    files.insert(path.to_string(), Entry { kind, id });
                }
                Err(_) => odd.push(path[1..].to_vec()),
            }
        }
        Ok(Self {
            folders,
            files,
            odd,
        })
    }

    /// Refuse `folder`, where agents start, when it or a folder it is in is a
    /// link: what is compared is what is at that path, and the agents would
    /// start somewhere else.
    fn no_link_on(&self, folder: &str) -> Result<(), String> {
        let steps = folder.match_indices('/').map(|(at, _)| &folder[..at]);
        for step in steps.chain([folder]) {
            if matches!(self.files.get(step), Some(e) if e.kind == Kind::Link) {
                return Err(format!(
                    "the folder {folder} cannot be started in, because {step} is a link in the \
                     repository: name the folder it leads to instead"
                ));
            }
        }
        Ok(())
    }

    /// The files of `wanted`, by the path an agent finds each at, with the
    /// SHA-256 of its bytes. A link inside the repository is followed, since
    /// the agent follows it: what it leads to is listed under the link's own
    /// path. One that leads to nothing in the repository is listed as itself.
    /// What cannot be listed exactly is an error, a link that leads out of the
    /// repository among it: it can come back in, to a file that then changes
    /// unseen.
    fn wanted(
        &self,
        wanted: &WantedFiles,
        blobs: &mut Blobs,
    ) -> Result<BTreeMap<String, String>, String> {
        let odd: BTreeSet<String> = self
            .odd
            .iter()
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect();
        let mut found = BTreeMap::new();
        for path in wanted.select(self.files.keys().chain(&odd)) {
            if odd.contains(path) {
                return Err(not_utf_8(path));
            }
            self.add(path, path, 0, blobs, &mut found)?;
        }
        for path in &wanted.paths {
            let Some(real) = self.real(path, "", path, blobs)? else {
                continue;
            };
            let Some(id) = self.folders.get(&real) else {
                self.add(path, &real, 0, blobs, &mut found)?;
                continue;
            };
            // Git's id covers all of a folder but what its links lead to.
            found.insert(path.clone(), format!("folder {id}"));
            for inner in self.in_folder(&real) {
                if self.files[inner].kind == Kind::Link {
                    let seen = format!("{path}{}", &inner[real.len()..]);
                    self.add(&seen, inner, 0, blobs, &mut found)?;
                }
            }
        }
        Ok(found)
    }

    /// The paths in the folder `path`.
    fn in_folder(&self, path: &str) -> impl Iterator<Item = &String> {
        let folder = inside(path);
        self.files
            .range(folder.clone()..)
            .map(|(path, _)| path)
            .take_while(move |path| path.starts_with(&folder))
    }

    /// Whether the folder `path` holds a path that is not UTF-8.
    fn odd_in(&self, path: &str) -> bool {
        let folder = inside(path);
        self.odd
            .iter()
            .any(|odd| odd.starts_with(folder.as_bytes()))
    }

    /// Where the link `path` leads, as it is written.
    fn target(&self, path: &str, blobs: &mut Blobs) -> Result<String, String> {
        String::from_utf8(blobs.whole(&self.files[path].id, 4096)?).map_err(|_| not_utf_8(path))
    }

    /// Put what is at `real`, a file or a folder, into `found` as `seen`.
    fn add(
        &self,
        seen: &str,
        real: &str,
        links: usize,
        blobs: &mut Blobs,
        found: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        if links > MAX_LINKS {
            return Err(too_many_links(seen));
        }
        let Some(entry) = self.files.get(real) else {
            if self.odd_in(real) {
                return Err(not_utf_8(seen));
            }
            let folder = inside(real).len();
            for path in self.in_folder(real) {
                let seen = format!("{seen}/{}", &path[folder..]);
                self.add(&seen, path, links + 1, blobs, found)?;
            }
            return Ok(());
        };
        let holds = match entry.kind {
            Kind::File => blobs.sha256(&entry.id)?,
            Kind::Module => format!("submodule {}", entry.id),
            Kind::Link => {
                let to = self.target(real, blobs)?;
                match self.real(seen, parent(real), &to, blobs)? {
                    Some(target) => return self.add(seen, &target, links + 1, blobs, found),
                    None => format!("link {to}"),
                }
            }
        };
        found.insert(seen.to_string(), holds);
        if found.len() > MAX_FILES {
            return Err(format!(
                "more than {MAX_FILES} files of the repository decide what its agents may do"
            ));
        }
        Ok(())
    }

    /// What `to`, read from the folder `from`, leads to, with every link on
    /// the way followed as the file system does, before a `..` after it; the
    /// last part is not followed. `None` when nothing in the repository is
    /// there. `seen` is the path an error names.
    fn real(
        &self,
        seen: &str,
        from: &str,
        to: &str,
        blobs: &mut Blobs,
    ) -> Result<Option<String>, String> {
        let mut at: Vec<String> = from.split('/').map(str::to_string).collect();
        at.retain(|part| !part.is_empty());
        let mut link = to.to_string();
        let mut left: Vec<String> = Vec::new();
        for _ in 0..=MAX_LINKS {
            if link.starts_with('/') {
                return Err(leads_out(seen, &link));
            }
            left.extend(link.rsplit('/').map(str::to_string));
            let next = loop {
                let Some(part) = left.pop() else {
                    let at = at.join("/");
                    let there = self.files.contains_key(&at)
                        || self.odd_in(&at)
                        || self.in_folder(&at).next().is_some();
                    return Ok(there.then_some(at));
                };
                match part.as_str() {
                    "" | "." => continue,
                    ".." => {
                        at.pop().ok_or_else(|| leads_out(seen, &link))?;
                        continue;
                    }
                    _ => at.push(part),
                }
                let here = at.join("/");
                if !left.is_empty()
                    && matches!(self.files.get(&here), Some(e) if e.kind == Kind::Link)
                {
                    break here;
                }
            };
            link = self.target(&next, blobs)?;
            at.pop();
        }
        Err(too_many_links(seen))
    }
}

/// `path`'s own folder.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The repository's file contents, from one `git cat-file` that stays open.
struct Blobs {
    child: std::process::Child,
    ask: std::process::ChildStdin,
    answers: BufReader<std::process::ChildStdout>,
}

impl Blobs {
    fn open(dir: &Path) -> Result<Self, String> {
        let mut child = crate::git_env::git_at(dir)
            .args(["cat-file", "--batch"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run git on the agent's host: {e}"))?;
        let ask = child.stdin.take().expect("stdin is piped");
        let answers = BufReader::new(child.stdout.take().expect("stdout is piped"));
        Ok(Self {
            child,
            ask,
            answers,
        })
    }

    /// Hand the bytes of blob `id` to `take`, piece by piece; refused when
    /// they are more than `limit`.
    fn each(
        &mut self,
        id: &str,
        limit: Option<u64>,
        take: &mut dyn FnMut(&[u8]),
    ) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("git could not read the repository: {e}");
        writeln!(self.ask, "{id}").map_err(failed)?;
        self.ask.flush().map_err(failed)?;
        let mut header = String::new();
        self.answers.read_line(&mut header).map_err(failed)?;
        let size: u64 = header
            .trim_end()
            .split_once(" blob ")
            .and_then(|(_, size)| size.parse().ok())
            .ok_or("git could not read a file of the repository")?;
        if let Some(limit) = limit.filter(|limit| size > *limit) {
            return Err(format!(
                "a file of the repository that must be read whole is larger than {limit} bytes"
            ));
        }
        let mut left = size;
        let mut piece = [0u8; 16 << 10];
        while left > 0 {
            let want = piece.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            self.answers
                .read_exact(&mut piece[..want])
                .map_err(failed)?;
            take(&piece[..want]);
            left -= want as u64;
        }
        // The line end after the bytes.
        self.answers.read_exact(&mut piece[..1]).map_err(failed)
    }

    fn whole(&mut self, id: &str, limit: u64) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        self.each(id, Some(limit), &mut |piece| bytes.extend_from_slice(piece))?;
        Ok(bytes)
    }

    fn sha256(&mut self, id: &str) -> Result<String, String> {
        let mut hash = Sha256::new();
        self.each(id, None, &mut |piece| hash.update(piece))?;
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_env::fixture_git;
    use spec::spec;
    use std::path::PathBuf;

    struct Fixture {
        _scratch: tempfile::TempDir,
        root: PathBuf,
        remote: PathBuf,
        work: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let scratch = crate::test_temp::tempdir().unwrap();
            let root = scratch.path().canonicalize().unwrap();
            let (remote, work) = (root.join("remote"), root.join("work"));
            std::fs::create_dir(&remote).unwrap();
            std::fs::create_dir(&work).unwrap();
            let f = Self {
                _scratch: scratch,
                root,
                remote,
                work,
            };
            f.git(&["init", "-q", "-b", "main"]);
            f
        }

        fn git(&self, args: &[&str]) -> String {
            let out = fixture_git(&self.remote, &self.root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        }

        fn write(&self, path: &str, text: &str) {
            let at = self.remote.join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }

        fn link(&self, path: &str, to: &str) {
            let at = self.remote.join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, at).unwrap();
        }

        fn commit(&self) -> String {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
            self.git(&["rev-parse", "HEAD"])
        }

        /// A path stands for the URL: there is no git host in this test.
        fn ask(&self, branch: Option<&str>, wanted: WantedFiles) -> RepositoryQuestion {
            RepositoryQuestion {
                url: self.remote.to_str().unwrap().into(),
                branch: branch.map(Into::into),
                commit: None,
                folder: None,
                wanted,
            }
        }
    }

    fn sha(text: &str) -> String {
        Sha256::digest(text)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn named(names: &[&str]) -> WantedFiles {
        WantedFiles {
            anywhere: names.iter().map(|n| n.to_string()).collect(),
            ..Default::default()
        }
    }

    /// Scenario: A host is asked about a repository with no branch named, then with one. It answers with the branch, its commit and the project file there, and nothing of the repository lands in the work folder but git's own objects. Asked again for the first commit after the branch moved on, it still answers for that commit.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_branch_is_resolved_without_a_checkout() {
        let f = Fixture::new();
        f.write(".dot-agent-deck.toml", "# main");
        let main = f.commit();
        f.git(&["checkout", "-q", "-b", "feature/x"]);
        f.write(".dot-agent-deck.toml", "# feature");
        let feature = f.commit();
        f.git(&["checkout", "-q", "main"]);

        let read_at = |ask: &RepositoryQuestion| read(&f.work, ask).unwrap();
        let first = read_at(&f.ask(None, Default::default()));
        assert_eq!(first.branch.as_deref(), Some("main"));
        assert_eq!(
            (&first.commit, first.config.as_deref()),
            (&main, Some("# main"))
        );
        let other = read_at(&f.ask(Some("feature/x"), Default::default()));
        assert_eq!(
            (&other.commit, other.config.as_deref()),
            (&feature, Some("# feature"))
        );

        f.write(".dot-agent-deck.toml", "# later");
        f.commit();
        let again = RepositoryQuestion {
            commit: Some(main.clone()),
            ..f.ask(Some("main"), Default::default())
        };
        assert_eq!(read_at(&again).config.as_deref(), Some("# main"));

        let made: Vec<_> = std::fs::read_dir(&f.work)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(made, [FOLDER]);
        assert!(!f.work.join(FOLDER).join(".dot-agent-deck.toml").exists());
    }

    /// Scenario: A repository keeps agent settings at its top, in a package, behind a linked skill folder and in a plugin. The host lists each under the path an agent finds it at, with its content's hash; a link to nothing in the repository is listed as itself, and files nobody asked for are not listed.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_wanted_files_are_found_in_any_folder_and_through_links() {
        let f = Fixture::new();
        f.write(".claude/settings.json", "top");
        f.write("packages/app/.claude/settings.json", "app");
        f.write("tools/review/SKILL.md", "review");
        f.link(".claude/skills/review", "../../tools/review");
        f.link(".claude/skills/away", "../../gone");
        f.write("plug/.claude-plugin/plugin.json", "{}");
        f.write("plug/hooks/hooks.json", "hooks");
        f.write("plug/src/main.rs", "code");
        f.write("hooks/hooks.json", "not a plugin's");
        f.write("ci/settings.json", "ci");
        f.write("my.claude/settings.json", "another name");
        f.commit();
        let wanted = WantedFiles {
            plugin_markers: vec![".claude-plugin".into()],
            plugin_parts: vec!["hooks".into()],
            paths: vec!["ci/settings.json".into(), "no/such".into()],
            ..named(&[".claude", ".claude-plugin"])
        };
        let files = read(&f.work, &f.ask(None, wanted)).unwrap().files;
        let expected = [
            (".claude/settings.json", sha("top")),
            (".claude/skills/away", "link ../../gone".to_string()),
            (".claude/skills/review/SKILL.md", sha("review")),
            ("ci/settings.json", sha("ci")),
            ("packages/app/.claude/settings.json", sha("app")),
            ("plug/.claude-plugin/plugin.json", sha("{}")),
            ("plug/hooks/hooks.json", sha("hooks")),
        ];
        let expected: BTreeMap<String, String> =
            expected.into_iter().map(|(p, h)| (p.into(), h)).collect();
        assert_eq!(files, expected);
    }

    /// Scenario: A repository has a link that leads back to itself, then a project file that is a link, then no such branch. Each question is answered with the reason and none hangs.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_what_cannot_be_read_is_said() {
        let f = Fixture::new();
        f.link(".claude/loop", "../.claude");
        f.commit();
        let why = read(&f.work, &f.ask(None, named(&[".claude"]))).unwrap_err();
        assert!(why.contains("leads back to itself"), "{why}");

        let f = Fixture::new();
        f.link(".dot-agent-deck.toml", "elsewhere.toml");
        f.commit();
        let why = read(&f.work, &f.ask(None, Default::default())).unwrap_err();
        assert!(why.contains("not a plain file"), "{why}");
        let why = read(&f.work, &f.ask(Some("gone"), Default::default())).unwrap_err();
        assert!(why.contains("gone"), "{why}");
    }

    /// Scenario: A settings file is a link that leaves the repository: to a path from the root, to a folder beside the repository, back into the repository by its folder's name, and through a linked folder that leaves it. A file the command names passes through such a folder too. Each is refused with the path and what to do. The same links where nothing compared leads are no reason to refuse.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_link_out_of_the_repository_is_refused() {
        for (links, paths) in [
            (&[(".claude/settings.json", "/etc/s.json")][..], &[][..]),
            (&[(".claude/settings.json", "../../other/s.json")], &[]),
            (&[(".claude/settings.json", "../../widgets/ci/s.json")], &[]),
            (
                &[
                    (".claude/settings.json", "../away/s.json"),
                    ("away", "../widgets/ci"),
                ],
                &[],
            ),
            (&[("away", "/deck/work/widgets/ci")], &["away/s.json"]),
        ] {
            let f = Fixture::new();
            f.write("ci/s.json", "allow a");
            for (path, target) in links {
                f.link(path, target);
            }
            f.commit();
            let wanted = WantedFiles {
                paths: paths.iter().map(|path| path.to_string()).collect(),
                ..named(&[".claude"])
            };
            let why = read(&f.work, &f.ask(None, wanted)).unwrap_err();
            assert!(why.contains("leads out of the repository"), "{why}");
            assert!(why.contains("make it"), "{why}");
        }

        let f = Fixture::new();
        f.write(".claude/settings.json", "top");
        f.link("docs/away", "/etc");
        f.commit();
        let read = read(&f.work, &f.ask(None, named(&[".claude"]))).unwrap();
        assert_eq!(read.files.len(), 1);
    }

    /// Scenario: A start names a folder of the repository that is a link, or that is reached through one, to a folder inside the repository or outside it. It is refused, naming the folder and the link. A plain folder is read, whatever links are elsewhere or in it.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_start_folder_behind_a_link_is_refused() {
        let f = Fixture::new();
        f.write("real/app/deep/a", "a");
        f.link("app", "real/app");
        f.link("tools/app", "../real");
        f.link("away", "/etc");
        f.link("real/app/link", "deep");
        f.commit();
        let ask = |folder: &str| RepositoryQuestion {
            folder: Some(folder.into()),
            ..f.ask(None, Default::default())
        };
        for (folder, link) in [
            ("app", "app"),
            ("app/deep", "app"),
            ("tools/app/app/deep", "tools/app"),
            ("away", "away"),
            ("real/app/link", "real/app/link"),
        ] {
            let why = read(&f.work, &ask(folder)).unwrap_err();
            assert!(why.contains(&format!("the folder {folder} ")), "{why}");
            assert!(why.contains(&format!("{link} is a link")), "{why}");
        }
        for folder in ["real/app", "real/app/deep", "tools"] {
            read(&f.work, &ask(folder)).unwrap();
        }
    }

    /// Scenario: A command names a folder that holds a link to a file beside it. The folder is listed as one entry, which changes with any file in it, and what the link leads to under the link's own path. All the repository holds has an id that changes with any file.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_folder_a_command_names_is_listed_whole() {
        let f = Fixture::new();
        f.write("ci/deep/a", "one");
        f.link("ci/b", "../b");
        let now = |b: &str, a: &str, other: &str| {
            f.write("b", b);
            f.write("ci/deep/a", a);
            f.write("other", other);
            f.commit();
            let wanted = WantedFiles {
                paths: vec!["ci".into()],
                ..Default::default()
            };
            read(&f.work, &f.ask(None, wanted)).unwrap()
        };
        let first = now("x", "one", "o");
        assert_eq!(first.files.len(), 2);
        assert_eq!(first.files["ci/b"], sha("x"));
        assert_ne!(now("x", "two", "o").files["ci"], first.files["ci"]);
        assert_eq!(now("y", "one", "o").files["ci"], first.files["ci"]);
        let other = now("x", "one", "changed");
        assert_eq!(other.files, first.files);
        assert_ne!(other.tree, first.tree);
        assert_eq!(now("x", "one", "o").tree, first.tree);
    }

    /// Scenario: A settings file is a link through a linked folder and then up again, and a command names a file the same way. Up from where the folder leads is another place than up from where its link is, and a file of the same name lies at both. The one an agent reads is listed.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_link_is_followed_before_the_step_up_after_it() {
        let f = Fixture::new();
        f.write("ci/policy.json", "decoy");
        f.write("ci/policies/policy.json", "read");
        f.write("ci/policies/nested/x", "x");
        f.link("ci/alias", "policies/nested");
        f.link(".claude/settings.json", "../ci/alias/../policy.json");
        f.commit();
        let named_so = "ci/alias/../policy.json";
        let wanted = WantedFiles {
            paths: vec![named_so.into()],
            ..named(&[".claude"])
        };
        let files = read(&f.work, &f.ask(None, wanted)).unwrap().files;
        assert_eq!(files[".claude/settings.json"], sha("read"));
        assert_eq!(files[named_so], sha("read"));
    }

    /// Scenario: A settings file is reached through more linked folders than the host follows. The host cannot follow them all and says so, instead of listing the link as one that leads nowhere; a link to a file that is not there is still listed as itself.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_path_through_too_many_links_is_refused() {
        let f = Fixture::new();
        f.write("ci/policies/policy.json", "allow a");
        f.link("ci/a0", "policies");
        for n in 1..=MAX_LINKS + 1 {
            f.link(&format!("ci/a{n}"), &format!("a{}", n - 1));
        }
        f.link(
            ".claude/settings.json",
            &format!("../ci/a{}/policy.json", MAX_LINKS + 1),
        );
        f.commit();
        let why = read(&f.work, &f.ask(None, named(&[".claude"]))).unwrap_err();
        assert!(why.contains("too many links"), "{why}");

        let f = Fixture::new();
        f.link(".claude/settings.json", "../ci/gone.json");
        f.commit();
        let files = read(&f.work, &f.ask(None, named(&[".claude"])))
            .unwrap()
            .files;
        assert_eq!(files[".claude/settings.json"], "link ../ci/gone.json");
    }

    /// Scenario: A repository holds a file whose name is not UTF-8. While nothing compared leads to it, or a command names the folder it is in, the repository is read as usual. Once a settings file links to it, or it lies among an agent's own files, the reading is refused with the reason, even when another file has the name it would be shown with.
    #[cfg(target_os = "linux")]
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_name_that_is_not_utf_8_is_refused_where_it_counts() {
        use std::os::unix::ffi::OsStrExt as _;
        let odd = |prefix: &str| {
            let mut name = prefix.as_bytes().to_vec();
            name.extend(b"\xff.json");
            PathBuf::from(std::ffi::OsStr::from_bytes(&name))
        };
        let refused = |f: &Fixture, wanted: WantedFiles| {
            f.commit();
            let why = read(&f.work, &f.ask(None, wanted)).unwrap_err();
            assert!(why.contains("not UTF-8"), "{why}");
        };
        let with_odd = |folder: &str| {
            let f = Fixture::new();
            f.write(".claude/agents/a.md", "a");
            f.write(&format!("{folder}/decoy"), "x");
            std::fs::write(f.remote.join(odd(&format!("{folder}/"))), "allow a").unwrap();
            f
        };
        let claude = || named(&[".claude"]);

        let f = with_odd("ci");
        f.commit();
        let wanted = WantedFiles {
            paths: vec!["ci".into()],
            ..claude()
        };
        let files = read(&f.work, &f.ask(None, wanted)).unwrap().files;
        assert_eq!(files.len(), 2, "{files:?}");

        refused(&with_odd(".claude"), claude());

        let f = with_odd("ci");
        f.write("ci/\u{fffd}.json", "a decoy");
        std::os::unix::fs::symlink(odd("../ci/"), f.remote.join(".claude/settings.json")).unwrap();
        refused(&f, claude());

        let f = with_odd("ci");
        f.link(".claude/skills", "../ci");
        refused(&f, claude());

        // A folder that leads to the repository's own top holds all of it.
        let f = Fixture::new();
        f.write(".claude/agents/a.md", "a");
        f.write("SKILL.md", "top");
        f.link("tools/top", "..");
        f.link(".claude/skills/top", "../../tools/top/SKILL.md");
        f.commit();
        let files = read(&f.work, &f.ask(None, claude())).unwrap().files;
        assert_eq!(files[".claude/skills/top"], sha("top"));
    }

    /// Scenario: A host is asked about a repository over plain HTTP, over SSH and through a command. Git refuses each protocol without trying it.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_only_https_is_spoken() {
        let f = Fixture::new();
        for url in ["ssh://127.0.0.1:1/x", "git://127.0.0.1:1/x", "ext::true"] {
            let ask = RepositoryQuestion {
                url: url.into(),
                ..f.ask(None, Default::default())
            };
            let why = read(&f.work, &ask).unwrap_err();
            assert!(why.contains("not allowed"), "{url}: {why}");
        }
    }
}
