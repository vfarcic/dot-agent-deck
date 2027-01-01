//! PRD #1666 part 3 (Q35-18; R6 §9, R5 §7.1): the files an agent reads its
//! key bindings from (`src/composer_probe/keymap.rs`), over temporary
//! directories only: Claude Code's `keybindings.json` read at spawn and again
//! before an admission and at a settlement, with its creation, change and
//! removal in between; and Codex's pinned sources, their precedence and the
//! read before the spawn against the one after the first ready frame.

#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dot_agent_deck::composer_probe::keymap::{
    ClaudeKeymap, CodexBaseline, CodexSources, Hold, SOURCE_BYTES, SourceRead, Unreadable,
    claude_keybindings_path, codex_key, codex_keymap, is_ctrl_g, read_source,
};
use dot_agent_deck::doorbell_activation::{
    EditorProbe, EditorSelection, ExportShape, KeymapSource, Measurement, PasteToggles,
};
use spec::spec;

#[allow(clippy::duplicate_mod)] // once per file of a `fast_*` target
#[path = "../src/test_temp.rs"]
mod test_temp;

/// Past the coarse clock's tick, so a rewrite's timestamps move.
const TICK: Duration = Duration::from_millis(30);

const CODEX_ORDER: &[KeymapSource] = &[
    KeymapSource::CodexConfig,
    KeymapSource::CodexProfile,
    KeymapSource::CodexProject,
    KeymapSource::CodexOverride,
];

fn probe(loaded: Measurement<()>) -> EditorProbe<'static> {
    EditorProbe {
        export: ExportShape::ClaudeTmpdir,
        selection: EditorSelection::ClaudeCode,
        paste_toggles: PasteToggles {
            disables: 1,
            enables: 1,
        },
        keymap_sources: &[KeymapSource::ClaudeKeybindings],
        keymap_loaded_at_start: loaded,
        inert_candidates: &[],
        pasted_bel_is_text: Measurement::Absent,
    }
}

fn verified() -> EditorProbe<'static> {
    probe(Measurement::Verified(()))
}

/// A binding that leaves Ctrl+G alone.
const UNRELATED: &str = r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+e":"chat:submit"}}]}"#;

fn write(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
}

fn keybindings(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("keybindings.json")
}

/// Scenario: A `keybindings.json` with a binding that leaves Ctrl+G alone is read at spawn for a release whose record verifies P-KB1, then read again before an admission and at a settlement with nothing changed: both allow the probe. The control writes different bindings between the admission and the settlement: the settlement holds with "changed".
#[spec("inbox/probe/014")]
#[test]
fn probe_014_an_unchanged_file_allows_at_admission_and_settlement() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    write(&path, UNRELATED);
    let keymap = ClaudeKeymap::at_spawn(path.clone(), &verified());
    assert!(matches!(keymap.spawn_read(), SourceRead::Present { .. }));
    assert_eq!(keymap.check(), Ok(()), "admission");
    assert_eq!(keymap.check(), Ok(()), "settlement");

    let control = ClaudeKeymap::at_spawn(path.clone(), &verified());
    assert_eq!(control.check(), Ok(()), "admission");
    write(&path, r#"{"bindings":[]}"#);
    assert_eq!(control.check(), Err(Hold::Changed), "settlement");
}

/// Scenario: The file read at spawn is changed before the admission: the admission holds with "changed", and after the original bytes are written back the settlement and a later admission still hold, since a change holds the rest of the generation. The control is a new generation spawned on the restored file, which allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_change_since_spawn_holds_the_rest_of_the_generation() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    write(&path, UNRELATED);
    let keymap = ClaudeKeymap::at_spawn(path.clone(), &verified());
    write(&path, r#"{"bindings":[{"context":"Chat","bindings":{}}]}"#);
    assert_eq!(keymap.check(), Err(Hold::Changed), "admission");
    std::thread::sleep(TICK);
    write(&path, UNRELATED);
    assert_eq!(keymap.check(), Err(Hold::Changed), "settlement");
    assert_eq!(keymap.check(), Err(Hold::Changed), "a later admission");

    let next = ClaudeKeymap::at_spawn(path, &verified());
    assert_eq!(next.check(), Ok(()), "a new generation reads anew");
}

/// Scenario: With no `keybindings.json` at spawn the admission allows the probe, then the file is created before the settlement, which holds with "changed"; with one at spawn that is removed before the admission, the admission holds. The controls keep the file absent, and present, throughout: both allow the probe at the admission and the settlement.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_creation_and_removal_between_reads_hold() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    let created = ClaudeKeymap::at_spawn(path.clone(), &verified());
    assert_eq!(created.spawn_read(), &SourceRead::Absent);
    assert_eq!(created.check(), Ok(()), "admission, still absent");
    write(&path, UNRELATED);
    assert_eq!(
        created.check(),
        Err(Hold::Changed),
        "created before the settlement"
    );

    let removed = ClaudeKeymap::at_spawn(path.clone(), &verified());
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        removed.check(),
        Err(Hold::Changed),
        "removed before the admission"
    );

    let absent = ClaudeKeymap::at_spawn(path.clone(), &verified());
    assert_eq!(absent.check(), Ok(()));
    assert_eq!(absent.check(), Ok(()));
    write(&path, UNRELATED);
    let present = ClaudeKeymap::at_spawn(path, &verified());
    assert_eq!(present.check(), Ok(()));
    assert_eq!(present.check(), Ok(()));
}

/// Scenario: The file is rewritten with the very bytes read at spawn, after the clock moved: its contents hash the same but its times don't, so the admission holds with "changed". The file is also replaced by a new file with the same bytes under the same name, which holds too. The control reads the untouched file again and allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_the_same_bytes_written_again_still_hold() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    write(&path, UNRELATED);
    let rewritten = ClaudeKeymap::at_spawn(path.clone(), &verified());
    std::thread::sleep(TICK);
    write(&path, UNRELATED);
    assert_eq!(rewritten.check(), Err(Hold::Changed));

    let replaced = ClaudeKeymap::at_spawn(path.clone(), &verified());
    let other = dir.path().join("other.json");
    write(&other, UNRELATED);
    std::fs::rename(&other, &path).unwrap();
    assert_eq!(replaced.check(), Err(Hold::Changed), "a new inode");

    let fresh = ClaudeKeymap::at_spawn(path, &verified());
    assert_eq!(fresh.check(), Ok(()));
}

/// Scenario: A release whose record leaves P-KB1 absent, as every record does until M49b is measured, holds with "unmeasured" on an unchanged file and on no file at all. The control is the same file with P-KB1 verified, which allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_an_unmeasured_p_kb1_holds() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    let none = ClaudeKeymap::at_spawn(path.clone(), &probe(Measurement::Absent));
    assert_eq!(none.check(), Err(Hold::Unmeasured));
    write(&path, UNRELATED);
    let unmeasured = ClaudeKeymap::at_spawn(path.clone(), &probe(Measurement::Absent));
    assert_eq!(unmeasured.check(), Err(Hold::Unmeasured));
    let control = ClaudeKeymap::at_spawn(path, &verified());
    assert_eq!(control.check(), Ok(()));
}

/// Scenario: Unchanged `keybindings.json` files that unbind Ctrl+G, bind the external-editor action to another key, put Ctrl+G inside a chord, or bind it explicitly each hold with "rebound"; a file that isn't JSON holds as unparsable, a directory, a FIFO and a file over the size limit as unreadable. The control binds other keys only and allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_claude_rebinding_or_an_unreadable_file_holds() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    for (contents, want) in [
        (
            r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+g":null}}]}"#,
            Err(Hold::Rebound),
        ),
        (
            r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+e":"chat:externalEditor"}}]}"#,
            Err(Hold::Rebound),
        ),
        (
            r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+x ctrl+g":"chat:submit"}}]}"#,
            Err(Hold::Rebound),
        ),
        (
            r#"{"bindings":[{"context":"Chat","bindings":{"Ctrl+G":"chat:externalEditor"}}]}"#,
            Err(Hold::Rebound),
        ),
        ("{not json", Err(Hold::Unparsable)),
        (UNRELATED, Ok(())),
    ] {
        write(&path, contents);
        let keymap = ClaudeKeymap::at_spawn(path.clone(), &verified());
        assert_eq!(keymap.check(), want, "{contents}");
    }

    let as_dir = dir.path().join("as-dir");
    std::fs::create_dir(&as_dir).unwrap();
    let keymap = ClaudeKeymap::at_spawn(as_dir, &verified());
    assert_eq!(
        keymap.check(),
        Err(Hold::Unreadable(Unreadable::NotRegular))
    );

    let fifo = dir.path().join("fifo");
    let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert_eq!(
        read_source(&fifo),
        SourceRead::Unreadable(Unreadable::NotRegular),
        "a FIFO with no writer doesn't hang the read"
    );

    let big = dir.path().join("big.json");
    std::fs::write(&big, vec![b' '; SOURCE_BYTES as usize + 1]).unwrap();
    assert_eq!(
        read_source(&big),
        SourceRead::Unreadable(Unreadable::TooLarge)
    );
    std::fs::write(&big, vec![b' '; SOURCE_BYTES as usize]).unwrap();
    assert!(matches!(read_source(&big), SourceRead::Present { .. }));
}

/// Scenario: `keybindings.json` is a symlink to a file elsewhere: it is read through the link, its identity the target's, and allows the probe while nothing changes. Pointing the link at another file with the same bytes holds with "changed". The control leaves the link alone and allows the probe at both reads.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_symlinked_file_is_read_through_and_retargeting_holds() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    let first = dir.path().join("first.json");
    let second = dir.path().join("second.json");
    write(&first, UNRELATED);
    write(&second, UNRELATED);
    std::os::unix::fs::symlink(&first, &path).unwrap();
    assert_eq!(
        read_source(&path),
        read_source(&first),
        "the target's identity"
    );

    let control = ClaudeKeymap::at_spawn(path.clone(), &verified());
    assert_eq!(control.check(), Ok(()));
    assert_eq!(control.check(), Ok(()));

    let retargeted = ClaudeKeymap::at_spawn(path.clone(), &verified());
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&second, &path).unwrap();
    assert_eq!(retargeted.check(), Err(Hold::Changed));
}

/// Scenario: Claude's `keybindings.json` is looked for under `HOME/.claude` when `CLAUDE_CONFIG_DIR` isn't in the agent's environment. With `CLAUDE_CONFIG_DIR` set, or set but empty, the lookup holds as unmeasured instead of following it, and so does a `HOME` that is unset, empty or relative.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_where_claude_reads_its_bindings() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    };
    assert_eq!(
        claude_keybindings_path(env(&[("HOME", "/h"), ("CLAUDE_CONFIG_DIR", "/c")])),
        Err(Hold::Unmeasured)
    );
    assert_eq!(
        claude_keybindings_path(env(&[("HOME", "/h"), ("CLAUDE_CONFIG_DIR", "")])),
        Err(Hold::Unmeasured),
        "present but empty"
    );
    assert_eq!(
        claude_keybindings_path(env(&[("HOME", "/h")])),
        Ok(PathBuf::from("/h/.claude/keybindings.json"))
    );
    for home in [&[][..], &[("HOME", "")], &[("HOME", "h")]] {
        assert_eq!(
            claude_keybindings_path(env(home)),
            Err(Hold::Unmeasured),
            "{home:?}"
        );
    }
}

/// Scenario: Ctrl+G is recognised in the spellings the keymap files use, in either case and with spaces, and nothing else is: not Ctrl+H, not plain G, not Alt+G.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_ctrl_g_in_its_spellings() {
    for key in [
        "ctrl+g",
        "Ctrl+G",
        "ctrl-g",
        "control+g",
        "C-g",
        "<c-g>",
        "^G",
        "ctrl + g",
    ] {
        assert!(is_ctrl_g(key), "{key}");
    }
    for key in ["ctrl+h", "g", "alt+g", "ctrl+shift+g", "f6", ""] {
        assert!(!is_ctrl_g(key), "{key}");
    }
}

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

/// Scenario: A launcher such as `devbox run codex-big` starts Codex with `-c` options of its own that the deck's launch line never shows (issue #2258). Codex bound with only overrides that can't set a key binding (`model_reasoning_effort`, `check_for_update_on_startup`), even beside the telemetry shim's `otel` pair, matches the spawn's baseline. One that adds a `tui` override, a `profile` or `profiles` key, a quoted key, a value with a newline that adds another key, an `otel` override the telemetry shim didn't write, the deck wrapper's `shell_environment_policy` pair anywhere but first, a `-p` profile, or that drops one of the baseline's own overrides still holds as changed.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_launchers_keymap_neutral_overrides_match_the_baseline() {
    let home = test_temp::tempdir().unwrap();
    let cwd = test_temp::tempdir().unwrap();
    let launcher = CodexBaseline::at_spawn(home.path(), &args(&["run", "codex-big"]), cwd.path())
        .expect("a launcher's baseline");
    let neutral = args(&[
        "--model",
        "gpt-6.1-sol",
        "-c",
        "model_reasoning_effort=high",
        "-c",
        "check_for_update_on_startup=false",
    ]);
    assert_eq!(launcher.bound(home.path(), &neutral, cwd.path()), Ok(()));
    let shim = [
        args(&[
            "-c",
            r#"otel.trace_exporter={otlp-http={endpoint="http://127.0.0.1:4318/v1/traces",protocol="binary"}}"#,
        ]),
        neutral.clone(),
    ]
    .concat();
    assert_eq!(
        launcher.bound(home.path(), &shim, cwd.path()),
        Ok(()),
        "the telemetry shim's pair in front"
    );
    for (extra, why) in [
        (
            args(&["-c", "tui.keymap.global.open_external_editor=ctrl-e"]),
            "a tui override",
        ),
        (args(&["-c", "tui={keymap={}}"]), "a tui table"),
        (args(&["-c", "profile=other"]), "a profile key"),
        (args(&["-c", "profiles.other.model=o3"]), "a profiles key"),
        (args(&["-c", "\"tui\".keymap={}"]), "a quoted key"),
        (args(&["-p", "other"]), "a profile flag"),
        (args(&["-c", "no-equals"]), "an override with no value"),
        (
            args(&[
                "-c",
                "model=\"o3\"\ntui.keymap.global.open_external_editor=\"f6\"",
            ]),
            "a newline adding a key after the value",
        ),
        (
            args(&["-c", "otel.trace_exporter={}"]),
            "an otel override the shim didn't write",
        ),
        (
            args(&["-c", "shell_environment_policy.set={}"]),
            "the wrapper's pair anywhere but first",
        ),
    ] {
        let launch = [neutral.clone(), extra].concat();
        assert!(
            launcher.bound(home.path(), &launch, cwd.path()).is_err(),
            "{why}"
        );
    }
    let own = CodexBaseline::at_spawn(home.path(), &args(&["-c", "model=o3"]), cwd.path()).unwrap();
    assert_eq!(
        own.bound(
            home.path(),
            &args(&["-c", "model=o3", "-c", "model_reasoning_effort=high"]),
            cwd.path()
        ),
        Ok(()),
        "the baseline's own override kept, a neutral one added"
    );
    assert_eq!(
        own.bound(
            home.path(),
            &args(&["-c", "model_reasoning_effort=high"]),
            cwd.path()
        ),
        Err(Hold::Changed),
        "the baseline's own override dropped"
    );
}

/// Scenario: Codex's launch arguments name its sources: `-c`, `--config`, `--config=` and the attached `-ck=v` and `-c=k=v` forms are overrides in command-line order, `-p`/`--profile` selects `CODEX_HOME/<name>.config.toml` (the last one wins), and nothing after `--` is read. A flag with no value, or an empty profile name, holds as unparsable. The control, with no such flag, has the config file only.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_sources_from_its_launch() {
    let home = Path::new("/ch");
    let sources = CodexSources::from_launch(
        home,
        &args(&[
            "-c",
            "a=1",
            "--config",
            "b=2",
            "--config=c=3",
            "-cd=4",
            "-c=e=5",
            "-p",
            "one",
            "--profile=two",
            "-m",
            "o3",
            "--",
            "-c",
            "z=9",
        ]),
        vec![PathBuf::from("/p/.codex/config.toml")],
    )
    .unwrap();
    assert_eq!(sources.config, PathBuf::from("/ch/config.toml"));
    assert_eq!(sources.profile, Some(PathBuf::from("/ch/two.config.toml")));
    assert_eq!(sources.overrides, ["a=1", "b=2", "c=3", "d=4", "e=5"]);
    assert_eq!(
        sources.projects,
        vec![PathBuf::from("/p/.codex/config.toml")]
    );

    assert_eq!(
        CodexSources::from_launch(home, &args(&["-c"]), vec![]),
        Err(Hold::Unparsable)
    );
    assert_eq!(
        CodexSources::from_launch(home, &args(&["--profile="]), vec![]),
        Err(Hold::Unparsable)
    );
    let control = CodexSources::from_launch(home, &args(&["-m", "o3"]), vec![]).unwrap();
    assert_eq!(control.profile, None);
    assert!(control.overrides.is_empty());
}

/// A Codex home and project in a temporary directory.
struct Codex {
    dir: tempfile::TempDir,
}

