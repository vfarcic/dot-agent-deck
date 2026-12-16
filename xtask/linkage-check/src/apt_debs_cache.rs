//! `.github/scripts/apt-debs-cache.sh` restores a cache of .debs into apt's
//! archive directory, where apt installs them WITHOUT checking their hash, so
//! the script is what stands between a tampered cache entry and dpkg: it may
//! hand apt only the files whose SHA-256 the signed index lists for that
//! package and version. Since issue #2718 every job that installs the desktop
//! crate's build set restores through it, so these tests pin that check.
//!
//! They run the script under `bash` with stand-ins on `PATH`: `sudo` runs its
//! command as is, `apt-get` records that it ran and fails an `update` whose
//! sources include one that is down, `apt-cache show <pkg>=<ver>`
//! prints the `SHA256:` lines a fixture index holds for that key, and
//! `dpkg-query` prints the version a fixture says is installed. apt's archive
//! directory is a temporary one passed in `APT_DEBS_ARCHIVES`, and its
//! `sources.list.d` one passed in `APT_SOURCES_PARTS`. No network, no root.
//!
//! Linux-only, like `apt_prefetch`: the script's callers are Ubuntu jobs, and
//! it relies on GNU `sha256sum`, which macOS does not ship.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .join(".github/scripts/apt-debs-cache.sh")
}

const FAKE_SUDO: &str = "#!/usr/bin/env bash\nexec \"$@\"\n";

