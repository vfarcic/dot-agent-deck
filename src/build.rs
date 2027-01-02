//! Core's build script: the version variables, from the code the root package's
//! `build.rs` emits them with, so the two crates cannot disagree.

use std::path::Path;

#[path = "../build_version_emit.rs"]
mod build_version_emit;
#[allow(dead_code)]
#[path = "../build_version_resolve.rs"]
mod build_version_resolve;

fn main() {
    let core = Path::new(env!("CARGO_MANIFEST_DIR"));
    build_version_emit::emit(core.parent().expect("core sits in the repository root"));
}
