//! PRD #1858: an agent started inside another agent's terminal — a `codex
//! exec` that Claude Code runs, a `claude -p` inside Claude Code — gets a
//! run of its own, a child of the run it was started from.
//!
//! The deck starts one run per agent it spawns in a pane, and puts its id in
//! the agent's environment ([`super::shim::RUN_ID_ENV`], and `deck.run.id`
//! in `OTEL_RESOURCE_ATTRIBUTES`). An agent the pane's agent starts inherits
//! both, so before this its hooks, its own telemetry and its usage all named
//! the pane's run. Three pieces give it its own:
//!
//! 1. **The launch shim mints the child's run** ([`plan`]). The shim marks
//!    the agent it starts with the run that agent holds ([`INSIDE_RUN_ENV`]),
//!    when it is certain the program is the agent itself and the call starts
//!    a conversation. A later call of any agent program in that agent's
//!    process tree finds the mark naming the run it was handed, so it is a
//!    nested launch: the shim mints a new run id for it, keeps the old one as
//!    its parent ([`PARENT_RUN_ID_ENV`]), rewrites the agent's
//!    `OTEL_RESOURCE_ATTRIBUTES` to name the child (`deck.run.id`,
//!    `deck.agent`, and `deck.run.parent_id`), and, for an agent that reports
//!    its usage through the deck's usage file (Pi, OpenCode), makes the
//!    child's own file. A shell in the pane that starts another agent after
//!    the first one exited carries no mark, since an exited agent's
//!    environment goes with it, so that agent is the pane's own run, as
//!    before.
//! 2. **The agent's hook reports it** ([`stamp_hook_line`]). A hook runs as
//!    the agent's child, so it finds the child's run and its parent in its
//!    environment and adds both to the event's metadata ([`RUN_METADATA_KEY`],
//!    [`PARENT_METADATA_KEY`]).
//! 3. **The daemon's tracker opens the child run** on the first event that
//!    names it ([`super::tracker::RunTracker`]), reads its usage on its own,
//!    and no longer counts it in the parent's run.
//!
//! What this cannot see: an agent started around the shim (by its full path,
//! or with a `PATH` that drops the shim) and an agent started inside a
//! program the shim was not certain was the agent itself (a wrapper script
//! named like the agent) keep their parent's run, as before. Neither does
//! the shim see an agent's exit, since it replaces itself with the agent: the
//! child run ends when the agent reports its own end (Claude Code's
//! `SessionEnd`), or when its parent run ends.

use super::config::{EnvMap, OTEL_RESOURCE_ATTRIBUTES, non_empty};
use super::shim::RUN_ID_ENV;
use crate::event::AgentType;

/// The run of the agent whose process tree this is: set by the shim on an
/// agent it started, to the run id that agent was handed, when it is certain
/// the program is the agent itself ([`plan`]). Blank on every spawn the
/// daemon prepares, so a value inherited from elsewhere marks nothing.
pub const INSIDE_RUN_ENV: &str = "DOT_AGENT_DECK_TELEMETRY_INSIDE_RUN";

/// The run a nested agent was started from: set by the shim beside the
/// child's own [`RUN_ID_ENV`]. Blank on every spawn the daemon prepares.
pub const PARENT_RUN_ID_ENV: &str = "DOT_AGENT_DECK_TELEMETRY_PARENT_RUN_ID";

/// The daemon's usage lease ([`super::accounting::locate::usage_file_name`]),
/// so the shim can make a nested Pi's or OpenCode's own usage file under the
/// name the daemon reads it by. Blank when the daemon holds no lease.
pub const USAGE_LEASE_ENV: &str = "DOT_AGENT_DECK_TELEMETRY_USAGE_LEASE";

/// The event metadata key a nested agent's hook reports its own run in.
pub const RUN_METADATA_KEY: &str = "deck_nested_run";

/// The event metadata key a nested agent's hook reports its parent run in.
pub const PARENT_METADATA_KEY: &str = "deck_nested_parent";

