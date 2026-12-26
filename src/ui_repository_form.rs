//! PRD #2662 M9a: New agent on a deck in a cluster (`Ctrl+N`). Such a deck
//! starts an agent from a git repository, at a size of its own, so this form
//! stands where the directory picker and the Mode row are on a deck on a
//! machine. The desktop's form asks the same things with the same words
//! (CLAUDE.md rule 22).

use std::time::Duration;

use super::*;
use crate::daemon_client::GatedQuery;
use crate::substrate::repository::RepositorySource;
use crate::substrate::settings::{SizeSettings, SubstrateSettingsView};

/// What pressing Start approves, as both clients say it.
pub const APPROVAL: &str = "The agent loads the repository's own settings, hooks included. Start \
     approves them on this deck, for later starts too.";

/// How long opening the form waits for the deck's sizes: the key press waits
/// on it. Without them the form still opens, naming no number.
const SIZES_TIMEOUT: Duration = Duration::from_millis(500);

const NO_REPOSITORY: &str =
    "Give the repository to clone, such as https://github.com/acme/widgets.";
const NO_COMMAND: &str = "Give the command that starts the agent, such as claude.";

/// PRD #2662 M9a review 1: why Start does nothing while [`APPROVAL`] is off
/// the screen, on the form's key row, which every height that shows Start
/// shows too.
pub const APPROVAL_HIDDEN: &str = "Make the terminal taller to read what Start approves";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Repository,
    Branch,
    Subdirectory,
    Cpu,
    Memory,
    Name,
    Command,
}

impl Field {
    const ALL: [Field; 7] = [
        Field::Repository,
        Field::Branch,
        Field::Subdirectory,
        Field::Cpu,
        Field::Memory,
        Field::Name,
        Field::Command,
    ];

    fn label(self) -> &'static str {
        match self {
            Field::Repository => "Repository",
            Field::Branch => "Branch",
            Field::Subdirectory => "Subdirectory",
            Field::Cpu => "CPU",
            Field::Memory => "Memory",
            Field::Name => "Name",
            Field::Command => "Command",
        }
    }

    /// The field `by` places on, around the ends.
    fn moved(self, by: usize) -> Field {
        let at = self as usize;
        Field::ALL[(at + by) % Field::ALL.len()]
    }
}

/// What a key or a click asks of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Focus(Field),
    Start,
    Cancel,
}

/// The form while it is open, and while the start it sent is under way: a
/// refused start comes back to it ([`refused`]).
pub(super) struct RepositoryForm {
    /// What is typed, in [`Field::ALL`]'s order.
    values: [String; 7],
    /// The deck's own CPU and memory, when it answered.
    sizes: [Option<String>; 2],
    focused: Field,
    /// Why Start did not start anything.
    refusal: Option<String>,
    /// Whether the last drawing showed all of [`APPROVAL`]: Start starts
    /// nothing until it did.
    approval_shown: std::cell::Cell<bool>,
}

impl RepositoryForm {
    fn new(command: String, settings: Option<&SubstrateSettingsView>) -> Self {
        let size = |key: &str| settings?.entry(key)?.value.clone();
        let mut form = Self {
            values: Default::default(),
            sizes: [size("size.cpu"), size("size.memory")],
            focused: Field::Repository,
            refusal: None,
            approval_shown: std::cell::Cell::new(false),
        };
        *form.value_mut(Field::Command) = command;
        form
    }

    fn value(&self, field: Field) -> &str {
        &self.values[field as usize]
    }

    fn value_mut(&mut self, field: Field) -> &mut String {
        &mut self.values[field as usize]
    }

