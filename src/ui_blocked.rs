//! PRD #2662 M5a: the blocked hosts of the selected Substrate agent, opened
//! by the `blocked_hosts` key (default `b`): each host its network refused,
//! how many times and when last, and the allows. The desktop's list offers
//! the same allows with the same words (CLAUDE.md rule 22).

use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::agent_pty::BlockedView;
use crate::daemon_client::{ClientError, GatedQuery};
use crate::daemon_protocol::AllowScope;

/// How long an allow may take: the daemon rewrites the agent's policy in the
/// cluster, and for the deck every running agent's.
const ALLOW_TIMEOUT: Duration = Duration::from_secs(30);

/// The words of the two allows, as both clients show them.
pub const ALLOW_AGENT: &str = "Allow for this agent";
pub const ALLOW_DECK: &str = "Allow on this deck";

/// What the list says about the role allow, which is an edit of the
/// project's file rather than a press.
pub const ROLE_HINT: &str =
    "To allow it for the role, add it to the role's network in .dot-agent-deck.toml.";

/// What a key or a click asks of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Up,
    Down,
    AllowAgent,
    AllowDeck,
    Close,
}

/// The list's state while it is open.
pub(super) struct BlockedDialog {
    pub(super) pane_id: String,
    pub(super) agent_id: String,
    pub(super) hosts: Vec<BlockedView>,
    pub(super) selected: usize,
    /// What the last allow ended with, or that one is under way; `true`
    /// for a failure.
    pub(super) status: Option<(String, bool)>,
    pub(super) busy: bool,
    pub(super) link: Option<crate::embedded_pane::DaemonLink>,
    tx: mpsc::Sender<(String, AllowScope, Result<(), String>)>,
    rx: mpsc::Receiver<(String, AllowScope, Result<(), String>)>,
}

/// Open the list for `pane_id`'s agent, when it runs in Substrate.
pub(super) fn open(ui: &mut UiState, snapshot: &AppState, pane_id: &str) -> bool {
    let Some((agent_id, placement)) = snapshot.pane_placements.get(pane_id) else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    ui.blocked = Some(BlockedDialog {
        pane_id: pane_id.to_string(),
        agent_id: agent_id.clone(),
        hosts: placement.blocked.clone().unwrap_or_default(),
        selected: 0,
        status: None,
        busy: false,
        link: ui.substrate.link.clone(),
        tx,
        rx,
    });
    ui.mode = UiMode::BlockedHosts;
    true
}

/// Keep the list in step with the agent's placement, and apply the answers
/// that arrived since the last frame.
pub(super) fn drain(ui: &mut UiState, snapshot: &AppState) {
    let Some(dialog) = ui.blocked.as_mut() else {
        return;
    };
    if let Some((agent_id, placement)) = snapshot.pane_placements.get(&dialog.pane_id) {
        // Review R11-8: a pane restarted while the list is open runs a new
        // agent; an allow goes to the agent the pane runs now.
        dialog.agent_id.clone_from(agent_id);
        dialog.hosts = placement.blocked.clone().unwrap_or_default();
        dialog.selected = dialog.selected.min(dialog.hosts.len().saturating_sub(1));
    }
    while let Ok((host, scope, result)) = dialog.rx.try_recv() {
        dialog.busy = false;
        dialog.status = Some(match result {
            Ok(()) => {
                dialog.hosts.retain(|h| {
                    !crate::substrate::egress::allowed_by(std::slice::from_ref(&host), &h.host)
                });
                dialog.selected = dialog.selected.min(dialog.hosts.len().saturating_sub(1));
                (allowed_words(&host, scope), false)
            }
            Err(why) => (format!("{host} was not allowed: {why}"), true),
        });
    }
}

/// The sentence after a successful allow.
pub fn allowed_words(host: &str, scope: AllowScope) -> String {
    match scope {
        AllowScope::Agent => format!("{host} is allowed for this agent."),
        AllowScope::Deck => format!("{host} is allowed on this deck."),
    }
}

pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    let press = match key.code {
        KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('b') => Press::Close,
        KeyCode::Down | KeyCode::Char('j') => Press::Down,
        KeyCode::Up | KeyCode::Char('k') => Press::Up,
        KeyCode::Char('a') => Press::AllowAgent,
        KeyCode::Char('d') => Press::AllowDeck,
        _ => return Action::Continue,
    };
    Action::Blocked(press)
}

/// Do what `press` asks.
pub(super) fn press(ui: &mut UiState, press: Press) {
    let Some(dialog) = ui.blocked.as_mut() else {
        return;
    };
    let scope = match press {
        Press::Up => {
            dialog.selected = dialog.selected.saturating_sub(1);
            return;
        }
        Press::Down => {
            if dialog.selected + 1 < dialog.hosts.len() {
                dialog.selected += 1;
            }
            return;
        }
        Press::Close => {
            ui.blocked = None;
            if ui.mode == UiMode::BlockedHosts {
                ui.mode = UiMode::Normal;
            }
            return;
        }
        Press::AllowAgent => AllowScope::Agent,
        Press::AllowDeck => AllowScope::Deck,
    };
    if dialog.busy {
        return;
    }
    let Some(host) = dialog.hosts.get(dialog.selected).map(|h| h.host.clone()) else {
        return;
    };
    let Some(link) = dialog.link.clone() else {
        dialog.status = Some(("this TUI is not attached to a deck".to_string(), true));
        return;
    };
    dialog.busy = true;
    dialog.status = Some((format!("Allowing {host}…"), false));
    let tx = dialog.tx.clone();
    let agent = dialog.agent_id.clone();
    link.runtime.spawn(async move {
        let id = (scope == AllowScope::Agent).then_some(agent.as_str());
        let result = match tokio::time::timeout(
            ALLOW_TIMEOUT,
            link.client.allow_substrate_host(id, &host, scope),
        )
        .await
        {
            Ok(Ok(GatedQuery::Answered(_))) => Ok(()),
            Ok(Ok(GatedQuery::Unsupported)) => {
                Err("This deck's daemon cannot allow hosts: it is older than this TUI. Restart it on this version (dot-agent-deck daemon restart), then try again.".to_string())
            }
            Ok(Err(ClientError::Server(why))) => Err(why),
            Ok(Err(other)) => Err(other.to_string()),
            Err(_) => Err("the deck did not answer in time".to_string()),
        };
        let _ = tx.send((host, scope, result));
    });
}