impl Codex {
    fn new() -> Codex {
        let codex = Codex {
            dir: test_temp::tempdir().unwrap(),
        };
        std::fs::create_dir_all(codex.home()).unwrap();
        std::fs::create_dir_all(codex.dir.path().join("project/.codex")).unwrap();
        codex
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn config(&self) -> PathBuf {
        self.home().join("config.toml")
    }

    fn profile(&self) -> PathBuf {
        self.home().join("work.config.toml")
    }

    fn project(&self) -> PathBuf {
        self.dir.path().join("project/.codex/config.toml")
    }

    fn sources(&self, launch: &[&str]) -> CodexSources {
        CodexSources::from_launch(&self.home(), &args(launch), vec![self.project()]).unwrap()
    }

    /// Reads twice with nothing between and resolves in `order`.
    fn resolve(&self, launch: &[&str], order: &[KeymapSource]) -> Result<(), Hold> {
        let sources = self.sources(launch);
        codex_keymap(&sources.read(), &sources.read(), order)
    }
}

fn editor_on(key: &str) -> String {
    format!("[tui.keymap.global]\nopen_external_editor = \"{key}\"\n")
}

/// Scenario: Codex's sources merge in the release record's order, a later source winning: Ctrl+G moved to F6 in `config.toml` and back by `-c` allows the probe, the reverse holds as rebound; the profile overrides `config.toml`, and the project file overrides the profile. Resolving the same files in the reversed order flips each outcome, so the order is the record's data. A profile with no keymap, a `-c` that doesn't touch it, and no sources at all each allow the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_sources_merge_in_the_records_precedence() {
    let reversed: Vec<KeymapSource> = CODEX_ORDER.iter().rev().copied().collect();
    let restore = "-ctui.keymap.global.open_external_editor=ctrl-g";
    let move_off = "-ctui.keymap.global.open_external_editor=f6";

    let codex = Codex::new();
    assert_eq!(codex.resolve(&[], CODEX_ORDER), Ok(()), "no sources");
    assert_eq!(codex.resolve(&["-c", "model=\"o3\""], CODEX_ORDER), Ok(()));

    write(&codex.config(), &editor_on("f6"));
    assert_eq!(codex.resolve(&[], CODEX_ORDER), Err(Hold::Rebound));
    assert_eq!(codex.resolve(&[restore], CODEX_ORDER), Ok(()), "-c wins");
    assert_eq!(codex.resolve(&[restore], &reversed), Err(Hold::Rebound));

    write(&codex.config(), &editor_on("ctrl-g"));
    assert_eq!(codex.resolve(&[move_off], CODEX_ORDER), Err(Hold::Rebound));
    assert_eq!(codex.resolve(&[move_off], &reversed), Ok(()));

    write(&codex.config(), &editor_on("f6"));
    write(&codex.profile(), &editor_on("ctrl-g"));
    assert_eq!(
        codex.resolve(&["-p", "work"], CODEX_ORDER),
        Ok(()),
        "the profile over the config"
    );
    assert_eq!(
        codex.resolve(&["-p", "work"], &reversed),
        Err(Hold::Rebound)
    );

    write(&codex.profile(), &editor_on("f6"));
    write(&codex.project(), &editor_on("ctrl-g"));
    assert_eq!(
        codex.resolve(&["-p", "work"], CODEX_ORDER),
        Ok(()),
        "the project over the profile"
    );
    assert_eq!(
        codex.resolve(&["-p", "work"], &reversed),
        Err(Hold::Rebound)
    );

    write(&codex.config(), "model = \"o3\"\n");
    write(&codex.profile(), "model = \"o4\"\n");
    write(&codex.project(), "");
    assert_eq!(codex.resolve(&["-p", "work"], CODEX_ORDER), Ok(()));
}

/// Scenario: The effective keymap holds as rebound when another action is on Ctrl+G or the external editor isn't on it, as unknown when the keymap, a context or a binding isn't the shape a binding has, as unparsable when a file or a `-c` can't be read as TOML, as unreadable when a file can't be read, and as unpinned when a source the record doesn't list is present. The controls bind the editor to Ctrl+G explicitly, alone or with another key, and other actions elsewhere, and allow the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_bindings_that_hold() {
    let codex = Codex::new();
    for (config, want) in [
        (
            "[tui.keymap.global]\ncopy = \"ctrl-g\"\n".to_string(),
            Err(Hold::Rebound),
        ),
        (
            "[tui.keymap.editor]\ninsert_newline = [\"f2\", \"ctrl-g\"]\n".to_string(),
            Err(Hold::Rebound),
        ),
        (
            "[tui.keymap.global]\nopen_external_editor = []\n".to_string(),
            Err(Hold::Rebound),
        ),
        (editor_on("f6"), Err(Hold::Rebound)),
        (
            "[tui]\nkeymap = \"f6\"\n".to_string(),
            Err(Hold::UnknownKey),
        ),
        ("tui = 1\n".to_string(), Err(Hold::UnknownKey)),
        (
            "[tui.keymap]\nquit = \"ctrl+q\"\n".to_string(),
            Err(Hold::UnknownKey),
        ),
        (
            "[tui.keymap.global]\ncopy = 7\n".to_string(),
            Err(Hold::UnknownKey),
        ),
        ("[tui.keymap\n".to_string(), Err(Hold::Unparsable)),
        (editor_on("ctrl-g"), Ok(())),
        (
            "[tui.keymap.global]\nopen_external_editor = [\"ctrl-g\", \"f6\"]\ncopy = \"ctrl-o\"\n"
                .to_string(),
            Ok(()),
        ),
    ] {
        write(&codex.config(), &config);
        assert_eq!(codex.resolve(&[], CODEX_ORDER), want, "{config}");
    }

    write(&codex.config(), "");
    assert_eq!(
        codex.resolve(
            &["-c", "tui.keymap={global={open_external_editor=\"f6\"}}"],
            CODEX_ORDER
        ),
        Err(Hold::Rebound),
        "an inline table"
    );
    assert_eq!(
        codex.resolve(&["-c", "no-equals-sign"], CODEX_ORDER),
        Err(Hold::Unparsable)
    );
    assert_eq!(
        codex.resolve(&["-c", "tui..keymap=1"], CODEX_ORDER),
        Err(Hold::Unparsable)
    );
    std::fs::write(codex.config(), [0xff, 0xfe]).unwrap();
    assert_eq!(
        codex.resolve(&[], CODEX_ORDER),
        Err(Hold::Unparsable),
        "not UTF-8"
    );
    std::fs::remove_file(codex.config()).unwrap();
    std::fs::create_dir(codex.config()).unwrap();
    assert_eq!(
        codex.resolve(&[], CODEX_ORDER),
        Err(Hold::Unreadable(Unreadable::NotRegular))
    );
    std::fs::remove_dir(codex.config()).unwrap();

    let no_profile = [
        KeymapSource::CodexConfig,
        KeymapSource::CodexProject,
        KeymapSource::CodexOverride,
    ];
    assert_eq!(
        codex.resolve(&["-p", "work"], &no_profile),
        Err(Hold::Unpinned)
    );
    assert_eq!(
        codex.resolve(&[], &no_profile),
        Ok(()),
        "no profile selected"
    );
}

/// Scenario: A Codex keymap with a context, an action or a key spelling outside what both pinned releases accept holds as unknown: an unknown context (also an empty one), an unknown action beside known ones, a name only the newer release has, and spellings the grammar refuses (`+` instead of `-`, a modifier after the key, three strokes, `f25`, `cmd-`, `leader`). Ctrl+G in another spelling the grammar accepts, on another action or in a chord, holds as rebound. The controls bind known actions in known contexts with accepted spellings, leave a known context empty, and spell the editor's Ctrl+G with Codex's aliases; each allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_names_and_spellings_outside_the_pinned_schema_hold() {
    let codex = Codex::new();
    let copy_on = |key: &str| format!("[tui.keymap.global]\ncopy = \"{key}\"\n");
    let mut cases = vec![
        (
            "[tui.keymap.unmeasured_context]\nunmeasured_action = \"f6\"\n".to_string(),
            Err(Hold::UnknownKey),
        ),
        (
            "[tui.keymap.unmeasured_context]\n".to_string(),
            Err(Hold::UnknownKey),
        ),
        (
            "[tui.keymap.global]\ncopy = \"ctrl-o\"\nnot_a_measured_action = \"f6\"\n".to_string(),
            Err(Hold::UnknownKey),
        ),
        (
            "[tui.keymap.global]\nleader = \"ctrl-x\"\n".to_string(),
            Err(Hold::UnknownKey),
        ),
        (editor_on("ctrl+g"), Err(Hold::UnknownKey)),
        (
            "[tui.keymap.global]\nopen_external_editor = [\"ctrl-g\", \"unmeasured-key\"]\n"
                .to_string(),
            Err(Hold::UnknownKey),
        ),
    ];
    for spelling in [
        "unmeasured-key",
        "ctrl+o",
        "o-ctrl",
        "ctrl-ctrl-o",
        "ctrl-x ctrl-y ctrl-z",
        "f25",
        "cmd-o",
        "leader c",
        "",
        " ",
    ] {
        cases.push((copy_on(spelling), Err(Hold::UnknownKey)));
    }
    for spelling in ["Control-G", "CTRL--g", "ctrl-x ctrl-g", "ctrl-g x"] {
        cases.push((copy_on(spelling), Err(Hold::Rebound)));
    }
    cases.push((editor_on("ctrl-g x"), Err(Hold::Rebound)));
    cases.extend([
        (
            "[tui.keymap.global]\ncopy = \"ctrl-o\"\n[tui.keymap.pager]\nclose = [\"q\", \"escape\"]\n[tui.keymap.list]\npage_up = \"alt-pgup\"\n[tui.keymap.editor]\n"
                .to_string(),
            Ok(()),
        ),
        (copy_on("f24"), Ok(())),
        (copy_on("ctrl-shift-g"), Ok(())),
        (copy_on("ctrl-x g"), Ok(())),
        (editor_on("Control-G"), Ok(())),
        (editor_on(" CTRL--g "), Ok(())),
    ]);
    for (config, want) in cases {
        write(&codex.config(), &config);
        assert_eq!(codex.resolve(&[], CODEX_ORDER), want, "{config}");
    }
}

/// Scenario: Codex key spellings read in the grammar both pinned releases accept: each alias becomes its canonical key, each named key, printable character and function key up to F24 is kept, modifiers in any order and spelling come out as `ctrl-alt-shift-`, and a two-stroke chord stays two strokes. Spellings the grammar refuses read as nothing.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_key_spellings_in_the_pinned_grammar() {
    for (raw, want) in [
        ("escape", "esc"),
        ("Return", "enter"),
        ("spacebar", "space"),
        ("pgup", "page-up"),
        ("PageUp", "page-up"),
        ("pgdn", "page-down"),
        ("pagedown", "page-down"),
        ("del", "delete"),
        ("shift-option-control-x", "ctrl-alt-shift-x"),
        ("Control-G", "ctrl-g"),
        ("f1", "f1"),
        ("F24", "f24"),
        ("?", "?"),
    ] {
        assert_eq!(codex_key(raw), Some(vec![want.to_string()]), "{raw}");
    }
    for named in [
        "enter",
        "tab",
        "backspace",
        "esc",
        "delete",
        "up",
        "down",
        "left",
        "right",
        "home",
        "end",
        "page-up",
        "page-down",
        "space",
        "minus",
    ] {
        assert_eq!(
            codex_key(&format!("alt-{named}")),
            Some(vec![format!("alt-{named}")]),
            "{named}"
        );
    }
    assert_eq!(
        codex_key("ctrl-x  ctrl-g"),
        Some(vec!["ctrl-x".to_string(), "ctrl-g".to_string()])
    );
    for refused in [
        "",
        "-",
        "ctrl",
        "ctrl+g",
        "g-ctrl",
        "alt-alt-g",
        "f0",
        "f25",
        "super-g",
        "cmd-g",
        "leader g",
        "a b c",
        "ctrl-é",
        "insert",
    ] {
        assert_eq!(codex_key(refused), None, "{refused}");
    }
}

/// Scenario: Claude's `keybindings.json` is read as strings wherever they sit: Ctrl+G as a value rather than a member name, the external-editor action as a member name rather than a value, either one deep in nested arrays and objects, and Ctrl+G spelled with spaces, in a chord or alone, each hold as rebound. The control, a document of unrelated bindings that also uses spaced spellings and strings that merely contain a `g`, allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_claude_scan_reads_every_string() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    for (contents, want) in [
        (
            r#"{"bindings":[{"key":"ctrl+g","action":"chat:submit"}]}"#,
            Err(Hold::Rebound),
        ),
        (r#"{"chat:externalEditor":null}"#, Err(Hold::Rebound)),
        (
            r#"{"a":[{"b":[{"c":"chat:externalEditor"}]}]}"#,
            Err(Hold::Rebound),
        ),
        (r#"{"a":[{"b":[{"^G":1}]}]}"#, Err(Hold::Rebound)),
        (
            r#"{"bindings":[{"context":"Chat","bindings":{"ctrl + g":"chat:submit"}}]}"#,
            Err(Hold::Rebound),
        ),
        (
            r#"{"bindings":[{"key":"ctrl + x  ctrl + g","action":"chat:submit"}]}"#,
            Err(Hold::Rebound),
        ),
        (
            r#"{"bindings":[{"key":"Control - G"}]}"#,
            Err(Hold::Rebound),
        ),
        (
            r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+e":"chat:submit","ctrl + x ctrl + h":"chat:cancel"}}],"note":"go, gauge"}"#,
            Ok(()),
        ),
    ] {
        write(&path, contents);
        let keymap = ClaudeKeymap::at_spawn(path.clone(), &verified());
        assert_eq!(keymap.check(), want, "{contents}");
    }
}

/// Scenario: Claude's `keybindings.json` spells Ctrl+G in ways splitting a string into strokes would lose — whitespace inside a word (`c trl+g`, `ct rl+g`, `< c-g >`) or a stroke followed by a word starting with `-` (`ctrl+g -`) — in a member name and in a value; each holds as rebound, as do a stroke split by something other than whitespace (`ctrl + (g)`, alone or after another stroke) and a string that only happens to contain a spelling (`ctrl+gx`). The control, a document of unrelated bindings and near-miss words, allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_claude_spellings_strokes_would_split_hold() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    for spelling in [
        "c trl+g",
        "ct rl+g",
        "< c-g >",
        "C ontrol - G",
        "ctrl+g -",
        "ctrl+x ctrl+g -",
        "ctrl + (g)",
        "ctrl+x, ctrl + (g)",
        "ctrl+gx",
    ] {
        for contents in [
            serde_json::json!({"bindings": [{"context": "Chat", "bindings": {spelling: null}}]}),
            serde_json::json!({"bindings": [{"key": spelling, "action": "chat:submit"}]}),
        ] {
            write(&path, &contents.to_string());
            let keymap = ClaudeKeymap::at_spawn(path.clone(), &verified());
            assert_eq!(keymap.check(), Err(Hold::Rebound), "{contents}");
        }
    }

    write(
        &path,
        r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+h":"chat:submit","c-h":null,"^h":"chat:cancel","<c-x> -":"chat:killAgents"}}],"note":"go, gauge, chat: external, ctrl+ h g"}"#,
    );
    let control = ClaudeKeymap::at_spawn(path, &verified());
    assert_eq!(control.check(), Ok(()));
}

/// Scenario: Claude's `keybindings.json` names one object member twice: a `bindings` whose first copy binds Ctrl+G and whose second is empty, a `key` of `ctrl+g` then `ctrl+h`, an `action` of the external editor then another, a name written once plainly and once with a `\u` escape (`ctrl+g` and `ctrl+\u0067`, and `note` and `n\u006fte` with no Ctrl+G anywhere), and a repeat nested in a context's bindings or deep in arrays; each holds as unparsable, including the ones whose strings are otherwise unrelated. The control uses the same name in sibling objects, at different depths and in another case, a name escaped once (`n\u006fte`), beside booleans, numbers and null, and allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_claude_member_named_twice_holds() {
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    for contents in [
        r#"{"bindings":{"ctrl+g":null},"bindings":{}}"#,
        r#"{"key":"ctrl+g","key":"ctrl+h"}"#,
        r#"{"action":"chat:externalEditor","action":"chat:submit"}"#,
        r#"{"ctrl+g":null,"ctrl+g":null}"#,
        r#"{"note":"go","note":"gauge"}"#,
        r#"{"ctrl+g":null,"ctrl+\u0067":null}"#,
        r#"{"note":"go","n\u006fte":"gauge"}"#,
        r#"{"note":1,"\u006eote":2}"#,
        r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+e":"chat:submit","ctrl+e":"chat:cancel"}}]}"#,
        r#"{"a":[[{"b":{"c":1,"c":1}}]]}"#,
    ] {
        write(&path, contents);
        let keymap = ClaudeKeymap::at_spawn(path.clone(), &verified());
        assert_eq!(keymap.check(), Err(Hold::Unparsable), "{contents}");
    }

    write(
        &path,
        r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+e":"chat:submit"}},{"context":"Global","bindings":{"ctrl+e":"chat:submit","Ctrl+E":null}}],"context":"top","n\u006fte":1,"n":[true,false,-1,2,0.5,null]}"#,
    );
    let control = ClaudeKeymap::at_spawn(path, &verified());
    assert_eq!(control.check(), Ok(()));
}

/// Scenario: Codex's sources are read before the spawn and again after the first ready frame: a file changed between the two, created where none was, or removed holds with "changed", whatever either read binds. The control reads the same files twice and allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_codex_source_changed_between_its_reads_holds() {
    let codex = Codex::new();
    write(&codex.config(), "model = \"o3\"\n");
    let sources = codex.sources(&["-p", "work"]);

    let before = sources.read();
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Ok(()),
        "unchanged"
    );

    write(&codex.config(), "model = \"o4\"\n");
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Err(Hold::Changed),
        "changed"
    );

    let before = sources.read();
    write(&codex.profile(), "model = \"o4\"\n");
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Err(Hold::Changed),
        "the profile created"
    );

    let before = sources.read();
    std::fs::remove_file(codex.profile()).unwrap();
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Err(Hold::Changed),
        "the profile removed"
    );

    let before = sources.read();
    write(&codex.project(), &editor_on("ctrl-g"));
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Err(Hold::Changed),
        "a project file created"
    );
}