/// `apt-get`: records its arguments. An `update` reads the source files apt
/// would (`*.list` and `*.sources`) and, as apt does for a 403, exits 100 when
/// one of them names a host listed in `$FAKE_DIR/down`.
const FAKE_APT_GET: &str = r#"#!/usr/bin/env bash
echo "$*" >> "$FAKE_DIR/apt-get"
case " $* " in *" update "*) ;; *) exit 0 ;; esac
shopt -s nullglob
for source in "$APT_SOURCES_PARTS"/*.list "$APT_SOURCES_PARTS"/*.sources; do
  while read -r host; do
    if grep -qF "$host" "$source"; then
      echo "E: Failed to fetch https://$host/ 403  Forbidden" >&2
      exit 100
    fi
  done < "$FAKE_DIR/down"
done
"#;

/// The Ubuntu source file of a GitHub runner image, whose mirror list is a file
/// of its own, and one of the third-party ones the image adds beside it.
const UBUNTU_SOURCES: &str = "Types: deb\nURIs: mirror+file:/etc/apt/apt-mirrors.txt\n";
const MICROSOFT_LIST: &str =
    "deb [arch=amd64] https://packages.microsoft.com/ubuntu/26.04/prod resolute main\n";

/// `apt-cache show <pkg>=<ver>`: every line of `$FAKE_DIR/index` is
/// `<pkg>=<ver> <sha256> <arch> [<variant>]`, and each one matching the key
/// prints as a record with its `Architecture:`, any `Architecture-Variant:`
/// and its `SHA256:` line, as a package listed by two sources would. No match
/// exits 100, as apt-cache does for an unknown version.
const FAKE_APT_CACHE: &str = r#"#!/usr/bin/env bash
[ "$1" = show ] || exit 2
found=1
while read -r key hash arch variant; do
  if [ "$key" = "$2" ]; then
    printf 'Package: x\nArchitecture: %s\nSHA256: %s\n' "$arch" "$hash"
    [ -z "$variant" ] || printf 'Architecture-Variant: %s\n' "$variant"
    printf '\n'
    found=0
  fi
done < "$FAKE_DIR/index"
[ "$found" -eq 0 ] || exit 100
"#;

/// `dpkg-query -W -f='${Version}' <pkg>`: `$FAKE_DIR/installed` holds
/// `<pkg> <version>` lines.
const FAKE_DPKG_QUERY: &str = r#"#!/usr/bin/env bash
pkg=${!#}
while read -r p v; do
  if [ "$p" = "$pkg" ]; then printf '%s' "$v"; exit 0; fi
done < "$FAKE_DIR/installed"
exit 1
"#;

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        for (name, body) in [
            ("sudo", FAKE_SUDO),
            ("apt-get", FAKE_APT_GET),
            ("apt-cache", FAKE_APT_CACHE),
            ("dpkg-query", FAKE_DPKG_QUERY),
        ] {
            let p = bin.join(name);
            fs::write(&p, body).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for d in ["cache", "archives", "sources"] {
            fs::create_dir(dir.path().join(d)).unwrap();
        }
        fs::write(dir.path().join("sources/ubuntu.sources"), UBUNTU_SOURCES).unwrap();
        fs::write(
            dir.path().join("sources/microsoft-prod.list"),
            MICROSOFT_LIST,
        )
        .unwrap();
        fs::write(dir.path().join("down"), "").unwrap();
        fs::write(dir.path().join("index"), "").unwrap();
        fs::write(dir.path().join("installed"), "").unwrap();
        Fixture { dir }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    /// Writes `<dir>/<name>` with `body` and returns its SHA-256.
    fn deb(&self, dir: &str, name: &str, body: &str) -> String {
        let p = self.path(dir).join(name);
        fs::write(&p, body).unwrap();
        let out = Command::new("sha256sum").arg(&p).output().unwrap();
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .next()
            .unwrap()
            .to_string()
    }

    /// Index records as `(<pkg>=<ver>, <sha256>, <architecture>)`.
    fn index(&self, lines: &[(&str, &str, &str)]) {
        let text: String = lines
            .iter()
            .map(|(k, h, a)| format!("{k} {h} {a}\n"))
            .collect();
        fs::write(self.path("index"), text).unwrap();
    }

    fn installed(&self, lines: &[(&str, &str)]) {
        let text: String = lines.iter().map(|(p, v)| format!("{p} {v}\n")).collect();
        fs::write(self.path("installed"), text).unwrap();
    }

    fn run(&self, mode: &str) -> Output {
        let path = format!(
            "{}:{}",
            self.path("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("bash")
            .arg(script())
            .arg(mode)
            .arg(self.path("cache"))
            .env("PATH", path)
            .env("FAKE_DIR", self.dir.path())
            .env("APT_DEBS_ARCHIVES", self.path("archives"))
            .env("APT_SOURCES_PARTS", self.path("sources"))
            .output()
            .expect("bash runs")
    }

    fn names(&self, dir: &str) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.path(dir))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Both streams: apt prints its errors on stderr.
fn output(out: &Output) -> String {
    format!("{}{}", stdout(out), String::from_utf8_lossy(&out.stderr))
}

/// Scenario: the cache holds one .deb whose hash the signed index lists, one
/// whose bytes were changed, and one for a version the index does not carry.
/// Only the first reaches apt's archive directory; the other two are dropped
/// and named.
#[test]
fn apt_debs_cache_001_only_files_the_signed_index_lists_reach_apt() {
    let f = Fixture::new();
    let good = f.deb("cache", "libfoo_1.0_amd64.deb", "genuine foo");
    f.deb("cache", "libbar_2.0_amd64.deb", "tampered bar");
    f.deb("cache", "libbaz_3.0_amd64.deb", "old baz");
    f.index(&[
        ("libfoo=1.0", &good, "amd64"),
        (
            "libbar=2.0",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "amd64",
        ),
    ]);
    let out = f.run("restore");
    assert!(out.status.success(), "{}", stdout(&out));
    assert_eq!(f.names("archives"), ["libfoo_1.0_amd64.deb"]);
    let s = stdout(&out);
    assert!(s.contains("Dropped libbar_2.0_amd64.deb"), "{s}");
    assert!(s.contains("Dropped libbaz_3.0_amd64.deb"), "{s}");
    assert!(s.contains("Handed apt 1 cached .debs; dropped 2."), "{s}");
}

/// Scenario: a package whose version carries an epoch is cached as `%3a`; the
/// script asks the index for `1:2.0` and keeps the file. A package listed by
/// two sources with different hashes is kept when either matches.
#[test]
fn apt_debs_cache_002_an_epoch_and_a_second_source_are_read_back() {
    let f = Fixture::new();
    let epoch = f.deb("cache", "libqux_1%3a2.0-1_amd64.deb", "qux");
    let two = f.deb("cache", "libtwo_5_all.deb", "two");
    f.index(&[
        ("libqux=1:2.0-1", &epoch, "amd64"),
        (
            "libtwo=5",
            "1111111111111111111111111111111111111111111111111111111111111111",
            "all",
        ),
        ("libtwo=5", &two, "all"),
    ]);
    let out = f.run("restore");
    assert!(out.status.success(), "{}", stdout(&out));
    assert_eq!(
        f.names("archives"),
        ["libqux_1%3a2.0-1_amd64.deb", "libtwo_5_all.deb"]
    );
}

/// Scenario: an empty cache. The script still refreshes apt's index, so the
/// install that follows has one, and hands apt nothing.
#[test]
fn apt_debs_cache_003_an_empty_cache_still_refreshes_the_index() {
    let f = Fixture::new();
    let out = f.run("restore");
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("No cached .debs"), "{}", stdout(&out));
    let apt = fs::read_to_string(f.path("apt-get")).unwrap_or_default();
    assert!(apt.contains("update"), "apt-get calls: {apt:?}");
    assert!(f.names("archives").is_empty());
}

/// Scenario: apt's archive directory holds a .deb of the installed version and
/// one of a version no longer installed; `collect` rebuilds the cache with the
/// first only, removing what the cache held before.
#[test]
fn apt_debs_cache_004_collect_keeps_only_installed_versions() {
    let f = Fixture::new();
    f.deb("cache", "stale_0.1_amd64.deb", "stale");
    f.deb("archives", "libfoo_1%3a1.0_amd64.deb", "foo");
    f.deb("archives", "libbar_2.0_amd64.deb", "bar");
    f.installed(&[("libfoo", "1:1.0"), ("libbar", "2.1")]);
    let out = f.run("collect");
    assert!(out.status.success(), "{}", stdout(&out));
    assert_eq!(f.names("cache"), ["libfoo_1%3a1.0_amd64.deb"]);
}

/// Scenario: an unknown mode is refused with the usage line.
#[test]
fn apt_debs_cache_005_an_unknown_mode_is_refused() {
    let f = Fixture::new();
    let out = f.run("save");
    assert_eq!(out.status.code(), Some(2));
}

/// Scenario: the index lists the cached file's exact hash, but only in the
/// record for another architecture. The file is named for amd64, so that
/// record cannot vouch for it and it is dropped (Qodo on #2723).
#[test]
fn apt_debs_cache_006_a_record_for_another_architecture_does_not_vouch() {
    let f = Fixture::new();
    let hash = f.deb("cache", "libfoo_1.0_amd64.deb", "foo");
    f.index(&[("libfoo=1.0", &hash, "i386")]);
    let out = f.run("restore");
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(f.names("archives").is_empty());
    assert!(
        stdout(&out).contains("Dropped libfoo_1.0_amd64.deb"),
        "{}",
        stdout(&out)
    );
}

/// Scenario: an `ubuntu-26.04` runner with the `amd64v3` variant enabled. Its
/// record reads `Architecture: amd64` with `Architecture-Variant: amd64v3`, and
/// the file is named `_amd64v3.deb`; the file is kept. A plain `amd64` record
/// carrying a variant file's hash does not vouch for it. Shapes from an
/// `ubuntu:26.04` container (`libaa1`, 2026-12-08).
#[test]
fn apt_debs_cache_007_an_architecture_variant_is_matched_by_its_variant() {
    let f = Fixture::new();
    let v3 = f.deb("cache", "libaa1_1.4p5-51.1build1_amd64v3.deb", "aa v3");
    let other = f.deb("cache", "libbb1_2_amd64v3.deb", "bb v3");
    f.index(&[
        ("libaa1=1.4p5-51.1build1", &v3, "amd64 amd64v3"),
        ("libbb1=2", &other, "amd64"),
    ]);
    let out = f.run("restore");
    assert!(out.status.success(), "{}", stdout(&out));
    assert_eq!(f.names("archives"), ["libaa1_1.4p5-51.1build1_amd64v3.deb"]);
    assert!(
        stdout(&out).contains("Dropped libbb1_2_amd64v3.deb"),
        "{}",
        stdout(&out)
    );
}

/// Scenario: `packages.microsoft.com`, which the runner image configures and no
/// install here uses, answers 403. The restore still succeeds and hands apt the
/// cached .deb the Ubuntu index lists, and the Microsoft source is set aside on
/// disk, so an `apt-get update` later in the job (Playwright's `--with-deps`
/// runs its own) does not read it either (issue #2855).
#[test]
fn apt_debs_cache_008_a_source_the_install_does_not_use_may_be_down() {
    let f = Fixture::new();
    fs::write(f.path("down"), "packages.microsoft.com\n").unwrap();
    let hash = f.deb("cache", "libfoo_1.0_amd64.deb", "foo");
    f.index(&[("libfoo=1.0", &hash, "amd64")]);
    let out = f.run("restore");
    assert!(out.status.success(), "{}", output(&out));
    assert_eq!(f.names("archives"), ["libfoo_1.0_amd64.deb"]);
    assert_eq!(
        f.names("sources"),
        ["microsoft-prod.list.disabled", "ubuntu.sources"]
    );
}

/// Scenario: the Ubuntu source itself answers 403. The step fails with apt's own
/// exit code and error, and no cached .deb reaches apt.
#[test]
fn apt_debs_cache_009_a_failed_ubuntu_index_still_fails_the_step() {
    let f = Fixture::new();
    fs::write(f.path("down"), "apt-mirrors.txt\n").unwrap();
    let hash = f.deb("cache", "libfoo_1.0_amd64.deb", "foo");
    f.index(&[("libfoo=1.0", &hash, "amd64")]);
    let out = f.run("restore");
    assert_eq!(out.status.code(), Some(100), "{}", output(&out));
    assert!(
        output(&out).contains("E: Failed to fetch"),
        "{}",
        output(&out)
    );
    assert!(f.names("archives").is_empty());
}

/// Scenario: an image that keeps its Ubuntu sources somewhere else, so there is
/// no `ubuntu.sources`. Setting the other files aside could leave apt with no
/// source at all, and an `update` of nothing succeeds, so every file stays and
/// the step warns.
#[test]
fn apt_debs_cache_010_without_an_ubuntu_source_file_nothing_is_set_aside() {
    let f = Fixture::new();
    fs::remove_file(f.path("sources/ubuntu.sources")).unwrap();
    let out = f.run("restore");
    assert!(out.status.success(), "{}", output(&out));
    assert_eq!(f.names("sources"), ["microsoft-prod.list"]);
    assert!(output(&out).contains("::warning::"), "{}", output(&out));
}

/// Scenario: read every workflow, action and script under `.github`. An
/// `apt-get update` outside `apt-update-ubuntu.sh` would read the image's
/// third-party sources again. `apt-prefetch.sh` is the exception: its refresh
/// follows its caller's, and a failed one is a warning. gh-aw generates the
/// `*.lock.yml` files, so they are not read.
#[test]
fn apt_debs_cache_011_ci_refreshes_the_index_through_the_one_script() {
    fn walk(dir: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                walk(&path, found);
                continue;
            }
            let read = [".yml", ".yaml", ".sh"].iter().any(|e| name.ends_with(e));
            let exempt = ["apt-update-ubuntu.sh", "apt-prefetch.sh"].contains(&name.as_str());
            if !read || exempt || name.ends_with(".lock.yml") {
                continue;
            }
            for (i, line) in fs::read_to_string(&path).unwrap().lines().enumerate() {
                if line.contains("apt-get update") && !line.trim_start().starts_with('#') {
                    found.push(format!("{}:{}: {}", path.display(), i + 1, line.trim()));
                }
            }
        }
    }
    let mut found = Vec::new();
    let github = script().parent().and_then(Path::parent).unwrap().to_owned();
    walk(&github, &mut found);
    assert!(
        found.is_empty(),
        "call .github/scripts/apt-update-ubuntu.sh instead:\n{}",
        found.join("\n")
    );
}