/// The `OTEL_RESOURCE_ATTRIBUTES` key of a nested run's parent.
const PARENT_RESOURCE_KEY: &str = "deck.run.parent_id";

/// What the shim does for a nested launch, and for the agent it marks.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct NestedPlan {
    /// Variables to set on the program, in order.
    pub set_env: Vec<(String, String)>,
    /// The child run this launch was given, and its parent, when it is
    /// nested.
    pub nested: Option<Nested>,
}

/// A nested launch's run and the run it was started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nested {
    pub run_id: String,
    pub parent: String,
}

/// Whether `program` called with `args` starts a conversation: not for a
/// version or help query or a managing subcommand
/// ([`crate::agent_registry::ResumeSpec::inspects`]). A program the registry
/// has no resume grammar for is taken to start one.
pub fn starts_conversation(program: &str, args: &[std::ffi::OsString]) -> bool {
    !crate::agent_registry::ALL
        .iter()
        .filter_map(|spec| spec.resume)
        .find(|resume| resume.program == program)
        .is_some_and(|resume| resume.inspects(args))
}

/// The shim's decision for agent program `program`, which starts a
/// conversation or not (`conversation`), and which the shim is or is not
/// `certain` is the agent itself (asked only when it matters), in the
/// environment `env`. `mint` makes a
/// new run id, and `usage_file` makes a nested usage-file agent's own file
/// for a run id and returns its path. Nothing happens without a run of the
/// deck's in `env`, for a call that starts no conversation, or for a spawn the
/// daemon asked the shim to add nothing to (`passthrough`).
pub fn plan(
    program: &str,
    conversation: bool,
    certain: impl FnOnce() -> bool,
    passthrough: bool,
    env: &EnvMap,
    mint: impl FnOnce() -> String,
    usage_file: impl FnOnce(&str) -> Option<String>,
) -> NestedPlan {
    let mut out = NestedPlan::default();
    let Some(run) = non_empty(env, RUN_ID_ENV).filter(|r| super::launch::is_run_id(r)) else {
        return out;
    };
    if passthrough || !conversation {
        return out;
    }
    let inside = non_empty(env, INSIDE_RUN_ENV) == Some(run);
    let own = if inside {
        let child = mint();
        if !super::launch::is_run_id(&child) || child == run {
            return out;
        }
        out.set_env.push((RUN_ID_ENV.to_string(), child.clone()));
        out.set_env
            .push((PARENT_RUN_ID_ENV.to_string(), run.to_string()));
        if let Some(attrs) = non_empty(env, OTEL_RESOURCE_ATTRIBUTES)
            && let Some(rewritten) = child_resource_attributes(attrs, run, &child, program)
        {
            out.set_env
                .push((OTEL_RESOURCE_ATTRIBUTES.to_string(), rewritten));
        }
        if reports_through_usage_file(program) {
            // The child's own file, else none: the parent's file, which the
            // child inherited, would count the child's replies as the
            // parent's when both are the same agent.
            out.set_env.push((
                super::accounting::usage_file::USAGE_FILE_ENV.to_string(),
                usage_file(&child).unwrap_or_default(),
            ));
        }
        out.nested = Some(Nested {
            run_id: child.clone(),
            parent: run.to_string(),
        });
        child
    } else {
        run.to_string()
    };
    if certain() {
        out.set_env.push((INSIDE_RUN_ENV.to_string(), own));
    }
    out
}

/// Whether `program` reports its usage through the deck's usage file.
fn reports_through_usage_file(program: &str) -> bool {
    agent_of(program).is_some_and(|agent| {
        super::accounting::usage_source(&agent) == super::accounting::UsageSource::UsageFile
    })
}

/// The agent `program` is, by its name.
fn agent_of(program: &str) -> Option<AgentType> {
    AgentType::from_command(Some(program)).filter(|a| *a != AgentType::None)
}