/// Scenario: A source file with a set modification time reads as its device, inode, size, both times to the nanosecond and the SHA-256 of its bytes, as the file's own metadata gives them. A path through a regular file reads as unreadable rather than absent, and on Linux a `/proc` file, whose contents aren't the size its metadata gives, reads as unstable. The control, a missing file, reads as absent.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_source_reads_as_its_identity() {
    use sha2::{Digest, Sha256};
    let dir = test_temp::tempdir().unwrap();
    let path = keybindings(&dir);
    write(&path, UNRELATED);
    let at = std::time::UNIX_EPOCH + Duration::new(1_234_567_890, 123_456_789);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(at)
        .unwrap();
    let meta = std::fs::metadata(&path).unwrap();
    let SourceRead::Present { identity, contents } = read_source(&path) else {
        panic!("present");
    };
    assert_eq!(contents, UNRELATED.as_bytes());
    assert_eq!(identity.dev, meta.dev());
    assert_eq!(identity.ino, meta.ino());
    assert_eq!(identity.size, UNRELATED.len() as u64);
    assert_eq!(identity.mtime_ns, 1_234_567_890_123_456_789);
    assert_eq!(
        identity.ctime_ns,
        i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec())
    );
    let hash: [u8; 32] = Sha256::digest(UNRELATED.as_bytes()).into();
    assert_eq!(identity.hash, hash);

    assert_eq!(
        read_source(&path.join("below-a-file")),
        SourceRead::Unreadable(Unreadable::Io(std::io::ErrorKind::NotADirectory))
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        read_source(Path::new("/proc/self/status")),
        SourceRead::Unreadable(Unreadable::Unstable)
    );
    assert_eq!(read_source(&dir.path().join("missing")), SourceRead::Absent);
}

/// Scenario: Each Codex source kind is resolved against a precedence that leaves it out: `config.toml`, a project file and a `-c` each hold as unpinned once present, and allow the probe while absent (no file, no `-c`). The control resolves the same sources against the full order and allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_present_source_the_record_doesnt_list_holds() {
    let without = |left_out: KeymapSource| -> Vec<KeymapSource> {
        CODEX_ORDER
            .iter()
            .copied()
            .filter(|kind| *kind != left_out)
            .collect()
    };
    let codex = Codex::new();
    let no_config = without(KeymapSource::CodexConfig);
    let no_project = without(KeymapSource::CodexProject);
    let no_override = without(KeymapSource::CodexOverride);
    assert_eq!(codex.resolve(&[], &no_config), Ok(()), "no config file");
    assert_eq!(codex.resolve(&[], &no_project), Ok(()), "no project file");
    assert_eq!(codex.resolve(&[], &no_override), Ok(()), "no -c");

    write(&codex.config(), "model = \"o3\"\n");
    assert_eq!(codex.resolve(&[], &no_config), Err(Hold::Unpinned));
    write(&codex.project(), "model = \"o3\"\n");
    assert_eq!(codex.resolve(&[], &no_project), Err(Hold::Unpinned));
    assert_eq!(
        codex.resolve(&["-c", "model=\"o3\""], &no_override),
        Err(Hold::Unpinned)
    );
    assert_eq!(
        codex.resolve(&["-c", "model=\"o3\""], CODEX_ORDER),
        Ok(()),
        "the full order"
    );
}

/// Scenario: List the project files a Codex launch in a nested cwd may read, with Codex's home inside one of its ancestors and with it elsewhere, and from a relative cwd. Every ancestor's `.codex/config.toml` is listed, the root's first and the cwd's last, except the one that is Codex's own home; a relative cwd holds as unmeasured (A-20d-1b).
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_project_files_are_every_ancestors_but_its_home() {
    use dot_agent_deck::composer_probe::keymap::codex_project_files;
    let files = codex_project_files(Path::new("/w/repo/sub"), Path::new("/w/.codex")).unwrap();
    assert_eq!(
        files,
        vec![
            PathBuf::from("/.codex/config.toml"),
            PathBuf::from("/w/repo/.codex/config.toml"),
            PathBuf::from("/w/repo/sub/.codex/config.toml"),
        ],
        "the home's own `.codex` is Codex's config, not a project's"
    );
    let all = codex_project_files(Path::new("/w/repo"), Path::new("/elsewhere/.codex")).unwrap();
    assert_eq!(all.len(), 3, "/, /w and /w/repo: {all:?}");
    assert_eq!(
        codex_project_files(Path::new("repo"), Path::new("/h/.codex")),
        Err(Hold::Unmeasured)
    );
}

/// Scenario: Read a Codex launch whose project files sit in the cwd and in an ancestor, through the project guard. With no keymap in any of them the probe is allowed, even where the files would rebind if read; a keymap in either one, binding the editor away or even to Ctrl+G, holds as unpinned, since whether Codex loads it depends on the root and trust the deck doesn't resolve; a project file that isn't TOML holds as unparsable and a directory in its place as unreadable (A-20d-1b).
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_keymap_in_any_codex_project_file_holds() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, codex_projects_guard};
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("home");
    let cwd = dir.path().join("repo/sub");
    std::fs::create_dir_all(cwd.join(".codex")).unwrap();
    std::fs::create_dir_all(dir.path().join("repo/.codex")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let guard = || codex_projects_guard(&CodexBaseline::at_spawn(&home, &[], &cwd).unwrap().read);

    assert_eq!(guard(), Ok(()), "no project file at all");
    write(&cwd.join(".codex/config.toml"), "model = \"o3\"\n");
    write(
        &dir.path().join("repo/.codex/config.toml"),
        "[tui]\nalt_screen = false\n",
    );
    assert_eq!(guard(), Ok(()), "project files without a keymap");
    for (file, contents) in [
        (cwd.join(".codex/config.toml"), editor_on("f6")),
        (
            dir.path().join("repo/.codex/config.toml"),
            editor_on("ctrl-g"),
        ),
    ] {
        let before = std::fs::read(&file).unwrap();
        std::fs::write(&file, contents).unwrap();
        assert_eq!(guard(), Err(Hold::Unpinned), "{}", file.display());
        std::fs::write(&file, before).unwrap();
    }
    write(&cwd.join(".codex/config.toml"), "not = [toml");
    assert_eq!(guard(), Err(Hold::Unparsable));
    std::fs::remove_file(cwd.join(".codex/config.toml")).unwrap();
    std::fs::create_dir(cwd.join(".codex/config.toml")).unwrap();
    assert!(matches!(guard(), Err(Hold::Unreadable(_))));
}

/// Scenario: Take a Codex launch's baseline before its spawn, then compare it with the launch the bound agent made. The same flags in the same cwd match; another `-c`, another profile or another cwd hold as changed; `-C`/`--cd` in any form, before `--`, holds as unpinned at the spawn and at the binding. A project file changed between the spawn's read and a later read holds as changed (A-20d-1b).
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_launches_are_compared_with_the_spawns_baseline() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, codex_moves_cwd};
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("home");
    let cwd = dir.path().join("repo");
    let other = dir.path().join("other");
    for d in [&home, &cwd.join(".codex"), &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    let launch = args(&["-c", "model=\"o3\"", "-p", "work"]);
    let baseline = CodexBaseline::at_spawn(&home, &launch, &cwd).unwrap();
    assert_eq!(baseline.bound(&home, &launch, &cwd), Ok(()));
    assert_eq!(
        baseline.bound(&home, &args(&["-c", "model=\"o4\"", "-p", "work"]), &cwd),
        Err(Hold::Changed)
    );
    assert_eq!(
        baseline.bound(&home, &args(&["-c", "model=\"o3\""]), &cwd),
        Err(Hold::Changed)
    );
    assert_eq!(baseline.bound(&home, &launch, &other), Err(Hold::Changed));
    for moved in [&["-C", "/x"][..], &["-C/x"], &["--cd", "/x"], &["--cd=/x"]] {
        assert!(codex_moves_cwd(&args(moved)), "{moved:?}");
        assert_eq!(
            CodexBaseline::at_spawn(&home, &args(moved), &cwd),
            Err(Hold::Unpinned)
        );
        assert_eq!(
            baseline.bound(&home, &args(moved), &cwd),
            Err(Hold::Unpinned)
        );
    }
    assert!(!codex_moves_cwd(&args(&["--", "-C", "/x"])));
    assert!(!codex_moves_cwd(&args(&["-c", "k=v"])));

    write(&cwd.join(".codex/config.toml"), "model = \"o3\"\n");
    let fresh = CodexBaseline::at_spawn(&home, &launch, &cwd).unwrap();
    std::thread::sleep(TICK);
    write(&cwd.join(".codex/config.toml"), "model = \"o4\"\n");
    assert_eq!(
        codex_keymap(&fresh.read, &fresh.sources.read(), CODEX_ORDER),
        Err(Hold::Changed),
        "a project file changed since the spawn"
    );
}

/// Scenario: Take a generation's key-binding baseline before a Codex spawn, then compare it with what the deck read of the bound agent's launch. The same flags, cwd and home match; a bound agent whose arguments couldn't be read (unreadable, or a command line over the deck's bound) holds as unmeasured rather than counting as no arguments, so an override the deck never saw can't pass (the reva21 review's U2-2).
#[spec("inbox/probe/014")]
#[test]
fn probe_014_an_unread_bound_codex_argv_holds() {
    use dot_agent_deck::composer_probe::keymap::KeymapBaseline;
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("home");
    let cwd = dir.path().join("repo");
    for d in [&home, &cwd] {
        std::fs::create_dir_all(d).unwrap();
    }
    let env = |name: &str| (name == "HOME").then(|| home.clone().into_os_string());
    let baseline = KeymapBaseline::at_spawn(false, true, env, &[], &cwd);
    assert!(baseline.codex_bound(env, Some(&[]), Some(&cwd)).is_ok());
    assert_eq!(
        baseline.codex_bound(env, None, Some(&cwd)).err(),
        Some(Hold::Unmeasured),
        "an unread argv is not an empty one"
    );
}

/// Scenario: Take a generation's key-binding baseline before its spawn with the spawn's `HOME`, then compare it with the bound agent's own environment, as a command that sets its own variables (`CODEX_HOME=/x codex`, `HOME=/y claude`) leaves it. The same `HOME` matches for both agents, and so does a `CODEX_HOME` naming the home the spawn's `HOME` already gave Codex (the deck's wrapper pins it so); another `HOME` or `CODEX_HOME` holds as changed, and a `CLAUDE_CONFIG_DIR` as unmeasured. An environment that lists one of these names twice with different values holds as unmeasured (the reva21 review's U1-1), and so does an empty or relative `CODEX_HOME` or `HOME` for Codex, even when the spawn and the agent carry the same one (the revb21 review's U1-1b), as does a `CODEX_HOME` or `HOME` that isn't UTF-8, the same on both sides (the revc21 review's U1-1c).
#[spec("inbox/probe/014")]
#[test]
fn probe_014_the_bound_agents_environment_is_compared_with_the_spawns() {
    use dot_agent_deck::composer_probe::keymap::{KeymapBaseline, environ_lookup};
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("home");
    let cwd = dir.path().join("repo");
    for d in [&home, &cwd] {
        std::fs::create_dir_all(d).unwrap();
    }
    let spawn = |name: &str| (name == "HOME").then(|| home.clone().into_os_string());
    let baseline = KeymapBaseline::at_spawn(true, true, spawn, &[], &cwd);
    let environ = |pairs: &[(&str, &Path)]| -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), v.as_os_str().to_os_string()))
            .collect()
    };
    let claude = |pairs: &[(&str, &Path)]| {
        let environ = environ(pairs);
        let env = environ_lookup(&environ).unwrap();
        baseline.claude_bound(&env).map(|_| ())
    };
    let codex = |pairs: &[(&str, &Path)]| {
        let environ = environ(pairs);
        let env = environ_lookup(&environ).unwrap();
        baseline
            .codex_bound(&env, Some(&[]), Some(&cwd))
            .map(|_| ())
    };
    let other = dir.path().join("other");
    assert_eq!(claude(&[("HOME", &home)]), Ok(()));
    assert_eq!(codex(&[("HOME", &home)]), Ok(()));
    assert_eq!(
        codex(&[("HOME", &home), ("CODEX_HOME", &home.join(".codex"))]),
        Ok(()),
        "the wrapper's pin names the same home"
    );
    assert_eq!(claude(&[("HOME", &other)]), Err(Hold::Changed));
    assert_eq!(codex(&[("HOME", &other)]), Err(Hold::Changed));
    assert_eq!(
        codex(&[("HOME", &home), ("CODEX_HOME", &other)]),
        Err(Hold::Changed)
    );
    assert_eq!(
        claude(&[("HOME", &home), ("CLAUDE_CONFIG_DIR", &other)]),
        Err(Hold::Unmeasured)
    );
    assert_eq!(claude(&[]), Err(Hold::Unmeasured), "no HOME");

    let twice = environ(&[("HOME", &home), ("HOME", &other)]);
    assert_eq!(environ_lookup(&twice).err(), Some(Hold::Unmeasured));
    let same = environ(&[("HOME", &home), ("HOME", &home)]);
    assert_eq!(
        environ_lookup(&same).unwrap()("HOME"),
        Some(home.clone().into_os_string())
    );

    // An empty or relative home, the same at spawn and bound (the revb21
    // review's U1-1b): two equal strings, while Codex reads `~/.codex` or
    // resolves the relative path itself, so the deck's read can't be the
    // file Codex loads. `HOME=""` is also what an environ entry `HOME`
    // with no `=` reads as.
    let both = |pairs: &[(&str, &str)]| {
        let environ: Vec<(OsString, OsString)> = pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        let env = environ_lookup(&environ).unwrap();
        let baseline = KeymapBaseline::at_spawn(false, true, &env, &[], &cwd);
        baseline
            .codex_bound(&env, Some(&[]), Some(&cwd))
            .map(|_| ())
    };
    let home_str = home.to_str().unwrap();
    for (row, pairs) in [
        (
            "CODEX_HOME=\"\"",
            &[("HOME", home_str), ("CODEX_HOME", "")][..],
        ),
        (
            "CODEX_HOME=rel",
            &[("HOME", home_str), ("CODEX_HOME", "rel")][..],
        ),
        ("HOME=\"\"", &[("HOME", "")][..]),
        ("HOME=rel", &[("HOME", "rel")][..]),
    ] {
        assert_eq!(both(pairs), Err(Hold::Unmeasured), "{row} on both sides");
    }
    assert_eq!(both(&[("HOME", home_str)]), Ok(()), "the control");

    // A home that isn't UTF-8, the same at spawn and bound (the revc21
    // review's U1-1c): Codex reads `CODEX_HOME` through `std::env::var`,
    // which refuses such a value and falls back to `$HOME/.codex`, so the
    // path the deck would read isn't the one Codex loads. A non-UTF-8
    // `HOME` holds too.
    use std::os::unix::ffi::OsStringExt;
    let non_utf8 = |value: &[u8]| OsString::from_vec(value.to_vec());
    let both_os = |environ: Vec<(OsString, OsString)>| {
        let env = environ_lookup(&environ).unwrap();
        let baseline = KeymapBaseline::at_spawn(false, true, &env, &[], &cwd);
        baseline
            .codex_bound(&env, Some(&[]), Some(&cwd))
            .map(|_| ())
    };
    for (row, environ) in [
        (
            "CODEX_HOME=b\"/abs\\xff\"",
            vec![
                (OsString::from("HOME"), home.clone().into_os_string()),
                (OsString::from("CODEX_HOME"), non_utf8(b"/abs\xff")),
            ],
        ),
        (
            "HOME=b\"/abs\\xff\"",
            vec![(OsString::from("HOME"), non_utf8(b"/abs\xff"))],
        ),
    ] {
        assert_eq!(
            both_os(environ),
            Err(Hold::Unmeasured),
            "{row} on both sides"
        );
    }
}

/// Scenario: Take a Codex baseline from the deck's launch line, which carries no `-c shell_environment_policy.set={}` pair when the user sets neither `VISUAL` nor `EDITOR`, and compare it with the native the deck's wrapper started, whose argv opens with that pair (#2002). The two read as the same launch, and so does a launch line that carries the pair itself. A user's own `-c` that moves Ctrl+G still holds as changed, behind the pair or not; and the same two words anywhere but first, a second leading copy, another spelling of the flag or another value are the user's, so each still holds as changed.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_the_wrappers_embedded_pair_is_not_a_codex_source() {
    use dot_agent_deck::composer_probe::keymap::CodexBaseline;
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("home");
    let cwd = dir.path().join("repo");
    for d in [&home, &cwd] {
        std::fs::create_dir_all(d).unwrap();
    }
    const C: &str = "-c";
    const SET: &str = "shell_environment_policy.set={}";
    let user = ["--model", "m", "-c", "model_reasoning_effort=low"];
    let with = |front: &[&str], back: &[&str]| -> Vec<OsString> {
        args(&[front, &user[..], back].concat())
    };

    // The deck's launch line without the pair; the wrapped native with it.
    let plain = CodexBaseline::at_spawn(&home, &with(&[], &[]), &cwd).unwrap();
    assert_eq!(
        plain.bound(&home, &with(&[C, SET], &[]), &cwd),
        Ok(()),
        "the wrapper's leading pair"
    );
    assert_eq!(plain.bound(&home, &with(&[], &[]), &cwd), Ok(()));
    // A launch line that already carries the pair (the installation adds it
    // when it sets the editor's variables, and the wrapper then adds none).
    let paired = CodexBaseline::at_spawn(&home, &with(&[C, SET], &[]), &cwd).unwrap();
    assert_eq!(paired.sources, plain.sources, "the pair is not a source");
    assert_eq!(paired.bound(&home, &with(&[C, SET], &[]), &cwd), Ok(()));
    assert_eq!(paired.bound(&home, &with(&[], &[]), &cwd), Ok(()));

    // A user's own keymap override still counts, behind the pair or not.
    let rebind = ["-c", "tui.keymap.global.open_external_editor=\"f6\""];
    for front in [&[C, SET][..], &[]] {
        assert_eq!(
            plain.bound(&home, &with(front, &rebind), &cwd),
            Err(Hold::Changed),
            "a user's keymap override behind {front:?}"
        );
    }
    // Only one leading copy of exactly these two words is the deck's.
    for (row, front, back) in [
        ("the pair last", &[][..], &[C, SET][..]),
        ("the pair second", &["--model", "x", C, SET][..], &[][..]),
        ("two leading pairs", &[C, SET, C, SET][..], &[][..]),
        (
            "another value",
            &[C, "shell_environment_policy.set={A=\"1\"}"][..],
            &[][..],
        ),
        ("--config", &["--config", SET][..], &[][..]),
        ("-c=", &["-c=shell_environment_policy.set={}"][..], &[][..]),
        (
            "attached",
            &["-cshell_environment_policy.set={}"][..],
            &[][..],
        ),
    ] {
        assert_eq!(
            plain.bound(&home, &with(front, back), &cwd),
            Err(Hold::Changed),
            "{row}"
        );
    }
}