/// How long ago `last` (Unix seconds) was, in a few characters.
pub fn ago(last: u64, now: u64) -> String {
    let secs = now.saturating_sub(last);
    match secs {
        0..=59 => format!("{secs}s ago"),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// The list's body, as text rows.
pub(super) fn body(dialog: &BlockedDialog, now: u64) -> Vec<(String, bool)> {
    let mut rows = Vec::new();
    if dialog.hosts.is_empty() {
        rows.push((
            "Nothing this agent looked up was blocked.".to_string(),
            false,
        ));
    }
    for (i, host) in dialog.hosts.iter().enumerate() {
        let times = if host.count == 1 {
            "1 time".to_string()
        } else {
            format!("{} times", host.count)
        };
        rows.push((
            format!(
                "{} {}  {times}, last {}",
                if i == dialog.selected { ">" } else { " " },
                host.host,
                ago(host.last, now)
            ),
            i == dialog.selected,
        ));
    }
    rows.push((String::new(), false));
    rows.push((ROLE_HINT.to_string(), false));
    rows
}

pub(super) fn render(frame: &mut Frame, area: Rect, dialog: &BlockedDialog) -> Vec<(Action, Rect)> {
    let popup_width = 76u16.min(area.width.saturating_sub(2));
    let width = usize::from(popup_width.saturating_sub(4));
    let body = body(dialog, crate::agent_host::dns::now());
    let status_rows = usize::from(dialog.status.is_some());
    let popup_height =
        (body.len() + status_rows + 2 + 2).min(usize::from(area.height.saturating_sub(2))) as u16;
    let x = (area.width.saturating_sub(popup_width)) / 2;
    let y = (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = Rect::new(x, y, popup_width, popup_height);
    frame.render_widget(Clear, popup_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Blocked hosts ")
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup_area);
    frame.render_widget(block, popup_area);
    let mut lines: Vec<Line> = body
        .into_iter()
        .map(|(text, selected)| {
            let text = truncate_with_ellipsis(&format!(" {text}"), width + 1);
            if selected {
                Line::styled(text, text_primary().add_modifier(Modifier::BOLD))
            } else {
                Line::styled(text, text_primary())
            }
        })
        .collect();
    if let Some((status, failed)) = &dialog.status {
        let style = if *failed {
            Style::default().fg(palette::status_color(&SessionStatus::Blocked))
        } else {
            text_primary()
        };
        lines.push(Line::styled(
            truncate_with_ellipsis(&format!(" {status}"), width + 1),
            style,
        ));
    }
    let body_height = inner.height.saturating_sub(2);
    frame.render_widget(
        Paragraph::new(lines),
        Rect::new(inner.x, inner.y, inner.width, body_height),
    );
    let can_allow = !dialog.hosts.is_empty() && !dialog.busy;
    let buttons = [
        Button::new(
            ALLOW_AGENT,
            "a",
            Action::Blocked(Press::AllowAgent),
            can_allow,
        ),
        Button::new(
            ALLOW_DECK,
            "d",
            Action::Blocked(Press::AllowDeck),
            can_allow,
        ),
        Button::new("Close", "Esc", Action::Blocked(Press::Close), true),
    ];
    let row = Rect {
        x: inner.x,
        y: inner.y + inner.height.saturating_sub(1),
        width: inner.width,
        height: 1,
    };
    render_modal_button_row(frame, &buttons, row, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(hosts: &[&str]) -> crate::agent_pty::PlacementView {
        crate::agent_pty::PlacementView {
            runs_in: crate::daemon_protocol::RunsIn::Substrate,
            atespace: None,
            actor: None,
            link: crate::agent_pty::LinkView::Connected,
            wake_error: None,
            blocked: Some(
                hosts
                    .iter()
                    .map(|h| BlockedView {
                        host: (*h).to_string(),
                        count: 1,
                        last: 0,
                    })
                    .collect(),
            ),
        }
    }

    /// Scenario: the Blocked hosts list is open for a Substrate pane when the pane restarts and runs a new agent (PRD #2662 M5a, review R11-8). The list follows the pane: it shows the new agent's blocked hosts, and an allow pressed now goes to the new agent rather than the one that ended.
    #[spec::spec("substrate/net/004")]
    #[test]
    fn net_004_the_open_list_follows_its_pane_to_a_restarted_agent() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements
            .insert("p".into(), ("1".into(), placement(&["pypi.org"])));
        assert!(open(&mut ui, &app, "p"));
        app.pane_placements
            .insert("p".into(), ("2".into(), placement(&["docs.rs"])));
        drain(&mut ui, &app);
        let dialog = ui.blocked.as_ref().expect("still open");
        assert_eq!(dialog.agent_id, "2");
        assert_eq!(dialog.hosts[0].host, "docs.rs");
    }
}
