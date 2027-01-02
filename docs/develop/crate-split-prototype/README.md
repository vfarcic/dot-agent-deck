# Tools for the crate split prototype

**Drop the commit that adds this folder before the split is merged.** It is here so that the split of issue #3123 can be made again on a later `main`. Nothing else uses it.

The branch has the mechanical part, which `split-ui.py` makes; the part by hand, in three commits; this folder, in three commits; and merges of `main`.

## Make it again on a later `main`

Fetch `main`, check out this branch with a clean tree, and run from the repository root:

```bash
docs/develop/crate-split-prototype/redo.sh . origin/main
```

It compiles nothing and takes about two minutes. It makes the branch `crate-split-<short sha>` on that commit, with the mechanical part and the part by hand, and without this folder.

- **It stops at a conflict in the part by hand** and names the files. Resolve them and run `git cherry-pick --continue`. `hand-made.patch` holds the same part as a file, for reading or for `git apply`.
- **`split-ui.py` stops where `main` no longer has the shape it expects,** and says where.
- **A module added to `src/lib.rs` since then lands in core.** If core then uses a module that moved to `src/app/`, the script says `CORE NAMES THE UPPER CRATE` with the file and line. Move that code down to core; or leave the whole module in core, by taking it out of `MOVE` in the script; or move the module that uses it up, by adding it there.

## Then build it

The script makes core's items `pub` by name, so the first build can still report private ones. Repeat these two until the build is clean:

```bash
cargo check --workspace --all-targets --features e2e,e2e-live --message-format=json > target/check.json
docs/develop/crate-split-prototype/split-ui.py --widen target/check.json
```

The new branch does not have this folder, so copy it out of the checkout first. Then run the gates and `scripts/test-release-lib.sh`, and compare the tests by name with those of `main`: none may be missing.