    /// What stands in `field` beside what is typed there: what an empty one
    /// means, and where a size comes from.
    fn note(&self, field: Field) -> String {
        let typed = !self.value(field).trim().is_empty();
        let deck = |size: &Option<String>| match size {
            Some(size) => format!("{size}, the deck's default"),
            None => "the deck's default".to_string(),
        };
        match field {
            Field::Cpu | Field::Memory if typed => ", set here".to_string(),
            Field::Cpu => deck(&self.sizes[0]),
            Field::Memory => deck(&self.sizes[1]),
            _ if typed => String::new(),
            Field::Branch => "the repository's default branch".to_string(),
            Field::Subdirectory => "the top of the repository".to_string(),
            Field::Name => "the repository's name".to_string(),
            Field::Repository | Field::Command => String::new(),
        }
    }

    /// The start the form asks for, or what it still needs. What the deck
    /// takes as a repository or a size is the deck's to say.
    fn request(&self) -> Result<NewPaneRequest, &'static str> {
        let given = |field| {
            let value = self.value(field).trim();
            (!value.is_empty()).then(|| value.to_string())
        };
        let repository = RepositorySource {
            url: given(Field::Repository).ok_or(NO_REPOSITORY)?,
            branch: given(Field::Branch),
            subdirectory: given(Field::Subdirectory),
            ..Default::default()
        };
        let command = given(Field::Command).ok_or(NO_COMMAND)?;
        let size = SizeSettings {
            cpu: given(Field::Cpu),
            memory: given(Field::Memory),
        };
        Ok(NewPaneRequest {
            dir: PathBuf::new(),
            name: given(Field::Name)
                .or_else(|| repository.name())
                .unwrap_or_default(),
            command,
            orchestration_config: None,
            seed_prompt: None,
            authoring_kind: None,
            size: (size != SizeSettings::default()).then_some(size),
            repository: Some(repository),
        })
    }
}

/// Open the form on the attached deck.
pub(super) fn open(ui: &mut UiState) {
    let settings = ui.substrate.link.as_ref().and_then(|link| {
        let asked =
            async { tokio::time::timeout(SIZES_TIMEOUT, link.client.substrate_settings()).await };
        match link.runtime.block_on(asked) {
            Ok(Ok(GatedQuery::Answered(settings))) => Some(settings),
            _ => None,
        }
    });
    let command = form_seed_command(ui);
    ui.repository_form = Some(RepositoryForm::new(command, settings.as_ref()));
    ui.mode = UiMode::RepositoryForm;
}

/// The deck refused the start the form sent: show it again as it was, with
/// the reason. `false` when the start was not this form's.
pub(super) fn refused(ui: &mut UiState, why: &str) -> bool {
    let Some(form) = ui.repository_form.as_mut() else {
        return false;
    };
    form.refusal = Some(crate::untrusted_text::escape_control_and_bidi(
        &crate::untrusted_text::without_substrate_frame(why),
    ));
    ui.mode = UiMode::RepositoryForm;
    true
}

pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState) -> Action {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if key.code == KeyCode::Char('c') && ctrl {
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    let Some(form) = ui.repository_form.as_mut() else {
        ui.mode = UiMode::Normal;
        return Action::Continue;
    };
    let focused = form.focused;
    match key.code {
        KeyCode::Esc => return Action::Repository(Press::Cancel),
        KeyCode::Enter if focused == Field::Command => return Action::Repository(Press::Start),
        KeyCode::Tab | KeyCode::Down | KeyCode::Enter => form.focused = focused.moved(1),
        KeyCode::BackTab | KeyCode::Up => form.focused = focused.moved(Field::ALL.len() - 1),
        KeyCode::Char('u') if ctrl => form.value_mut(focused).clear(),
        KeyCode::Backspace => {
            form.value_mut(focused).pop();
        }
        KeyCode::Char(c) if !ctrl => form.value_mut(focused).push(c),
        _ => {}
    }
    Action::Continue
}

/// The first line of a paste, into the focused field.
pub(super) fn paste(ui: &mut UiState, text: &str) {
    if let Some(form) = ui.repository_form.as_mut() {
        let line = text.lines().next().unwrap_or_default();
        let field = form.focused;
        form.value_mut(field)
            .extend(line.chars().filter(|c| !c.is_control()));
    }
}

/// Do what `press` asks; the start to send, when it asks for one.
pub(super) fn press(ui: &mut UiState, press: Press) -> Option<Box<NewPaneRequest>> {
    let form = ui.repository_form.as_mut()?;
    match press {
        Press::Focus(field) => form.focused = field,
        Press::Cancel => {
            ui.repository_form = None;
            ui.mode = UiMode::Normal;
        }
        // What Start approves was not on the screen: the key row says why.
        Press::Start if !form.approval_shown.get() => {}
        Press::Start => match form.request() {
            Ok(request) => {
                form.refusal = None;
                ui.pending_last_command = record_candidate(&request.command);
                ui.mode = UiMode::Normal;
                return Some(Box::new(request));
            }
            Err(missing) => form.refusal = Some(missing.to_string()),
        },
    }
    None
}

/// Where a field's value starts, after ` Subdirectory: `.
const VALUE_AT: u16 = 15;

pub(super) fn render(frame: &mut Frame, area: Rect, form: &RepositoryForm) -> Vec<(Action, Rect)> {
    let width = 76u16.min(area.width.saturating_sub(2));
    let text_width = usize::from(width.saturating_sub(4));
    let mut below: Vec<Line> = blocked_view::wrap(APPROVAL, text_width)
        .into_iter()
        .map(|line| Line::styled(format!(" {line}"), text_primary()))
        .collect();
    let approval_rows = below.len() as u16;
    if let Some(why) = &form.refusal {
        below.push(Line::default());
        below.extend(blocked_view::wrap(why, text_width).into_iter().map(|line| {
            Line::styled(
                format!(" {line}"),
                Style::default().fg(palette::status_color(&SessionStatus::Blocked)),
            )
        }));
    }
    // The fields, a blank, the text below them, a blank, the buttons, the keys.
    let fields = Field::ALL.len() as u16;
    let height = fields + 1 + below.len() as u16 + 3 + 2;
    let popup = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height.min(area.height),
    );
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" New Agent ")
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let mut targets = Vec::new();
    let mut lines = Vec::new();
    // What of a value fits, with room for the cursor and a size's source.
    let room = usize::from(inner.width.saturating_sub(VALUE_AT + 12)).max(1);
    for (i, field) in Field::ALL.into_iter().enumerate() {
        let y = inner.y + i as u16;
        let focused = field == form.focused;
        let label = if focused {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            text_dim()
        };
        // The end of a long value, where the typing is.
        let typed = form.value(field);
        let value: String = typed
            .chars()
            .skip(typed.chars().count().saturating_sub(room))
            .collect();
        if y < inner.bottom() {
            targets.push((
                Action::Repository(Press::Focus(field)),
                Rect::new(inner.x, y, inner.width, 1),
            ));
            if focused {
                let at = unicode_width::UnicodeWidthStr::width(value.as_str()) as u16;
                frame.set_cursor_position(Position::new(inner.x + VALUE_AT + at, y));
            }
        }
        lines.push(Line::from(vec![
            Span::styled(format!(" {:<14}", format!("{}:", field.label())), label),
            Span::styled(value, text_primary()),
            Span::styled(form.note(field), text_dim()),
        ]));
    }
    lines.push(Line::default());
    lines.extend(below);
    // The buttons keep their row on a terminal too short for everything.
    let body = inner.height.saturating_sub(2);
    frame.render_widget(
        Paragraph::new(lines),
        Rect::new(inner.x, inner.y, inner.width, body),
    );
    targets.retain(|(_, row)| row.y < inner.y + body);
    // The fields, the blank under them, then the approval: all of it in the
    // body, or Start starts nothing.
    let shown = inner.height >= 2 && Field::ALL.len() as u16 + 1 + approval_rows <= body;
    form.approval_shown.set(shown);
    if inner.height >= 2 {
        let row = |from_end: u16| Rect {
            y: inner.bottom() - from_end,
            height: 1,
            ..inner
        };
        let buttons = [
            Button::new("Start", "", Action::Repository(Press::Start), shown),
            Button::new("Cancel", "", Action::Repository(Press::Cancel), true),
        ];
        targets.extend(render_modal_button_row(frame, &buttons, row(2), 1));
        let keys = if !shown {
            format!(" {APPROVAL_HIDDEN}  Esc: cancel")
        } else {
            let enter = if form.focused == Field::Command {
                "Enter: start"
            } else {
                "Enter: next"
            };
            format!(" Tab/↑↓: fields  {enter}  Ctrl+u: clear  Esc: cancel")
        };
        frame.render_widget(Paragraph::new(keys).style(text_primary()), row(1));
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substrate::settings::{SettingEntry, SettingSource};
    use spec::spec;

    fn settings() -> SubstrateSettingsView {
        let entry = |key: &str, value: &str| SettingEntry {
            key: key.to_string(),
            value: Some(value.to_string()),
            source: SettingSource::Default,
            description: String::new(),
        };
        SubstrateSettingsView {
            file: String::new(),
            entries: vec![entry("size.cpu", "2"), entry("size.memory", "4Gi")],
            problems: Vec::new(),
            being_removed: false,
        }
    }

    fn opened() -> UiState {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        ui.repository_form = Some(RepositoryForm::new("claude".into(), Some(&settings())));
        ui.mode = UiMode::RepositoryForm;
        // As the TUI does before any key reaches it.
        drawn(&ui, 100, 30);
        ui
    }

    /// What the keys make of the form, as the dispatcher applies them.
    fn keys(ui: &mut UiState, codes: &[KeyCode]) -> Option<Box<NewPaneRequest>> {
        let mut sent = None;
        for code in codes {
            match handle_key(KeyEvent::new(*code, KeyModifiers::NONE), ui) {
                Action::Repository(asked) => sent = press(ui, asked),
                Action::Continue => {}
                other => panic!("{other:?}"),
            }
        }
        sent
    }

    fn type_text(ui: &mut UiState, text: &str) {
        let codes: Vec<KeyCode> = text
            .chars()
            .map(|c| {
                if c == '\t' {
                    KeyCode::Tab
                } else {
                    KeyCode::Char(c)
                }
            })
            .collect();
        assert!(keys(ui, &codes).is_none());
    }

    fn drawn(ui: &UiState, width: u16, height: u16) -> (String, Vec<(Action, Rect)>) {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut targets = Vec::new();
        terminal
            .draw(|frame| {
                targets = render(frame, frame.area(), ui.repository_form.as_ref().unwrap());
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        (text, targets)
    }

    /// Scenario: open New agent on a deck in a cluster whose agents get 2 CPUs and 4Gi. The form asks for the repository, says what an empty branch and folder mean and that both numbers are the deck's, and what Start approves. A typed memory reads "set here".
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_the_form_says_where_a_size_comes_from_and_what_start_approves() {
        let mut ui = opened();
        let (text, _) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("repository_form", text);
        type_text(
            &mut ui,
            "https://github.com/acme/widgets\tfeature\tpackages/app\t\t16Gi",
        );
        let (text, _) = drawn(&ui, 100, 30);
        insta::assert_snapshot!("repository_form_filled", text);
    }

    /// Scenario: fill the form by typing, Tab and a paste, and press Enter on the last field. The start carries the repository, its branch and folder and the one number typed, and is called by its repository when no name was typed.
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_start_sends_what_was_typed() {
        let mut ui = opened();
        paste(&mut ui, " https://github.com/acme/widgets \nrm -rf");
        type_text(&mut ui, "\tfeature\tpackages/app\t\t16Gi\t\t");
        let sent = keys(&mut ui, &[KeyCode::Enter]).expect("starts");
        assert_eq!(
            sent.repository,
            Some(RepositorySource {
                url: "https://github.com/acme/widgets".into(),
                branch: Some("feature".into()),
                subdirectory: Some("packages/app".into()),
                ..Default::default()
            })
        );
        let size = SizeSettings {
            cpu: None,
            memory: Some("16Gi".into()),
        };
        assert_eq!(sent.size, Some(size));
        assert_eq!(
            (sent.name.as_str(), sent.command.as_str()),
            ("widgets", "claude")
        );
    }

    /// Scenario: press Start with no repository, then with no command. Nothing is sent, and the form says what is missing.
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_nothing_is_sent_without_a_repository_or_a_command() {
        let mut ui = opened();
        let start = |ui: &mut UiState| press(ui, Press::Start).is_some();
        assert!(!start(&mut ui));
        assert!(drawn(&ui, 100, 30).0.contains(NO_REPOSITORY));
        type_text(&mut ui, "https://github.com/acme/widgets");
        press(&mut ui, Press::Focus(Field::Command));
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        handle_key(ctrl_u, &mut ui);
        assert!(!start(&mut ui));
        assert!(drawn(&ui, 100, 30).0.contains(NO_COMMAND));
    }

    /// Scenario: the deck refuses a start. The form comes back with everything typed and the deck's reason, ready to be corrected; a refusal of some other start leaves it closed.
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_a_refused_start_comes_back_to_the_form() {
        let mut ui = opened();
        type_text(&mut ui, "http://github.com/acme/widgets");
        press(&mut ui, Press::Start).expect("sent");
        assert_eq!(ui.mode, UiMode::Normal);
        assert!(refused(&mut ui, "the repository must be an HTTPS URL"));
        assert_eq!(ui.mode, UiMode::RepositoryForm);
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains("http://github.com/acme/widgets"), "{text}");
        assert!(text.contains("must be an HTTPS URL"), "{text}");
        press(&mut ui, Press::Cancel);
        assert!(!refused(&mut ui, "another start"));
        assert_eq!(ui.mode, UiMode::Normal);
    }

    /// Scenario: draw the form on a terminal too short for all of it. Start and Cancel are still there, and no click target lies outside the form or over them.
    #[test]
    fn a_short_terminal_keeps_the_buttons() {
        let ui = opened();
        for height in 3..14 {
            let (text, targets) = drawn(&ui, 60, height);
            assert!(height < 4 || text.contains("[Start]"), "{height}\n{text}");
            for (action, rect) in &targets {
                assert!(rect.bottom() < height.max(1), "{action:?} {rect:?}");
            }
        }
    }

    /// Scenario: fill the form, then draw it at 76 columns on every height from 3 to 30 rows and press Enter on Command and Start. Wherever the sentence saying what Start approves is not all on the screen, Start is not offered, the key row says to make the terminal taller, and neither press starts anything; once it is all there, Enter starts.
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_a_short_terminal_does_not_start_without_showing_the_approval() {
        let filled = || {
            let mut ui = opened();
            type_text(&mut ui, "https://github.com/acme/widgets");
            press(&mut ui, Press::Focus(Field::Command));
            ui
        };
        let approval = APPROVAL.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut tall_enough = false;
        for height in 3..30 {
            for by_enter in [true, false] {
                let mut ui = filled();
                let (text, targets) = drawn(&ui, 76, height);
                let flat = text.replace('│', " ");
                let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
                let shown = flat.contains(&approval);
                let start_target = targets
                    .iter()
                    .any(|(action, _)| matches!(action, Action::Repository(Press::Start)));
                let started = if by_enter {
                    keys(&mut ui, &[KeyCode::Enter]).is_some()
                } else {
                    press(&mut ui, Press::Start).is_some()
                };
                assert_eq!(started, shown, "{height} {by_enter}\n{text}");
                assert!(shown || !start_target, "{height}\n{text}");
                if !shown && height >= 4 {
                    assert!(text.contains(APPROVAL_HIDDEN), "{height}\n{text}");
                }
                tall_enough |= shown;
            }
        }
        assert!(tall_enough, "a tall terminal starts");
    }
}
