//! PRD #2662, "Capacity and cleanup": what a cluster deck cleans up while it
//! runs, once an hour ([`EVERY`]), the first time an hour after it started:
//!
//! 1. an agent's sandbox whose deletion failed is deleted again
//!    ([`delete_again`]);
//! 2. a sandbox with this deck's own prefix that its actor map does not hold
//!    is named to the person, and deleted if the next look of the same
//!    process finds it again, by name and UID;
//! 3. a template of the deck's that no sandbox uses is deleted, unless the
//!    atespace holds a sandbox another deck made: that deck may use it.
//!
//! **A start in progress is never taken for an unlisted sandbox**: the look
//! lists the sandboxes first and reads the map second, and a start is in the
//! map before its sandbox is asked for. **Nothing is deleted on doubt**: a
//! list that failed or may be incomplete, or a map that was missing when the
//! deck started, ends the look with a sentence saying so. A sandbox that is
//! neither the deck's nor a template's warm-up is only named.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::actors;
use super::cluster_deck::DeckKind;
use super::cluster_state::{ClusterState, SavedAgent, SavedHost};
use super::control::RemovalSpace;
use super::removal::{self, DeleteError, Listing, Pending};
use crate::agent_pty::AgentPtyRegistry;
use crate::cluster_deck_cli::outside_name;
use crate::deck_list::hide_credentials;

/// How long after its start, and after each look, the deck looks again.
const EVERY: Duration = Duration::from_secs(60 * 60);

/// [`EVERY`], or what a test of an `e2e` build set.
fn every() -> Duration {
    #[cfg(feature = "e2e")]
    if let Some(set) = super::test_hooks::look_every() {
        return set;
    }
    EVERY
}

/// A sandbox as Substrate lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sandbox {
    name: String,
    uid: String,
    /// The template it was made from, which it needs to sleep and to wake.
    template: String,
}

/// An actor template as Substrate lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Template {
    name: String,
    /// Its warm-up sandbox is named after it.
    uid: String,
    /// Nothing can be started from it: its warm-up failed, or its deletion
    /// began and did not finish.
    broken: bool,
}