/// `attrs`, the parent's `OTEL_RESOURCE_ATTRIBUTES`, naming the child run
/// `child` of `parent` and the agent `program` instead: `None` when they do
/// not name `parent` as the run, so a value the deck did not write is left as
/// it is.
fn child_resource_attributes(
    attrs: &str,
    parent: &str,
    child: &str,
    program: &str,
) -> Option<String> {
    use super::AttrKey;
    use super::resource::{encode_resource_attributes, parse_resource_attributes};
    let mut pairs = parse_resource_attributes(attrs);
    let run = pairs
        .iter_mut()
        .find(|(k, _)| k == AttrKey::RunId.as_str())?;
    if run.1 != parent {
        return None;
    }
    run.1 = child.to_string();
    if let Some(agent) = agent_of(program) {
        let name = super::tracker::agent_name(&agent).to_string();
        match pairs.iter_mut().find(|(k, _)| k == AttrKey::Agent.as_str()) {
            Some(pair) => pair.1 = name,
            None => pairs.push((AttrKey::Agent.as_str().to_string(), name)),
        }
    }
    pairs.retain(|(k, _)| k != PARENT_RESOURCE_KEY);
    pairs.push((PARENT_RESOURCE_KEY.to_string(), parent.to_string()));
    Some(encode_resource_attributes(&pairs))
}

/// Make nested run `run_id`'s usage file in the deck's usage directory
/// beneath `config_dir` (the shim directory's parent), named for the daemon's
/// lease `lease`, as the daemon makes a run's own
/// ([`super::exporter::new_usage_file`]): a new regular file only this user
/// can read or write, beneath a directory of this user's that no other user
/// can enter. Its path, or `None` when it cannot be made.
pub fn make_usage_file(config_dir: &std::path::Path, run_id: &str, lease: &str) -> Option<String> {
    let name = super::accounting::locate::usage_file_name(run_id, lease)?;
    let root = super::accounting::locate::TrustedDir::open(config_dir)?;
    #[cfg(unix)]
    let dir = {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = root.subdir(std::path::Path::new(super::exporter::USAGE_DIR))?;
        if dir.metadata().ok()?.permissions().mode() & 0o077 != 0 {
            return None;
        }
        dir
    };
    #[cfg(windows)]
    let dir = root.private_subdir(super::exporter::USAGE_DIR.as_ref())?;
    drop(dir.create_new(name.as_ref()).ok()?);
    let path = dir.path().join(&name);
    path.to_str()
        .map(|path| crate::platform::paths::without_verbatim_prefix(path).into_owned())
}

/// Add the nested run this process's environment names, and its parent, to
/// the metadata of the hook line `map`: nothing unless both are run ids the
/// deck makes and they differ. A hook runs as the agent's child, so these are
/// the agent's own.
pub fn stamp_hook_line(map: &mut serde_json::Map<String, serde_json::Value>) {
    let get = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
    let (Some(run), Some(parent)) = (get(RUN_ID_ENV), get(PARENT_RUN_ID_ENV)) else {
        return;
    };
    stamp(map, &run, &parent);
}

/// [`stamp_hook_line`] for the run `run` and its parent `parent`.
fn stamp(map: &mut serde_json::Map<String, serde_json::Value>, run: &str, parent: &str) {
    if !super::launch::is_run_id(run) || !super::launch::is_run_id(parent) || run == parent {
        return;
    }
    let metadata = map
        .entry("metadata")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if let serde_json::Value::Object(metadata) = metadata {
        metadata.insert(RUN_METADATA_KEY.into(), run.into());
        metadata.insert(PARENT_METADATA_KEY.into(), parent.into());
    }
}

