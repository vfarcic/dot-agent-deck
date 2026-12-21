//! PRD #2662 M9e: removing a deck from its cluster, the deck's half
//! ([`crate::daemon_protocol::AttachRequest::RemoveDeck`]).
//!
//! The deck holds the right to delete its sandboxes and its user normally
//! does not, so the deck deletes them before the client uninstalls it. Once
//! a removal starts, the deck notes it on its volume and starts nothing
//! again: no new agent, no dispatch, and no sandbox for a start that was
//! already under way ([`begin_create`] refuses it). It then ends its agents
//! and deletes everything left in its atespace, sleeping agents and the
//! templates with the snapshots they own included, and answers what is left
//! and why ([`DeckRemoval`]).
//!
//! **A sandbox whose creation got no answer counts as left.** A time limit
//! that passed and a list that came back empty do not prove that the sandbox
//! will not appear, so a removal with a create still unanswered says it is
//! incomplete, and the client keeps the install. Pressing Remove again
//! carries on from wherever the last one stopped, and so does the deck after
//! a restart ([`marked`]).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The file on the deck's volume that says it is being removed. Written once
/// and never taken away: there is no way back from a removal.
pub const MARKER_FILE: &str = "deck-removal";

/// How long a removal waits for the creates already under way to be
/// answered before it reports them as left.
pub const CREATE_WAIT: Duration = Duration::from_secs(60);

/// What a start is refused with once the deck is being removed.
pub const BEING_REMOVED: &str = "This deck is being removed: it starts no agent and no dispatch. \
     Nothing was started.";

/// What a client shows of a deck that is being removed.
pub const BEING_REMOVED_STATE: &str = "Being removed";

/// The gate between the starts that create sandboxes and a removal: one lock
/// over both, so a create either began before the removal (and is waited
/// for) or is refused.
struct Gate {
    removing: bool,
    creating: BTreeSet<String>,
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    removing: false,
    creating: BTreeSet::new(),
});

/// Woken each time a create is answered.
static ANSWERED: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn gate() -> MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this deck is being removed.
pub fn is_removing() -> bool {
    gate().removing
}

/// A create of the sandbox it names is under way; dropped when it has its
/// answer, whatever the answer was.
#[derive(Debug)]
pub struct CreateGuard {
    actor: String,
}

impl Drop for CreateGuard {
    fn drop(&mut self) {
        gate().creating.remove(&self.actor);
        ANSWERED.notify_waiters();
    }
}

/// Note that the sandbox `actor` is about to be asked for, or refuse it when
/// the deck is being removed. Hold the guard until the create is answered.
pub fn begin_create(actor: &str) -> Result<CreateGuard, String> {
    let mut gate = gate();
    if gate.removing {
        return Err(BEING_REMOVED.to_string());
    }
    gate.creating.insert(actor.to_string());
    Ok(CreateGuard {
        actor: actor.to_string(),
    })
}

/// Whether the deck whose state is in `dir` was being removed when it last
/// ran.
pub fn marked(dir: &Path) -> bool {
    dir.join(MARKER_FILE).exists()
}

/// Begin the removal of the deck whose state is in `dir`: write the note on
/// its volume, then refuse every new start. A note that cannot be written
/// stops the removal before anything is deleted.
pub fn begin(dir: &Path) -> Result<(), String> {
    if !marked(dir) {
        crate::agent_hook_config::write_atomic_owner_only(
            dir,
            &dir.join(MARKER_FILE),
            b"{\"removing\":true}\n",
        )
        .map_err(|e| {
            format!(
                "Nothing was removed: the deck could not note on its volume that it is being removed ({e})."
            )
        })?;
    }
    gate().removing = true;
    Ok(())
}

/// The deck, restarted, found its note: it goes on refusing starts.
pub fn resume() {
    gate().removing = true;
}

/// Wait up to `limit` for the creates under way to be answered; the
/// sandboxes still unanswered then.
pub async fn wait_for_creates(limit: Duration) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        // Registered before the set is read, so an answer in between wakes it.
        let answered = ANSWERED.notified();
        let creating: Vec<String> = gate().creating.iter().cloned().collect();
        if creating.is_empty() || tokio::time::Instant::now() >= deadline {
            return creating;
        }
        let _ = tokio::time::timeout_at(deadline, answered).await;
    }
}

/// One thing a removal could not delete, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    /// What it is, such as `the sandbox dot-agent-deck-k7m2q4xa-2-…`.
    pub what: String,
    /// Why it is left, in the deck's or Substrate's words.
    pub why: String,
    /// The command a Substrate owner can run to delete it, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// What a removal did: [`Self::complete`] once the atespace is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckRemoval {
    /// The atespace the deck's sandboxes were in.
    pub atespace: String,
    /// How many sandboxes and templates this request deleted.
    pub deleted: u32,
    /// What is left, each with its reason. Empty when the atespace is empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Left>,
}