/// What a look needs of the deck's atespace: Substrate's control API, or a
/// test's stand-in. A list is whole or an error.
trait Space: Send {
    fn sandboxes(&mut self) -> impl Future<Output = Result<Vec<Sandbox>, String>> + Send;
    fn templates(&mut self) -> impl Future<Output = Result<Vec<Template>, String>> + Send;
    fn delete_sandbox(
        &mut self,
        sandbox: &Sandbox,
    ) -> impl Future<Output = Result<(), String>> + Send;
    fn delete_template(
        &mut self,
        template: &Template,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

/// The deck a look is for.
struct Deck<'a> {
    atespace: &'a str,
    /// What the name of each sandbox it made starts with
    /// ([`actors::owner_prefix`]).
    prefix: &'a str,
    /// The template of its current image and default size, which stays warm.
    default_template: &'a str,
    /// [`ClusterState::map_missing`].
    map_missing: bool,
    /// The sandboxes its actor map holds, read when it is called.
    known: &'a (dyn Fn() -> BTreeSet<String> + Sync),
}

/// The unlisted sandboxes the last look named, by name, with their UIDs.
type Named = BTreeMap<String, String>;

/// One look at the deck's atespace. `named` is what the look before it named,
/// and becomes what this one did. Answers what a person is told.
async fn look(space: &mut impl Space, deck: &Deck<'_>, named: &mut Named) -> Vec<String> {
    let before = std::mem::take(named);
    ended_uses().clear();
    // The sandboxes first and the map second: a start is in the map before
    // its sandbox is asked for.
    let sandboxes = match space.sandboxes().await {
        Ok(sandboxes) => sandboxes,
        Err(why) => return vec![could_not_look(&why)],
    };
    let known = (deck.known)();
    let templates = match space.templates().await {
        Ok(templates) => templates,
        Err(why) => return vec![could_not_look(&why)],
    };
    let warm_ups: BTreeSet<&str> = templates.iter().map(|t| t.uid.as_str()).collect();
    let (own, others): (Vec<&Sandbox>, Vec<&Sandbox>) = sandboxes
        .iter()
        .filter(|s| !known.contains(&s.name) && !warm_ups.contains(s.name.as_str()))
        .partition(|s| s.name.starts_with(deck.prefix));

    let mut told = Vec::new();
    if deck.map_missing {
        if !own.is_empty() {
            told.push(kept_without_a_map(&own));
        }
    } else {
        let mut found = Vec::new();
        for sandbox in own {
            if removal::is_removing() {
                return Vec::new();
            }
            if before.get(&sandbox.name) != Some(&sandbox.uid) {
                found.push(sandbox);
            } else if let Err(why) = space.delete_sandbox(sandbox).await {
                told.push(format!(
                    "The sandbox {} is not in this deck's list of agents and could not be \
                     deleted: {}. DOT Deck tries again within the hour.",
                    outside_name(&sandbox.name),
                    hide_credentials(&why)
                ));
            } else {
                tracing::info!(actor = %sandbox.name, "substrate: deleted a sandbox the deck does not list");
                note_answered(Pending::actor(&sandbox.name)).await;
                continue;
            }
            named.insert(sandbox.name.clone(), sandbox.uid.clone());
        }
        if !found.is_empty() {
            told.push(to_be_deleted(&found));
        }
        let going = match others.is_empty() {
            true => unused(&templates, &sandboxes, deck.default_template),
            false => Vec::new(),
        };
        for template in going {
            if removal::is_removing() {
                return Vec::new();
            }
            let Some(deleting) = not_in_use(&template.name) else {
                continue;
            };
            let deleted = space.delete_template(template).await;
            // No start waits for the note below.
            drop(deleting);
            match deleted {
                Ok(()) => {
                    tracing::info!(template = %template.name, "substrate: deleted a template no sandbox uses");
                    note_answered(Pending::template(&template.name)).await;
                }
                Err(why) => {
                    tracing::warn!(template = %template.name, why, "substrate: a template no sandbox uses could not be deleted; the next look tries again");
                }
            }
        }
    }
    told.extend(others.iter().take(SHOWN).map(|sandbox| {
        format!(
            "The sandbox {} is in this deck's atespace, but this deck did not make it, so it does \
             not delete it, and deletes no agent template while it is there. If nothing needs it, \
             delete it with `{}`.",
            outside_name(&sandbox.name),
            removal::owner_delete("actor", &sandbox.name, deck.atespace)
        )
    }));
    if others.len() > SHOWN {
        told.push(format!(
            "{} more sandboxes in this deck's atespace were not made by this deck. List them with \
             `{}`.",
            others.len() - SHOWN,
            removal::owner_list("actors", deck.atespace)
        ));
    }
    told
}

/// [`removal::settle_answered`], which writes to the deck's volume, off the
/// async executor.
async fn note_answered(settled: Pending) {
    let noted = tokio::task::spawn_blocking(move || removal::settle_answered(&[settled]));
    if let Err(e) = noted.await {
        tracing::warn!(error = %e, "substrate: a deletion Substrate answered was not noted");
    }
}

/// The most sandboxes one sentence names, or that get one each.
const SHOWN: usize = 5;

/// How a person keeps what the look would delete.
const HOW_TO_PUT_IT_BACK: &str = "stop the deck without uninstalling it, put the right list back \
     and start it: see \"Put the list of agents back\" in the docs";

fn could_not_look(why: &str) -> String {
    format!(
        "DOT Deck did not look for sandboxes that are not in its list of agents, nor for agent \
         templates no agent uses, because it could not get the whole list: {}. It looks again \
         within the hour.",
        hide_credentials(why)
    )
}

/// `The cluster holds … not in its list of agents: a, b and 3 more.`
fn unlisted(sandboxes: &[&Sandbox]) -> String {
    let shown = sandboxes.iter().take(SHOWN).map(|s| outside_name(&s.name));
    let mut names = shown.collect::<Vec<_>>().join(", ");
    if sandboxes.len() > SHOWN {
        names.push_str(&format!(" and {} more", sandboxes.len() - SHOWN));
    }
    format!("The cluster holds sandboxes of this deck that are not in its list of agents: {names}.")
}

fn to_be_deleted(sandboxes: &[&Sandbox]) -> String {
    format!(
        "{} DOT Deck deletes them in about an hour, with any work in them that was not pushed. If \
         the list (actor-map.json) is not the right one, keep them this way: \
         {HOW_TO_PUT_IT_BACK}.",
        unlisted(sandboxes)
    )
}

fn kept_without_a_map(sandboxes: &[&Sandbox]) -> String {
    format!(
        "{} DOT Deck deletes none of them, because the list (actor-map.json) was missing when it \
         started. To keep them, {HOW_TO_PUT_IT_BACK}. Restarted without it, the deck names them \
         again and deletes them an hour later, with any work in them that was not pushed.",
        unlisted(sandboxes)
    )
}

/// The templates of the deck's that go: no sandbox but its own warm-up uses
/// it, and it is not the `default`, unless nothing can be started from that.
fn unused<'a>(
    templates: &'a [Template],
    sandboxes: &[Sandbox],
    default: &str,
) -> Vec<&'a Template> {
    templates
        .iter()
        .filter(|t| actors::is_template_name(&t.name))
        .filter(|t| t.broken || t.name != default)
        .filter(|t| {
            !sandboxes
                .iter()
                .any(|s| s.template == t.name && s.name != t.uid)
        })
        .collect()
}

/// Delete again the sandbox of every agent `state` was to delete one for
/// ([`ClusterState::left_to_delete`]), with `remove`. Blocking.
fn delete_again(state: &ClusterState, mut remove: impl FnMut(&SavedAgent) -> Result<(), String>) {
    for saved in state.left_to_delete() {
        if removal::is_removing() {
            return;
        }
        let removed = remove(&saved);
        state.ended(&saved.session_key, &removed);
    }
}

