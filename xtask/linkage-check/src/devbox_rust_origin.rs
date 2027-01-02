//! Issue #3123: `scripts/devbox-check-rust.sh` must reject a Rust toolchain that
//! is not the one `rust-official/flake.nix` gives now.
//!
//! CI's `devbox` job runs the script in a working shell, where it has nothing to
//! reject, so a comparison dropped from it would leave that job green. These
//! tests run the real script over stand-in programs and break one thing at a
//! time.
//!
//! Linux-only: that is where the script makes all of its checks.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

const TOOLS: [&str; 7] = [
    "rustc",
    "rustdoc",
    "cargo",
    "cargo-clippy",
    "clippy-driver",
    "cargo-fmt",
    "rustfmt",
];

/// Builds what the script asks for: a macro library, and a program printing 42.
const RUSTC: &str = r#"[ -z "$RUSTC_BROKEN" ] || exit 1
case "$*" in
  "--print sysroot") echo "$SYSROOT" ;;
  *proc-macro*) : > libanswer.so ;;
  *) printf '#!/usr/bin/env bash\necho 42\n' > probe; chmod +x probe ;;
esac"#;

/// Names an interpreter whose `--version` is the glibc of the file asked about.
const READELF: &str = r#"case "$2" in */probe) v="$SHELL_GLIBC" ;; *) v="$RUSTC_GLIBC" ;; esac
[ -z "$v" ] || echo "      [Requesting program interpreter: $STUBS/glibc-$v]""#;

fn program(path: &Path, body: &str) {
    fs::write(path, format!("#!/usr/bin/env bash\n{body}\n")).expect("write a stand-in");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("make it executable");
}

/// Run the script where everything agrees except for what `change` sets: a
/// variable of the stand-ins, or `SHADOW`, a tool to find earlier on `PATH`
/// outside the toolchain. Gives back whether it passed, and all it printed.
fn run(change: &[(&str, &str)]) -> (bool, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("the real temp path");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for dir in ["scripts", "rust-official", "stubs", "shadow", "tc/bin"] {
        fs::create_dir_all(root.join(dir)).expect("create a directory");
    }
    for file in ["scripts/devbox-check-rust.sh", "rust-official/flake.nix"] {
        fs::copy(repo.join(file), root.join(file)).expect("copy a file of the repository");
    }
    let stubs = root.join("stubs");
    let sysroot = root.join("tc");
    for tool in TOOLS {
        let body = if tool == "rustc" { RUSTC } else { "exit 0" };
        program(&sysroot.join("bin").join(tool), body);
        symlink(sysroot.join("bin").join(tool), stubs.join(tool)).expect("link a tool");
    }
    program(&stubs.join("nix"), r#"printf %s "$FLAKE_PATH""#);
    program(&stubs.join("pkg-config"), "echo /lib");
    program(&stubs.join("readelf"), READELF);
    for version in ["2.40", "2.42"] {
        let line = format!("echo 'ld.so (GNU libc) stable release version {version}.'");
        program(&stubs.join(format!("glibc-{version}")), &line);
    }

    let sysroot = sysroot.to_str().expect("a UTF-8 path");
    let mut env = BTreeMap::from([
        ("SYSROOT", sysroot),
        ("FLAKE_PATH", sysroot),
        ("STUBS", stubs.to_str().expect("a UTF-8 path")),
        ("RUSTC_GLIBC", "2.42"),
        ("SHELL_GLIBC", "2.42"),
        ("RUSTC_BROKEN", ""),
    ]);
    env.extend(change.iter().copied());
    if let Some(tool) = env.remove("SHADOW") {
        program(&root.join("shadow").join(tool), "exit 0");
    }
    let path = format!(
        "{}:{}:{}",
        root.join("shadow").display(),
        stubs.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new("bash")
        .arg(root.join("scripts/devbox-check-rust.sh"))
        .env("PATH", path)
        .envs(env)
        .output()
        .expect("run the script");
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

/// The stand-ins agree with each other, so the failures below come from the one
/// thing each of them changes.
#[test]
fn a_matching_rust_toolchain_passes() {
    let (ok, text) = run(&[]);
    assert!(ok && text.contains("glibc 2.42 for rustc"), "{text}");
}

/// Each failure names what is wrong and then says what to do about it.
#[test]
fn a_wrong_or_shadowed_rust_toolchain_fails() {
    let mut cases = vec![
        // An earlier build of the flake can have the same Rust version.
        (
            ("FLAKE_PATH", "/nix/store/new"),
            "now gives /nix/store/new".to_string(),
        ),
        (("RUSTC_BROKEN", "1"), "rustc does not run".to_string()),
        (
            ("RUSTC_GLIBC", "2.40"),
            "runs on glibc 2.40 but the shell links against 2.42".to_string(),
        ),
        (
            ("RUSTC_GLIBC", ""),
            "could not read the glibc versions".to_string(),
        ),
    ];
    // A shadowing `rustc` cannot print the sysroot, which is its own failure.
    for tool in TOOLS.into_iter().filter(|t| *t != "rustc") {
        cases.push((("SHADOW", tool), format!("FAIL: {tool} is ")));
    }
    for (change, message) in cases {
        let (ok, text) = run(&[change]);
        assert!(
            !ok && text.contains(&message) && text.contains("MOST LIKELY CAUSE"),
            "{change:?} must fail with {message:?} and the guidance:\n{text}"
        );
    }
}
