use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

#[allow(dead_code)] // It says more of each library than embedding one needs.
#[path = "../../src/page_libraries.rs"]
mod page_libraries;

use page_libraries::{PAGE_LIBRARIES, PageLibrary};

fn main() {
    embed_page_libraries();
    tauri_build::build()
}

/// Writes the libraries a page with scripts may load (`src/agent_page.rs`) for
/// the app to embed, as `pnpm install` put them in `node_modules`. They are not in
/// the app's own bundle: only a page that asks for one is given it.
///
/// A build of the app to use or to ship fails without them. A plain `cargo build`
/// or a test does not need Node, and embeds none where they are not installed.
fn embed_page_libraries() {
    let modules = Path::new("../node_modules");
    println!("cargo:rerun-if-changed=../package.json");
    println!("cargo:rerun-if-changed=../../src/page_libraries.rs");
    // Set by the `tauri` crate: `false` when the app is built with its interface
    // embedded, as `tauri build` does.
    println!("cargo:rerun-if-env-changed=DEP_TAURI_DEV");
    let shipped = env::var("DEP_TAURI_DEV").is_ok_and(|dev| dev == "false");
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets it"));
    let mut table = String::from("&[\n");
    let mut lacking = false;
    for library in PAGE_LIBRARIES {
        let package = modules.join(library.package);
        let installed = package.join("package.json");
        if installed.exists() {
            // Only where it is there: a missing one would have cargo build the app
            // again every time.
            println!("cargo:rerun-if-changed={}", installed.display());
        }
        let script = read(library, &package);
        lacking |= script.is_err();
        match script {
            Ok(script) => {
                let path = out.join(library.file);
                fs::write(&path, script).expect("a file in OUT_DIR");
                writeln!(table, "({:?}, include_bytes!({path:?})),", library.file).unwrap();
            }
            Err(why) if shipped => panic!(
                "{why}. The app serves {} to agents' pages: run `pnpm install --frozen-lockfile` in desktop/",
                library.package
            ),
            Err(why) if installed.exists() => println!(
                "cargo:warning={why}. Pages cannot load {}: run `pnpm install` in desktop/",
                library.package
            ),
            Err(_) => {}
        }
    }
    if lacking {
        watch_for_install(modules, &out);
    }
    table.push(']');
    fs::write(out.join("page_libraries.in"), table).expect("a file in OUT_DIR");
}

/// Has cargo run this script again once `pnpm install` has put packages in
/// `modules`. That is told by the file pnpm writes at the end of an install: the
/// packages' own files keep the time they came into pnpm's store with, which can
/// be before this build.
fn watch_for_install(modules: &Path, out: &Path) {
    let state = modules.join(".modules.yaml");
    if state.exists() {
        println!("cargo:rerun-if-changed={}", state.display());
        return;
    }
    // Cargo takes a missing file for a changed one, and would build the app again
    // every time. The folder above has the app's sources in it, and cargo looks at
    // all that is in a folder. So it watches a folder that holds a link to the file
    // and nothing else: a link to nothing is passed over, and one to a file has the
    // file's time.
    #[cfg(unix)]
    {
        let watched = out.join("pnpm-install");
        let link = watched.join("state");
        fs::create_dir_all(&watched).expect("a folder in OUT_DIR");
        if fs::symlink_metadata(&link).is_err() {
            let state = env::current_dir()
                .expect("cargo sets it")
                .join(modules)
                .join(".modules.yaml");
            std::os::unix::fs::symlink(state, &link).expect("a link in OUT_DIR");
        }
        // Cargo compares with the time this script started, and the folder is newer.
        fs::File::open(&watched)
            .and_then(|folder| folder.set_modified(std::time::SystemTime::UNIX_EPOCH))
            .expect("the time of a folder in OUT_DIR");
        println!("cargo:rerun-if-changed={}", watched.display());
    }
    // A link there can need a right that the user does not have.
    #[cfg(not(unix))]
    {
        let _ = out;
        println!(
            "cargo:warning=Built without the libraries for agents' pages, and an install of them is not noticed: after `pnpm install` in desktop/, run `cargo clean -p dot-agent-deck-desktop`"
        );
    }
}

/// The library as it is served: its licence and those of the packages it was made
/// from, in a comment, and then the file of the package's own.
fn read(library: &PageLibrary, package: &Path) -> Result<String, String> {
    let installed = manifest(package)?["version"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if installed != library.version() {
        return Err(format!(
            "node_modules has {} {installed}, and desktop/package.json wants {}",
            library.package,
            library.version()
        ));
    }
    let dist = package.join(library.dist);
    let script =
        fs::read_to_string(&dist).map_err(|error| format!("{}: {error}", dist.display()))?;
    let mut notices = BTreeMap::new();
    notice(package, &mut notices)?;
    let mut all = String::new();
    for (name, licence) in notices {
        write!(all, "{name}\n\n{}\n\n", licence.trim()).unwrap();
    }
    Ok(format!("/*!\n{}*/\n{script}", all.replace("*/", "* /")))
}

/// Collects the licence texts of a package and of those under its `dependencies`,
/// type packages left out. One without a licence file is named with its licence.
fn notice(package: &Path, found: &mut BTreeMap<String, String>) -> Result<(), String> {
    let folder = package
        .canonicalize()
        .map_err(|error| format!("{}: {error}", package.display()))?;
    let manifest = manifest(&folder)?;
    let text = |key: &str| manifest[key].as_str().unwrap_or_default().to_string();
    let name = text("name");
    let title = format!("{name} {}", text("version"));
    if found.contains_key(&title) {
        return Ok(());
    }
    let licence = fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            name.starts_with("licen")
        })
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .collect::<Vec<_>>()
        .join("\n\n");
    let licence = if licence.is_empty() {
        format!("Licence: {}. {}", text("license"), manifest["author"])
    } else {
        licence
    };
    found.insert(title, licence);
    // pnpm puts what a package needs beside it: `<store>/node_modules/<package>`.
    let beside = folder
        .ancestors()
        .nth(name.split('/').count())
        .ok_or("a package outside node_modules")?;
    for need in manifest["dependencies"].as_object().into_iter().flatten() {
        // Types are not in what a package ships as a script.
        if !need.0.starts_with("@types/") {
            notice(&beside.join(need.0), found)?;
        }
    }
    Ok(())
}

fn manifest(package: &Path) -> Result<serde_json::Value, String> {
    let path = package.join("package.json");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}