impl DeckRemoval {
    /// Whether nothing is left: the client may uninstall the deck.
    pub fn complete(&self) -> bool {
        self.left.is_empty()
    }

    /// One line for a person: done, or how much is left.
    pub fn headline(&self) -> String {
        match self.left.len() {
            0 => format!(
                "The deck deleted its agents and templates ({} in all); its atespace is empty.",
                self.deleted
            ),
            1 => "Removal is incomplete: 1 thing is left. Remove again to carry on.".to_string(),
            n => format!("Removal is incomplete: {n} things are left. Remove again to carry on."),
        }
    }

    /// The headline, then each thing left with its reason and command.
    pub fn render(&self) -> String {
        let mut text = self.headline();
        for left in &self.left {
            text.push_str(&format!("\n- {}: {}", left.what, left.why));
            if let Some(command) = &left.command {
                text.push_str(&format!("\n  {command}"));
            }
        }
        text
    }
}

/// What a removal needs of the atespace: Substrate's control API, or a
/// test's stand-in.
#[allow(async_fn_in_trait)]
pub trait Atespace {
    /// The names of every actor in it, sleeping ones included.
    async fn actors(&mut self) -> Result<Vec<String>, String>;
    /// Delete the actor `name`; one already gone is not an error.
    async fn delete_actor(&mut self, name: &str) -> Result<(), String>;
    /// The names of every actor template in it.
    async fn templates(&mut self) -> Result<Vec<String>, String>;
    /// Delete the template `name` and the snapshot it owns; one already gone
    /// is not an error.
    async fn delete_template(&mut self, name: &str) -> Result<(), String>;
}

/// The command a Substrate owner runs to delete `kind` (`actor`,
/// `actor-template`) `name` in `atespace`.
pub fn owner_delete(kind: &str, name: &str, atespace: &str) -> String {
    format!("kubectl ate delete {kind} {name} -a {atespace}")
}