/// The nested run an event names, and its parent: `None` unless both are run
/// ids the deck makes and they differ.
pub fn of_event(event: &crate::event::AgentEvent) -> Option<Nested> {
    let run = event.metadata.get(RUN_METADATA_KEY)?;
    let parent = event.metadata.get(PARENT_METADATA_KEY)?;
    (super::launch::is_run_id(run) && super::launch::is_run_id(parent) && run != parent).then(
        || Nested {
            run_id: run.clone(),
            parent: parent.clone(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARENT: &str = "0123456789abcdef0123456789abcdef";
    const CHILD: &str = "fedcba9876543210fedcba9876543210";

    fn env(pairs: &[(&str, &str)]) -> EnvMap {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn get<'a>(plan: &'a NestedPlan, key: &str) -> Option<&'a str> {
        plan.set_env
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn decide(program: &str, certain: bool, env: &EnvMap) -> NestedPlan {
        plan(
            program,
            true,
            || certain,
            false,
            env,
            || CHILD.to_string(),
            |run| Some(format!("/usage/{run}.usage.jsonl")),
        )
    }

    /// The pane's own agent is not nested: it keeps its run, and the shim
    /// marks it as the agent holding that run when it is certain the program
    /// is the agent itself.
    #[test]
    fn the_panes_own_agent_keeps_its_run_and_is_marked() {
        let e = env(&[(RUN_ID_ENV, PARENT)]);
        let p = decide("claude", true, &e);
        assert_eq!(p.nested, None);
        assert_eq!(p.set_env, vec![(INSIDE_RUN_ENV.to_string(), PARENT.into())]);
        // Not certain (a wrapper named like the agent): no mark, so an agent
        // the wrapper starts is the pane's own too.
        assert_eq!(decide("claude", false, &e), NestedPlan::default());
    }

    /// An agent started inside the agent holding the run gets a child run:
    /// its own id, its parent, its own resource attributes, and the mark
    /// moves to its own run.
    #[test]
    fn an_agent_inside_the_runs_agent_gets_a_child_run() {
        let attrs = format!("team=platform,deck.run.id={PARENT},deck.agent=claude,deck.pane.id=7");
        let e = env(&[
            (RUN_ID_ENV, PARENT),
            (INSIDE_RUN_ENV, PARENT),
            (OTEL_RESOURCE_ATTRIBUTES, &attrs),
        ]);
        let p = decide("codex", true, &e);
        assert_eq!(
            p.nested,
            Some(Nested {
                run_id: CHILD.into(),
                parent: PARENT.into()
            })
        );
        assert_eq!(get(&p, RUN_ID_ENV), Some(CHILD));
        assert_eq!(get(&p, PARENT_RUN_ID_ENV), Some(PARENT));
        assert_eq!(get(&p, INSIDE_RUN_ENV), Some(CHILD));
        let rewritten = super::super::resource::parse_resource_attributes(
            get(&p, OTEL_RESOURCE_ATTRIBUTES).unwrap(),
        );
        let attr = |k: &str| {
            rewritten
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(attr("deck.run.id"), Some(CHILD));
        assert_eq!(attr("deck.agent"), Some("codex"));
        assert_eq!(attr("deck.run.parent_id"), Some(PARENT));
        assert_eq!(attr("team"), Some("platform"));
        assert_eq!(attr("deck.pane.id"), Some("7"));
        // Codex keeps no usage file, so its variable is left as inherited.
        assert_eq!(
            get(&p, super::super::accounting::usage_file::USAGE_FILE_ENV),
            None
        );
    }

    /// A nested Pi or OpenCode gets a usage file of its own, or none, never
    /// its parent's.
    #[test]
    fn a_nested_usage_file_agent_gets_its_own_file_or_none() {
        use super::super::accounting::usage_file::USAGE_FILE_ENV;
        let e = env(&[
            (RUN_ID_ENV, PARENT),
            (INSIDE_RUN_ENV, PARENT),
            (USAGE_FILE_ENV, "/usage/parent.usage.jsonl"),
        ]);
        let p = decide("pi", true, &e);
        assert_eq!(
            get(&p, USAGE_FILE_ENV),
            Some(format!("/usage/{CHILD}.usage.jsonl").as_str())
        );
        let none = plan(
            "opencode",
            true,
            || true,
            false,
            &e,
            || CHILD.into(),
            |_| None,
        );
        assert_eq!(get(&none, USAGE_FILE_ENV), Some(""));
    }

    /// Nothing happens without a run, for a call that starts no
    /// conversation, on a passthrough spawn, or with a mark naming another
    /// run than the one the agent was handed (inherited from elsewhere).
    #[test]
    fn nothing_is_nested_without_the_runs_own_mark() {
        let inside = env(&[(RUN_ID_ENV, PARENT), (INSIDE_RUN_ENV, PARENT)]);
        assert_eq!(
            plan(
                "codex",
                false,
                || true,
                false,
                &inside,
                || CHILD.into(),
                |_| None
            ),
            NestedPlan::default()
        );
        assert_eq!(
            plan(
                "codex",
                true,
                || true,
                true,
                &inside,
                || CHILD.into(),
                |_| None
            ),
            NestedPlan::default()
        );
        assert_eq!(
            decide("codex", true, &env(&[(INSIDE_RUN_ENV, PARENT)])),
            NestedPlan::default()
        );
        assert_eq!(
            decide(
                "codex",
                true,
                &env(&[(RUN_ID_ENV, "not-a-run"), (INSIDE_RUN_ENV, "not-a-run")])
            ),
            NestedPlan::default()
        );
        let stale = env(&[(RUN_ID_ENV, PARENT), (INSIDE_RUN_ENV, CHILD)]);
        assert_eq!(decide("codex", true, &stale).nested, None);
    }

    /// Resource attributes the deck did not write — no run id, or another
    /// run's — are left as they are.
    #[test]
    fn resource_attributes_naming_another_run_are_left_alone() {
        assert_eq!(
            child_resource_attributes("team=x", PARENT, CHILD, "codex"),
            None
        );
        assert_eq!(
            child_resource_attributes(&format!("deck.run.id={CHILD}"), PARENT, CHILD, "codex"),
            None
        );
    }

    /// The hook stamps the child and its parent into the event's metadata,
    /// and the daemon reads them back; anything but two distinct run ids is
    /// neither stamped nor read.
    #[test]
    fn the_hook_stamp_round_trips_and_refuses_anything_else() {
        let mut map = serde_json::Map::new();
        map.insert("metadata".into(), serde_json::json!({"keep": "me"}));
        stamp(&mut map, CHILD, PARENT);
        let event: crate::event::AgentEvent = serde_json::from_value(serde_json::json!({
            "session_id": "s",
            "agent_type": "codex",
            "event_type": "idle",
            "timestamp": "2026-12-19T00:00:00Z",
            "metadata": map["metadata"],
        }))
        .unwrap();
        assert_eq!(
            of_event(&event),
            Some(Nested {
                run_id: CHILD.into(),
                parent: PARENT.into()
            })
        );
        assert_eq!(event.metadata["keep"], "me");
        for (run, parent) in [(CHILD, CHILD), ("x", PARENT), (CHILD, "../../etc")] {
            let mut map = serde_json::Map::new();
            stamp(&mut map, run, parent);
            assert!(map.is_empty(), "{run} {parent}");
        }
    }

    /// A usage file made for a nested run is a new, owner-only file named for
    /// the daemon's lease, in the deck's usage directory, and one already
    /// there is refused rather than reused.
    #[cfg(unix)]
    #[test]
    fn a_nested_usage_file_is_new_and_owner_only() {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let root = tempfile::tempdir().unwrap();
        let lease = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            make_usage_file(root.path(), CHILD, lease),
            None,
            "no usage dir"
        );
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(root.path().join(super::super::exporter::USAGE_DIR))
            .unwrap();
        let path = make_usage_file(root.path(), CHILD, lease).expect("made");
        assert!(
            path.ends_with(&format!("{CHILD}-{lease}.usage.jsonl")),
            "{path}"
        );
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(make_usage_file(root.path(), CHILD, lease), None, "exists");
        assert_eq!(make_usage_file(root.path(), CHILD, "not-a-lease"), None);
        std::fs::set_permissions(
            root.path().join(super::super::exporter::USAGE_DIR),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(
            make_usage_file(root.path(), PARENT, lease),
            None,
            "a directory others can enter"
        );
    }
}