/// `actor` of `atespace` as a look needs it, or `None` when it lacks something.
fn read_sandbox(actor: super::ateapi_v1::Actor, atespace: &str) -> Option<Sandbox> {
    let (name, uid) = identity(actor.metadata.as_ref()?, atespace)?;
    let template = actor.actor_template?.name;
    (!template.is_empty()).then_some(Sandbox {
        name,
        uid,
        template,
    })
}

/// [`read_sandbox`] for a template.
fn read_template(template: super::ateapi_v1::ActorTemplate, atespace: &str) -> Option<Template> {
    let metadata = template.metadata.as_ref()?;
    let (name, uid) = identity(metadata, atespace)?;
    let warm_up = template.status.and_then(|s| s.golden_snapshot_status);
    let failed = warm_up.is_some_and(|w| !w.error_message.is_empty());
    Some(Template {
        name,
        uid,
        broken: failed || metadata.delete_time.is_some(),
    })
}

fn identity(
    metadata: &super::ateapi_v1::ResourceMetadata,
    atespace: &str,
) -> Option<(String, String)> {
    let whole =
        metadata.atespace == atespace && !metadata.name.is_empty() && !metadata.uid.is_empty();
    whole.then(|| (metadata.name.clone(), metadata.uid.clone()))
}

/// Every one of `listed` as `read` has it; an error when one lacks something.
fn whole<A, B>(
    listed: Result<Vec<A>, Listing>,
    read: impl Fn(A) -> Option<B>,
) -> Result<Vec<B>, String> {
    match listed {
        Ok(listed) => listed
            .into_iter()
            .map(read)
            .collect::<Option<_>>()
            .ok_or_else(|| "Substrate's list may be incomplete".to_string()),
        Err(Listing::Absent) => {
            Err("Substrate says that the deck's atespace does not exist".into())
        }
        Err(Listing::Failed(why)) => Err(why),
    }
}

fn why_not(error: DeleteError) -> String {
    match error {
        DeleteError::Busy(why) | DeleteError::Refused(why) => why,
    }
}

impl Space for RemovalSpace {
    async fn sandboxes(&mut self) -> Result<Vec<Sandbox>, String> {
        let listed = self.every_actor().await;
        whole(listed, |actor| read_sandbox(actor, &self.atespace))
    }
    async fn templates(&mut self) -> Result<Vec<Template>, String> {
        let listed = self.every_template().await;
        whole(listed, |template| read_template(template, &self.atespace))
    }
    async fn delete_sandbox(&mut self, sandbox: &Sandbox) -> Result<(), String> {
        let deleted = self.delete_actor_with(&sandbox.name, Some(&sandbox.uid));
        deleted.await.map_err(why_not)
    }
    async fn delete_template(&mut self, template: &Template) -> Result<(), String> {
        let deleted = self.delete_template_with(&template.name, Some(&template.uid));
        deleted.await.map_err(why_not)
    }
}

/// Shared by the starts that use a template, and held alone while one is
/// deleted. A look only takes it when it is free, so no start waits behind a
/// look that waits.
static TEMPLATES: RwLock<()> = RwLock::const_new(());

/// The templates whose use by a start ended since the look under way began:
/// the sandbox that start made may not be in the look's list.
static ENDED_USES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn ended_uses() -> MutexGuard<'static, BTreeSet<String>> {
    ENDED_USES.lock().unwrap_or_else(|e| e.into_inner())
}

/// A start's use of a template, from before it asks whether the template is
/// there until its sandbox was asked for: the template is not deleted
/// meanwhile, nor by the look under way when it ends.
pub(super) struct TemplateUse {
    name: String,
    /// Dropped after the end of the use is noted.
    _shared: RwLockReadGuard<'static, ()>,
}

impl Drop for TemplateUse {
    fn drop(&mut self) {
        ended_uses().insert(std::mem::take(&mut self.name));
    }
}

/// Begin to use the template `name`. It waits for one deletion at most, which
/// Substrate answers within [`super::control::CALL_TIMEOUT`].
pub(super) async fn use_template(name: &str) -> TemplateUse {
    TemplateUse {
        _shared: TEMPLATES.read().await,
        name: name.to_string(),
    }
}

/// The right to delete the template `name`, unless a start is under way or
/// one used it since the look began.
fn not_in_use(name: &str) -> Option<RwLockWriteGuard<'static, ()>> {
    let alone = TEMPLATES.try_write().ok()?;
    (!ended_uses().contains(name)).then_some(alone)
}

