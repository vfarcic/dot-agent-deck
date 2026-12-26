//! [`CodexRingKeys`] on scratch folders: which sources a launch reads, which
//! bindings hold, and what a read that fails or stalls does.
use super::*;
use std::sync::mpsc;

const BINDS: &str = "[tui.keymap.list]\naccept = \"b\"\n";
const HARMLESS: &str = "[tui.keymap.list]\naccept = \"f12\"\n";
const BROKEN: &str = "not toml [";

/// A scratch machine: `etc` for Codex's system folder, `home` for the
/// person's, and `repo`, a git checkout.
struct Machine {
    _dir: tempfile::TempDir,
    at: PathBuf,
}

impl Machine {
    fn new() -> Machine {
        let dir = crate::test_temp::tempdir().unwrap();
        let at = std::fs::canonicalize(dir.path()).unwrap();
        let machine = Machine { _dir: dir, at };
        for made in ["etc", "home/.codex", "repo/.git", "repo/sub"] {
            std::fs::create_dir_all(machine.path(made)).unwrap();
        }
        machine.write("repo/.git/HEAD", "ref: refs/heads/main\n");
        machine
    }

    fn path(&self, path: &str) -> PathBuf {
        self.at.join(path)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The user's config: `text`, with `level` recorded for `folder`.
    fn trust(&self, folder: &str, level: &str, text: &str) {
        let folder = self.path(folder);
        self.write(
            "home/.codex/config.toml",
            &format!(
                "{text}\n[projects.\"{}\"]\ntrust_level = {level}\n",
                folder.display()
            ),
        );
    }

    fn keys(&self, command: &str, env: &[(&str, &str)], start: &str) -> Arc<CodexRingKeys> {
        let mut vars = vec![("HOME".to_string(), self.path("home").into_os_string())];
        for (name, value) in env {
            vars.push((name.to_string(), self.fill(value).into()));
        }
        let start = self.path(start);
        Arc::new(CodexRingKeys::for_launch(
            Some(&self.fill(command)),
            move |name| {
                let set = vars.iter().rev().find(|(set, _)| set == name);
                set.map(|(_, value)| value.clone())
            },
            move || start.clone(),
            self.path("etc"),
        ))
    }

    /// `text` with `@` as this machine's own folder.
    fn fill(&self, text: &str) -> String {
        text.replace("@/", &format!("{}/", self.at.display()))
    }

    /// A first read of `command` started in `start`, as a ring asks for it.
    fn asked(&self, command: &str, env: &[(&str, &str)], start: &str) -> Asked {
        match ask(&self.keys(command, env, start)) {
            Ok(()) => Asked::Rings,
            Err(RingKeysHold::Bound(_)) => Asked::Bound,
            Err(RingKeysHold::Unreadable) => Asked::Unreadable,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Rings,
    Bound,
    Unreadable,
}

fn ask(keys: &Arc<CodexRingKeys>) -> Result<(), RingKeysHold> {
    check(keys, None, Duration::from_secs(30))
}

/// A ring's read of the pane whose child is `child`, waited for at most
/// `bound`.
fn check(
    keys: &Arc<CodexRingKeys>,
    child: Option<u32>,
    bound: Duration,
) -> Result<(), RingKeysHold> {
    let (tx, rx) = mpsc::channel();
    let read = keys.start("a", child, move |answer| {
        let _ = tx.send(answer);
    })?;
    rx.recv_timeout(bound).unwrap_or_else(|_| {
        keys.give_up(read);
        Err(RingKeysHold::Unreadable)
    })
}

/// What the head does with `value` on a list's `accept`.
fn list_accept(value: &str) -> Asked {
    let machine = Machine::new();
    machine.write(
        "home/.codex/config.toml",
        &format!("[tui.keymap.list]\naccept = {value}\n"),
    );
    machine.asked("codex", &[], "repo")
}

fn user_config(config: &str) -> Asked {
    let machine = Machine::new();
    machine.write("home/.codex/config.toml", config);
    machine.asked("codex", &[], "repo")
}

#[test]
fn every_character_of_the_head_is_found_in_both_contexts() {
    for typed in crate::doorbell_txn::first_stage_chars() {
        for context in FIRST_STAGE_CONTEXTS {
            let config = format!("[tui.keymap.{context}]\nsurprise = \"{typed}\"\n");
            assert_eq!(user_config(&config), Asked::Bound, "{config}");
        }
    }
}

#[test]
fn a_binding_is_found_in_every_shape_codex_acts_on() {
    for value in [
        r#""b""#,
        r#""B""#,
        r#"" b ""#,
        r#""(""#,
        r#"["ctrl-x", "b"]"#,
        r#"["enter", "f12", "w"]"#,
        r#""b g""#,
    ] {
        assert_eq!(list_accept(value), Asked::Bound, "{value}");
    }
}

#[test]
fn a_binding_that_cannot_act_on_the_head_holds_nothing() {
    for value in [
        r#""alt-b""#,
        r#""shift-b""#,
        r#""ctrl-b""#,
        r#""super-b""#,
        r#""cmd-b""#,
        r#""command-b""#,
        r#""u""#,
        r#""é""#,
        r#""enter""#,
        r#""ctrl-x b""#,
        r#""b ctrl-x""#,
        r#""b u""#,
        r#""leader b""#,
        "[]",
    ] {
        assert_eq!(list_accept(value), Asked::Rings, "{value}");
    }
    for config in [
        "",
        "[tui.keymap.pager]\nscroll_down = \"b\"\n",
        "[tui.keymap.pager]\nscroll_down = \"no such key\"\n",
        "[tui.keymap.brand_new]\nact = \"b\"\n",
        "[profiles.work.tui.keymap.list]\naccept = \"b\"\n",
    ] {
        assert_eq!(user_config(config), Asked::Rings, "{config}");
    }
}

#[test]
fn a_list_or_approval_value_that_is_no_key_holds() {
    for value in [
        r#""hyper-b""#,
        r#""""#,
        r#""ctrl-ctrl-b""#,
        r#""b g m""#,
        "7",
        "[7]",
        "{ key = \"b\" }",
    ] {
        assert_eq!(list_accept(value), Asked::Bound, "{value}");
    }
    assert_eq!(
        user_config("[tui.keymap]\napproval = \"b\"\n"),
        Asked::Bound
    );
    assert_eq!(user_config("[tui]\nkeymap = 1\n"), Asked::Bound);
}

#[test]
fn the_system_files_are_read_where_codex_ranks_them() {
    let machine = Machine::new();
    machine.write("etc/config.toml", BINDS);
    assert_eq!(machine.asked("codex", &[], "repo"), Asked::Bound);
    machine.write("home/.codex/config.toml", HARMLESS);
    assert_eq!(machine.asked("codex", &[], "repo"), Asked::Rings);
    // The managed file is over everything, a `-c` included.
    machine.write("etc/managed_config.toml", BINDS);
    let set = "codex -c 'tui.keymap.list.accept=\"f12\"'";
    assert_eq!(machine.asked(set, &[], "repo"), Asked::Bound);
    machine.write("home/.codex/config.toml", BINDS);
    machine.write("etc/managed_config.toml", HARMLESS);
    assert_eq!(machine.asked("codex", &[], "repo"), Asked::Rings);
    for system in ["etc/config.toml", "etc/managed_config.toml"] {
        let machine = Machine::new();
        machine.write(system, BROKEN);
        assert_eq!(
            machine.asked("codex", &[], "repo"),
            Asked::Unreadable,
            "{system}"
        );
    }
}

#[test]
fn a_trusted_project_is_read_from_its_root_down() {
    let machine = Machine::new();
    machine.trust("repo", "\"trusted\"", "");
    // Above the root, and beside the way down.
    machine.write(".codex/config.toml", BINDS);
    machine.write("repo/other/.codex/config.toml", BINDS);
    assert_eq!(machine.asked("codex", &[], "repo/sub"), Asked::Rings);
    machine.write("repo/.codex/config.toml", BINDS);
    assert_eq!(machine.asked("codex", &[], "repo/sub"), Asked::Bound);
    // The nearer folder is over the root's.
    machine.write("repo/sub/.codex/config.toml", HARMLESS);
    assert_eq!(machine.asked("codex", &[], "repo/sub"), Asked::Rings);
    machine.write("repo/sub/.codex/config.toml", BROKEN);
    assert_eq!(machine.asked("codex", &[], "repo/sub"), Asked::Unreadable);
}

#[test]
fn the_persons_own_root_markers_settle_the_root() {
    let machine = Machine::new();
    machine.write("repo/.codex/config.toml", BINDS);
    machine.trust("repo", "\"trusted\"", "project_root_markers = []");
    assert_eq!(machine.asked("codex", &[], "repo/sub"), Asked::Rings);
    machine.trust("repo", "\"trusted\"", "project_root_markers = [\"mark\"]");
    machine.write("repo/mark", "");
    assert_eq!(machine.asked("codex", &[], "repo/sub"), Asked::Bound);
    // Markers the deck can't read settle nothing: the binding may load.
    machine.trust("repo", "\"trusted\"", "project_root_markers = 7");
    assert_eq!(machine.asked("codex", &[], "repo/sub"), Asked::Bound);
}

#[test]
fn a_project_codex_skips_neither_holds_nor_stays() {
    for level in ["\"untrusted\"", ""] {
        for text in [BINDS, BROKEN] {
            let machine = Machine::new();
            if !level.is_empty() {
                machine.trust("repo", level, "");
            }
            machine.write("repo/.codex/config.toml", text);
            let keys = machine.keys("codex", &[], "repo");
            assert_eq!(ask(&keys), Ok(()), "{level} {text}");
            assert_eq!(keys.hold(), None, "{level} {text}");
        }
    }
}

#[test]
fn a_project_whose_trust_is_not_settled_holds_for_a_binding_alone() {
    let machine = Machine::new();
    machine.trust("repo", "\"maybe\"", "");
    machine.write("repo/.codex/config.toml", BROKEN);
    assert_eq!(machine.asked("codex", &[], "repo"), Asked::Rings);
    machine.write("repo/.codex/config.toml", BINDS);
    assert_eq!(machine.asked("codex", &[], "repo"), Asked::Bound);
}

#[test]
fn a_dot_codex_that_is_no_folder_is_no_project() {
    let machine = Machine::new();
    machine.trust("repo", "\"trusted\"", "");
    machine.write("repo/.codex", "");
    assert_eq!(machine.asked("codex", &[], "repo"), Asked::Rings);
    // Codex's own home is no project's folder, whatever its project says.
    machine.trust("home", "\"trusted\"", "");
    assert_eq!(machine.asked("codex", &[], "home"), Asked::Rings);
}

#[test]
fn a_linked_worktree_has_its_main_checkouts_trust() {
    let machine = Machine::new();
    machine.trust("repo", "\"trusted\"", "");
    let git = "repo/.git/worktrees/linked";
    machine.write("linked/.git", &machine.fill(&format!("gitdir: @/{git}\n")));
    machine.write(&format!("{git}/gitdir"), &machine.fill("@/linked/.git\n"));
    machine.write(&format!("{git}/commondir"), "../..\n");
    machine.write("linked/.codex/config.toml", BINDS);
    assert_eq!(machine.asked("codex", &[], "linked"), Asked::Bound);
    // One the main checkout doesn't know isn't trusted by it.
    machine.write(&format!("{git}/gitdir"), &machine.fill("@/other/.git\n"));
    assert_eq!(machine.asked("codex", &[], "linked"), Asked::Rings);
}

#[test]
fn a_symlinked_cd_is_read_where_codex_looks() {
    let machine = Machine::new();
    machine.trust("repo", "\"trusted\"", "");
    machine.write("repo/.codex/config.toml", BINDS);
    std::os::unix::fs::symlink(machine.path("repo/sub"), machine.path("link")).unwrap();
    // Started through the link, Codex has the folder's own path.
    assert_eq!(
        machine.asked("cd @/link && codex", &[], "home"),
        Asked::Bound
    );
    // `-C` keeps the link's path, whose parents hold no project.
    assert_eq!(machine.asked("codex -C @/link", &[], "home"), Asked::Rings);
    assert_eq!(
        machine.asked("codex -C @/home/../repo/sub", &[], "home"),
        Asked::Bound
    );
}

#[test]
fn a_launch_is_read_where_its_codex_runs() {
    let machine = Machine::new();
    machine.trust("repo", "\"trusted\"", "");
    machine.write("repo/.codex/config.toml", BINDS);
    machine.write("other/config.toml", BINDS);
    std::fs::create_dir_all(machine.path("home/empty")).unwrap();
    for (command, start) in [
        ("cd @/repo && codex", "home"),
        ("cd @/repo; codex", "home"),
        ("cd ../repo && codex", "home"),
        ("cd @/repo || exit 1; codex", "home"),
        ("(cd @/repo && codex)", "home"),
        ("cd ~/../repo && codex", "etc"),
        ("cd \"$HOME/../repo\" && codex", "etc"),
        ("sh -c 'cd @/repo && exec codex'", "home"),
        ("env -C @/repo codex", "home"),
        ("env --chdir=@/repo codex", "home"),
        ("codex -C @/repo", "home"),
        ("codex --cd=@/repo", "home"),
        ("CODEX_HOME=@/other codex", "home"),
        ("export CODEX_HOME=@/other; codex", "home"),
        ("export CODEX_HOME=@/other && codex", "home"),
        ("env CODEX_HOME=@/other codex", "home"),
        ("CODEX_HOME=other codex", ""),
        ("CODEX_HOME= codex", "repo"),
        ("npx @openai/codex@latest", "repo"),
        (
            "npx codex@0.178.0 -c 'tui.keymap.list.accept=\"b\"'",
            "home",
        ),
        ("codex -c 'tui.keymap.list.accept=\"b\"'", "home"),
        ("sh -c \"codex -c tui.keymap.list.accept='b'\"", "home"),
    ] {
        assert_eq!(
            machine.asked(command, &[], start),
            Asked::Bound,
            "{command}"
        );
    }
    for (command, start) in [
        ("codex", "home"),
        ("cd @/home/empty && codex", "repo"),
        ("env -C @/home/empty codex", "repo"),
        ("codex -C @/home/empty", "repo"),
        ("export CODEX_HOME=@/home/empty; codex", "repo"),
        ("my-launcher -c tui.keymap.list.accept='\"b\"'", "home"),
        ("codex -- -C @/repo", "home"),
        // A value outside `tui` that is no TOML is Codex's to judge.
        ("codex -c 'model=[' -c =", "home"),
    ] {
        assert_eq!(
            machine.asked(command, &[], start),
            Asked::Rings,
            "{command}"
        );
    }
    let env = [("CODEX_HOME", "@/other")];
    assert_eq!(machine.asked("codex", &env, "home"), Asked::Bound);
}

#[test]
fn a_launch_the_deck_cannot_follow_is_checked_in_the_files_it_can_find() {
    for command in [
        "cd \"$(find-my-project)\" && codex",
        "cd \"$SOMEWHERE\" && codex",
        ". ./env.sh; codex",
        "(cd /tmp); codex",
        "my-launcher",
        "codex -C /no/such/folder",
    ] {
        let machine = Machine::new();
        let keys = machine.keys(command, &[], "home");
        assert_eq!(ask(&keys), Ok(()), "{command}");
        assert_eq!(ask(&keys), Ok(()), "{command}");
        machine.write("home/.codex/config.toml", BINDS);
        assert!(ask(&keys).is_err(), "{command}");
    }
}

#[test]
fn an_override_replaces_its_action_as_codex_sets_it() {
    let machine = Machine::new();
    machine.write("home/.codex/config.toml", BINDS);
    for (set, asked) in [
        ("tui.keymap.list.accept=\"f12\"", Asked::Rings),
        // Laid over the person's own table, it takes nothing out of it.
        ("tui.keymap.list={}", Asked::Bound),
        ("tui.keymap.list.cancel=\"f12\"", Asked::Bound),
        ("\"tui\".keymap.list.accept=\"f12\"", Asked::Bound),
    ] {
        let command = format!("codex -c '{set}'");
        assert_eq!(machine.asked(&command, &[], "repo"), asked, "{set}");
    }
    machine.write("home/.codex/work.config.toml", HARMLESS);
    assert_eq!(machine.asked("codex -p work", &[], "repo"), Asked::Rings);
}

#[test]
fn a_found_binding_latches_and_an_unreadable_source_does_not() {
    let machine = Machine::new();
    let config = "home/.codex/config.toml";
    let keys = machine.keys("codex", &[], "repo");
    assert_eq!(keys.hold(), None);
    assert_eq!(ask(&keys), Ok(()));
    machine.write(config, BROKEN);
    assert_eq!(ask(&keys), Err(RingKeysHold::Unreadable));
    assert_eq!(keys.hold(), Some(RingKeysHold::Unreadable));
    machine.write(config, "model = \"x\"\n");
    assert_eq!(ask(&keys), Ok(()));
    assert_eq!(keys.hold(), None);
    machine.write(config, BINDS);
    let bound = ask(&keys).unwrap_err();
    assert_eq!(bound.clause(), "key_binding");
    std::fs::remove_file(machine.path(config)).unwrap();
    assert_eq!(ask(&keys), Err(bound));
    assert_eq!(keys.hold(), Some(bound));
}

const CLEAR: Reading = Reading {
    found: Found::Clear,
    resolved: true,
};
const FAILED: Reading = Reading {
    found: Found::Unreadable(Source::User, Hold::Unparsable),
    resolved: true,
};
const LIST: FirstStageBinding = FirstStageBinding {
    context: "list",
    action: Some("accept"),
};

/// A check whose reads each wait for the test's next answer, with how many
/// have started.
fn stalling() -> (
    Arc<CodexRingKeys>,
    mpsc::Sender<Reading>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let (tx, rx) = mpsc::channel();
    let rx = Mutex::new(rx);
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let started = Arc::clone(&reads);
    let keys = CodexRingKeys::reading(move |_| {
        started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        rx.lock().unwrap().recv().unwrap()
    });
    (Arc::new(keys), tx, reads)
}

const SHORT: Duration = Duration::from_millis(20);

/// Wait until no read is out.
fn landed(keys: &CodexRingKeys) {
    let end = Instant::now() + Duration::from_secs(30);
    while keys.lock().out.is_some() {
        assert!(Instant::now() < end, "the read must land");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_stalled_read_is_the_only_one_and_is_recorded() {
    let (keys, answer, reads) = stalling();
    for _ in 0..5 {
        assert_eq!(check(&keys, None, SHORT), Err(RingKeysHold::Unreadable));
    }
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(keys.hold(), Some(RingKeysHold::Unreadable));
    // The late answer frees the slot and clears nothing by itself.
    answer.send(CLEAR).unwrap();
    landed(&keys);
    assert_eq!(keys.hold(), Some(RingKeysHold::Unreadable));
    answer.send(CLEAR).unwrap();
    assert_eq!(ask(&keys), Ok(()));
    assert_eq!(keys.hold(), None);
}

#[test]
fn a_late_binding_still_holds() {
    let (keys, answer, _) = stalling();
    assert!(check(&keys, None, SHORT).is_err());
    answer
        .send(Reading {
            found: Found::Bound(LIST, Source::User),
            resolved: true,
        })
        .unwrap();
    landed(&keys);
    assert_eq!(keys.hold(), Some(RingKeysHold::Bound(LIST)));
}

#[test]
fn repeated_failures_wait_longer_each_time() {
    let (keys, answer, reads) = stalling();
    for _ in 0..3 {
        answer.send(FAILED).unwrap();
    }
    for _ in 0..5 {
        assert_eq!(ask(&keys), Err(RingKeysHold::Unreadable));
    }
    // The first failure is read again at once, the second not for a second.
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2);
    let waits: Vec<u64> = (0..12).map(|n| retry_after(n).as_secs()).collect();
    assert_eq!(waits, [0, 0, 1, 2, 4, 8, 16, 32, 60, 60, 60, 60]);
}

#[test]
fn a_read_that_panics_is_not_left_out() {
    let keys = Arc::new(CodexRingKeys::reading(|_| panic!("a bug in the read")));
    assert_eq!(ask(&keys), Err(RingKeysHold::Unreadable));
    assert!(keys.lock().out.is_none());
}

/// A child of this test, stopped by its own handle. Its programs wait on its
/// input, so one it started ends with it.
#[cfg(target_os = "linux")]
struct Running(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
impl Machine {
    /// A program that is `native/codex` by its own `argv[0]`, and a script
    /// `bin/codex` holding `script`.
    fn install(&self, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(self.path("native")).unwrap();
        let native = self.path("native/codex");
        if !native.exists() {
            std::os::unix::fs::symlink("/bin/sh", native).unwrap();
        }
        self.write("bin/codex", &format!("#!/bin/sh\n{}\n", self.fill(script)));
        let mode = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(self.path("bin/codex"), mode).unwrap();
    }

    /// `argv` running in `dir` with `home` as its `CODEX_HOME`, once a
    /// process of it runs `until` with its environment there to read, which
    /// it is a moment after the arguments are.
    fn run(&self, argv: &[&str], dir: &str, home: &str, until: &str) -> Running {
        let mut child = std::process::Command::new(self.fill(argv[0]));
        child
            .args(argv[1..].iter().map(|arg| self.fill(arg)))
            .current_dir(self.path(dir))
            .env("CODEX_HOME", self.path(home))
            .env("HOME", self.path("home"))
            .stdin(std::process::Stdio::piped());
        self.started(child, until, |pid| {
            crate::composer_probe::observe::proc_environ(pid)
                .is_some_and(|environ| !environ.is_empty())
        })
    }

    /// `child` started, once a process of it runs `until` and is `ready`.
    fn started(
        &self,
        mut child: std::process::Command,
        until: &str,
        ready: impl Fn(u32) -> bool,
    ) -> Running {
        let child = Running(child.spawn().unwrap());
        let until = self.fill(until);
        let runs = |pid: u32| {
            crate::composer_probe::observe::proc_argv(pid)
                .is_some_and(|argv| argv.iter().take(2).any(|word| *word == *until))
                && ready(pid)
        };
        let end = Instant::now() + Duration::from_secs(30);
        let pid = child.0.id();
        while !runs(pid)
            && !crate::composer_probe::observe::children(pid)
                .into_iter()
                .any(runs)
        {
            assert!(Instant::now() < end, "{until} must run");
            std::thread::sleep(Duration::from_millis(2));
        }
        child
    }
}

/// `native/codex`, waiting for its input to end.
#[cfg(target_os = "linux")]
const NATIVE: [&str; 3] = ["@/native/codex", "-c", "read -r _; :"];

#[cfg(target_os = "linux")]
fn asked_of(keys: &Arc<CodexRingKeys>, child: &Running) -> Asked {
    match check(keys, Some(child.0.id()), Duration::from_secs(30)) {
        Ok(()) => Asked::Rings,
        Err(RingKeysHold::Bound(_)) => Asked::Bound,
        Err(RingKeysHold::Unreadable) => Asked::Unreadable,
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_running_codex_is_read_by_its_own_process() {
    let machine = Machine::new();
    machine.trust("repo", "\"trusted\"", "");
    machine.write("repo/.codex/config.toml", BINDS);
    machine.write("other/config.toml", BINDS);
    machine.install("read -r _");
    let shell = ["/bin/sh", "-c", "@/native/codex -c 'read -r _; :'; :"];
    let bound = "tui.keymap.list.accept=\"b\"";
    for (argv, until) in [
        (vec!["@/bin/codex"], "@/bin/codex"),
        (NATIVE.to_vec(), "@/native/codex"),
        (shell.to_vec(), "@/native/codex"),
    ] {
        for (dir, home, args, expected) in [
            ("repo", "home/.codex", vec![], Asked::Bound),
            ("home", "other", vec![], Asked::Bound),
            ("home", "home/.codex", vec!["-C", "@/repo"], Asked::Bound),
            ("home", "home/.codex", vec!["-c", bound], Asked::Bound),
            ("home", "home/.codex", vec![], Asked::Rings),
        ] {
            if argv == shell && !args.is_empty() {
                continue;
            }
            let argv = [argv.clone(), args].concat();
            let child = machine.run(&argv, dir, home, until);
            // The command alone says nothing of any of it.
            let keys = machine.keys("my-launcher", &[], "home");
            assert_eq!(asked_of(&keys, &child), expected, "{dir} {home} {argv:?}");
        }
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_codex_script_is_read_by_the_codex_it_starts() {
    let start = "@/native/codex -c 'read -r _; :'";
    for (script, bound_home, expected) in [
        (
            format!("CODEX_HOME=@/other {start}; :"),
            "other",
            Asked::Bound,
        ),
        (
            format!("cd @/repo; {start}; :"),
            "repo/.codex",
            Asked::Bound,
        ),
        (
            format!("{start} -c 'tui.keymap.list.accept=\"b\"'; :"),
            "unused",
            Asked::Bound,
        ),
        // The script's own home binds, and the Codex it starts reads another.
        (
            format!("CODEX_HOME=@/clean {start}; :"),
            "home/.codex",
            Asked::Rings,
        ),
    ] {
        let machine = Machine::new();
        machine.trust("repo", "\"trusted\"", "");
        std::fs::create_dir_all(machine.path("clean")).unwrap();
        machine.write(&format!("{bound_home}/config.toml"), BINDS);
        machine.install(&script);
        let child = machine.run(&["@/bin/codex"], "home", "home/.codex", "@/native/codex");
        let keys = machine.keys("codex", &[], "home");
        assert_eq!(asked_of(&keys, &child), expected, "{script}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn what_the_command_suggests_never_outlives_the_read_of_the_running_codex() {
    use crate::composer_probe::install::ring_keys_at_spawn;
    let machine = Machine::new();
    machine.install("");
    machine.trust("repo", "\"trusted\"", "");
    machine.write("repo/.codex/config.toml", BINDS);
    machine.write("bound/config.toml", BINDS);
    let clean = machine.path("home/.codex").display().to_string();
    let bound = machine.path("bound").display().to_string();
    for (command, home) in [
        ("work-codex", &bound),
        (". ./env.sh; codex", &bound),
        ("codex", &bound),
        ("if true; then cd @/home; fi; codex", &clean),
        ("direnv exec @/home codex", &clean),
        ("command cd @/home; codex", &clean),
        ("cd @/home || exit 1; codex", &clean),
    ] {
        let env = [
            (
                "HOME".to_string(),
                machine.path("home").display().to_string(),
            ),
            ("CODEX_HOME".to_string(), home.clone()),
        ];
        let repo = machine.path("repo").display().to_string();
        let spawned = || {
            let command = machine.fill(command);
            ring_keys_at_spawn(Some(&command), &env, Some(&repo))
        };
        // Codex runs in another folder, with a home that binds nothing.
        let keys = spawned();
        let child = machine.run(&NATIVE, "home", "home/.codex", "@/native/codex");
        assert_eq!(keys.hold(), None, "{command}");
        assert_eq!(asked_of(&keys, &child), Asked::Rings, "{command}");
        // The binding the running Codex does load holds, and stays.
        let keys = spawned();
        let child = machine.run(&NATIVE, "home", "bound", "@/native/codex");
        assert_eq!(asked_of(&keys, &child), Asked::Bound, "{command}");
        assert!(matches!(keys.hold(), Some(RingKeysHold::Bound(_))));
    }
}

/// The kernel shows a program that is just starting with its arguments and
/// an empty environment for a moment. A Codex with none stands in for one
/// read then.
#[test]
#[cfg(target_os = "linux")]
fn a_codex_whose_environment_is_not_there_yet_is_not_rung() {
    let machine = Machine::new();
    machine.install("");
    let mut codex = std::process::Command::new(machine.fill(NATIVE[0]));
    codex
        .args(&NATIVE[1..])
        .current_dir(machine.path("home"))
        .env_clear()
        .stdin(std::process::Stdio::piped());
    let starting = machine.started(codex, NATIVE[0], |_| true);
    // Neither the default home nor the files the command shows bind.
    let keys = machine.keys("codex", &[], "home");
    assert_eq!(asked_of(&keys, &starting), Asked::Unreadable);
    // It is a failed read, so the next ring asks again.
    let child = machine.run(&NATIVE, "home", "home/.codex", NATIVE[0]);
    assert_eq!(asked_of(&keys, &child), Asked::Rings);
    assert_eq!(keys.hold(), None);
}

#[test]
#[cfg(target_os = "linux")]
fn a_codex_that_changed_while_it_was_read_is_not_read() {
    let machine = Machine::new();
    machine.install("");
    let child = machine.run(&NATIVE, "home", "home/.codex", NATIVE[0]);
    let pid = child.0.id();
    let (start, argv) = seen(pid);
    let start = start.unwrap();
    assert!(launch_of(pid, Some(start), &argv).is_ok());
    for other in [Some(start + 1), None] {
        assert!(launch_of(pid, other, &argv).is_err(), "{other:?}");
    }
}

/// A wrapper that turns into the real Codex with `exec` keeps its pid and its
/// start, so what the walk saw of it must not be joined to what is there now.
#[test]
#[cfg(target_os = "linux")]
fn a_wrapper_that_became_codex_while_it_was_read_is_not_read() {
    use std::io::Write;
    let machine = Machine::new();
    machine.install("read -r _; exec @/native/codex -c 'read -r _; :'");
    let mut child = machine.run(&["@/bin/codex"], "home", "home/.codex", "@/bin/codex");
    let children = crate::composer_probe::observe::children;
    let (pid, start, wrapper) = walk(child.0.id(), seen, children).unwrap();
    assert!(launch_of(pid, start, &wrapper).is_ok());
    child.0.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    let codex = loop {
        let (now, argv) = seen(pid);
        assert_eq!(now, start, "an exec keeps the start");
        if argv.first() == Some(&machine.fill(NATIVE[0])) && launch_of(pid, now, &argv).is_ok() {
            break argv;
        }
        assert!(Instant::now() < end, "the wrapper must start Codex");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_ne!(codex, wrapper);
    assert_eq!(
        launch_of(pid, start, &wrapper).err(),
        Some(std::io::ErrorKind::WouldBlock)
    );
}

/// The kernel lets no one but root look into a program its user may run and
/// not read, as with one another user runs.
#[test]
#[cfg(target_os = "linux")]
fn a_codex_the_deck_may_not_look_into_counts_as_one_it_cannot_follow() {
    use std::os::unix::fs::PermissionsExt;
    let machine = Machine::new();
    let native = machine.path("native/codex");
    std::fs::create_dir_all(machine.path("native")).unwrap();
    std::fs::copy("/bin/sh", &native).unwrap();
    std::fs::set_permissions(&native, std::fs::Permissions::from_mode(0o111)).unwrap();
    let mut codex = std::process::Command::new(&native);
    codex.args(&NATIVE[1..]).stdin(std::process::Stdio::piped());
    let child = machine.started(codex, NATIVE[0], |_| true);
    let pid = child.0.id();
    if std::fs::read_link(format!("/proc/{pid}/cwd")).is_ok() {
        // Root may look.
        return;
    }
    for (config, found) in [
        ("", Found::Clear),
        (BINDS, Found::Bound(LIST, Source::User)),
    ] {
        machine.write("home/.codex/config.toml", config);
        let reading = (machine.keys("codex", &[], "home").reader)(Some(pid));
        let resolved = false;
        assert_eq!(reading, Reading { found, resolved });
    }
    // Its pid went to that program after the walk: it isn't the Codex seen.
    let (start, argv) = seen(pid);
    for (start, expected) in [
        (start, std::io::ErrorKind::PermissionDenied),
        (start.map(|at| at + 1), std::io::ErrorKind::WouldBlock),
    ] {
        assert_eq!(launch_of(pid, start, &argv).err(), Some(expected));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_process_runs_codex_itself_or_as_a_script() {
    for (argv, expected) in [
        ("codex", Some(("", Runs::Itself))),
        ("/opt/codex/bin/codex -C /x", Some(("-C /x", Runs::Itself))),
        (
            "node /lib/node_modules/@openai/codex/bin/codex.js -p w",
            Some(("-p w", Runs::Script)),
        ),
        ("/usr/bin/node /usr/bin/codex", Some(("", Runs::Script))),
        (
            "/bin/sh /home/me/bin/codex resume",
            Some(("resume", Runs::Script)),
        ),
        ("python3.12 /home/me/bin/codex", Some(("", Runs::Script))),
        (
            "/home/me/bin/codex-x86_64-unknown-linux-musl -p w",
            Some(("-p w", Runs::Itself)),
        ),
        ("codex-aarch64-unknown-linux-musl", Some(("", Runs::Itself))),
        ("codex-x86_64-unknown-linux-musl app-server", None),
        ("codex-session-viewer", None),
        ("codex app-server", None),
        ("node /usr/bin/codex mcp-server", None),
        ("bash -c codex", None),
        ("vim /home/me/bin/codex", None),
        ("dot-agent-deck wrap --agent codex -- codex", None),
        ("", None),
    ] {
        let argv: Vec<String> = argv.split_whitespace().map(str::to_string).collect();
        let found = codex_args(&argv).map(|(args, runs)| (args.join(" "), runs));
        let expected = expected.map(|(args, runs)| (args.to_string(), runs));
        assert_eq!(found, expected, "{argv:?}");
    }
    // A program that put its whole title in one word.
    assert_eq!(codex_args(&["npm exec @openai/codex".to_string()]), None);
}

/// [`walk`] from process 1 over `tree`: each process's pid, parent and argv.
#[cfg(target_os = "linux")]
fn walked(tree: &[(u32, u32, &str)]) -> Option<(u32, String)> {
    let read = |pid| {
        let (.., argv) = tree.iter().find(|(own, ..)| *own == pid).unwrap();
        let argv = argv.split_whitespace().map(str::to_string);
        (Some(u64::from(pid)), argv.collect())
    };
    let children = |pid| {
        let below = tree.iter().filter(|(_, parent, _)| *parent == pid);
        below.map(|(own, ..)| *own).collect()
    };
    walk(1, read, children).map(|(pid, start, argv)| {
        assert_eq!(start, Some(u64::from(pid)));
        (pid, codex_args(&argv).unwrap().0.join(" "))
    })
}

#[test]
#[cfg(target_os = "linux")]
fn the_walk_looks_at_no_more_than_its_most_processes() {
    let most = PROCESSES_MAX as u32;
    for (last, expected) in [(most, Some((most, String::new()))), (most + 1, None)] {
        let mut tree = vec![(1, 0, "sh")];
        tree.extend((2..last).map(|pid| (pid, 1, "sleep 9")));
        tree.push((last, 1, "codex"));
        assert_eq!(walked(&tree), expected, "Codex is process {last}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_codex_beside_a_script_is_not_the_one_the_script_runs() {
    let script = (2, 1, "sh /bin/codex -p script");
    let beside = (3, 1, "codex -p beside");
    let tree = [(1, 0, "sh"), script, beside, (4, 2, "sleep 9")];
    assert_eq!(walked(&tree), Some((2, "-p script".to_string())));
    let tree = [(1, 0, "sh"), script, beside, (4, 2, "codex -p below")];
    assert_eq!(walked(&tree), Some((4, "-p below".to_string())));
}

#[test]
fn an_override_with_endless_segments_is_ignored() {
    let machine = Machine::new();
    let long = vec!["a"; 60_000].join(".");
    let command = format!("codex -c {long}=1");
    assert_eq!(machine.asked(&command, &[], "repo"), Asked::Rings);
    machine.write("home/.codex/config.toml", BINDS);
    assert_eq!(machine.asked(&command, &[], "repo"), Asked::Bound);
}

#[test]
fn a_launch_counts_as_followed_only_where_each_step_is_one_the_deck_knows() {
    let machine = Machine::new();
    std::fs::create_dir_all(machine.path("other")).unwrap();
    let env = |name: &str| (name == "HOME").then(|| machine.path("home").into_os_string());
    let resolved = |command: &str| {
        Launch::of_command(&machine.fill(command), &env, machine.path("repo")).resolved
    };
    for command in [
        "codex",
        "exec codex --yolo",
        "cd @/home && codex",
        "cd ~; codex",
        "CODEX_HOME=@/other codex",
        "export CODEX_HOME=@/other; codex",
        "env CODEX_HOME=@/other codex",
        "env -C @/home codex",
        "env --chdir=@/home codex",
        "sh -c 'cd @/home && exec codex -C @/repo'",
        "npx @openai/codex@latest",
        "npx -y codex",
        "bunx codex",
    ] {
        assert!(resolved(command), "{command}");
    }
    for command in [
        "my-launcher",
        "direnv exec . codex",
        "sudo codex",
        "mise exec codex@latest -- codex",
        "npx dotenv -e .env -- codex",
        "bunx dotenv codex",
        "if true; then cd @/home; fi; codex",
        "command cd @/home; codex",
        ". ./env.sh; codex",
        "(cd @/home && codex)",
        "cd @/home || exit 1; codex",
        "cd @/home | cat; codex",
        "cd @/home & codex",
        "unset CODEX_HOME; codex",
        "CODEX_HOME=@/other; codex",
        "export CODEX_HOME; codex",
        "env -u CODEX_HOME codex",
        "env -i codex",
        "cd -; codex",
        "cd \"$(cat dir)\" && codex",
        "cd `cat dir` && codex",
        "cd \"$NOT_SET\" && codex",
        "codex -C \"$NOT_SET\"",
    ] {
        assert!(!resolved(command), "{command}");
    }
}
