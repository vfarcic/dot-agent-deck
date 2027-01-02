# The two library crates

The library is two packages in one tree. Core, `dot-agent-deck-core` (`src/Cargo.toml`, `src/lib.rs`), holds the daemon, its protocol, its state and everything else the daemon runs. The root package's library (`src/app/lib.rs`) sits above it and holds the TUI and most of the command-line verbs. An edit under `src/app/` recompiles that crate and not core.

- **A path does not say which crate it is in.** The upper crate re-exports core, so `crate::state` there and `dot_agent_deck::state` in a test or in `desktop/` read as they did when there was one crate. Both libraries are named `dot_agent_deck`, which keeps log targets, `RUST_LOG` filters and the exported `deck.log.target` the same for a module on either side.
- **Core must not name anything under `src/app/`.** Cargo refuses the cycle. What both sides need goes in core.
- **An item in core that the TUI uses is `pub`**, not `pub(crate)`.
- **Core's manifest directory is `src/`.** To reach a file of the repository at compile time, use `env!("DAD_REPO_ROOT")`, not `CARGO_MANIFEST_DIR`.
- **Core is built without `cfg(test)` for the upper crate's unit tests.** Test code they use from core is under `cfg(any(test, feature = "test-support"))`. The binary the integration tests run is built with that feature too, so it may add an item and must not change what existing code does. Code that behaves differently in a unit test asks `crate::unit_test_process::is_unit_test()`. An item under `any(test, debug_assertions)` needs the feature as well, or the release-profile tests of the upper crate do not compile.