/// What the last look told.
static TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What a person is shown of the last look, one sentence each: nothing when
/// it found nothing to tell.
pub(crate) fn problems() -> Vec<String> {
    TOLD.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Look every hour, for as long as `registry`'s deck runs and is not being
/// removed.
pub(crate) async fn run(registry: Weak<AgentPtyRegistry>) {
    let mut named = Named::new();
    loop {
        tokio::time::sleep(every()).await;
        let Some(registry) = registry.upgrade().filter(|r| !r.is_shutting_down()) else {
            return;
        };
        // A removal waits for its turn, and a look stops once one begins.
        let turn = removal::sweep_turn().await;
        let told = if removal::is_removing() {
            Vec::new()
        } else {
            look_now(&registry, &mut named).await
        };
        *TOLD.lock().unwrap_or_else(|e| e.into_inner()) = told;
        drop(turn);
        if removal::is_removing() {
            return;
        }
    }
}

/// [`delete_again`], then [`look`], for `registry`'s deck.
async fn look_now(registry: &Arc<AgentPtyRegistry>, named: &mut Named) -> Vec<String> {
    let Some(state) = registry.cluster_state() else {
        return Vec::new();
    };
    let (again, deleting) = (Arc::clone(registry), Arc::clone(&state));
    let deleted = tokio::task::spawn_blocking(move || {
        delete_again(&deleting, |saved| {
            super::launch::remove_left_host(&again, saved)
        });
    });
    if let Err(e) = deleted.await {
        tracing::warn!(error = %e, "substrate: the deletions that failed were not tried again");
    }
    let DeckKind::Cluster(deck) = registry.deck_kind() else {
        return Vec::new();
    };
    let path = registry.deck_network().settings_path();
    let settings = tokio::task::spawn_blocking(move || super::settings::load_from(&path))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    let connection = match settings {
        Ok(settings) => actors::Connection::for_deck(deck, &settings),
        Err(why) => {
            named.clear();
            return vec![could_not_look(&why)];
        }
    };
    let resolved = &connection.resolved;
    let control = match connection.control().await {
        Ok(control) => control,
        Err(why) => {
            named.clear();
            return vec![could_not_look(&why)];
        }
    };
    let mut space = RemovalSpace {
        control,
        atespace: resolved.atespace.clone(),
    };
    let known = || {
        let agents = state.agents().into_iter();
        agents
            .filter_map(|agent| match agent.host {
                SavedHost::Actor { name } => Some(name),
                SavedHost::Direct { .. } => None,
            })
            .collect()
    };
    let deck = Deck {
        atespace: &resolved.atespace,
        prefix: &actors::owner_prefix(registry.inbox().deck().as_str()),
        default_template: &actors::template_name(
            &resolved.image,
            resolved.cpu_millicores,
            resolved.memory_bytes,
        ),
        map_missing: state.map_missing(),
        known: &known,
    };
    look(&mut space, &deck, named).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const DEFAULT: &str = "dad-0123456789ab-c1000-m2048-s0a1b2c";
    const LARGE: &str = "dad-0123456789ab-c1000-m4096-s0a1b2c";
    const OLD: &str = "dad-ba9876543210-c1000-m2048-s0a1b2c";

    /// A stand-in atespace.
    #[derive(Default)]
    struct Stand {
        sandboxes: Vec<Sandbox>,
        templates: Vec<Template>,
        no_sandboxes: Option<String>,
        no_templates: Option<String>,
        refuses: Option<String>,
        /// Run once the sandboxes were listed.
        after_list: Option<Box<dyn FnMut() + Send>>,
    }

    impl Space for Stand {
        async fn sandboxes(&mut self) -> Result<Vec<Sandbox>, String> {
            let listed = match &self.no_sandboxes {
                Some(why) => Err(why.clone()),
                None => Ok(self.sandboxes.clone()),
            };
            if let Some(after) = &mut self.after_list {
                after();
            }
            listed
        }
        async fn templates(&mut self) -> Result<Vec<Template>, String> {
            match &self.no_templates {
                Some(why) => Err(why.clone()),
                None => Ok(self.templates.clone()),
            }
        }
        async fn delete_sandbox(&mut self, sandbox: &Sandbox) -> Result<(), String> {
            if let Some(why) = &self.refuses {
                return Err(why.clone());
            }
            self.sandboxes.retain(|s| s != sandbox);
            Ok(())
        }
        async fn delete_template(&mut self, template: &Template) -> Result<(), String> {
            self.templates.retain(|t| t != template);
            self.sandboxes.retain(|s| s.name != template.uid);
            Ok(())
        }
    }

    fn sandbox(name: &str, template: &str) -> Sandbox {
        Sandbox {
            name: name.into(),
            uid: format!("uid-of-{name}"),
            template: template.into(),
        }
    }

    fn template(name: &str) -> Template {
        Template {
            name: name.into(),
            uid: format!("warm-up-of-{name}"),
            broken: false,
        }
    }

    /// One look of the deck `dabc-` that lists `known`.
    async fn look_of(space: &mut Stand, known: &[&str], named: &mut Named) -> Vec<String> {
        let known: BTreeSet<String> = known.iter().map(|n| n.to_string()).collect();
        look(space, &deck(&|| known.clone()), named).await
    }

    fn deck<'a>(known: &'a (dyn Fn() -> BTreeSet<String> + Sync)) -> Deck<'a> {
        Deck {
            atespace: "ns-a",
            prefix: "dabc-",
            default_template: DEFAULT,
            map_missing: false,
            known,
        }
    }

    fn names(space: &Stand) -> Vec<&str> {
        space.sandboxes.iter().map(|s| s.name.as_str()).collect()
    }

    fn template_names(space: &Stand) -> Vec<&str> {
        space.templates.iter().map(|t| t.name.as_str()).collect()
    }

    /// A sandbox of the deck's own that it does not list is named at the
    /// first look, with what happens to it, and deleted at the second. Its
    /// create, when Substrate never answered it, is settled with it.
    #[tokio::test]
    async fn an_unlisted_sandbox_is_named_then_deleted() {
        let dir = crate::test_temp::tempdir().unwrap();
        removal::init(dir.path()).unwrap();
        drop(removal::begin_create(Pending::actor("dabc-p1-x")).unwrap());
        let mut space = Stand {
            sandboxes: vec![sandbox("dabc-p1-x", DEFAULT), sandbox("dabc-p2-y", DEFAULT)],
            ..Stand::default()
        };
        let mut named = Named::new();
        let first = look_of(&mut space, &["dabc-p2-y"], &mut named).await;
        assert_eq!(names(&space), ["dabc-p1-x", "dabc-p2-y"]);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].contains("dabc-p1-x"), "{first:?}");
        assert!(!first[0].contains("dabc-p2-y"), "{first:?}");
        assert!(first[0].contains("not pushed"), "{first:?}");
        assert!(first[0].contains("in about an hour"), "{first:?}");
        assert!(first[0].contains(HOW_TO_PUT_IT_BACK), "{first:?}");
        assert!(HOW_TO_PUT_IT_BACK.starts_with("stop the deck without uninstalling it"));

        let second = look_of(&mut space, &["dabc-p2-y"], &mut named).await;
        assert_eq!(names(&space), ["dabc-p2-y"]);
        assert!(second.is_empty(), "{second:?}");
        assert!(named.is_empty());
        let unanswered = std::fs::read_to_string(dir.path().join(removal::UNANSWERED_FILE));
        assert_eq!(unanswered.unwrap(), "[]");
    }

    /// One that is listed again by the second look is kept, and so is another
    /// sandbox made under the same name since; that one is named afresh.
    #[tokio::test]
    async fn only_the_same_sandbox_found_twice_running_is_deleted() {
        let mut space = Stand {
            sandboxes: vec![sandbox("dabc-p1-x", DEFAULT), sandbox("dabc-p2-y", DEFAULT)],
            ..Stand::default()
        };
        let mut named = Named::new();
        look_of(&mut space, &[], &mut named).await;
        assert_eq!(named.len(), 2);
        space.sandboxes[1].uid = "another".into();
        let second = look_of(&mut space, &["dabc-p1-x"], &mut named).await;
        assert_eq!(names(&space), ["dabc-p1-x", "dabc-p2-y"]);
        assert!(second[0].contains("dabc-p2-y"), "{second:?}");
        // Found an hour ago and an hour before that, but not between.
        space.no_sandboxes = Some("unreachable".into());
        look_of(&mut space, &[], &mut named).await;
        space.no_sandboxes = None;
        look_of(&mut space, &[], &mut named).await;
        assert_eq!(names(&space), ["dabc-p1-x", "dabc-p2-y"]);
    }

    /// The map is read after the sandboxes are listed, so a start that is in
    /// it by then is never unlisted, however often it is looked at.
    #[tokio::test]
    async fn the_map_is_read_after_the_sandboxes_are_listed() {
        let saved = Arc::new(Mutex::new(BTreeSet::new()));
        let saving = Arc::clone(&saved);
        let mut space = Stand {
            sandboxes: vec![sandbox("dabc-p1-x", DEFAULT)],
            after_list: Some(Box::new(move || {
                saving.lock().unwrap().insert("dabc-p1-x".to_string());
            })),
            ..Stand::default()
        };
        let mut named = Named::from([("dabc-p1-x".into(), "uid-of-dabc-p1-x".into())]);
        let known = || saved.lock().unwrap().clone();
        let said = look(&mut space, &deck(&known), &mut named).await;
        assert_eq!(names(&space), ["dabc-p1-x"]);
        assert!(said.is_empty() && named.is_empty(), "{said:?}");
    }

    /// A sandbox that does not have the deck's prefix is named with the
    /// command that deletes it, at every look, and never deleted; a
    /// template's warm-up sandbox is not mentioned.
    #[tokio::test]
    async fn a_sandbox_the_deck_did_not_make_is_only_named() {
        let warm_up = template(DEFAULT).uid;
        let mut space = Stand {
            sandboxes: vec![sandbox("dold-p1-x", DEFAULT), sandbox(&warm_up, DEFAULT)],
            templates: vec![template(DEFAULT)],
            ..Stand::default()
        };
        let mut named = Named::new();
        for _ in 0..3 {
            let said = look_of(&mut space, &[], &mut named).await;
            assert_eq!(names(&space), ["dold-p1-x", warm_up.as_str()]);
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(
                said[0].contains("kubectl ate delete actor dold-p1-x -a ns-a"),
                "{said:?}"
            );
        }
    }

    /// While the atespace holds a sandbox of another deck, no template goes,
    /// as that deck may use it, and the line that names the sandbox says so.
    /// An unlisted sandbox of the deck's own still goes, and so do the
    /// templates once the other sandbox is gone.
    #[tokio::test]
    async fn no_template_goes_beside_a_sandbox_of_another_deck() {
        let mut space = Stand {
            sandboxes: vec![sandbox("dold-p1-x", DEFAULT), sandbox("dabc-p1-x", DEFAULT)],
            templates: vec![template(OLD), template(LARGE)],
            ..Stand::default()
        };
        let mut named = Named::new();
        look_of(&mut space, &[], &mut named).await;
        let said = look_of(&mut space, &[], &mut named).await;
        assert_eq!(names(&space), ["dold-p1-x"]);
        assert_eq!(template_names(&space), [OLD, LARGE]);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("dold-p1-x") && said[0].contains("deletes no agent template"),
            "{said:?}"
        );
        space.sandboxes.clear();
        assert!(look_of(&mut space, &[], &mut named).await.is_empty());
        assert!(space.templates.is_empty());
    }

    /// With the map missing at this start, the deck names what it does not
    /// list and why it deletes none of it, look after look, and leaves the
    /// templates; with nothing unlisted it says nothing.
    #[tokio::test]
    async fn nothing_is_deleted_when_the_map_was_missing() {
        let mut space = Stand {
            sandboxes: vec![sandbox("dabc-p1-x", LARGE)],
            templates: vec![template(OLD)],
            ..Stand::default()
        };
        let mut named = Named::new();
        let mut missing = deck(&BTreeSet::new);
        missing.map_missing = true;
        for _ in 0..3 {
            let said = look(&mut space, &missing, &mut named).await;
            assert_eq!(names(&space), ["dabc-p1-x"]);
            assert_eq!(template_names(&space), [OLD]);
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(
                said[0].contains("deletes none of them") && said[0].contains("actor-map.json"),
                "{said:?}"
            );
            assert!(said[0].contains(HOW_TO_PUT_IT_BACK), "{said:?}");
        }
        space.sandboxes.clear();
        assert!(look(&mut space, &missing, &mut named).await.is_empty());
    }

    /// A list of either kind that failed ends the look: nothing is deleted,
    /// and the person is told so and why, with no credential in it.
    #[tokio::test]
    async fn nothing_is_deleted_when_a_list_failed() {
        for sandboxes in [true, false] {
            let mut space = Stand {
                sandboxes: vec![sandbox("dabc-p1-x", DEFAULT)],
                templates: vec![template(OLD)],
                ..Stand::default()
            };
            let mut named = Named::new();
            look_of(&mut space, &["dabc-p1-x"], &mut named).await;
            space.templates = vec![template(OLD)];
            named = Named::from([("dabc-p1-x".into(), "uid-of-dabc-p1-x".into())]);
            let why = Some("no glpat-aaaaaaaaaaaaaaaaaaaa".to_string());
            if sandboxes {
                space.no_sandboxes = why;
            } else {
                space.no_templates = why;
            }
            let said = look_of(&mut space, &[], &mut named).await;
            assert_eq!(names(&space), ["dabc-p1-x"]);
            assert_eq!(template_names(&space), [OLD]);
            assert!(named.is_empty());
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(
                said[0].contains("did not look for") && said[0].contains("templates"),
                "{said:?}"
            );
            assert!(!said[0].contains("deletes nothing"), "{said:?}");
            assert!(!said[0].contains("glpat"), "{said:?}");
        }
    }

    /// A deletion Substrate refuses is told with its reason, and asked again
    /// at the next look.
    #[tokio::test]
    async fn a_refused_deletion_is_told_and_asked_again() {
        let mut space = Stand {
            sandboxes: vec![sandbox("dabc-p1-x", DEFAULT)],
            refuses: Some("permission denied".into()),
            ..Stand::default()
        };
        let mut named = Named::new();
        look_of(&mut space, &[], &mut named).await;
        let said = look_of(&mut space, &[], &mut named).await;
        assert!(
            said[0].contains("dabc-p1-x") && said[0].contains("permission denied"),
            "{said:?}"
        );
        space.refuses = None;
        look_of(&mut space, &[], &mut named).await;
        assert!(space.sandboxes.is_empty());
    }

    /// A template goes once no sandbox but its own warm-up uses it. The
    /// default size's stays, unless nothing can be started from it, and so
    /// does one an agent uses, awake or asleep, and one the deck did not name.
    #[tokio::test]
    async fn an_unused_template_goes() {
        let too_large = "dad-0123456789ab-c1000-m9999-s0a1b2c";
        let mut space = Stand {
            sandboxes: vec![
                sandbox("dabc-p1-x", LARGE),
                sandbox(&template(too_large).uid, too_large),
            ],
            templates: [
                DEFAULT,
                LARGE,
                OLD,
                too_large,
                "somebody-elses",
                "dad-notes",
            ]
            .map(template)
            .to_vec(),
            ..Stand::default()
        };
        let mut named = Named::new();
        let said = look_of(&mut space, &["dabc-p1-x"], &mut named).await;
        assert_eq!(
            template_names(&space),
            [DEFAULT, LARGE, "somebody-elses", "dad-notes"]
        );
        assert_eq!(names(&space), ["dabc-p1-x"], "the warm-up went with it");
        assert!(said.is_empty(), "{said:?}");
        space.templates[0].broken = true;
        space.templates[1].broken = true;
        look_of(&mut space, &["dabc-p1-x"], &mut named).await;
        assert_eq!(
            template_names(&space),
            [LARGE, "somebody-elses", "dad-notes"],
            "one in use stays even so"
        );
    }

    /// A template a start is using, or used since the sandboxes were listed,
    /// is left for the next look: its sandbox may not be in the list.
    #[tokio::test]
    async fn a_template_a_start_uses_meanwhile_is_kept() {
        let mut space = Stand {
            templates: vec![template(LARGE), template(OLD)],
            ..Stand::default()
        };
        let mut named = Named::new();
        // Any start under way holds every deletion back.
        let start = use_template(LARGE).await;
        look_of(&mut space, &[], &mut named).await;
        assert_eq!(template_names(&space), [LARGE, OLD]);
        // One that ends after the list keeps its own template.
        let mut start = Some(start);
        space.after_list = Some(Box::new(move || drop(start.take())));
        look_of(&mut space, &[], &mut named).await;
        assert_eq!(template_names(&space), [LARGE]);
        space.after_list = None;
        look_of(&mut space, &[], &mut named).await;
        assert!(space.templates.is_empty());
    }

    /// A start waits while a template is being deleted, and goes on after
    /// that one deletion.
    #[tokio::test(start_paused = true)]
    async fn a_start_waits_for_the_deletion_under_way() {
        struct Slow(Stand);
        impl Space for Slow {
            async fn sandboxes(&mut self) -> Result<Vec<Sandbox>, String> {
                self.0.sandboxes().await
            }
            async fn templates(&mut self) -> Result<Vec<Template>, String> {
                self.0.templates().await
            }
            async fn delete_sandbox(&mut self, sandbox: &Sandbox) -> Result<(), String> {
                self.0.delete_sandbox(sandbox).await
            }
            async fn delete_template(&mut self, template: &Template) -> Result<(), String> {
                tokio::time::sleep(Duration::from_secs(10)).await;
                self.0.delete_template(template).await
            }
        }
        let mut space = Slow(Stand {
            templates: vec![template(LARGE), template(OLD)],
            ..Stand::default()
        });
        let began = tokio::time::Instant::now();
        let started = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let using = use_template(OLD).await;
            let waited = began.elapsed();
            tokio::time::sleep(Duration::from_secs(1)).await;
            drop(using);
            waited
        };
        let (mut named, known) = (Named::new(), BTreeSet::new);
        let deck = deck(&known);
        let (_, waited) = tokio::join!(look(&mut space, &deck, &mut named), started);
        assert_eq!(waited, Duration::from_secs(10));
        assert_eq!(template_names(&space.0), [OLD], "the start uses it");
    }

    /// A start waits for no disk: a deletion that Substrate answered no longer
    /// holds the template while the answer is noted on the deck's volume, and
    /// what else runs meanwhile goes on.
    #[tokio::test]
    async fn a_start_does_not_wait_for_the_note_of_a_deletion() {
        struct SlowDisk(Stand);
        impl Space for SlowDisk {
            async fn sandboxes(&mut self) -> Result<Vec<Sandbox>, String> {
                self.0.sandboxes().await
            }
            async fn templates(&mut self) -> Result<Vec<Template>, String> {
                self.0.templates().await
            }
            async fn delete_sandbox(&mut self, sandbox: &Sandbox) -> Result<(), String> {
                self.0.delete_sandbox(sandbox).await
            }
            async fn delete_template(&mut self, template: &Template) -> Result<(), String> {
                let held = removal::hold_the_gate();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(5));
                    drop(held);
                });
                self.0.delete_template(template).await
            }
        }
        let mut space = SlowDisk(Stand {
            templates: vec![template(OLD)],
            ..Stand::default()
        });
        let (mut named, known) = (Named::new(), BTreeSet::new);
        let deck = deck(&known);
        let began = std::time::Instant::now();
        let started = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(use_template(OLD).await);
            began.elapsed()
        };
        let looking = look(&mut space, &deck, &mut named);
        let (_, waited) = tokio::join!(looking, started);
        assert!(waited < Duration::from_secs(4), "{waited:?}");
    }

    /// A look stops where a removal of the deck begins.
    #[tokio::test]
    async fn a_look_stops_when_the_deck_is_being_removed() {
        let dir = crate::test_temp::tempdir().unwrap();
        let marked = dir.path().to_path_buf();
        let mut space = Stand {
            sandboxes: vec![sandbox("dabc-p1-x", DEFAULT)],
            templates: vec![template(OLD)],
            after_list: Some(Box::new(move || removal::begin(&marked).unwrap())),
            ..Stand::default()
        };
        let mut named = Named::from([("dabc-p1-x".into(), "uid-of-dabc-p1-x".into())]);
        let said = look_of(&mut space, &[], &mut named).await;
        assert!(said.is_empty(), "{said:?}");
        assert_eq!(names(&space), ["dabc-p1-x"]);
        assert_eq!(template_names(&space), [OLD]);
    }

    /// Substrate's answer with an actor that names no template, UID or name,
    /// or is of another atespace, is not a whole list; one that has them all is.
    #[test]
    fn an_answer_with_something_missing_is_not_a_list() {
        use super::super::ateapi_v1 as api;
        let whole = || api::Actor {
            metadata: Some(api::ResourceMetadata {
                atespace: "ns-a".into(),
                name: "dabc-p1-x".into(),
                uid: "u-1".into(),
                ..Default::default()
            }),
            actor_template: Some(api::ObjectRef {
                atespace: "ns-a".into(),
                name: LARGE.into(),
            }),
            ..Default::default()
        };
        let read = |actor: api::Actor| read_sandbox(actor, "ns-a");
        assert_eq!(
            read(whole()).map(|s| (s.name, s.uid, s.template)),
            Some(("dabc-p1-x".into(), "u-1".into(), LARGE.into()))
        );
        let lacks: [fn(&mut api::Actor); 6] = [
            |a| a.metadata = None,
            |a| a.metadata.as_mut().unwrap().name.clear(),
            |a| a.metadata.as_mut().unwrap().uid.clear(),
            |a| a.metadata.as_mut().unwrap().atespace = "ns-b".into(),
            |a| a.actor_template = None,
            |a| a.actor_template.as_mut().unwrap().name.clear(),
        ];
        for (n, lack) in lacks.into_iter().enumerate() {
            let mut actor = whole();
            lack(&mut actor);
            assert_eq!(read(actor), None, "{n}");
        }
        let template = |uid: &str, error: &str, going: bool| {
            read_template(
                api::ActorTemplate {
                    metadata: Some(api::ResourceMetadata {
                        atespace: "ns-a".into(),
                        name: LARGE.into(),
                        uid: uid.into(),
                        delete_time: going.then(Default::default),
                        ..Default::default()
                    }),
                    status: Some(api::ActorTemplateStatus {
                        golden_snapshot_status: Some(api::GoldenSnapshotStatus {
                            error_message: error.into(),
                            ..Default::default()
                        }),
                    }),
                    ..Default::default()
                },
                "ns-a",
            )
        };
        assert_eq!(template("", "", false), None);
        assert!(!template("u", "", false).unwrap().broken);
        assert!(
            template("u", "GoldenActorCrashed: x", false)
                .unwrap()
                .broken
        );
        assert!(template("u", "", true).unwrap().broken);
    }

    /// An agent closed while Substrate refused the deletion is deleted again
    /// by the next look, without a restart of the deck, and its problem goes;
    /// one that runs, and one being deleted now, are left alone.
    #[test]
    fn a_deletion_that_failed_is_tried_again_while_the_deck_runs() {
        use super::super::cluster_state::tests::agent;
        let dir = crate::test_temp::tempdir().unwrap();
        let state =
            ClusterState::open_as(&dir.path().join("state"), || Ok("p".to_string())).unwrap();
        for id in ["1", "2", "3"] {
            state.save(agent(id)).unwrap();
        }
        let key = |id: &str| id.repeat(64);
        state.closing(&key("1")).unwrap();
        state.ended(&key("1"), &Err("unreachable".into()));
        state.closing(&key("3")).unwrap();
        assert!(
            state.not_deleted()[0].contains("tries again within the hour"),
            "{:?}",
            state.not_deleted()
        );

        let asked = AtomicUsize::new(0);
        delete_again(&state, |saved| {
            asked.fetch_add(1, Ordering::SeqCst);
            assert_eq!(saved.agent_id, "1");
            Err("still unreachable".into())
        });
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(state.not_deleted()[0].contains("still unreachable"));
        delete_again(&state, |saved| {
            assert_eq!(saved.agent_id, "1");
            Ok(())
        });
        assert!(state.not_deleted().is_empty());
        let left: Vec<_> = state.agents().into_iter().map(|a| a.agent_id).collect();
        assert_eq!(left, ["2", "3"]);
    }

    /// The map is missing only when the deck had run before: not at its first
    /// start, and not at the start after the one that wrote a new one.
    #[test]
    fn the_map_is_missing_only_when_it_was_moved_away() {
        let dir = crate::test_temp::tempdir().unwrap();
        let state = dir.path().join("state");
        let missing = || {
            ClusterState::open_as(&state, || Ok("p".to_string()))
                .unwrap()
                .map_missing()
        };
        assert!(!missing(), "the first start");
        assert!(!missing());
        std::fs::remove_file(state.join(super::super::cluster_state::MAP_FILE)).unwrap();
        assert!(missing());
        assert!(!missing(), "the start after it");
    }
}