/// Delete everything in `atespace`: the actors, then the templates, which
/// Substrate keeps while an actor uses them. `unanswered` are the sandboxes
/// whose creation got no answer: left, whatever the list says.
pub async fn sweep(
    space: &mut impl Atespace,
    atespace: &str,
    unanswered: &[String],
) -> DeckRemoval {
    let mut removal = DeckRemoval {
        atespace: atespace.to_string(),
        deleted: 0,
        left: Vec::new(),
    };
    for actor in unanswered {
        removal.left.push(Left {
            what: format!("the sandbox {actor}"),
            why: "Substrate has not answered whether it was created, so it may still appear. \
                  Remove again later, when the deck has an answer"
                .to_string(),
            command: Some(owner_delete("actor", actor, atespace)),
        });
    }
    match space.actors().await {
        Ok(actors) => {
            for actor in actors {
                match space.delete_actor(&actor).await {
                    Ok(()) => removal.deleted += 1,
                    Err(why) => removal.left.push(Left {
                        command: Some(owner_delete("actor", &actor, atespace)),
                        what: format!("the sandbox {actor}"),
                        why,
                    }),
                }
            }
        }
        Err(why) => removal.left.push(Left {
            what: format!("the sandboxes in {atespace}"),
            why: format!("they could not be listed: {why}"),
            command: Some(format!("kubectl ate get actors -a {atespace}")),
        }),
    }
    // A sandbox that could not be deleted keeps its template.
    if !removal.left.is_empty() {
        return removal;
    }
    match space.templates().await {
        Ok(templates) => {
            for template in templates {
                match space.delete_template(&template).await {
                    Ok(()) => removal.deleted += 1,
                    Err(why) => removal.left.push(Left {
                        command: Some(owner_delete("actor-template", &template, atespace)),
                        what: format!("the template {template}"),
                        why,
                    }),
                }
            }
        }
        Err(why) => removal.left.push(Left {
            what: format!("the templates in {atespace}"),
            why: format!("they could not be listed: {why}"),
            command: Some(format!("kubectl ate get actor-templates -a {atespace}")),
        }),
    }
    removal
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A stand-in atespace: actors and templates by name, each with the
    /// reason its deletion fails, if it does.
    #[derive(Default)]
    struct Space {
        actors: BTreeMap<String, Option<String>>,
        templates: BTreeMap<String, Option<String>>,
        list_fails: Option<String>,
        /// Actors that appear at the next listing after the first.
        late: Vec<String>,
        listed: u32,
    }

    impl Atespace for Space {
        async fn actors(&mut self) -> Result<Vec<String>, String> {
            if let Some(why) = &self.list_fails {
                return Err(why.clone());
            }
            self.listed += 1;
            if self.listed > 1 {
                for late in self.late.drain(..) {
                    self.actors.insert(late, None);
                }
            }
            Ok(self.actors.keys().cloned().collect())
        }
        async fn delete_actor(&mut self, name: &str) -> Result<(), String> {
            match self.actors.get(name).cloned().flatten() {
                Some(why) => Err(why),
                None => {
                    self.actors.remove(name);
                    Ok(())
                }
            }
        }
        async fn templates(&mut self) -> Result<Vec<String>, String> {
            Ok(self.templates.keys().cloned().collect())
        }
        async fn delete_template(&mut self, name: &str) -> Result<(), String> {
            match self.templates.get(name).cloned().flatten() {
                Some(why) => Err(why),
                None => {
                    self.templates.remove(name);
                    Ok(())
                }
            }
        }
    }

    fn space(actors: &[(&str, Option<&str>)], templates: &[&str]) -> Space {
        Space {
            actors: actors
                .iter()
                .map(|(n, why)| (n.to_string(), why.map(str::to_string)))
                .collect(),
            templates: templates.iter().map(|n| (n.to_string(), None)).collect(),
            ..Space::default()
        }
    }

    /// A working and a sleeping agent, and their template, are all deleted,
    /// and the removal is complete.
    #[tokio::test]
    async fn an_atespace_is_emptied() {
        let mut s = space(&[("a-1", None), ("a-2-sleeping", None)], &["t-1"]);
        let removal = sweep(&mut s, "dot-agent-deck-k7m2q4xa", &[]).await;
        assert!(removal.complete(), "{removal:?}");
        assert_eq!(removal.deleted, 3);
        assert!(s.actors.is_empty() && s.templates.is_empty());
        assert!(removal.headline().contains("atespace is empty"));
    }

    /// A deletion Substrate refuses is left with its reason and the owner's
    /// command, and the templates stay; Remove again finishes it.
    #[tokio::test]
    async fn a_refused_deletion_is_left_and_remove_again_finishes() {
        let mut s = space(
            &[("a-1", Some("permission denied")), ("a-2", None)],
            &["t-1"],
        );
        let first = sweep(&mut s, "ns-a", &[]).await;
        assert!(!first.complete());
        assert_eq!(first.left.len(), 1, "{first:?}");
        assert_eq!(first.left[0].why, "permission denied");
        assert_eq!(
            first.left[0].command.as_deref(),
            Some("kubectl ate delete actor a-1 -a ns-a")
        );
        assert!(s.templates.contains_key("t-1"), "the template stays");
        s.actors.insert("a-1".into(), None);
        let again = sweep(&mut s, "ns-a", &[]).await;
        assert!(again.complete(), "{again:?}");
        assert!(s.actors.is_empty() && s.templates.is_empty());
    }

    /// A create with no answer counts as left even when the list is empty;
    /// once answered, its sandbox, appearing late, is deleted.
    #[tokio::test]
    async fn an_unanswered_create_is_left_until_answered() {
        let mut s = space(&[], &[]);
        s.late = vec!["a-late".into()];
        let first = sweep(&mut s, "ns-a", &["a-late".to_string()]).await;
        assert!(!first.complete(), "an empty list proves nothing");
        assert!(first.left[0].why.contains("has not answered"), "{first:?}");
        let again = sweep(&mut s, "ns-a", &[]).await;
        assert!(again.complete(), "{again:?}");
        assert_eq!(again.deleted, 1, "the late sandbox is deleted");
    }

    /// A list that fails leaves the atespace unchecked.
    #[tokio::test]
    async fn a_failed_list_is_not_complete() {
        let mut s = space(&[], &[]);
        s.list_fails = Some("unavailable".into());
        let removal = sweep(&mut s, "ns-a", &[]).await;
        assert!(!removal.complete());
        assert!(
            removal.left[0]
                .why
                .contains("could not be listed: unavailable")
        );
    }

    /// The marker survives in the state directory, and a removal begun
    /// refuses every create after it; a create begun before it is waited
    /// for, and reported when it stays unanswered. After a restart the note
    /// closes the gate again.
    #[tokio::test]
    async fn the_gate_refuses_creates_once_removing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!marked(dir.path()));
        let before = begin_create("a-before").unwrap();
        begin(dir.path()).unwrap();
        assert!(marked(dir.path()) && is_removing());
        assert_eq!(begin_create("a-after").unwrap_err(), BEING_REMOVED);
        let waiting = wait_for_creates(Duration::from_millis(50)).await;
        assert_eq!(waiting, vec!["a-before".to_string()]);
        let answered = tokio::spawn(wait_for_creates(Duration::from_secs(5)));
        drop(before);
        assert!(answered.await.unwrap().is_empty());

        // A restart: a new process starts with the gate open, finds the note
        // and refuses again, before any agent of the deck comes back.
        gate().removing = false;
        assert!(begin_create("a-restarted").is_ok());
        assert!(marked(dir.path()));
        resume();
        assert_eq!(begin_create("a-restarted").unwrap_err(), BEING_REMOVED);
        // Begun again, the note is kept as it was.
        begin(dir.path()).unwrap();
        assert!(wait_for_creates(Duration::from_millis(10)).await.is_empty());
        gate().removing = false;
    }
}