/// Codex's `config.toml` as the deck's startup trust write leaves it.
const TRUSTED: &str = "[projects.\"/w\"]\ntrust_level = \"trusted\"\n";

/// `contents` written to `path` as Codex writes it: a new file renamed over
/// the old one, so the inode and both times move.
fn rewrite(path: &Path, contents: &str) {
    std::thread::sleep(TICK);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

/// Scenario: Read a Codex home's sources before its spawn, then rewrite `config.toml` the way real Codex 0.164.0 rewrote it on a fresh home's first five starts (measured): the screen-reader probe's `[tui] screen_reader_detection_done = true` once, then the startup tooltip's `[tui.model_availability_nux]` count raised from 1 to 4, each written to a new file renamed over the old. Each rewrite reads as the same sources as the read before it, as does a home that had no `config.toml` before Codex wrote one, so the probe is allowed instead of held as changed.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codexs_own_startup_writes_are_not_a_change() {
    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let sources = codex.sources(&[]);
    let before = sources.read();
    let marker = format!("{TRUSTED}\n[tui]\nscreen_reader_detection_done = true\n");
    rewrite(&codex.config(), &marker);
    let mut last = sources.read();
    assert_ne!(before, last, "the rewrite moved the file's identity");
    assert_eq!(
        codex_keymap(&before, &last, CODEX_ORDER),
        Ok(()),
        "the screen-reader marker"
    );
    for count in 1..=4 {
        rewrite(
            &codex.config(),
            &format!("{marker}\n[tui.model_availability_nux]\n\"gpt-6.1-sol\" = {count}\n"),
        );
        let now = sources.read();
        assert_eq!(
            codex_keymap(&last, &now, CODEX_ORDER),
            Ok(()),
            "the tooltip's count at {count}"
        );
        last = now;
    }

    let fresh = Codex::new();
    let sources = fresh.sources(&[]);
    let before = sources.read();
    assert_eq!(before.config, SourceRead::Absent);
    rewrite(
        &fresh.config(),
        "[tui]\nscreen_reader_detection_done = true\n",
    );
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Ok(()),
        "created by the marker alone"
    );
}

/// Scenario: Read a Codex home's sources before its spawn, then rewrite `config.toml` with Codex's own bookkeeping changed and something else beside it. Every other key still holds as changed, and so does a bookkeeping key in a shape Codex doesn't write: Ctrl+G moved in `tui.keymap`, the profile or model selected, `tui.animations` (which the screen-reader probe can also write), the marker as a string, a count that isn't a non-negative 32-bit integer or a nested table of counts, and a file that no longer parses. A rewrite that changes nothing Codex loads and leaves the bookkeeping as it was (a hand edit undone, the same bytes rewritten) holds too, and only `config.toml` is read this way: the same bookkeeping written into the profile file holds.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_only_codexs_bookkeeping_is_left_out_of_the_comparison() {
    let marker = format!("{TRUSTED}\n[tui]\nscreen_reader_detection_done = true\n");
    for (row, contents) in [
        (
            "Ctrl+G moved",
            format!("{marker}\n[tui.keymap.global]\nopen_external_editor = \"f6\"\n"),
        ),
        (
            "a profile selected",
            format!("profile = \"work\"\n{marker}"),
        ),
        ("the model", format!("model = \"o4\"\n{marker}")),
        ("animations", format!("{marker}animations = false\n")),
        (
            "the marker as a string",
            format!("{TRUSTED}\n[tui]\nscreen_reader_detection_done = \"yes\"\n"),
        ),
        (
            "a negative count",
            format!("{marker}\n[tui.model_availability_nux]\nm = -1\n"),
        ),
        (
            "a count past u32",
            format!("{marker}\n[tui.model_availability_nux]\nm = 4294967296\n"),
        ),
        (
            "a count as a string",
            format!("{marker}\n[tui.model_availability_nux]\nm = \"1\"\n"),
        ),
        (
            "nested counts",
            format!("{marker}\n[tui.model_availability_nux.m]\nn = 1\n"),
        ),
        ("unparsable", format!("{marker}\n[tui\n")),
    ] {
        let codex = Codex::new();
        write(&codex.config(), TRUSTED);
        let sources = codex.sources(&[]);
        let before = sources.read();
        rewrite(&codex.config(), &contents);
        assert_eq!(
            codex_keymap(&before, &sources.read(), CODEX_ORDER),
            Err(Hold::Changed),
            "{row}"
        );
    }

    // A rewrite that leaves the bookkeeping as it was.
    let codex = Codex::new();
    write(&codex.config(), &marker);
    let sources = codex.sources(&[]);
    let before = sources.read();
    rewrite(&codex.config(), &marker);
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Err(Hold::Changed),
        "the same bytes rewritten"
    );

    // The profile file is compared whole.
    let codex = Codex::new();
    write(&codex.profile(), "model = \"o3\"\n");
    let sources = codex.sources(&["-p", "work"]);
    let before = sources.read();
    rewrite(
        &codex.profile(),
        "model = \"o3\"\n\n[tui]\nscreen_reader_detection_done = true\n",
    );
    assert_eq!(
        codex_keymap(&before, &sources.read(), CODEX_ORDER),
        Err(Hold::Changed),
        "bookkeeping in the profile file"
    );
}

/// Scenario: Follow one Codex generation's reads as the deck's observer does, each check comparing with the last read it accepted. Codex's own marker is accepted once and becomes that read; a hand edit that moves Ctrl+G then holds as changed, and so does undoing it afterwards, since Codex may have reloaded the edit (its `/cd` rebuilds the keymap from disk) and the undone file's bookkeeping is unchanged, and so does the undone file read again. The residual is pinned too: an edit made and undone between two checks across which Codex also raised its count is not seen.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_codex_generation_compares_with_its_last_accepted_read() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads};
    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let cwd = codex.dir.path().join("project");
    let baseline = CodexBaseline::at_spawn(&codex.home(), &[], &cwd).unwrap();
    let reads = CodexReads::new(&baseline);
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "unchanged");

    let marker = format!("{TRUSTED}\n[tui]\nscreen_reader_detection_done = true\n");
    rewrite(&codex.config(), &marker);
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "Codex's marker");
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "read again");

    rewrite(
        &codex.config(),
        &format!("{marker}\n[tui.keymap.global]\nopen_external_editor = \"f6\"\n"),
    );
    assert_eq!(reads.check(CODEX_ORDER), Err(Hold::Changed), "Ctrl+G moved");
    rewrite(&codex.config(), &marker);
    assert_eq!(
        reads.check(CODEX_ORDER),
        Err(Hold::Changed),
        "the edit undone"
    );
    // A held read is not adopted: the undone file read again still holds.
    assert_eq!(
        reads.check(CODEX_ORDER),
        Err(Hold::Changed),
        "the undone file read again"
    );

    // The residual: undone within one window that Codex's own write also
    // fell in.
    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let baseline = CodexBaseline::at_spawn(&codex.home(), &[], &cwd).unwrap();
    let reads = CodexReads::new(&baseline);
    rewrite(
        &codex.config(),
        &format!("{TRUSTED}\n[tui.keymap.global]\nopen_external_editor = \"f6\"\n"),
    );
    rewrite(&codex.config(), &marker);
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "not seen");
}

/// Scenario: Follow one Codex generation's checks while the user edits `config.toml` to move Ctrl+G, Codex's own start-up write then raises its tooltip count over the edit, and the user undoes the edit in a file that keeps Codex's new count. The edit holds as changed, Codex's write over it holds, and the undo, whose bookkeeping differs from the last accepted read while everything else matches it, still holds as changed, as does every later check of the generation: the first comparison that holds latches. A new generation on the restored file allows the probe.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_held_codex_generation_stays_held() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads};
    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let cwd = codex.dir.path().join("project");
    let baseline = CodexBaseline::at_spawn(&codex.home(), &[], &cwd).unwrap();
    let reads = CodexReads::new(&baseline);

    let marker = format!("{TRUSTED}\n[tui]\nscreen_reader_detection_done = true\n");
    rewrite(&codex.config(), &marker);
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "Codex's marker");

    let rebind = "\n[tui.keymap.global]\nopen_external_editor = \"f6\"\n";
    let count = "\n[tui.model_availability_nux]\n\"gpt-6.1-sol\" = 1\n";
    rewrite(&codex.config(), &format!("{marker}{rebind}"));
    assert_eq!(reads.check(CODEX_ORDER), Err(Hold::Changed), "Ctrl+G moved");
    rewrite(&codex.config(), &format!("{marker}{rebind}{count}"));
    assert_eq!(
        reads.check(CODEX_ORDER),
        Err(Hold::Changed),
        "Codex's count written over the edit"
    );
    rewrite(&codex.config(), &format!("{marker}{count}"));
    assert_eq!(
        reads.check(CODEX_ORDER),
        Err(Hold::Changed),
        "the edit undone, keeping Codex's new count"
    );
    assert_eq!(reads.check(CODEX_ORDER), Err(Hold::Changed), "read again");

    let next = CodexReads::new(&CodexBaseline::at_spawn(&codex.home(), &[], &cwd).unwrap());
    assert_eq!(
        next.check(CODEX_ORDER),
        Ok(()),
        "a new generation reads anew"
    );
}

/// `config.toml` as the deck's trust write leaves it plus Codex's
/// bookkeeping: the screen-reader marker written as `marker` (absent for
/// `None`) and the tooltip counts `counts` (no table for `None`), each value
/// written as given.
fn bookkeeping(marker: Option<&str>, counts: Option<&[(&str, &str)]>) -> String {
    let mut text = TRUSTED.to_string();
    if let Some(marker) = marker {
        text += &format!("\n[tui]\nscreen_reader_detection_done = {marker}\n");
    }
    if let Some(counts) = counts {
        text += "\n[tui.model_availability_nux]\n";
        for (model, count) in counts {
            text += &format!("\"{model}\" = {count}\n");
        }
    }
    text
}

/// Scenario: Rewrite a Codex home's `config.toml` from one bookkeeping state to another, as a new file renamed over the old, and compare the two reads. A step Codex makes is accepted: the screen-reader marker set to `true` where it was absent or `false`, a new model's tooltip count at 1, a count raised by 1 up to 4 beside another left as it was, and the marker and a first count in one rewrite. Any other move holds as changed: the marker cleared, removed or written `false`, a count lowered, raised by 2 or past 4, a new count at 0 or 2, a model's count removed, the count table removed, and two counts moved in one rewrite (two raised, a new one beside a raised one, two new ones).
#[spec("inbox/probe/014")]
#[test]
fn probe_014_only_a_step_forward_in_codexs_bookkeeping_is_accepted() {
    let a = "gpt-6.1-sol";
    let b = "gpt-6.2";
    type Counts<'a> = Option<&'a [(&'a str, &'a str)]>;
    /// A row: its name, the bookkeeping before (marker, counts) and after,
    /// and what the comparison should say.
    type Row<'a> = (
        &'a str,
        Option<&'a str>,
        Counts<'a>,
        Option<&'a str>,
        Counts<'a>,
        Result<(), Hold>,
    );
    let rows: &[Row] = &[
        ("marker set", None, None, Some("true"), None, Ok(())),
        (
            "marker false to true",
            Some("false"),
            None,
            Some("true"),
            None,
            Ok(()),
        ),
        (
            "a new count at 1",
            Some("true"),
            None,
            Some("true"),
            Some(&[(a, "1")]),
            Ok(()),
        ),
        (
            "a count 1 to 2",
            Some("true"),
            Some(&[(a, "1")]),
            Some("true"),
            Some(&[(a, "2")]),
            Ok(()),
        ),
        (
            "a count 3 to 4 beside another kept",
            Some("true"),
            Some(&[(a, "3"), (b, "2")]),
            Some("true"),
            Some(&[(a, "4"), (b, "2")]),
            Ok(()),
        ),
        (
            "marker and a first count at once",
            None,
            None,
            Some("true"),
            Some(&[(a, "1")]),
            Ok(()),
        ),
        (
            "marker cleared",
            Some("true"),
            None,
            Some("false"),
            None,
            Err(Hold::Changed),
        ),
        (
            "marker removed",
            Some("true"),
            Some(&[(a, "1")]),
            None,
            Some(&[(a, "1")]),
            Err(Hold::Changed),
        ),
        (
            "marker written false",
            None,
            None,
            Some("false"),
            None,
            Err(Hold::Changed),
        ),
        (
            "a count lowered",
            Some("true"),
            Some(&[(a, "2")]),
            Some("true"),
            Some(&[(a, "1")]),
            Err(Hold::Changed),
        ),
        (
            "a count raised by 2",
            Some("true"),
            Some(&[(a, "1")]),
            Some("true"),
            Some(&[(a, "3")]),
            Err(Hold::Changed),
        ),
        (
            "a count past 4",
            Some("true"),
            Some(&[(a, "4")]),
            Some("true"),
            Some(&[(a, "5")]),
            Err(Hold::Changed),
        ),
        (
            "a new count at 0",
            Some("true"),
            None,
            Some("true"),
            Some(&[(a, "0")]),
            Err(Hold::Changed),
        ),
        (
            "a new count at 2",
            Some("true"),
            None,
            Some("true"),
            Some(&[(a, "2")]),
            Err(Hold::Changed),
        ),
        (
            "a model's count removed",
            Some("true"),
            Some(&[(a, "1"), (b, "1")]),
            Some("true"),
            Some(&[(a, "2")]),
            Err(Hold::Changed),
        ),
        (
            "the count table removed",
            Some("true"),
            Some(&[(a, "1")]),
            Some("true"),
            None,
            Err(Hold::Changed),
        ),
        (
            "an empty count table removed",
            Some("true"),
            Some(&[]),
            Some("true"),
            None,
            Err(Hold::Changed),
        ),
        (
            "two counts raised in one rewrite",
            Some("true"),
            Some(&[(a, "1"), (b, "1")]),
            Some("true"),
            Some(&[(a, "2"), (b, "2")]),
            Err(Hold::Changed),
        ),
        (
            "a new count beside a raised one",
            Some("true"),
            Some(&[(a, "1")]),
            Some("true"),
            Some(&[(a, "2"), (b, "1")]),
            Err(Hold::Changed),
        ),
        (
            "two new counts in one rewrite",
            None,
            None,
            Some("true"),
            Some(&[(a, "1"), (b, "1")]),
            Err(Hold::Changed),
        ),
    ];
    let mut wrong = Vec::new();
    for (row, marker_was, counts_was, marker_now, counts_now, expected) in rows {
        let codex = Codex::new();
        write(&codex.config(), &bookkeeping(*marker_was, *counts_was));
        let sources = codex.sources(&[]);
        let before = sources.read();
        rewrite(&codex.config(), &bookkeeping(*marker_now, *counts_now));
        let got = codex_keymap(&before, &sources.read(), CODEX_ORDER);
        if got != *expected {
            wrong.push(format!("{row}: {got:?}, expected {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Follow one Codex generation's checks on a fresh home while `config.toml` is rewritten as Codex's first start rewrites it (the marker, then the first tooltip count) and then once more with the next count. The first two rewrites are accepted, reading the unchanged file again in between costs nothing, and the third holds as changed for the rest of the generation. A new generation, as Codex's next start would be, accepts that same count.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_codex_generation_accepts_at_most_two_bookkeeping_rewrites() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads};
    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let cwd = codex.dir.path().join("project");
    let reads = CodexReads::new(&CodexBaseline::at_spawn(&codex.home(), &[], &cwd).unwrap());
    let count = |n: &'static str| bookkeeping(Some("true"), Some(&[("gpt-6.1-sol", n)]));

    rewrite(&codex.config(), &bookkeeping(Some("true"), None));
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "the marker");
    for _ in 0..3 {
        assert_eq!(reads.check(CODEX_ORDER), Ok(()), "the marker read again");
    }
    rewrite(&codex.config(), &count("1"));
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "the first count");
    rewrite(&codex.config(), &count("2"));
    assert_eq!(
        reads.check(CODEX_ORDER),
        Err(Hold::Changed),
        "a third rewrite"
    );
    assert_eq!(reads.check(CODEX_ORDER), Err(Hold::Changed), "read again");

    let codex = Codex::new();
    write(&codex.config(), &count("1"));
    let next = CodexReads::new(&CodexBaseline::at_spawn(&codex.home(), &[], &cwd).unwrap());
    rewrite(&codex.config(), &count("2"));
    assert_eq!(next.check(CODEX_ORDER), Ok(()), "the next start's count");
}

/// Scenario: Two checks of one Codex generation read `config.toml` on either side of Codex's own marker write and take the comparison's lock in the other order, as admission and the observer's re-read can: the later read settles first and is adopted, and the earlier one, compared afterwards, is accepted but not adopted, so the same marker rewritten again with nothing moved still holds as changed against the later read. A read that loses the race is still compared: one that saw an edit moving Ctrl+G, settled after the undo was accepted, holds and latches.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_codex_read_that_loses_the_race_is_not_adopted() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads};
    let marker = bookkeeping(Some("true"), None);
    let cwd = Path::new("/nonexistent-cxkey2-project");

    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let reads = CodexReads::new(&CodexBaseline::at_spawn(&codex.home(), &[], cwd).unwrap());
    let early = reads.read();
    rewrite(&codex.config(), &marker);
    let late = reads.read();
    assert_eq!(reads.settle(late, CODEX_ORDER), Ok(()), "the later read");
    assert_eq!(
        reads.settle(early, CODEX_ORDER),
        Ok(()),
        "the earlier read, settled second"
    );
    rewrite(&codex.config(), &marker);
    assert_eq!(
        reads.check(CODEX_ORDER),
        Err(Hold::Changed),
        "the marker rewritten with nothing moved, against the later read"
    );

    // The read that loses the race saw an edit.
    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let reads = CodexReads::new(&CodexBaseline::at_spawn(&codex.home(), &[], cwd).unwrap());
    rewrite(
        &codex.config(),
        &format!("{TRUSTED}\n[tui.keymap.global]\nopen_external_editor = \"f6\"\n"),
    );
    let edited = reads.read();
    rewrite(&codex.config(), &marker);
    let undone = reads.read();
    assert_eq!(
        reads.settle(undone, CODEX_ORDER),
        Ok(()),
        "the undo with Codex's marker (the residual)"
    );
    assert_eq!(
        reads.settle(edited, CODEX_ORDER),
        Err(Hold::Changed),
        "the earlier read that saw the edit"
    );
    assert_eq!(reads.check(CODEX_ORDER), Err(Hold::Changed), "latched");
}

