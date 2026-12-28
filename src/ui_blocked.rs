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

/// How long ago `last` (Unix seconds) was, in a few characters.
fn ago(last: u64, now: u64) -> String {
    let secs = now.saturating_sub(last);
    match secs {
        0..=59 => format!("{secs}s ago"),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// How long an allow may take: the daemon rewrites the agent's policy in the
/// cluster, and for the deck every running agent's.
const ALLOW_TIMEOUT: Duration = Duration::from_secs(30);

/// The words of the two allows, as both clients show them.
pub const ALLOW_AGENT: &str = "Allow for this agent";
pub const ALLOW_DECK: &str = "Allow on this deck";

/// What an allow pressed with no host chosen says.
pub const CHOOSE_FIRST: &str = "Choose a site first.";

/// What a key or a click asks of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Up,
    Down,
    AllowAgent,
    AllowDeck,
    Close,
}

/// What an allow says, and the list shows, when the window is too short to
/// show the chosen host (PRD #2662 M9b review).
pub const TOO_SHORT: &str = "Make the window taller to see the chosen site.";

/// The list's state while it is open.
pub(super) struct BlockedDialog {
    pub(super) pane_id: String,
    pub(super) agent_id: String,
    pub(super) hosts: Vec<BlockedView>,
    /// Audit A12-1, A12-2: what the deck could not put in force for the
    /// agent's network ([`crate::agent_pty::PlacementView::network_note`]).
    pub(super) note: Option<String>,
    /// The host chosen, by name (Qodo 4896924963): the list is sorted by the
    /// latest refusal, so a row's number names another host from one frame to
    /// the next. `None` when nothing is chosen.
    pub(super) selected: Option<String>,
    /// What the last allow ended with, or that one is under way; `true`
    /// for a failure.
    pub(super) status: Option<(String, bool)>,
    pub(super) busy: bool,
    /// Whether the last frame showed the chosen host's row: a window too
    /// short for any row shows none, and an allow then asks for a taller one
    /// rather than allowing a host nobody can see (PRD #2662 M9b review).
    pub(super) chosen_shown: std::cell::Cell<bool>,
    pub(super) link: Option<crate::embedded_pane::DaemonLink>,
    tx: mpsc::Sender<(String, AllowScope, Result<(), String>)>,
    rx: mpsc::Receiver<(String, AllowScope, Result<(), String>)>,
}

impl BlockedDialog {
    /// The chosen host's row, while the list still has it.
    fn row(&self) -> Option<usize> {
        let chosen = self.selected.as_deref()?;
        self.hosts.iter().position(|h| h.host == chosen)
    }

    /// Drop a choice the list no longer has: the next allow asks for a new
    /// one rather than taking the row that moved up.
    fn settle_choice(&mut self) {
        if self.row().is_none() {
            self.selected = None;
        }
    }
}

/// Open the list for `pane_id`'s agent, when it runs in Substrate.
pub(super) fn open(ui: &mut UiState, snapshot: &AppState, pane_id: &str) -> bool {
    let Some((agent_id, placement)) = snapshot.pane_placements.get(pane_id) else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    let hosts = placement.blocked.clone().unwrap_or_default();
    ui.blocked = Some(BlockedDialog {
        pane_id: pane_id.to_string(),
        agent_id: agent_id.clone(),
        selected: hosts.first().map(|h| h.host.clone()),
        hosts,
        note: note_of(placement),
        status: None,
        busy: false,
        chosen_shown: std::cell::Cell::new(true),
        link: ui.substrate.link.clone(),
        tx,
        rx,
    });
    ui.mode = UiMode::BlockedHosts;
    true
}

/// The agent's network note as the list shows it: to a person, so Substrate's
/// words in it are shown without their frame.
fn note_of(placement: &crate::agent_pty::PlacementView) -> Option<String> {
    let note = placement.network_note.as_deref()?;
    Some(crate::untrusted_text::without_substrate_frame(note))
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
        if dialog.agent_id != *agent_id {
            dialog.agent_id.clone_from(agent_id);
            dialog.selected = None;
            // An allow's answer belongs to the agent it was sent for, as in
            // the desktop's list: a fresh channel leaves the old agent's
            // requests nowhere to answer, and its pending or last answer goes
            // with it, so the new agent's list neither shows nor waits on it.
            let (tx, rx) = mpsc::channel();
            dialog.tx = tx;
            dialog.rx = rx;
            dialog.busy = false;
            dialog.status = None;
        }
        dialog.hosts = placement.blocked.clone().unwrap_or_default();
        dialog.note = note_of(placement);
        dialog.settle_choice();
    }
    while let Ok((host, scope, result)) = dialog.rx.try_recv() {
        dialog.busy = false;
        dialog.status = Some(match result {
            Ok(()) => {
                dialog.hosts.retain(|h| {
                    !crate::substrate::egress::allowed_by(std::slice::from_ref(&host), &h.host)
                });
                dialog.settle_choice();
                (allowed_words(&host, scope), false)
            }
            Err(why) => {
                let why = crate::untrusted_text::without_substrate_frame(&why);
                (refused_words(&host, &why), true)
            }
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

/// The sentence after an allow that did not simply succeed. The deck's own
/// sentence about the host stands alone: it may say the host is still being
/// allowed, or was added to the deck's network and missed an agent, which "was
/// not allowed" would contradict.
pub fn refused_words(host: &str, why: &str) -> String {
    if why
        .strip_prefix(host)
        .is_some_and(|rest| rest.starts_with(' '))
    {
        why.to_string()
    } else {
        format!("{host} was not allowed: {why}")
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
            let row = dialog.row().map_or(0, |row| row.saturating_sub(1));
            dialog.selected = dialog.hosts.get(row).map(|h| h.host.clone());
            return;
        }
        Press::Down => {
            let row = dialog.row().map_or(0, |row| row + 1);
            let row = row.min(dialog.hosts.len().saturating_sub(1));
            dialog.selected = dialog.hosts.get(row).map(|h| h.host.clone());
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
    if dialog.row().is_some() && !dialog.chosen_shown.get() {
        dialog.status = Some((TOO_SHORT.to_string(), true));
        return;
    }
    let Some(host) = dialog.row().map(|row| dialog.hosts[row].host.clone()) else {
        if !dialog.hosts.is_empty() {
            dialog.status = Some((CHOOSE_FIRST.to_string(), true));
        }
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
            Ok(Ok(GatedQuery::Unsupported)) => Err(format!(
                "{}.",
                crate::substrate::cluster_deck::ONLY_IN_A_CLUSTER
            )),
            Ok(Err(ClientError::Server(why))) => Err(why),
            Ok(Err(other)) => Err(other.to_string()),
            Err(_) => Err("the deck did not answer in time".to_string()),
        };
        let _ = tx.send((host, scope, result));
    });
}

/// `text` in lines of at most `width` characters, broken between words (a
/// longer word gets a line of its own).
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The list's body, as text rows; the network note is
/// wrapped to `width`, the popup's text width (audit A13-6).
pub(super) fn body(dialog: &BlockedDialog, now: u64, width: usize) -> Vec<(String, bool)> {
    let mut rows = Vec::new();
    if let Some(note) = &dialog.note {
        rows.extend(wrap(note, width).into_iter().map(|line| (line, false)));
        rows.push((String::new(), false));
    }
    if dialog.hosts.is_empty() {
        rows.push((
            "Nothing this agent looked up was blocked.".to_string(),
            false,
        ));
    }
    let chosen = dialog.row();
    for (i, host) in dialog.hosts.iter().enumerate() {
        let times = if host.count == 1 {
            "1 time".to_string()
        } else {
            format!("{} times", host.count)
        };
        rows.push((
            format!(
                "{} {}  {times}, last {}",
                if Some(i) == chosen { ">" } else { " " },
                host.host,
                ago(host.last, now)
            ),
            Some(i) == chosen,
        ));
    }
    rows
}

pub(super) fn render(frame: &mut Frame, area: Rect, dialog: &BlockedDialog) -> Vec<(Action, Rect)> {
    let popup_width = 76u16.min(area.width.saturating_sub(2));
    let width = usize::from(popup_width.saturating_sub(4));
    let body = body(dialog, crate::agent_link::frame::unix_now(), width);
    // Wrapped like the note, so a refusal's reason is read whole.
    let status: Vec<(String, bool)> = dialog
        .status
        .iter()
        .flat_map(|(status, failed)| {
            std::iter::once(String::new())
                .chain(wrap(status, width))
                .map(|line| (line, *failed))
        })
        .collect();
    // Between the borders, over a blank row and the buttons. The answer to an
    // allow keeps its rows there and the list scrolls in the rest, which is
    // the chosen host's row at least whenever the window has a row to spare
    // (more than 6 rows); a shorter one shows no host, and says so.
    let room = usize::from(area.height.saturating_sub(2)).saturating_sub(4);
    let blank = usize::from(status.len() > room.saturating_sub(1));
    let status: Vec<(String, bool)> = status
        .into_iter()
        .skip(blank)
        .take(room.saturating_sub(1))
        .collect();
    let rows = body.len().min(room - status.len().min(room));
    let chosen = body.iter().position(|(_, selected)| *selected);
    let above = chosen.map_or(0, |row| (row + 1).saturating_sub(rows));
    let below = body.len() - rows - above;
    dialog
        .chosen_shown
        .set(chosen.is_some_and(|row| (above..above + rows).contains(&row)));
    let popup_height = (rows + status.len() + 4).min(usize::from(area.height)) as u16;
    let x = (area.width.saturating_sub(popup_width)) / 2;
    let y = (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = Rect::new(x, y, popup_width, popup_height);
    frame.render_widget(Clear, popup_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Blocked hosts ")
        .border_style(Style::default().fg(Color::Cyan));
    let more = |text| Line::styled(text, Style::default().fg(Color::Yellow)).right_aligned();
    let block = if above > 0 {
        block.title_top(more(" ↑ more "))
    } else {
        block
    };
    let block = if below > 0 {
        block.title_bottom(more(" ↓ more "))
    } else {
        block
    };
    let inner = block.inner(popup_area);
    frame.render_widget(block, popup_area);
    let mut lines: Vec<Line> = body
        .into_iter()
        .skip(above)
        .take(rows)
        .map(|(text, selected)| {
            let text = truncate_with_ellipsis(&format!(" {text}"), width + 1);
            if selected {
                Line::styled(text, text_primary().add_modifier(Modifier::BOLD))
            } else {
                Line::styled(text, text_primary())
            }
        })
        .collect();
    for (status, failed) in status {
        let style = if failed {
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
    if room == 0 && inner.height >= 2 {
        // The blank row over the buttons is all there is.
        lines = vec![Line::styled(
            truncate_with_ellipsis(&format!(" {TOO_SHORT}"), width + 1),
            Style::default().fg(palette::status_color(&SessionStatus::Blocked)),
        )];
    }
    frame.render_widget(
        Paragraph::new(lines),
        Rect::new(
            inner.x,
            inner.y,
            inner.width,
            if room == 0 {
                inner.height.saturating_sub(1)
            } else {
                body_height
            },
        ),
    );
    let can_allow = dialog.row().is_some() && !dialog.busy && dialog.chosen_shown.get();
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
            link: crate::agent_pty::LinkView::Connected,
            wake_error: None,
            start_error: None,
            start_again: false,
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
            network_note: None,
            restarted: None,
            kept: None,
            size: Default::default(),
        }
    }

    /// Scenario: a Substrate agent's network note quotes Substrate, in the frame the deck keeps for agents, and an allow is refused with such a reason. The list shows both as plain sentences, without the frame.
    #[spec::spec("substrate/net/005")]
    #[test]
    fn net_005_the_list_shows_substrate_s_reason_without_its_frame() {
        let why = crate::untrusted_text::mark_substrate_text("the quota is 10 rules");
        let mut noted = placement(&["pypi.org"]);
        noted.network_note = Some(format!("The network was not updated ({why})."));
        let plain = Some("The network was not updated (the quota is 10 rules).");
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements.insert("p".into(), ("1".into(), noted));
        assert!(open(&mut ui, &app, "p"));
        assert_eq!(ui.blocked.as_ref().unwrap().note.as_deref(), plain);
        let refused = ("pypi.org".to_string(), AllowScope::Agent, Err(why));
        ui.blocked.as_ref().unwrap().tx.send(refused).unwrap();
        drain(&mut ui, &app);
        let dialog = ui.blocked.as_ref().unwrap();
        assert_eq!(dialog.note.as_deref(), plain);
        assert_eq!(
            dialog.status,
            Some((
                "pypi.org was not allowed: the quota is 10 rules".to_string(),
                true
            ))
        );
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

    /// Scenario: Allow for this agent is pressed in a Substrate pane's Blocked hosts list, and before the deck answers, the pane restarts and runs a new agent (PRD #2662, reviewer-7). When the old agent's answer arrives, the list, now the new agent's, shows none of it: no "allowed for this agent", no "Allowing", and its allows can be pressed.
    #[spec::spec("substrate/net/004")]
    #[test]
    fn net_004_an_allow_answered_after_the_pane_restarted_is_not_shown() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements
            .insert("p".into(), ("1".into(), placement(&["pypi.org"])));
        assert!(open(&mut ui, &app, "p"));
        // What `press` does for Allow for this agent, short of the request:
        // the list waits, and the request holds the list's sender.
        let in_flight = {
            let dialog = ui.blocked.as_mut().unwrap();
            dialog.busy = true;
            dialog.status = Some(("Allowing pypi.org…".into(), false));
            dialog.tx.clone()
        };

        app.pane_placements
            .insert("p".into(), ("2".into(), placement(&["docs.rs"])));
        drain(&mut ui, &app);
        // The request for agent 1 answers now; the list may already have
        // stopped listening for it.
        let _ = in_flight.send(("pypi.org".into(), AllowScope::Agent, Ok(())));
        drain(&mut ui, &app);

        let dialog = ui.blocked.as_ref().expect("still open");
        assert_eq!(dialog.agent_id, "2");
        assert_eq!(dialog.status, None, "the old agent's answer is not shown");
        assert!(
            !dialog.busy,
            "the new agent's list does not wait on the old agent's allow"
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 24)).unwrap();
        terminal
            .draw(|frame| {
                render(frame, frame.area(), dialog);
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("docs.rs"), "{screen}");
        assert!(!screen.contains("pypi.org"), "{screen}");
        assert!(!screen.contains("Allowing"), "{screen}");
    }

    /// Scenario: a Substrate agent whose network the deck could not update has no blocked host (PRD #2662 M5a, audit A12-1). Its card's line reads `Network not updated`; opening its Blocked hosts list shows the deck's sentence, wrapped to the list, above "Nothing this agent looked up was blocked."; with a blocked host too, the card names the host and then the note.
    #[spec::spec("substrate/net/005")]
    #[test]
    fn net_005_the_list_says_why_the_agents_network_was_not_updated() {
        let note = "The deck's network changed (change 3) and this agent's network was not \
                    updated (the agent's network names 257 hosts). The deck tries again at its \
                    next network change.";
        let mut noted = placement(&[]);
        noted.network_note = Some(note.to_string());
        assert_eq!(noted.blocked_line().as_deref(), Some("Network not updated"));
        let mut both = placement(&["pypi.org"]);
        both.network_note = Some(note.to_string());
        assert_eq!(
            both.blocked_line().as_deref(),
            Some("Blocked: pypi.org · network not updated")
        );

        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements.insert("p".into(), ("1".into(), noted));
        assert!(open(&mut ui, &app, "p"));
        let dialog = ui.blocked.as_ref().expect("open");
        let backend = ratatui::backend::TestBackend::new(90, 20);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                render(frame, frame.area(), dialog);
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .chunks(90)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        let flat = screen.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("The deck's network changed (change 3) and this agent's network was not"),
            "{screen}"
        );
        assert!(flat.contains("next network change."), "{screen}");
        assert!(
            flat.contains("Nothing this agent looked up was blocked."),
            "{screen}"
        );
        assert!(
            flat.contains("updated (the agent's network names 257 hosts)"),
            "the note is wrapped, not cut: {screen}"
        );
    }

    /// Scenario: an allow in the Blocked hosts list is refused because the agent's list is full, then one answers that the host is still being allowed (PRD #2662 M5a). Each answer is shown whole, wrapped to the list, above the buttons; the refusal says the host was not allowed and why, and the deck's own sentence about the host is shown as it is, without "was not allowed" before it.
    #[spec::spec("substrate/net/005")]
    #[test]
    fn net_005_an_allows_answer_is_shown_whole() {
        let full = "the agent's network names 257 hosts, more than the 256 Substrate takes in one \
                    policy; shorten network.allow";
        let still = "docs.rs is still being allowed for agent 2: it is starting, or another change \
                     to its network is being written, and the allow goes on once that is done.";
        for (why, want) in [
            (full, format!("docs.rs was not allowed: {full}")),
            (still, still.to_string()),
        ] {
            let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
            let mut app = AppState::default();
            app.pane_placements
                .insert("p".into(), ("2".into(), placement(&["docs.rs"])));
            assert!(open(&mut ui, &app, "p"));
            let dialog = ui.blocked.as_ref().expect("open");
            dialog
                .tx
                .send(("docs.rs".into(), AllowScope::Agent, Err(why.into())))
                .unwrap();
            drain(&mut ui, &app);
            let dialog = ui.blocked.as_ref().expect("open");
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 24)).unwrap();
            terminal
                .draw(|frame| {
                    render(frame, frame.area(), dialog);
                })
                .unwrap();
            let rows: Vec<String> = terminal
                .backend()
                .buffer()
                .content()
                .chunks(90)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .collect();
            let screen = rows.join("\n");
            let flat = rows
                .iter()
                .map(|row| row.trim_matches(|c: char| c == '│' || c.is_whitespace()))
                .collect::<Vec<_>>()
                .join(" ");
            let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(flat.contains(&want), "shown whole: {screen}");
            assert_eq!(
                flat.matches("was not allowed").count(),
                want.matches("was not allowed").count(),
                "{screen}"
            );
            assert!(flat.contains("[Close Esc]"), "{screen}");
        }
    }

    /// Scenario: the same agent's Blocked hosts list is opened in a terminal 60 columns wide, narrower than the list at its widest (PRD #2662 M5a, audit A13-6). Every word of the deck's sentence is shown, wrapped to the narrower list, and no line of it is cut short.
    #[spec::spec("substrate/net/005")]
    #[test]
    fn net_005_the_note_wraps_to_a_narrow_terminal() {
        let note = "The deck's network changed (change 3) and this agent's network was not \
                    updated (the agent's network names 257 hosts, more than the 256 Substrate \
                    takes). The deck tries again at its next network change, the next agent \
                    start and this agent's restart; allow a host for this agent to reach it now.";
        let mut noted = placement(&[]);
        noted.network_note = Some(note.to_string());
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements.insert("p".into(), ("1".into(), noted));
        assert!(open(&mut ui, &app, "p"));
        let dialog = ui.blocked.as_ref().expect("open");
        let backend = ratatui::backend::TestBackend::new(60, 24);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                render(frame, frame.area(), dialog);
            })
            .unwrap();
        let rows: Vec<String> = terminal
            .backend()
            .buffer()
            .content()
            .chunks(60)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect();
        let screen = rows.join("\n");
        assert!(!screen.contains('…'), "no line is cut short: {screen}");
        let flat = rows
            .iter()
            .map(|row| row.trim_matches(|c: char| c == '│' || c.is_whitespace()))
            .collect::<Vec<_>>()
            .join(" ");
        let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(note),
            "every word is shown, in order: {screen}"
        );
    }

    /// Scenario: Allow for this agent is pressed in a pane's Blocked hosts list, the list is closed before the deck answers, and the same pane's list is opened again. The earlier opening's answer does not show in the new one, and its allows can be pressed.
    #[spec::spec("substrate/net/004")]
    #[test]
    fn net_004_an_allow_answered_after_the_list_was_reopened_is_not_shown() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements
            .insert("p".into(), ("1".into(), placement(&["pypi.org"])));
        assert!(open(&mut ui, &app, "p"));
        let in_flight = {
            let dialog = ui.blocked.as_mut().unwrap();
            dialog.busy = true;
            dialog.status = Some(("Allowing pypi.org…".into(), false));
            dialog.tx.clone()
        };
        press(&mut ui, Press::Close);
        assert!(open(&mut ui, &app, "p"));
        let _ = in_flight.send(("pypi.org".into(), AllowScope::Agent, Err("no".into())));
        drain(&mut ui, &app);
        let dialog = ui.blocked.as_ref().expect("open again");
        assert_eq!(dialog.status, None, "the earlier opening's answer is shown");
        assert!(!dialog.busy);
    }

    /// The list as a terminal of `size` shows it, row by row.
    fn shown_rows(ui: &UiState, size: (u16, u16)) -> Vec<String> {
        let dialog = ui.blocked.as_ref().expect("open");
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(size.0, size.1)).unwrap();
        terminal
            .draw(|frame| {
                render(frame, frame.area(), dialog);
            })
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(usize::from(size.0))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    /// Scenario: an agent in Substrate has 40 blocked hosts, more than an 80x24 terminal shows, and a note about its network. Down moves through the whole list and back Up: at every step the chosen host is on the screen with its mark, the list says when more hosts are above or below, and the buttons stay. An allow pressed at the far end is answered with a long refusal: the chosen host and the whole refusal are on the screen together, in a short terminal too.
    #[spec::spec("substrate/net/004")]
    #[test]
    fn net_004_the_chosen_host_and_the_answer_stay_in_view_in_a_long_list() {
        let hosts: Vec<String> = (0..40)
            .map(|n| format!("site-{n:02}.example.com"))
            .collect();
        let names: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let mut view = placement(&names);
        view.network_note = Some("The deck's network changed (change 3).".into());
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements.insert("p".into(), ("1".into(), view));
        assert!(open(&mut ui, &app, "p"));

        let in_view = |ui: &UiState, size: (u16, u16), n: usize| {
            let rows = shown_rows(ui, size);
            let screen = rows.join("\n");
            let marked: Vec<&String> = rows.iter().filter(|row| row.contains("> site-")).collect();
            assert_eq!(marked.len(), 1, "one chosen host in view at {n}: {screen}");
            assert!(marked[0].contains(&hosts[n]), "{n}: {screen}");
            // Narrower, the third button does not fit its row; Esc still closes.
            if size.0 >= 80 {
                assert!(screen.contains("[Close Esc]"), "{n}: {screen}");
            }
            screen
        };
        let top = in_view(&ui, (80, 24), 0);
        assert!(top.contains("The deck's network changed"), "{top}");
        assert!(top.contains("↓ more") && !top.contains("↑ more"), "{top}");
        for n in 1..40 {
            press(&mut ui, Press::Down);
            in_view(&ui, (80, 24), n);
        }
        let end = in_view(&ui, (80, 24), 39);
        assert!(end.contains("↑ more") && !end.contains("↓ more"), "{end}");

        let why = "the agent's network names 257 hosts, more than the 256 Substrate takes in one \
                   policy; shorten network.allow";
        let tx = ui.blocked.as_ref().unwrap().tx.clone();
        tx.send((hosts[39].clone(), AllowScope::Agent, Err(why.into())))
            .unwrap();
        drain(&mut ui, &app);
        for size in [(80, 24), (60, 12)] {
            let screen = in_view(&ui, size, 39);
            let flat = screen.replace('│', " ");
            let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                flat.contains(&format!("{} was not allowed: {why}", hosts[39])),
                "{screen}"
            );
        }
        for n in (0..39).rev() {
            press(&mut ui, Press::Up);
            in_view(&ui, (80, 24), n);
        }
    }

    /// Scenario: the Blocked hosts list is open with a site chosen in a window 6 rows high, too short to show any site. It says the window is too small, its allow buttons are dimmed, and pressing a or d allows nothing and says the same; in a window one row taller the chosen site is shown and a allows it.
    #[spec::spec("substrate/net/004")]
    #[test]
    fn net_004_a_window_too_short_to_show_the_chosen_site_allows_nothing() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        app.pane_placements.insert(
            "p".into(),
            ("1".into(), placement(&["pypi.org", "crates.io"])),
        );
        assert!(open(&mut ui, &app, "p"));
        press(&mut ui, Press::Down);
        for height in [5, 6] {
            let screen = shown_rows(&ui, (80, height)).join("\n");
            assert!(screen.contains(TOO_SHORT), "{height}: {screen}");
            assert!(!screen.contains("pypi.org"), "{screen}");
            for allow in [Press::AllowAgent, Press::AllowDeck] {
                press(&mut ui, allow);
                let dialog = ui.blocked.as_ref().unwrap();
                assert!(!dialog.busy, "nothing was asked of the deck");
                assert_eq!(dialog.status, Some((TOO_SHORT.to_string(), true)));
            }
        }
        let screen = shown_rows(&ui, (80, 7)).join("\n");
        assert!(
            screen.contains("> pypi.org") || screen.contains("> crates.io"),
            "{screen}"
        );
        press(&mut ui, Press::AllowAgent);
        let dialog = ui.blocked.as_ref().unwrap();
        assert_ne!(dialog.status, Some((TOO_SHORT.to_string(), true)));
    }

    fn placed_at(hosts: &[(&str, u64)]) -> crate::agent_pty::PlacementView {
        let mut view = placement(&[]);
        view.blocked = Some(
            hosts
                .iter()
                .map(|(host, last)| BlockedView {
                    host: (*host).to_string(),
                    count: 1,
                    last: *last,
                })
                .collect(),
        );
        view
    }

    /// The row the list marks as chosen, if any.
    fn marked(ui: &UiState) -> Option<String> {
        let dialog = ui.blocked.as_ref().expect("open");
        body(dialog, 100, 70)
            .into_iter()
            .find(|(_, selected)| *selected)
            .map(|(row, _)| row)
    }

    /// Scenario: the Blocked hosts list is open with docs.rs chosen when the agent looks up evil.example.com, which the deck lists first (Qodo 4896924963). docs.rs stays the chosen row, so the next allow is for it. When docs.rs leaves the list, no row is chosen and an allow says to choose one first rather than taking the row that moved up; choosing again works. A list that follows its pane to a restarted agent starts with nothing chosen.
    #[spec::spec("substrate/net/004")]
    #[test]
    fn net_004_the_choice_is_a_host_not_a_row() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut app = AppState::default();
        let mut show = |ui: &mut UiState, agent: &str, hosts: &[(&str, u64)]| {
            app.pane_placements
                .insert("p".into(), (agent.into(), placed_at(hosts)));
            if ui.blocked.is_none() {
                assert!(open(ui, &app, "p"));
            }
            drain(ui, &app);
        };
        show(&mut ui, "1", &[("docs.rs", 20), ("pypi.org", 10)]);
        assert!(marked(&ui).unwrap().contains("docs.rs"));
        show(
            &mut ui,
            "1",
            &[("evil.example.com", 30), ("docs.rs", 20), ("pypi.org", 10)],
        );
        assert!(
            marked(&ui).unwrap().contains("docs.rs"),
            "{:?}",
            marked(&ui)
        );

        show(&mut ui, "1", &[("evil.example.com", 30), ("pypi.org", 10)]);
        assert_eq!(
            marked(&ui),
            None,
            "the choice is not handed to another host"
        );
        press(&mut ui, Press::AllowDeck);
        let dialog = ui.blocked.as_ref().expect("open");
        assert!(!dialog.busy);
        assert_eq!(dialog.status, Some((CHOOSE_FIRST.to_string(), true)));
        press(&mut ui, Press::Down);
        assert!(marked(&ui).unwrap().contains("evil.example.com"));
        press(&mut ui, Press::Down);
        assert!(marked(&ui).unwrap().contains("pypi.org"));
        press(&mut ui, Press::Up);
        assert!(marked(&ui).unwrap().contains("evil.example.com"));

        show(&mut ui, "2", &[("evil.example.com", 30)]);
        assert_eq!(
            marked(&ui),
            None,
            "another agent's choice is not carried over"
        );
    }
}
