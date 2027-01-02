//! The JavaScript libraries a page with scripts may load (PRD #3038), each from
//! a short fixed address: `<script src="lib/mermaid.js"></script>`.
//!
//! The one list of them. The catalog text agents read, the desktop app's build
//! script, which embeds the files, and the page view's tests all read it, and
//! each version comes from `desktop/package.json`, where Renovate raises it.
//!
//! The desktop's `build.rs` and the page view's tests compile this file on its
//! own (`#[path]`), so it uses nothing of this crate.

/// One library a page may load.
#[derive(Debug)]
pub struct PageLibrary {
    /// Its npm package, and its folder in `desktop/node_modules`.
    pub package: &'static str,
    /// The name it is served under, after `lib/`.
    pub file: &'static str,
    /// The name a page's script finds it by once it is loaded.
    pub global: &'static str,
    /// What of the package is served: one file that needs nothing else.
    pub dist: &'static str,
}

pub const PAGE_LIBRARIES: &[PageLibrary] = &[
    PageLibrary {
        package: "mermaid",
        file: "mermaid.js",
        global: "mermaid",
        dist: "dist/mermaid.min.js",
    },
    PageLibrary {
        package: "chart.js",
        file: "chart.js",
        global: "Chart",
        dist: "dist/chart.umd.min.js",
    },
    PageLibrary {
        package: "d3",
        file: "d3.js",
        global: "d3",
        dist: "dist/d3.min.js",
    },
];

impl PageLibrary {
    /// The version the app bundles, exactly.
    pub fn version(&self) -> &'static str {
        // One entry on a line of its own, as pnpm writes it.
        let manifest = include_str!("../desktop/package.json");
        let entry = format!("\"{}\": \"", self.package);
        let version = manifest
            .lines()
            .find_map(|line| line.trim().strip_prefix(&entry))
            .and_then(|rest| rest.split('"').next());
        version.expect("every page library is a dependency in desktop/package.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_version_is_exact_and_the_one_the_lockfile_installs() {
        let root = std::path::Path::new(
            option_env!("DAD_REPO_ROOT").unwrap_or(env!("CARGO_MANIFEST_DIR")),
        );
        // The other package that compiles this file is in `desktop/`.
        let lock = root.join("desktop/pnpm-lock.yaml");
        let lock = std::fs::read_to_string(lock).expect("the desktop app's lockfile");
        for library in PAGE_LIBRARIES {
            let version = library.version();
            assert!(
                version.split('.').count() == 3
                    && version
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte == b'.'),
                "{} must be pinned to one version, not {version}",
                library.package
            );
            let installed = format!(
                "\n      {}:\n        specifier: {version}\n        version: {version}\n",
                library.package
            );
            assert!(
                lock.contains(&installed),
                "desktop/pnpm-lock.yaml does not install {} {version}: run `pnpm install` in desktop/",
                library.package
            );
        }
    }

    #[test]
    fn every_library_has_an_address_of_its_own() {
        let mut files: Vec<_> = PAGE_LIBRARIES.iter().map(|library| library.file).collect();
        files.sort_unstable();
        files.dedup();
        assert_eq!(files.len(), PAGE_LIBRARIES.len());
        assert!(
            files
                .iter()
                .all(|file| file.ends_with(".js") && !file.contains('/'))
        );
    }
}