/// Scenario: Two checks of one Codex generation begin their reads in one order and read `config.toml` in the other, as the revcxkey2 review's LOW-1 found: the read that began first finds Codex's marker and the one that began second finds the file before it. Settled in either order, both are accepted and the read with the marker is the one adopted, so the marker rewritten with nothing moved afterwards still holds as changed.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_codex_reads_that_finish_out_of_order_settle_in_either_order() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads};
    let marker = bookkeeping(Some("true"), None);
    let cwd = Path::new("/nonexistent-cxkey3-project");
    let mut wrong = Vec::new();
    for marker_first in [true, false] {
        let codex = Codex::new();
        write(&codex.config(), TRUSTED);
        let reads = CodexReads::new(&CodexBaseline::at_spawn(&codex.home(), &[], cwd).unwrap());
        let began_first = reads.start_read();
        let began_second = reads.start_read();
        let before = reads.finish_read(began_second);
        rewrite(&codex.config(), &marker);
        let with_marker = reads.finish_read(began_first);
        let settled = if marker_first {
            [
                ("the marker", reads.settle(with_marker, CODEX_ORDER)),
                ("the file before it", reads.settle(before, CODEX_ORDER)),
            ]
        } else {
            [
                ("the file before it", reads.settle(before, CODEX_ORDER)),
                ("the marker", reads.settle(with_marker, CODEX_ORDER)),
            ]
        };
        for (read, got) in settled {
            if got != Ok(()) {
                wrong.push(format!("marker first {marker_first}, {read}: {got:?}"));
            }
        }
        rewrite(&codex.config(), &marker);
        let got = reads.check(CODEX_ORDER);
        if got != Err(Hold::Changed) {
            wrong.push(format!(
                "marker first {marker_first}, the marker rewritten with nothing moved: {got:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Follow one Codex generation's checks while Codex writes its marker into `config.toml` and the user then saves a copy of the file from before that write, as an editor buffer opened earlier would. The marker is accepted, and the saved copy, read by a check that began after the marker was accepted, holds as changed: only a read already in flight when a later one was adopted may lag behind it.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_codex_read_that_steps_its_bookkeeping_back_holds() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads};
    let codex = Codex::new();
    write(&codex.config(), TRUSTED);
    let cwd = Path::new("/nonexistent-cxkey3-project");
    let reads = CodexReads::new(&CodexBaseline::at_spawn(&codex.home(), &[], cwd).unwrap());
    rewrite(&codex.config(), &bookkeeping(Some("true"), None));
    assert_eq!(reads.check(CODEX_ORDER), Ok(()), "Codex's marker");
    rewrite(&codex.config(), TRUSTED);
    assert_eq!(
        reads.check(CODEX_ORDER),
        Err(Hold::Changed),
        "the file from before the marker saved again"
    );
    assert_eq!(reads.check(CODEX_ORDER), Err(Hold::Changed), "latched");
}

/// Scenario: Take a Codex baseline from the deck's launch line, then compare it with the native the deck's telemetry shim started when an OTLP endpoint is configured: the wrapper's pair, the shim's own `-c otel.trace_exporter=…` and `-c otel.metrics_exporter=…` (produced here by the shim's own function), then the user's arguments; the two read as the same launch for both exporters, the JSON protocol, either exporter alone, an endpoint that needs escaping, and without the pair. A user's `-c` that moves Ctrl+G behind the shim's overrides still holds as changed, and so does each `otel` override that isn't the shim's: another key, value or spelling, the shim's in the wrong order, twice, or behind a user's argument, and the shim's when the user's own arguments also override `otel` (the shim then adds nothing). A user's own `otel` override still counts as a source: on both sides it matches, on the baseline alone it holds.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_the_telemetry_shims_otel_overrides_are_not_a_codex_source() {
    use dot_agent_deck::composer_probe::keymap::CodexBaseline;
    use dot_agent_deck::telemetry::launch::codex_args;
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("codex-home");
    let cwd = dir.path().join("repo");
    for d in [&home, &cwd] {
        std::fs::create_dir_all(d).unwrap();
    }
    const PAIR: [&str; 2] = ["-c", "shell_environment_policy.set={}"];
    let user = ["--model", "m", "-c", "model_reasoning_effort=low"];
    let env = |extra: &[(&str, &str)]| {
        let mut env = std::collections::HashMap::new();
        env.insert("CODEX_HOME".to_string(), home.display().to_string());
        env.insert(
            "OTEL_EXPORTER_OTLP_ENDPOINT".to_string(),
            "http://127.0.0.1:4318".to_string(),
        );
        for (k, v) in extra {
            env.insert(k.to_string(), v.to_string());
        }
        env
    };
    // What the shim puts after the pair, from the shim's own function.
    let shim = |extra: &[(&str, &str)]| -> Vec<String> {
        codex_args(&args(&[&PAIR[..], &user[..]].concat()), &env(extra))
    };
    let native = |front: &[&str], added: &[String], back: &[&str]| -> Vec<OsString> {
        let added: Vec<&str> = added.iter().map(String::as_str).collect();
        args(&[front, &added[..], &user[..], back].concat())
    };
    let baseline = CodexBaseline::at_spawn(&home, &args(&user), &cwd).unwrap();

    let both = shim(&[]);
    assert_eq!(both.len(), 4, "the shim adds both exporters: {both:?}");
    for (row, added, front) in [
        ("both exporters", both.clone(), &PAIR[..]),
        (
            "the JSON protocol",
            shim(&[("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json")]),
            &PAIR[..],
        ),
        (
            "traces alone",
            shim(&[("OTEL_METRICS_EXPORTER", "none")]),
            &PAIR[..],
        ),
        (
            "metrics alone",
            shim(&[("OTEL_TRACES_EXPORTER", "none")]),
            &PAIR[..],
        ),
        (
            "an endpoint that needs escaping",
            shim(&[(
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "http://127.0.0.1:4318/a\"b\\c",
            )]),
            &PAIR[..],
        ),
        ("without the pair", both.clone(), &[][..]),
    ] {
        assert!(!added.is_empty(), "{row}: the shim added nothing");
        assert_eq!(
            baseline.bound(&home, &native(front, &added, &[]), &cwd),
            Ok(()),
            "{row}"
        );
    }

    let (trace, metrics) = (both[..2].to_vec(), both[2..].to_vec());
    let value = |i: usize| both[i].clone();
    let s = |v: &[&str]| -> Vec<String> { v.iter().map(|a| a.to_string()).collect() };
    let rebind = ["-c", "tui.keymap.global.open_external_editor=\"f6\""];
    let user_otel = ["-c", "otel.exporter=\"none\""];
    let mut wrong = Vec::new();
    for (row, added, back) in [
        ("a user's rebinding behind them", both.clone(), &rebind[..]),
        (
            "another key",
            s(&[
                "-c",
                &value(1).replacen("otel.trace_exporter", "otel.exporter", 1),
            ]),
            &[][..],
        ),
        (
            "another value",
            s(&["-c", "otel.trace_exporter=\"none\""]),
            &[][..],
        ),
        (
            "another protocol",
            s(&["-c", &value(1).replace("\"binary\"", "\"grpc\"")]),
            &[][..],
        ),
        (
            "another field",
            s(&["-c", &value(1).replace("}}", ",headers={a=\"b\"}}}")]),
            &[][..],
        ),
        ("--config", s(&["--config", &value(1)]), &[][..]),
        ("-c=", s(&[&format!("-c={}", value(1))]), &[][..]),
        (
            "the wrong order",
            [metrics.clone(), trace.clone()].concat(),
            &[][..],
        ),
        ("twice", [trace.clone(), trace.clone()].concat(), &[][..]),
    ] {
        let got = baseline.bound(&home, &native(&PAIR, &added, back), &cwd);
        if got != Err(Hold::Changed) {
            wrong.push(format!("{row}: {got:?}"));
        }
    }
    // Behind a user's argument rather than in front of them.
    let behind = args(
        &[
            &PAIR[..],
            &user[..2],
            &both.iter().map(String::as_str).collect::<Vec<_>>(),
            &user[2..],
        ]
        .concat(),
    );
    if baseline.bound(&home, &behind, &cwd) != Err(Hold::Changed) {
        wrong.push("behind a user's argument".to_string());
    }
    // The user's own arguments override otel too, so the shim would have
    // added nothing: the overrides in front are not the shim's.
    let with_otel =
        CodexBaseline::at_spawn(&home, &args(&[&user[..], &user_otel[..]].concat()), &cwd).unwrap();
    if with_otel.bound(&home, &native(&PAIR, &both, &user_otel), &cwd) != Err(Hold::Changed) {
        wrong.push("the user's own otel override too".to_string());
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // A user's own otel override on the launch line still counts.
    let theirs = ["-c", "otel.exporter=\"none\""];
    let own =
        CodexBaseline::at_spawn(&home, &args(&[&theirs[..], &user[..]].concat()), &cwd).unwrap();
    assert_eq!(
        own.bound(
            &home,
            &args(&[&PAIR[..], &theirs[..], &user[..]].concat()),
            &cwd
        ),
        Ok(()),
        "on both sides"
    );
    assert_eq!(
        own.bound(&home, &args(&[&PAIR[..], &user[..]].concat()), &cwd),
        Err(Hold::Changed),
        "on the baseline alone"
    );
}

/// Scenario: Take a Codex baseline from the deck's launch line, then compare it with a bound native whose leading `-c otel.trace_exporter=…` carries the shim's exporter table followed by a second line setting another key, as the revcxkey2 review's probe did with `tui.keymap.global.open_external_editor="f6"`. Such a value is not the shim's, so the launch holds as changed, as it does with a non-`otel` key or another `otel` key after the table; the shim's own value, alone, still matches.
#[spec("inbox/probe/014")]
#[test]
fn probe_014_a_shim_shaped_otel_override_with_another_key_after_it_holds() {
    use dot_agent_deck::composer_probe::keymap::CodexBaseline;
    use dot_agent_deck::telemetry::launch::codex_args;
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("codex-home");
    let cwd = dir.path().join("repo");
    for d in [&home, &cwd] {
        std::fs::create_dir_all(d).unwrap();
    }
    const PAIR: [&str; 2] = ["-c", "shell_environment_policy.set={}"];
    let mut env = std::collections::HashMap::new();
    env.insert("CODEX_HOME".to_string(), home.display().to_string());
    env.insert(
        "OTEL_EXPORTER_OTLP_ENDPOINT".to_string(),
        "http://127.0.0.1:4318".to_string(),
    );
    env.insert("OTEL_METRICS_EXPORTER".to_string(), "none".to_string());
    let shim = codex_args(&args(&PAIR), &env);
    assert_eq!(shim.len(), 2, "the shim adds the trace exporter: {shim:?}");
    assert!(shim[1].starts_with("otel.trace_exporter="), "{shim:?}");
    let baseline = CodexBaseline::at_spawn(&home, &[], &cwd).unwrap();
    let bound = |value: &str| baseline.bound(&home, &args(&[PAIR[0], PAIR[1], "-c", value]), &cwd);

    assert_eq!(bound(&shim[1]), Ok(()), "the shim's own value");
    let mut wrong = Vec::new();
    for (row, after) in [
        (
            "a rebinding after the table",
            "\ntui.keymap.global.open_external_editor=\"f6\"",
        ),
        ("another key after the table", "\nmodel=\"o4\""),
        (
            "another otel key after the table",
            "\notel.exporter=\"none\"",
        ),
    ] {
        let got = bound(&format!("{}{after}", shim[1]));
        if got != Err(Hold::Changed) {
            wrong.push(format!("{row}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Build the environments a bound Codex can have been started with and ask whether the editor its Ctrl+G opens, chosen as Codex chooses it, is exactly the deck's helper (the revcxact review's HIGH-1). The helper in `VISUAL`, or in `EDITOR` with `VISUAL` unset, and a quoted helper are accepted; another editor in `VISUAL` (a shell start-up file's or a launcher's), an empty `VISUAL` over the helper in `EDITOR`, an empty `EDITOR`, neither, the helper with arguments, a path spelled differently and an unsplittable value are held, and a name listed twice with different values is unmeasured.
#[cfg(target_os = "linux")]
#[spec("inbox/probe/097")]
#[test]
fn probe_097_a_codex_whose_editor_is_not_the_helper_is_held() {
    use dot_agent_deck::composer_probe::keymap::{codex_editor_is_helper, environ_lookup};
    let helper = Path::new("/var/tmp/dad-instance/dot-agent-deck-editor");
    let spaced = Path::new("/var/tmp/dad instance/dot-agent-deck-editor");
    let h = helper.to_str().unwrap();
    let check = |pairs: &[(&str, &str)], helper: &Path| {
        let environ: Vec<(OsString, OsString)> = pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        let env = environ_lookup(&environ)?;
        codex_editor_is_helper(env, helper)
    };
    let quoted_single = format!("'{h}'");
    let quoted_double = format!("\"{h}\"");
    let with_args = format!("{h} --wait");
    let doubled_slash = h.replace("/dot-agent-deck-editor", "//dot-agent-deck-editor");
    let unterminated = format!("'{h}");
    let commented = format!("#{h}");
    let spaced_quoted = format!("'{}'", spaced.display());
    let spaced_bare = spaced.display().to_string();

    let mut wrong = Vec::new();
    for (row, pairs, path, want) in [
        (
            "the helper in both",
            vec![("VISUAL", h), ("EDITOR", h)],
            helper,
            Ok(()),
        ),
        (
            "the helper in VISUAL alone",
            vec![("VISUAL", h)],
            helper,
            Ok(()),
        ),
        (
            "VISUAL unset, the helper in EDITOR",
            vec![("EDITOR", h)],
            helper,
            Ok(()),
        ),
        (
            "VISUAL unset, another EDITOR",
            vec![("EDITOR", "vi")],
            helper,
            Err(Hold::Editor),
        ),
        (
            "single-quoted helper",
            vec![("VISUAL", quoted_single.as_str())],
            helper,
            Ok(()),
        ),
        (
            "double-quoted helper",
            vec![("VISUAL", quoted_double.as_str())],
            helper,
            Ok(()),
        ),
        (
            "a path with a blank, quoted",
            vec![("VISUAL", spaced_quoted.as_str())],
            spaced,
            Ok(()),
        ),
        (
            "a path with a blank, bare: two words",
            vec![("VISUAL", spaced_bare.as_str())],
            spaced,
            Err(Hold::Editor),
        ),
        (
            "another editor in VISUAL over the helper in EDITOR",
            vec![("VISUAL", "nvim"), ("EDITOR", h)],
            helper,
            Err(Hold::Editor),
        ),
        (
            "a GUI editor in VISUAL",
            vec![("VISUAL", "code --wait"), ("EDITOR", h)],
            helper,
            Err(Hold::Editor),
        ),
        (
            "an empty VISUAL over the helper in EDITOR",
            vec![("VISUAL", ""), ("EDITOR", h)],
            helper,
            Err(Hold::Editor),
        ),
        (
            "an empty EDITOR, VISUAL unset",
            vec![("EDITOR", "")],
            helper,
            Err(Hold::Editor),
        ),
        (
            "neither set",
            vec![("HOME", "/home/u")],
            helper,
            Err(Hold::Editor),
        ),
        (
            "the helper with arguments",
            vec![("VISUAL", with_args.as_str())],
            helper,
            Err(Hold::Editor),
        ),
        (
            "the helper spelled with a doubled slash",
            vec![("VISUAL", doubled_slash.as_str())],
            helper,
            Err(Hold::Editor),
        ),
        (
            "an unterminated quote",
            vec![("VISUAL", unterminated.as_str())],
            helper,
            Err(Hold::Editor),
        ),
        (
            "a comment only",
            vec![("VISUAL", commented.as_str())],
            helper,
            Err(Hold::Editor),
        ),
        (
            "VISUAL twice, the second another editor",
            vec![("VISUAL", h), ("VISUAL", "nvim")],
            helper,
            Err(Hold::Unmeasured),
        ),
        (
            "EDITOR twice with one value",
            vec![("EDITOR", h), ("EDITOR", h)],
            helper,
            Ok(()),
        ),
    ] {
        let got = check(&pairs, path);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Build the environments a bound Claude Code can have been started with and ask whether the editor its Ctrl+G opens, chosen as Claude Code chooses it, is exactly the deck's helper (the revcxact review's HIGH-1, Claude half). The helper in `VISUAL`, in `EDITOR` under an unset or empty `VISUAL`, or with a trailing blank is accepted; another `VISUAL`, a quoted helper (Claude Code splits on spaces and keeps quotes), the helper with arguments, and neither set (Claude Code then falls back to an editor on `PATH`) are held.
#[cfg(target_os = "linux")]
#[spec("inbox/probe/097")]
#[test]
fn probe_097_a_claude_whose_editor_is_not_the_helper_is_held() {
    use dot_agent_deck::composer_probe::keymap::{editor_is_helper, environ_lookup};
    let helper = Path::new("/var/tmp/dad-instance/dot-agent-deck-editor");
    let h = helper.to_str().unwrap();
    let trailing = format!("{h} ");
    let quoted = format!("'{h}'");
    let with_args = format!("{h} -w");
    let mut wrong = Vec::new();
    for (row, pairs, want) in [
        (
            "the helper in both",
            vec![("VISUAL", h), ("EDITOR", h)],
            Ok(()),
        ),
        (
            "VISUAL unset, the helper in EDITOR",
            vec![("EDITOR", h)],
            Ok(()),
        ),
        (
            "an empty VISUAL falls through to EDITOR",
            vec![("VISUAL", ""), ("EDITOR", h)],
            Ok(()),
        ),
        (
            "a trailing blank",
            vec![("VISUAL", trailing.as_str())],
            Ok(()),
        ),
        (
            "another VISUAL",
            vec![("VISUAL", "nvim"), ("EDITOR", h)],
            Err(Hold::Editor),
        ),
        (
            "a quoted helper",
            vec![("VISUAL", quoted.as_str())],
            Err(Hold::Editor),
        ),
        (
            "the helper with arguments",
            vec![("VISUAL", with_args.as_str())],
            Err(Hold::Editor),
        ),
        (
            "neither set: an editor on PATH",
            vec![("HOME", "/home/u")],
            Err(Hold::Editor),
        ),
        (
            "both empty",
            vec![("VISUAL", ""), ("EDITOR", "")],
            Err(Hold::Editor),
        ),
    ] {
        let environ: Vec<(OsString, OsString)> = pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        let got = editor_is_helper(
            EditorSelection::ClaudeCode,
            environ_lookup(&environ).unwrap(),
            helper,
        );
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Build the environments a bound agent can have been started with and ask whether the generation its editor helper would read from `DOT_AGENT_DECK_EDITOR_GEN` is the one the deck spawned it under (the revcxfix3 review's NEW-1, through the agent's own environment, as a shell's start-up file or a launcher could set it): the deck's generation passes, also listed twice; another one, an empty one, the same digits with a blank, and none at all hold `Editor`; the variable listed twice with different values, in either order, holds `Unmeasured`, as a repeated `VISUAL` does.
#[cfg(target_os = "linux")]
#[spec("inbox/probe/097")]
#[test]
fn probe_097_an_agent_whose_helper_reads_another_generation_is_held() {
    use dot_agent_deck::composer_probe::keymap::{environ_lookup, generation_is_own};
    let mut wrong = Vec::new();
    for (row, pairs, want) in [
        (
            "the deck's generation",
            vec![("DOT_AGENT_DECK_EDITOR_GEN", "17")],
            Ok(()),
        ),
        (
            "another generation",
            vec![("DOT_AGENT_DECK_EDITOR_GEN", "1")],
            Err(Hold::Editor),
        ),
        (
            "an empty one",
            vec![("DOT_AGENT_DECK_EDITOR_GEN", "")],
            Err(Hold::Editor),
        ),
        (
            "with a blank",
            vec![("DOT_AGENT_DECK_EDITOR_GEN", "17 ")],
            Err(Hold::Editor),
        ),
        ("none", vec![("HOME", "/home/u")], Err(Hold::Editor)),
        (
            "the deck's first, another after it",
            vec![
                ("DOT_AGENT_DECK_EDITOR_GEN", "17"),
                ("DOT_AGENT_DECK_EDITOR_GEN", "999"),
            ],
            Err(Hold::Unmeasured),
        ),
        (
            "another first, the deck's after it",
            vec![
                ("DOT_AGENT_DECK_EDITOR_GEN", "999"),
                ("DOT_AGENT_DECK_EDITOR_GEN", "17"),
            ],
            Err(Hold::Unmeasured),
        ),
        (
            "the deck's twice",
            vec![
                ("DOT_AGENT_DECK_EDITOR_GEN", "17"),
                ("DOT_AGENT_DECK_EDITOR_GEN", "17"),
            ],
            Ok(()),
        ),
        (
            "the deck's beside a repeated VISUAL",
            vec![
                ("DOT_AGENT_DECK_EDITOR_GEN", "17"),
                ("VISUAL", "/helper"),
                ("VISUAL", "nvim"),
            ],
            Err(Hold::Unmeasured),
        ),
    ] {
        let environ: Vec<(OsString, OsString)> = pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        let got = environ_lookup(&environ).and_then(|env| generation_is_own(env, "17"));
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Lay out Codex homes, working folders, temporary directories and folders a launch adds to what Codex may write on disk, and ask whether such a Codex can be checked at all (the user's ruling Q227b, issue #2127). A home outside the working folder and every added folder, the working folder's own `.codex`, an added folder's own `.codex`, a home reached through a symlink that lands outside, and an added folder that doesn't exist are checkable; a home inside the working folder (or the folder itself), inside an added folder (or that folder itself, or reached through a symlinked one), one whose symlink lands inside either, one with an added folder inside its `editor`, one under `$TMPDIR` or `/tmp`, and anything that can't be resolved (a missing home, an empty, relative or missing `TMPDIR`) are held `CodexHome`.
#[spec("inbox/probe/098")]
#[test]
fn probe_098_a_codex_home_inside_a_folder_codex_may_write_is_held() {
    use dot_agent_deck::composer_probe::keymap::codex_home_checkable;
    use std::ffi::OsStr;
    // Under the private base in `/var/tmp`, never `/tmp` (the revcxfix
    // review's NIT-1): a base under `/tmp` is held by the `/tmp` rule
    // whatever the row, which would make the passing rows fail, and skipping
    // instead passed vacuously. `test_temp` names it `dad-unit-*`, which
    // `cargo xtask clean-e2e-tmp` reaps after a SIGKILL (the revcxfix2
    // review's NIT-3); where it falls back to the OS temp dir, the assert
    // below fails the test rather than skipping.
    let dir = test_temp::tempdir().expect("a temporary directory");
    let root = std::fs::canonicalize(dir.path()).unwrap();
    assert!(
        !root.starts_with("/tmp"),
        "the test's directory resolves under /tmp here ({}): this test can't run",
        root.display()
    );
    let mk = |p: &Path| {
        std::fs::create_dir_all(p).unwrap();
        p.to_path_buf()
    };
    let project = mk(&root.join("project"));
    let outside = mk(&root.join("home/.codex"));
    let own = mk(&project.join(".codex"));
    let nested = mk(&project.join("sub/.codex"));
    let elsewhere = mk(&root.join("elsewhere"));
    let tmp = mk(&root.join("tmp"));
    let in_tmpdir = mk(&tmp.join("codex"));
    let linked_out = root.join("link-out");
    std::os::unix::fs::symlink(&elsewhere, &linked_out).unwrap();
    let linked_in = root.join("link-in");
    std::os::unix::fs::symlink(&nested, &linked_in).unwrap();
    let project_link = root.join("project-link");
    std::os::unix::fs::symlink(&project, &project_link).unwrap();
    let in_slash_tmp = tempfile::Builder::new()
        .prefix("dad-unit-")
        .tempdir_in("/tmp")
        .unwrap();
    let missing = root.join("missing");
    let added = mk(&root.join("added"));
    let in_added = mk(&added.join("codexhome"));
    let added_own = mk(&added.join(".codex"));
    let added_link = root.join("added-link");
    std::os::unix::fs::symlink(&added, &added_link).unwrap();
    let into_added = root.join("into-added");
    std::os::unix::fs::symlink(&in_added, &into_added).unwrap();
    let in_editor = mk(&outside.join("editor/sub"));

    let held = Err(Hold::CodexHome);
    let mut wrong = Vec::new();
    for (row, home, roots, want) in [
        (
            "a home outside the added folder",
            &outside,
            vec![added.clone()],
            Ok(()),
        ),
        (
            "the added folder's own .codex",
            &added_own,
            vec![added.clone()],
            Ok(()),
        ),
        (
            "an added folder that doesn't exist",
            &outside,
            vec![missing.clone()],
            Ok(()),
        ),
        (
            "a home inside the added folder",
            &in_added,
            vec![added.clone()],
            held,
        ),
        ("the added folder itself", &added, vec![added.clone()], held),
        (
            "a home inside a symlinked added folder",
            &in_added,
            vec![added_link.clone()],
            held,
        ),
        (
            "a symlinked home landing in the added folder",
            &into_added,
            vec![added.clone()],
            held,
        ),
        (
            "an added folder inside the home's editor",
            &outside,
            vec![in_editor.clone()],
            held,
        ),
        (
            "a home inside the second added folder",
            &in_added,
            vec![elsewhere.clone(), added.clone()],
            held,
        ),
    ] {
        let got = codex_home_checkable(home, &project, None, &roots);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    for (row, home, cwd, tmpdir, want) in [
        (
            "a home outside the project",
            &outside,
            &project,
            None,
            Ok(()),
        ),
        ("the project's own .codex", &own, &project, None, Ok(())),
        (
            "a symlinked home landing outside",
            &linked_out,
            &project,
            None,
            Ok(()),
        ),
        (
            "a home outside, TMPDIR elsewhere",
            &outside,
            &project,
            Some(tmp.as_os_str()),
            Ok(()),
        ),
        ("a .codex below the project", &nested, &project, None, held),
        ("the project itself", &project, &project, None, held),
        (
            "a symlinked home landing inside",
            &linked_in,
            &project,
            None,
            held,
        ),
        (
            "the project through a symlinked cwd",
            &nested,
            &project_link,
            None,
            held,
        ),
        (
            "a home under TMPDIR",
            &in_tmpdir,
            &project,
            Some(tmp.as_os_str()),
            held,
        ),
        ("a missing home", &missing, &project, None, held),
        (
            "an empty TMPDIR",
            &outside,
            &project,
            Some(OsStr::new("")),
            held,
        ),
        (
            "a relative TMPDIR",
            &outside,
            &project,
            Some(OsStr::new("tmp")),
            held,
        ),
        (
            "a missing TMPDIR",
            &outside,
            &project,
            Some(missing.as_os_str()),
            held,
        ),
    ] {
        let got = codex_home_checkable(home, cwd, tmpdir, &[]);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    let got = codex_home_checkable(in_slash_tmp.path(), &project, None, &[]);
    if got != held {
        wrong.push(format!("a home under /tmp: {got:?}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Read the folders a Codex launch adds to what its sandbox may write, as the deck does before it checks the box (issue #2127): `writable_roots` under `sandbox_workspace_write` in `config.toml`, a profile file, a project file and a `-c` (as a dotted key or as a table), and each `--add-dir` in its separate and `=` forms, a relative one under the working folder and, from a file, under that file's folder too, and `~` from `HOME`. A root set in one layer and replaced in a later one still counts, nothing after `--` does, and a `writable_roots` that isn't a list of strings, a `--add-dir` with no value, a `~` with no `HOME` and a file that can't be parsed hold.
#[spec("inbox/probe/098")]
#[test]
fn probe_098_the_roots_a_codex_launch_adds_are_read_from_every_source() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, codex_writable_roots};
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("home");
    let codex_home = home.join(".codex");
    let cwd = dir.path().join("repo");
    for d in [&codex_home, &cwd.join(".codex")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(
        codex_home.join("config.toml"),
        "[sandbox_workspace_write]\nwritable_roots = [\"/from/config\", \"rel\"]\n",
    )
    .unwrap();
    std::fs::write(
        codex_home.join("work.config.toml"),
        "sandbox_workspace_write = { writable_roots = [\"~/from-profile\"] }\n",
    )
    .unwrap();
    std::fs::write(
        cwd.join(".codex/config.toml"),
        "[sandbox_workspace_write]\nwritable_roots = [\"/from/project\"]\n",
    )
    .unwrap();
    let launch = args(&[
        "-p",
        "work",
        "-c",
        "sandbox_workspace_write.writable_roots=[\"/from/c\"]",
        "--config=sandbox_workspace_write={writable_roots=[\"/from/table\"]}",
        "--add-dir",
        "/from/add-dir",
        "--add-dir=../sibling",
        "--",
        "--add-dir",
        "/after/dashes",
    ]);
    let baseline = CodexBaseline::at_spawn(&codex_home, &launch, &cwd).unwrap();
    let roots = codex_writable_roots(
        &baseline.sources,
        &baseline.read,
        &launch,
        &cwd,
        Some(&home),
    )
    .unwrap();
    let want: Vec<PathBuf> = vec![
        "/from/config".into(),
        cwd.join("rel"),
        codex_home.join("rel"),
        home.join("from-profile"),
        "/from/project".into(),
        "/from/c".into(),
        "/from/table".into(),
        "/from/add-dir".into(),
        cwd.join("../sibling"),
    ];
    let mut got = roots.clone();
    got.sort();
    let mut sorted = want.clone();
    sorted.sort();
    assert_eq!(got, sorted, "every source's roots, and nothing after --");

    std::fs::remove_file(cwd.join(".codex/config.toml")).unwrap();
    let held = |launch: &[&str], config: &str, user_home: Option<&Path>| {
        std::fs::write(codex_home.join("config.toml"), config).unwrap();
        let launch = args(launch);
        let baseline = CodexBaseline::at_spawn(&codex_home, &launch, &cwd).unwrap();
        codex_writable_roots(&baseline.sources, &baseline.read, &launch, &cwd, user_home)
    };
    let mut wrong = Vec::new();
    for (row, launch, config, user_home, want) in [
        (
            "a root replaced in a later layer still counts",
            vec!["-c", "sandbox_workspace_write.writable_roots=[]"],
            "[sandbox_workspace_write]\nwritable_roots = [\"/kept\"]\n",
            Some(home.as_path()),
            Ok(vec![PathBuf::from("/kept")]),
        ),
        (
            "a writable_roots that is a string",
            vec![],
            "[sandbox_workspace_write]\nwritable_roots = \"/one\"\n",
            Some(home.as_path()),
            Err(Hold::Unparsable),
        ),
        (
            "a writable_roots holding a number",
            vec![],
            "[sandbox_workspace_write]\nwritable_roots = [1]\n",
            Some(home.as_path()),
            Err(Hold::Unparsable),
        ),
        (
            "a sandbox_workspace_write that isn't a table",
            vec!["-c", "sandbox_workspace_write=1"],
            "",
            Some(home.as_path()),
            Err(Hold::Unparsable),
        ),
        (
            "a --add-dir with no value",
            vec!["--add-dir"],
            "",
            Some(home.as_path()),
            Err(Hold::Unparsable),
        ),
        (
            "a ~ with no HOME",
            vec!["--add-dir", "~/x"],
            "",
            None,
            Err(Hold::CodexHome),
        ),
        (
            "a config.toml that can't be parsed",
            vec![],
            "[sandbox_workspace_write\n",
            Some(home.as_path()),
            Err(Hold::Unparsable),
        ),
    ] {
        let got = held(&launch, config, user_home);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Parse Claude Code settings and config documents for their `env` map and judge them as the deck does before it checks a Claude Code's box (the revcxfix review's MEDIUM-A). An `env` naming `VISUAL` or `EDITOR` in any case, a document that isn't JSON or isn't an object, an `env` named twice and an `env` that isn't an object hold `Editor`, also after a leading byte-order mark; no `env`, an `env` with only other names, a `VISUAL` only in a comment or in another member's value, a document with comments, and an empty, whitespace-only or comment-only file pass.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_settings_env_naming_the_editor_holds() {
    use dot_agent_deck::composer_probe::keymap::{claude_env_guard, claude_env_member};
    let editor = Err(Hold::Editor);
    let mut wrong = Vec::new();
    for (row, document, want) in [
        ("VISUAL in env", r#"{"env": {"VISUAL": "nvim"}}"#, editor),
        ("EDITOR in env", r#"{"env": {"EDITOR": "vim"}}"#, editor),
        ("lower case", r#"{"env": {"visual": "nvim"}}"#, editor),
        ("mixed case", r#"{"env": {"Editor": "vim"}}"#, editor),
        (
            "beside other names",
            r#"{"model": "x", "env": {"A": "1", "VISUAL": ""}}"#,
            editor,
        ),
        (
            "env after a comment",
            "{\n // note\n \"env\": {/* x */ \"VISUAL\": \"nvim\"}\n}",
            editor,
        ),
        ("not JSON", "{\"env\": {\"VISUAL\": ", editor),
        ("empty file", "", Ok(())),
        ("whitespace only", " \n\t\r\n", Ok(())),
        ("a line comment only", "// nothing set\n", Ok(())),
        ("block comments only", "/* a */\n/* b\n */", Ok(())),
        (
            "a byte-order mark and no env",
            "\u{feff}{\"model\": \"x\"}",
            Ok(()),
        ),
        (
            "a byte-order mark before VISUAL",
            "\u{feff}{\"env\": {\"VISUAL\": \"nvim\"}}",
            editor,
        ),
        ("a byte-order mark alone", "\u{feff}", Ok(())),
        ("two byte-order marks", "\u{feff}\u{feff}{}", editor),
        ("an array", r#"[{"env": {}}]"#, editor),
        (
            "env named twice",
            r#"{"env": {"A": "1"}, "env": {"B": "2"}}"#,
            editor,
        ),
        ("env not an object", r#"{"env": "VISUAL=nvim"}"#, editor),
        ("no env", r#"{"permissions": {"allow": []}}"#, Ok(())),
        ("an empty object", "{}", Ok(())),
        (
            "other names only",
            r#"{"env": {"DAD_UNRELATED": "1", "MY_EDITOR": "x"}}"#,
            Ok(()),
        ),
        (
            "VISUAL only in a comment",
            "{\n  // \"env\": {\"VISUAL\": \"nvim\"}\n  \"model\": \"x\"\n}",
            Ok(()),
        ),
        (
            "VISUAL only in another member's value",
            r#"{"statusLine": {"command": "echo $VISUAL"}, "editorMode": "vim"}"#,
            Ok(()),
        ),
        (
            "a comment marker inside a string",
            r#"{"model": "a//b/*c", "env": {"A": "1"}}"#,
            Ok(()),
        ),
    ] {
        let read = vec![(
            PathBuf::from("settings.json"),
            claude_env_member(document.as_bytes()),
        )];
        let got = claude_env_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Judge Claude Code settings documents that another parser could read differently from the deck (the revcxfix2 review's MEDIUM-1, the revcxfix3 review's LOW-A): a `__proto__` member at any depth, `VISUAL` or `EDITOR` as a member name anywhere in the document, either of them or a deck variable in `env` spelled with a JSON `\u` escape, a line comment ended by a lone carriage return, and a line comment holding a line or paragraph separator (where a JSON5 parser ends it) each hold `Editor`; a document with CRLF line endings and comments, `VISUAL` only inside a string value, and the separators inside a string or a block comment, pass.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_settings_a_parser_could_read_differently_hold() {
    use dot_agent_deck::composer_probe::keymap::{claude_env_guard, claude_env_member};
    let editor = Err(Hold::Editor);
    let mut wrong = Vec::new();
    for (row, document, want) in [
        (
            "env behind a top-level __proto__",
            r#"{"__proto__": {"env": {"VISUAL": "vim"}}}"#,
            editor,
        ),
        (
            "__proto__ spelled with an escape",
            "{\"\\u005f_proto__\": {\"env\": {\"A\": \"1\"}}}",
            editor,
        ),
        (
            "VISUAL spelled with an escape, outside env",
            "{\"permissions\": {\"\\u0056ISUAL\": \"vim\"}}",
            editor,
        ),
        (
            "a deck variable spelled with an escape, in env",
            "{\"env\": {\"\\u0044OT_AGENT_DECK_EDITOR_GEN\": \"1\"}}",
            editor,
        ),
        (
            "an escaped name that is neither",
            "{\"\\u005f_proto_x\": {\"\\u0056ISUALS\": \"vim\"}, \"env\": {\"\\u0044OT_AGENT_DECKS\": \"1\"}}",
            Ok(()),
        ),
        (
            "VISUAL behind __proto__ inside env",
            r#"{"env": {"__proto__": {"VISUAL": "vim"}}}"#,
            editor,
        ),
        (
            "an empty __proto__ deep down",
            r#"{"permissions": {"allow": [{"__proto__": {}}]}}"#,
            editor,
        ),
        (
            "VISUAL as a member name outside env",
            r#"{"permissions": {"VISUAL": "vim"}}"#,
            editor,
        ),
        (
            "editor as a member name in an array's object",
            r#"{"hooks": [{"x": {"editor": "vim"}}]}"#,
            editor,
        ),
        (
            "a line comment ended by a lone CR",
            "{\"a\": 1 // c\r,\"env\": {\"VISUAL\": \"vim\"}\n}",
            editor,
        ),
        (
            "a lone CR then a block comment only a CR-ending parser opens",
            "{\"a\": 1 // x\r/*\n,\"env\": {\"VISUAL\": \"vim\"} // */\n}",
            editor,
        ),
        (
            "a line comment ended by a line separator",
            "{\"a\": 1 // x\u{2028},\"env\": {\"VISUAL\": \"vim\"}\n}",
            editor,
        ),
        (
            "a line comment ended by a paragraph separator",
            "{\"a\": 1 // x\u{2029},\"env\": {\"VISUAL\": \"vim\"}\n}",
            editor,
        ),
        (
            "line and paragraph separators in a string and a block comment",
            "{\"model\": \"a\u{2028}b\u{2029}\", /* c\u{2028}d\u{2029} */ \"env\": {\"A\": \"1\"}}",
            Ok(()),
        ),
        (
            "CRLF line endings and comments",
            "{\r\n  // note\r\n  \"model\": \"x\", /* y */\r\n  \"env\": {\"A\": \"1\"}\r\n}\r\n",
            Ok(()),
        ),
        (
            "VISUAL and __proto__ only in string values",
            r#"{"statusLine": {"command": "echo $VISUAL __proto__"}, "x": ["EDITOR"]}"#,
            Ok(()),
        ),
    ] {
        let read = vec![(
            PathBuf::from("settings.json"),
            claude_env_member(document.as_bytes()),
        )];
        let got = claude_env_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Judge Claude Code settings documents whose `env` moves where Claude Code reads its configuration (the revcxfix2 review's LOW-1): `CLAUDE_CONFIG_DIR` (which, set there, moved where the pinned 2.1.318 read `keybindings.json` from, measured in a sandbox), `HOME` and `CLAUDE_CODE_REMOTE_SETTINGS_PATH` (where an internal build caches server-managed settings, issue #2131), in any case, hold `Unmeasured`; names that only contain them, and a value naming a home folder, pass.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_settings_env_moving_its_config_holds() {
    use dot_agent_deck::composer_probe::keymap::{claude_env_guard, claude_env_member};
    let moved = Err(Hold::Unmeasured);
    let mut wrong = Vec::new();
    for (row, document, want) in [
        (
            "CLAUDE_CONFIG_DIR",
            r#"{"env": {"CLAUDE_CONFIG_DIR": "/x"}}"#,
            moved,
        ),
        (
            "CLAUDE_CODE_REMOTE_SETTINGS_PATH",
            r#"{"env": {"claude_code_remote_settings_path": "/x.json"}}"#,
            moved,
        ),
        ("HOME", r#"{"env": {"A": "1", "HOME": "/x"}}"#, moved),
        (
            "lower case",
            r#"{"env": {"claude_config_dir": "/x"}}"#,
            moved,
        ),
        (
            "names containing them",
            r#"{"env": {"MY_HOME": "1", "HOMEDIR": "2", "CLAUDE_CONFIG_DIRS": "3"}}"#,
            Ok(()),
        ),
        (
            "a home folder as a value",
            r#"{"env": {"A": "/home/u/HOME"}}"#,
            Ok(()),
        ),
        (
            "outside env",
            r#"{"model": "x", "HOME": "/x", "CLAUDE_CONFIG_DIR": "/y"}"#,
            Ok(()),
        ),
    ] {
        let read = vec![(
            PathBuf::from("settings.json"),
            claude_env_member(document.as_bytes()),
        )];
        let got = claude_env_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Judge Claude Code settings documents whose `env` sets one of the deck's own variables (the revcxfix3 review's NEW-1): `DOT_AGENT_DECK_EDITOR_GEN`, which would point the deck's editor helper at a check that was never armed so that it opens the person's editor, or any other name starting with `DOT_AGENT_DECK_`, in any case, holds `Editor`, also beside a name that moves Claude's configuration, and so does such a member name anywhere else in the document (at the top, nested, under `ENV`, in an array's object: the revcxfix4 review's LOW-3); such a name only in a value (a hook's command included) or with the prefix inside it passes.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_settings_env_naming_a_deck_variable_holds() {
    use dot_agent_deck::composer_probe::keymap::{claude_env_guard, claude_env_member};
    let editor = Err(Hold::Editor);
    let mut wrong = Vec::new();
    for (row, document, want) in [
        (
            "the helper's generation",
            r#"{"env": {"DOT_AGENT_DECK_EDITOR_GEN": "1"}}"#,
            editor,
        ),
        (
            "the helper's saved editor",
            r#"{"env": {"A": "1", "DOT_AGENT_DECK_EDITOR_USER_VISUAL": "vim"}}"#,
            editor,
        ),
        (
            "another deck variable",
            r#"{"env": {"DOT_AGENT_DECK_PANE_ID": "3"}}"#,
            editor,
        ),
        (
            "lower case",
            r#"{"env": {"dot_agent_deck_editor_gen": "1"}}"#,
            editor,
        ),
        (
            "beside a name that moves the configuration",
            r#"{"env": {"HOME": "/x", "DOT_AGENT_DECK_EDITOR_GEN": "1"}}"#,
            editor,
        ),
        (
            "only in a value",
            r#"{"env": {"A": "DOT_AGENT_DECK_EDITOR_GEN"}}"#,
            Ok(()),
        ),
        (
            "outside env, at the top",
            r#"{"model": "x", "DOT_AGENT_DECK_EDITOR_GEN": "1"}"#,
            editor,
        ),
        (
            "outside env, nested",
            r#"{"permissions": {"DOT_AGENT_DECK_EDITOR_GEN": "1"}}"#,
            editor,
        ),
        (
            "under ENV beside an empty env",
            r#"{"env": {}, "ENV": {"DOT_AGENT_DECK_EDITOR_GEN": "1"}}"#,
            editor,
        ),
        (
            "in an array's object",
            r#"{"hooks": [{"x": {"dot_agent_deck_pane_id": "3"}}]}"#,
            editor,
        ),
        (
            "only in a hook command's value",
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "DOT_AGENT_DECK_PANE_ID=3 $DOT_AGENT_DECK_BIN hook"}]}]}}"#,
            Ok(()),
        ),
        (
            "the prefix inside a name, or without its underscore",
            r#"{"env": {"MY_DOT_AGENT_DECK_X": "1", "DOT_AGENT_DECK": "2"}, "x": {"MY_DOT_AGENT_DECK_Y": "3"}}"#,
            Ok(()),
        ),
    ] {
        let read = vec![(
            PathBuf::from("settings.json"),
            claude_env_member(document.as_bytes()),
        )];
        let got = claude_env_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Judge Claude Code settings documents that configure a policy helper, an executable Claude Code runs as it starts whose output's `env` it applies (issue #2131: with one named by `/etc/claude-code/managed-settings.json`, 2.1.318 and 2.1.330 opened the editor its output named on Ctrl+G, measured in a sandbox). `policyHelper`, `policyHelpers` (a per-system map, or one holding only a static payload) in any case, at the top or nested, hold `Editor`, also beside an `env` with no editor; another helper (`apiKeyHelper`) and the name only in a value pass.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_settings_naming_a_policy_helper_hold() {
    use dot_agent_deck::composer_probe::keymap::{claude_env_guard, claude_env_member};
    let editor = Err(Hold::Editor);
    let mut wrong = Vec::new();
    for (row, document, want) in [
        (
            "policyHelper",
            r#"{"policyHelper": {"path": "/usr/local/bin/policy"}}"#,
            editor,
        ),
        (
            "policyHelpers per system",
            r#"{"policyHelpers": {"linux": {"path": "/usr/local/bin/policy"}}}"#,
            editor,
        ),
        (
            "a static payload only",
            r#"{"policyHelpers": {"default": {"model": "x"}}}"#,
            editor,
        ),
        (
            "beside an env with no editor",
            r#"{"env": {"A": "1"}, "policyHelper": {"path": "/p"}}"#,
            editor,
        ),
        ("lower case", r#"{"policyhelper": {"path": "/p"}}"#, editor),
        (
            "nested",
            r#"{"x": {"PolicyHelpers": {"linux": {"path": "/p"}}}}"#,
            editor,
        ),
        (
            "another helper",
            r#"{"apiKeyHelper": "/bin/key", "env": {"A": "1"}}"#,
            Ok(()),
        ),
        (
            "only in a value",
            r#"{"model": "policyHelper", "statusLine": {"command": "policyHelpers"}}"#,
            Ok(()),
        ),
    ] {
        let read = vec![(
            PathBuf::from("managed-settings.json"),
            claude_env_member(document.as_bytes()),
        )];
        let got = claude_env_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Scenario: Judge the server-managed settings Claude Code 2.1.330 caches for an organisation sign-in in `~/.claude/state/hybrid-settings.json`, whose `settings` member is the settings document (issue #2131). An `env` there naming `VISUAL` or a policy helper there holds `Editor`, and an `env` naming `HOME` holds `Unmeasured`; a `settings` that isn't an object, or named twice, holds `Editor`; no `settings`, a `settings` with no `env`, an empty file and an `env` beside `settings` rather than in it (which Claude does not apply) pass.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_organisation_cached_settings_are_read() {
    use dot_agent_deck::composer_probe::keymap::{claude_env_guard, claude_settings_member_env};
    let editor = Err(Hold::Editor);
    let mut wrong = Vec::new();
    for (row, document, want) in [
        (
            "VISUAL in settings' env",
            r#"{"organizationUuid": "u", "settings": {"env": {"VISUAL": "nvim"}}, "fetchedAt": 1}"#,
            editor,
        ),
        (
            "a policy helper in settings",
            r#"{"organizationUuid": "u", "settings": {"policyHelper": {"path": "/p"}}}"#,
            editor,
        ),
        (
            "HOME in settings' env",
            r#"{"organizationUuid": "u", "settings": {"env": {"HOME": "/x"}}}"#,
            Err(Hold::Unmeasured),
        ),
        (
            "settings not an object",
            r#"{"organizationUuid": "u", "settings": 1}"#,
            editor,
        ),
        (
            "settings twice",
            r#"{"settings": {}, "settings": {"env": {"HOME": "/x"}}}"#,
            editor,
        ),
        ("not an object", r#"[1]"#, editor),
        ("no settings", r#"{"organizationUuid": "u"}"#, Ok(())),
        (
            "settings with no env",
            r#"{"organizationUuid": "u", "settings": {"model": "x", "env": {"A": "1"}}}"#,
            Ok(()),
        ),
        ("empty", "", Ok(())),
        (
            "an env beside settings",
            r#"{"env": {"HOME": "/x"}, "settings": {"model": "x"}}"#,
            Ok(()),
        ),
    ] {
        let read = vec![(
            PathBuf::from("hybrid-settings.json"),
            claude_settings_member_env(document.as_bytes()),
        )];
        let got = claude_env_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A Claude Code HOME and working directory, each under the private test
/// base, for [`claude_env_sources`].
struct ClaudeHome {
    _dir: tempfile::TempDir,
    home: PathBuf,
    cwd: PathBuf,
}

impl ClaudeHome {
    fn new() -> ClaudeHome {
        let dir = test_temp::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let home = root.join("home");
        let cwd = root.join("repo/sub");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(cwd.join(".claude")).unwrap();
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        ClaudeHome {
            _dir: dir,
            home,
            cwd,
        }
    }

    fn env(&self) -> impl Fn(&str) -> Option<OsString> + '_ {
        move |name| (name == "HOME").then(|| self.home.clone().into_os_string())
    }

    fn sources(&self) -> Vec<dot_agent_deck::composer_probe::keymap::ClaudeEnvSource> {
        dot_agent_deck::composer_probe::keymap::claude_env_sources(self.env(), &self.cwd).unwrap()
    }

    fn judge(&self) -> Result<(), Hold> {
        use dot_agent_deck::composer_probe::keymap::{claude_env_guard, read_claude_env};
        claude_env_guard(&read_claude_env(&self.sources()))
    }
}

/// Scenario: Lay out a Claude Code HOME and a working directory inside a git repository on disk, and put `{"env": {"VISUAL": …}}` in each file Claude Code copies an `env` map from, one at a time: the user's `settings.json` and `cowork_settings.json`, the cached server-managed `remote-settings.json`, `~/.claude.json` and its other-endpoint names, the legacy `~/.claude/.config.json`, the working directory's `.claude/settings.json` and `.claude/settings.local.json`, and the repository root's `.claude/settings.local.json`. Each holds `Editor`; so does a policy helper named in `remote-settings.json`, and an `env` naming `HOME` in the `settings` of the organisation sign-in's cached `state/hybrid-settings.json`, under each endpoint's name, holds `Unmeasured` (issue #2131); and so do a file that can't be read, a directory where a file belongs, a file past the size bound and a symlink to a file naming `VISUAL`; with every file absent, or present with no `env` (server-managed settings as Claude Code caches them included), a dangling symlink included, the box can be checked.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_each_file_claude_takes_an_env_from_is_read() {
    use dot_agent_deck::composer_probe::keymap::CLAUDE_ENV_BYTES;
    use std::os::unix::fs::PermissionsExt;
    let visual = r#"{"env": {"VISUAL": "/bin/true"}}"#;
    let claude = ClaudeHome::new();
    assert_eq!(claude.judge(), Ok(()), "every file absent");
    let repo = claude.cwd.parent().unwrap().to_path_buf();
    let mut wrong = Vec::new();
    for path in [
        claude.home.join(".claude/settings.json"),
        claude.home.join(".claude/cowork_settings.json"),
        claude.home.join(".claude/.config.json"),
        claude.home.join(".claude/remote-settings.json"),
        claude.home.join(".claude.json"),
        claude.home.join(".claude-custom-oauth.json"),
        claude.home.join(".claude-staging-oauth.json"),
        claude.home.join(".claude-local-oauth.json"),
        claude.cwd.join(".claude/settings.json"),
        claude.cwd.join(".claude/settings.local.json"),
        repo.join(".claude/settings.local.json"),
    ] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write(&path, visual);
        if claude.judge() != Err(Hold::Editor) {
            wrong.push(format!("VISUAL in {} passed", path.display()));
        }
        write(&path, r#"{"env": {"DAD_UNRELATED": "1"}, "model": "x"}"#);
        if claude.judge() != Ok(()) {
            wrong.push(format!("no editor in {} held", path.display()));
        }
        std::fs::remove_file(&path).unwrap();
    }
    // The organisation sign-in's cached settings, under each endpoint's name
    // (issue #2131): the settings document is the file's `settings` member.
    for suffix in ["", "-custom-oauth", "-staging-oauth", "-local-oauth"] {
        let path = claude
            .home
            .join(format!(".claude/state/hybrid-settings{suffix}.json"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write(
            &path,
            r#"{"organizationUuid": "u", "settings": {"env": {"HOME": "/x"}}}"#,
        );
        if claude.judge() != Err(Hold::Unmeasured) {
            wrong.push(format!("HOME in {} passed", path.display()));
        }
        write(
            &path,
            r#"{"organizationUuid": "u", "settings": {"env": {"DAD_UNRELATED": "1"}}}"#,
        );
        if claude.judge() != Ok(()) {
            wrong.push(format!("no editor in {} held", path.display()));
        }
        std::fs::remove_file(&path).unwrap();
    }
    // Server-managed settings naming a policy helper, whose output no file
    // holds (issue #2131).
    let remote = claude.home.join(".claude/remote-settings.json");
    write(
        &remote,
        r#"{"policyHelpers": {"linux": {"path": "/usr/local/bin/policy"}}}"#,
    );
    if claude.judge() != Err(Hold::Editor) {
        wrong.push("a policy helper in remote-settings.json passed".into());
    }
    std::fs::remove_file(&remote).unwrap();
    let settings = claude.home.join(".claude/settings.json");
    let mut held = |row: &str, judge: Result<(), Hold>| {
        if judge != Err(Hold::Editor) {
            wrong.push(format!("{row}: {judge:?}"));
        }
    };
    write(&settings, "{}");
    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&settings).is_err() {
        held("an unreadable file", claude.judge());
    }
    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::remove_file(&settings).unwrap();
    std::fs::create_dir(&settings).unwrap();
    held("a directory", claude.judge());
    std::fs::remove_dir(&settings).unwrap();
    std::fs::File::create(&settings)
        .unwrap()
        .set_len(CLAUDE_ENV_BYTES + 1)
        .unwrap();
    held("past the size bound", claude.judge());
    std::fs::remove_file(&settings).unwrap();
    let target = claude.home.join("elsewhere.json");
    write(&target, visual);
    std::os::unix::fs::symlink(&target, &settings).unwrap();
    held("a symlink to a file naming VISUAL", claude.judge());
    std::fs::remove_file(&target).unwrap();
    let dangling = claude.judge();
    std::fs::remove_file(&settings).unwrap();
    // The server-managed settings as Claude Code 2.1.319 caches them, for an
    // account whose organisation sends settings: a plain settings document,
    // rewritten at each start. It is read like the others, not held.
    let remote = claude.home.join(".claude/remote-settings.json");
    write(
        &remote,
        r#"{"availableModels": ["a", "b"], "channelsEnabled": false, "enforceAvailableModels": false, "model": "a"}"#,
    );
    let server_managed = claude.judge();
    std::fs::remove_file(&remote).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(
        server_managed,
        Ok(()),
        "server-managed settings with no env"
    );
    assert_eq!(dangling, Ok(()), "a dangling symlink reads as absent");
    assert_eq!(claude.judge(), Ok(()), "every file absent again");
}

/// Scenario: Read a directory of managed drop-in settings as the deck reads `/etc/claude-code/managed-settings.d`: a missing directory and `.json` files without an editor pass, a `.json` file naming `EDITOR` holds `Editor` while a non-`.json` file is not read, a directory that can't be listed holds, and more files than the bound hold.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_managed_drop_ins_are_read() {
    use dot_agent_deck::composer_probe::keymap::{
        CLAUDE_DROP_INS, ClaudeEnvSource, claude_env_guard, read_claude_env,
    };
    use std::os::unix::fs::PermissionsExt;
    let dir = test_temp::tempdir().unwrap();
    let drop_ins = dir.path().join("managed-settings.d");
    let judge = || {
        claude_env_guard(&read_claude_env(&[ClaudeEnvSource::DropIns(
            drop_ins.clone(),
        )]))
    };
    assert_eq!(judge(), Ok(()), "no directory");
    std::fs::create_dir(&drop_ins).unwrap();
    write(&drop_ins.join("10-a.json"), r#"{"env": {"A": "1"}}"#);
    write(&drop_ins.join("README"), r#"{"env": {"EDITOR": "vim"}}"#);
    assert_eq!(judge(), Ok(()), "a non-.json file is not read");
    write(&drop_ins.join("20-b.JSON"), r#"{"env": {"EDITOR": "vim"}}"#);
    assert_eq!(judge(), Err(Hold::Editor), "a .json drop-in naming EDITOR");
    std::fs::remove_file(drop_ins.join("20-b.JSON")).unwrap();
    std::fs::set_permissions(&drop_ins, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unlistable = std::fs::read_dir(&drop_ins).is_err();
    let got = judge();
    std::fs::set_permissions(&drop_ins, std::fs::Permissions::from_mode(0o700)).unwrap();
    if unlistable {
        assert_eq!(got, Err(Hold::Editor), "a directory that can't be listed");
    }
    for n in 0..=CLAUDE_DROP_INS {
        write(&drop_ins.join(format!("{n:03}.json")), "{}");
    }
    assert_eq!(judge(), Err(Hold::Editor), "more drop-ins than the bound");
}

/// Scenario: Ask where Claude Code takes `env` maps from for environments and launches the deck can't follow: a `CLAUDE_CONFIG_DIR`, no `HOME`, a `CLAUDE_CODE_REMOTE_SETTINGS_PATH` (empty included) and a relative working directory are `Unmeasured`; `--settings` and `--project-config-root`, separate or with `=`, are found on the launch's arguments, and other arguments are not.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_env_sources_it_cannot_follow() {
    use dot_agent_deck::composer_probe::keymap::{claude_args_move_settings, claude_env_sources};
    let home = |name: &str| (name == "HOME").then(|| OsString::from("/home/u"));
    let config_dir = |name: &str| match name {
        "HOME" => Some(OsString::from("/home/u")),
        "CLAUDE_CONFIG_DIR" => Some(OsString::from("/home/u/cfg")),
        _ => None,
    };
    assert_eq!(
        claude_env_sources(config_dir, Path::new("/w")).err(),
        Some(Hold::Unmeasured)
    );
    assert_eq!(
        claude_env_sources(|_: &str| None, Path::new("/w")).err(),
        Some(Hold::Unmeasured)
    );
    let remote_moved = |name: &str| match name {
        "HOME" => Some(OsString::from("/home/u")),
        "CLAUDE_CODE_REMOTE_SETTINGS_PATH" => Some(OsString::new()),
        _ => None,
    };
    assert_eq!(
        claude_env_sources(remote_moved, Path::new("/w")).err(),
        Some(Hold::Unmeasured),
        "CLAUDE_CODE_REMOTE_SETTINGS_PATH, empty included"
    );
    assert_eq!(
        claude_env_sources(home, Path::new("w")).err(),
        Some(Hold::Unmeasured)
    );
    for (launch, want) in [
        (&["--settings", "/x.json"][..], true),
        (&["--model", "haiku", "--settings={}"][..], true),
        (&["--project-config-root", "/p"][..], true),
        (&["--project-config-root=/p"][..], true),
        (&["--model", "haiku"][..], false),
        (&["--setting-sources", "user"][..], false),
        (&["--settingsx"][..], false),
    ] {
        assert_eq!(claude_args_move_settings(&args(launch)), want, "{launch:?}");
    }
}

/// Scenario: Take a Claude Code's `env` sources before its spawn and judge them for the bound agent, then read them again as each check does. The same sources and reads pass; another working directory is `Changed`, `--settings` on its arguments `Editor` and unread arguments `Unmeasured`. After settlement a rewrite that leaves every `env` as it was (Claude Code rewrites `~/.claude.json` at each start) passes, and an `env` that changed, or a file that still can't be parsed after the check's retries (left half written, or with trailing commas), holds `Changed` for every later check, even once it is changed back.
#[spec("inbox/probe/099")]
#[test]
fn probe_099_claude_env_is_compared_with_its_spawn_read() {
    use dot_agent_deck::composer_probe::keymap::{ClaudeEnv, ClaudeEnvBaseline};
    let claude = ClaudeHome::new();
    let global = claude.home.join(".claude.json");
    write(&global, r#"{"numStartups": 1, "env": {"A": "1"}}"#);
    let baseline = ClaudeEnvBaseline::at_spawn(claude.env(), &claude.cwd).unwrap();
    let none: &[OsString] = &[];
    assert_eq!(
        baseline.bound(claude.env(), Some(none), Some(&claude.cwd)),
        Ok(())
    );
    let other = claude.cwd.parent().unwrap();
    assert_eq!(
        baseline.bound(claude.env(), Some(none), Some(other)),
        Err(Hold::Changed)
    );
    assert_eq!(
        baseline.bound(
            claude.env(),
            Some(&args(&["--settings", "/x"])),
            Some(&claude.cwd)
        ),
        Err(Hold::Editor)
    );
    assert_eq!(
        baseline.bound(claude.env(), None, Some(&claude.cwd)),
        Err(Hold::Unmeasured)
    );
    write(&global, r#"{"numStartups": 1, "env": {"A": "2"}}"#);
    assert_eq!(
        baseline.bound(claude.env(), Some(none), Some(&claude.cwd)),
        Err(Hold::Changed),
        "changed between the spawn and the settlement"
    );
    write(&global, r#"{"numStartups": 1, "env": {"A": "1"}}"#);

    let env = ClaudeEnv::new(&baseline);
    assert_eq!(env.check(), Ok(()));
    write(
        &global,
        r#"{"numStartups": 2, "tips": {"x": 1}, "env": {"A": "1"}}"#,
    );
    assert_eq!(env.check(), Ok(()), "a rewrite that keeps the env");
    write(
        &claude.cwd.join(".claude/settings.local.json"),
        r#"{"permissions": {}}"#,
    );
    assert_eq!(env.check(), Ok(()), "a settings file with no env created");
    write(
        &global,
        r#"{"numStartups": 3, "env": {"A": "1", "VISUAL": "nvim"}}"#,
    );
    assert_eq!(env.check(), Err(Hold::Changed));
    write(&global, r#"{"numStartups": 3, "env": {"A": "1"}}"#);
    assert_eq!(env.check(), Err(Hold::Changed), "the hold latches");

    // A read that still can't be parsed after its retries is a change, not a
    // write caught half done: a document Claude Code may read (trailing
    // commas) and the deck can't would otherwise hold one check at a time,
    // and pass again once reverted (the revcxfix2 review's LOW-2).
    for (row, now) in [
        ("still half written", r#"{"numStartups": 2, "env": {"#),
        (
            "trailing commas",
            r#"{"env": {"A": "1", "VISUAL": "nvim",},}"#,
        ),
    ] {
        write(&global, r#"{"numStartups": 1, "env": {"A": "1"}}"#);
        let env = ClaudeEnv::new(&baseline);
        assert_eq!(env.check(), Ok(()), "{row}: before");
        write(&global, now);
        assert_eq!(env.check(), Err(Hold::Changed), "{row}");
        write(&global, r#"{"numStartups": 1, "env": {"A": "1"}}"#);
        assert_eq!(env.check(), Err(Hold::Changed), "{row}: latched");
    }
}

/// Scenario: Judge a Codex home's `.env` file as the deck does before it checks a Codex's box (the revcxfix review's MEDIUM-B): no file passes, and so do lines naming only other variables; `VISUAL` or `EDITOR` in any form Codex reads (plain, `export`, quoted, spaced, any case), even in a comment or beside non-UTF-8 bytes, holds `Editor`, as does a file that can't be read. `HOME`, `CODEX_HOME` or `TMPDIR` set there holds `Unmeasured`, a value naming a home folder doesn't. A `.env` created, changed or removed after the spawn's read holds `Changed`.
#[spec("inbox/probe/100")]
#[test]
fn probe_100_a_codex_home_env_file_naming_the_editor_holds() {
    use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads, codex_dotenv_guard};
    let mut wrong = Vec::new();
    for (row, contents, want) in [
        ("plain", &b"VISUAL=nvim\n"[..], Err(Hold::Editor)),
        ("export", b"export VISUAL=/bin/true\n", Err(Hold::Editor)),
        (
            "spaced and quoted",
            b"  export\tEDITOR = \"vim -f\"\n",
            Err(Hold::Editor),
        ),
        ("single quotes", b"EDITOR='vim'", Err(Hold::Editor)),
        ("lower case", b"visual=nvim\n", Err(Hold::Editor)),
        (
            "after other lines",
            b"A=1\r\nB=2\r\nVISUAL=x\r\n",
            Err(Hold::Editor),
        ),
        ("in a comment", b"# VISUAL=nvim\n", Err(Hold::Editor)),
        (
            "beside non-UTF-8 bytes",
            b"\xff\xfe\nVISUAL=x\n",
            Err(Hold::Editor),
        ),
        (
            "other names",
            b"OPENAI_API_KEY=sk\nMY_VISUAL=x\nEDITOR_X=1\n",
            Ok(()),
        ),
        ("empty", b"", Ok(())),
    ] {
        let read = SourceRead::Present {
            identity: dot_agent_deck::composer_probe::keymap::Identity {
                dev: 0,
                ino: 0,
                size: contents.len() as u64,
                mtime_ns: 0,
                ctime_ns: 0,
                hash: [0; 32],
            },
            contents: contents.to_vec(),
        };
        let got = codex_dotenv_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(codex_dotenv_guard(&SourceRead::Absent), Ok(()));
    assert_eq!(
        codex_dotenv_guard(&SourceRead::Unreadable(Unreadable::TooLarge)),
        Err(Hold::Editor)
    );

    // The revcxfix2 review's LOW-1: a `.env` that moves the home Codex reads
    // its key bindings from, or the folder its editor check reads, holds
    // `Unmeasured`. Names are matched exactly, as Codex sets them, so a
    // value naming a home folder doesn't hold.
    for (row, contents, want) in [
        ("HOME", &b"HOME=/x\n"[..], Err(Hold::Unmeasured)),
        (
            "CODEX_HOME",
            b"export CODEX_HOME=/x\n",
            Err(Hold::Unmeasured),
        ),
        ("TMPDIR", b"A=1\nTMPDIR = \"/x\"\n", Err(Hold::Unmeasured)),
        (
            "the editor first",
            b"HOME=/x\nVISUAL=y\n",
            Err(Hold::Editor),
        ),
        (
            "a home folder as a value",
            b"SSL_CERT_FILE=/home/u/c.pem\nMY_HOME=1\nCODEX_HOME_X=1\nhome=/x\n",
            Ok(()),
        ),
    ] {
        let read = SourceRead::Present {
            identity: dot_agent_deck::composer_probe::keymap::Identity {
                dev: 0,
                ino: 0,
                size: contents.len() as u64,
                mtime_ns: 0,
                ctime_ns: 0,
                hash: [0; 32],
            },
            contents: contents.to_vec(),
        };
        let got = codex_dotenv_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    let codex = Codex::new();
    let dotenv = codex.home().join(".env");
    assert_eq!(
        codex.sources(&[]).dotenv,
        dotenv,
        "the home's .env is a source"
    );
    let project = codex.dir.path().join("project");
    for (row, before, after) in [
        ("created", None, Some("A=1\n")),
        ("changed", Some("A=1\n"), Some("A=2\n")),
        ("removed", Some("A=1\n"), None),
    ] {
        match before {
            Some(text) => write(&dotenv, text),
            None => {
                let _ = std::fs::remove_file(&dotenv);
            }
        }
        let baseline = CodexBaseline::at_spawn(&codex.home(), &[], &project).unwrap();
        let reads = CodexReads::new(&baseline);
        assert_eq!(reads.check(CODEX_ORDER), Ok(()), "{row}: unchanged");
        std::thread::sleep(TICK);
        match after {
            Some(text) => write(&dotenv, text),
            None => std::fs::remove_file(&dotenv).unwrap(),
        }
        assert_eq!(reads.check(CODEX_ORDER), Err(Hold::Changed), "{row}");
    }
}

/// Scenario: Judge a Codex home's `.env` file that sets one of the deck's own variables (the revcxfix3 review's NEW-1): `DOT_AGENT_DECK_EDITOR_GEN`, which would point the deck's editor helper at a check that was never armed so that it opens the person's editor, or any other word starting with `DOT_AGENT_DECK_`, in any form Codex reads and in a comment, holds `Editor`, also beside a name that moves Codex's home; the same name in lower case, which Codex would set as written and the helper doesn't read, and a word with the prefix inside it, pass.
#[spec("inbox/probe/100")]
#[test]
fn probe_100_a_codex_home_env_file_naming_a_deck_variable_holds() {
    use dot_agent_deck::composer_probe::keymap::codex_dotenv_guard;
    let editor = Err(Hold::Editor);
    let mut wrong = Vec::new();
    for (row, contents, want) in [
        (
            "the helper's generation",
            &b"DOT_AGENT_DECK_EDITOR_GEN=1\n"[..],
            editor,
        ),
        (
            "export, spaced and quoted",
            b"  export\tDOT_AGENT_DECK_EDITOR_GEN = \"1\"\n",
            editor,
        ),
        ("in a comment", b"# DOT_AGENT_DECK_EDITOR_GEN=1\n", editor),
        (
            "another deck variable",
            b"A=1\r\nDOT_AGENT_DECK_SOCKET=/x\r\n",
            editor,
        ),
        (
            "beside a name that moves the home",
            b"HOME=/x\nDOT_AGENT_DECK_EDITOR_GEN=1\n",
            editor,
        ),
        (
            "lower case, the prefix inside a word, or without its underscore",
            b"dot_agent_deck_editor_gen=1\nMY_DOT_AGENT_DECK_X=1\nDOT_AGENT_DECK=1\n",
            Ok(()),
        ),
    ] {
        let read = SourceRead::Present {
            identity: dot_agent_deck::composer_probe::keymap::Identity {
                dev: 0,
                ino: 0,
                size: contents.len() as u64,
                mtime_ns: 0,
                ctime_ns: 0,
                hash: [0; 32],
            },
            contents: contents.to_vec(),
        };
        let got = codex_dotenv_guard(&read);
        if got != want {
            wrong.push(format!("{row}: {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
