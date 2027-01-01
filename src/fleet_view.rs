//! PRD #2557: the component catalog of the Brief (PRD #3014; the fleet view
//! before it, whose name the wire and this module keep), and the check every view
//! passes before the daemon keeps it.
//!
//! An agent composes its Brief as a JSON array of A2UI v1.0
//! messages (`createSurface`, `updateComponents`, `updateDataModel`) over the
//! deck's own catalog, the round-3 catalog of the PRD's mock-ups. This module
//! is that catalog's one source: the text `dot-agent-deck brief catalog`
//! prints ([`catalog_text`]), its machine-readable form ([`catalog_json`]) and
//! the validator ([`validate_view`]) all read the same definitions
//! ([`COMPONENTS`]). Pure data: no I/O, no daemon state.
//!
//! What the validator refuses, each with the component id (or the message
//! index) and the reason in plain words: a message that is not one of the
//! three types or not version `1.0`; a `catalogId` that is not
//! [`CATALOG_ID`]; a component type outside the catalog; a property the
//! component does not have, one it needs and lacks, or one of the wrong type
//! or out of its range; a duplicate id; a child id that names no component;
//! a cycle; a component not reachable from `root`; a PromptButton placeholder
//! no input binds; a data-model value for a path no input binds; a home
//! directory path; and anything past the size limits ([`MAX_VIEW_BYTES`],
//! [`MAX_COMPONENTS`] and the per-property bounds).
//!
//! A2UI's bound values (`{"@path": …}`) are not part of this catalog: every
//! property is a literal, so a bound value is refused as the wrong type.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use serde_json::Value;

/// The catalog id a view's `createSurface` names.
pub const CATALOG_ID: &str = "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json";

/// Issue #2616: the catalog version a request that names none asks for, and
/// the one `dot-agent-deck brief catalog` prints without
/// `--catalog-version`: the round-3 catalog.
pub const CATALOG_VERSION_FIRST: u32 = 1;

/// Issue #2616: the newest catalog version this build knows. Version 2 is
/// version 1 plus `Item`; version 3 (PRD #2737) is version 2 plus
/// `HtmlPage`, a page the dispatcher designs in HTML; version 4 (PRD #3038) is
/// version 3 plus `ScriptPage`, such a page with scripts of its own. A view is
/// validated against the version the deck asked its dispatcher for; the
/// `catalogId` a view names is the same for every version.
pub const CATALOG_VERSION_LATEST: u32 = 4;

/// PRD #2737: the first catalog version with `HtmlPage`.
pub const CATALOG_VERSION_HTML: u32 = 3;

/// PRD #3038: the first catalog version with `ScriptPage`, and the first that
/// refuses an `HtmlPage` with scripts, which no version runs.
pub const CATALOG_VERSION_SCRIPTS: u32 = 4;

/// The component of a page without scripts.
pub const HTML_PAGE: &str = "HtmlPage";

/// PRD #3038: the component of a page that runs scripts of its own. A
/// component and not a property of [`HTML_PAGE`], so an app from before it says
/// that it needs a newer version instead of drawing a form that does nothing.
pub const SCRIPT_PAGE: &str = "ScriptPage";

/// Whether component type `name` is a page the agent designs in HTML.
pub fn is_page(name: &str) -> bool {
    matches!(name, HTML_PAGE | SCRIPT_PAGE)
}

/// PRD #2737: the largest page's `html`, in bytes of UTF-8.
pub const MAX_HTML_BYTES: usize = 128 * 1024;

/// PRD #2737: the longest `id` and `data-fleet-decision` a page's prompt button
/// may have, in characters. A client keeps both with each press, whole, since
/// one that was cut could read as another button's or question's, so a page
/// with a longer one is refused. The desktop's `FLEET_PAGE_MAX_DECISION` is the
/// same number.
pub const MAX_BUTTON_NAME_CHARS: usize = 256;

/// Whether this build knows catalog version `version`.
pub fn known_catalog_version(version: u32) -> bool {
    (CATALOG_VERSION_FIRST..=CATALOG_VERSION_LATEST).contains(&version)
}

/// The A2UI message version every message carries.
pub const A2UI_VERSION: &str = "1.0";

/// The data-model path a view sets to when it was composed.
pub const COMPOSED_AT_PATH: &str = "/composedAt";

/// The largest view accepted, in bytes of JSON.
pub const MAX_VIEW_BYTES: usize = 256 * 1024;

/// The most components a view holds.
pub const MAX_COMPONENTS: usize = 500;

/// The most messages a view holds.
pub const MAX_MESSAGES: usize = 64;

/// The longest component id, in characters.
pub const MAX_ID_CHARS: usize = 64;

/// The longest data-model path, in characters.
pub const MAX_PATH_CHARS: usize = 64;

/// The longest text a `Text` or a `PromptButton` carries, in characters.
pub const MAX_TEXT_CHARS: usize = 2000;

/// The longest short string (a label, a title, an option, a chip), in
/// characters.
pub const MAX_SHORT_CHARS: usize = 200;

/// The most children a container names.
pub const MAX_CHILDREN: usize = 200;

/// How many levels below `root` a component may sit: `root` is level 0, its
/// children level 1. The desktop draws no deeper (`FLEET_LIMITS.depth`), so
/// the deck refuses a deeper view rather than accept one whose bottom would
/// not be drawn (round 4 of the 2026-11-28 review, finding C).
pub const MAX_DEPTH: usize = 32;

/// The most options a `ChoicePicker` offers.
pub const MAX_OPTIONS: usize = 50;

/// The most points a `Chart` draws.
pub const MAX_CHART_POINTS: usize = 50;

/// The most items a `Timeline` lists.
pub const MAX_TIMELINE_ITEMS: usize = 200;

/// The longest text a fleet-view control may send once its placeholders are
/// filled, in characters: the template's bound plus what the user picked or
/// typed.
pub const MAX_SENT_TEXT_CHARS: usize = 4000;

/// The most refusals one check reports; past that it says how many more.
pub const MAX_REPORTED_REFUSALS: usize = 50;

/// The tones a `tone` property takes.
pub const TONES: &[&str] = &["default", "muted", "info", "attention", "danger", "ok"];

/// The icons an `Icon` draws.
pub const ICONS: &[&str] = &[
    "bell", "alert", "check", "clock", "merge", "pause", "question", "terminal", "flask",
    "package", "eye", "pin", "play", "x",
];

/// The `kind`s a `DeckRef` names. `main-ci` is the deck-checked CI of a
/// repository's default branch.
pub const DECK_REF_KINDS: &[&str] = &["pull_request", "issue", "main-ci"];

/// Which section of the catalog a component is listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// PRD #2737: the page the dispatcher designs (catalog version 3).
    Page,
    LayoutAndText,
    Pictures,
    DeckChecked,
    AskingTheUser,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Section::Page => "A page you design",
            Section::LayoutAndText => "Layout and text",
            Section::Pictures => "Pictures",
            Section::DeckChecked => "Things the deck checks itself",
            Section::AskingTheUser => "Asking the user",
        }
    }

    fn intro(self) -> &'static str {
        match self {
            Section::Page => {
                "Design the page freely in HTML by default: you know what the user needs from this situation, and the deck decides no layout. The components below stay available beside it."
            }
            Section::LayoutAndText => "",
            Section::Pictures => "Use a picture where it says something faster than words.",
            Section::DeckChecked => {
                "Put pull request, issue, CI and agent state here rather than in your own words: the deck checks it itself and the user trusts the deck's check."
            }
            Section::AskingTheUser => {
                "Every control ends in text sent back to you, the agent that composed this page, whatever its `agent` says. The user sees exactly that text before it goes."
            }
        }
    }

    const ALL: [Section; 5] = [
        Section::Page,
        Section::LayoutAndText,
        Section::Pictures,
        Section::DeckChecked,
        Section::AskingTheUser,
    ];
}

/// The type of one property's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropType {
    /// A string of at most this many characters.
    Text(usize),
    /// One of these strings.
    OneOf(&'static [&'static str]),
    Bool,
    /// A finite number.
    Number,
    /// A whole number of at least 1.
    PositiveInteger,
    /// A string or a finite number, shown as written.
    TextOrNumber,
    /// A list of component ids.
    Children,
    /// The id of one component, drawn where this property says (issue
    /// #2616: an `Item`'s `reference`).
    ChildId,
    /// A data-model path such as `/toClose`.
    Path,
    /// A list of strings, each at most [`MAX_SHORT_CHARS`].
    Options,
    /// An `owner/name` repository.
    Repo,
    /// `[{"label", "value", "tone"}]`.
    ChartData,
    /// `[{"time", "text", "tone"}]`.
    TimelineItems,
    /// PRD #2737: an HTML document of at most this many bytes of UTF-8,
    /// holding more than whitespace.
    Html(usize),
}

impl PropType {
    fn describe(self) -> String {
        match self {
            PropType::Text(max) => format!("text, at most {max} characters"),
            PropType::OneOf(values) => format!("one of {}", or_list(values)),
            PropType::Bool => "true or false".into(),
            PropType::Number => "a number".into(),
            PropType::PositiveInteger => "a whole number".into(),
            PropType::TextOrNumber => "a number or short text".into(),
            PropType::Children => format!("a list of component ids, at most {MAX_CHILDREN}"),
            PropType::ChildId => "the id of one component".into(),
            PropType::Path => "a path such as `/toClose`".into(),
            PropType::Options => format!("a list of strings, at most {MAX_OPTIONS}"),
            PropType::Repo => "`owner/name`".into(),
            PropType::ChartData => format!(
                "a list of `{{\"label\", \"value\", \"tone\"}}`, at most {MAX_CHART_POINTS}"
            ),
            PropType::TimelineItems => format!(
                "a list of `{{\"time\", \"text\", \"tone\"}}`, at most {MAX_TIMELINE_ITEMS}"
            ),
            PropType::Html(max) => format!(
                "an HTML document, at most {max} bytes ({} KiB) of UTF-8",
                max / 1024
            ),
        }
    }

    fn json_name(self) -> &'static str {
        match self {
            PropType::Text(_) => "text",
            PropType::OneOf(_) => "enum",
            PropType::Bool => "boolean",
            PropType::Number => "number",
            PropType::PositiveInteger => "integer",
            PropType::TextOrNumber => "text_or_number",
            PropType::Children => "children",
            PropType::ChildId => "child_id",
            PropType::Path => "path",
            PropType::Options => "options",
            PropType::Repo => "repo",
            PropType::ChartData => "chart_data",
            PropType::TimelineItems => "timeline_items",
            PropType::Html(_) => "html",
        }
    }
}

/// One property of a component.
#[derive(Debug, Clone, Copy)]
pub struct PropDef {
    pub name: &'static str,
    pub ty: PropType,
    pub required: bool,
    /// What it means, when the name and type do not say it.
    pub doc: &'static str,
}

const fn prop(name: &'static str, ty: PropType, doc: &'static str) -> PropDef {
    PropDef {
        name,
        ty,
        required: false,
        doc,
    }
}

const fn required(name: &'static str, ty: PropType, doc: &'static str) -> PropDef {
    PropDef {
        name,
        ty,
        required: true,
        doc,
    }
}

const TONE: PropDef = prop("tone", PropType::OneOf(TONES), "");
const CHILDREN: PropDef = prop("children", PropType::Children, "");
const GAP: PropDef = prop("gap", PropType::OneOf(&["s", "m", "l"]), "default `m`");

/// One component of the catalog.
#[derive(Debug, Clone, Copy)]
pub struct ComponentDef {
    pub name: &'static str,
    pub section: Section,
    pub props: &'static [PropDef],
    /// What it draws: the catalog's description.
    pub draws: &'static str,
    /// The first catalog version that has it (issue #2616).
    pub since: u32,
}

impl ComponentDef {
    fn is_container(&self) -> bool {
        self.props
            .iter()
            .any(|p| matches!(p.ty, PropType::Children | PropType::ChildId))
    }

    /// The component ids `c` (a component of this type) names as its
    /// children, in the order its properties list them: every list of
    /// children and every single child id. Values of the wrong type name
    /// nothing; the validator refuses them on their own.
    pub fn child_ids<'a>(&self, c: &'a serde_json::Map<String, Value>) -> Vec<&'a str> {
        let mut ids = Vec::new();
        for p in self.props {
            match (p.ty, c.get(p.name)) {
                (PropType::Children, Some(Value::Array(items))) => {
                    ids.extend(items.iter().filter_map(Value::as_str))
                }
                (PropType::ChildId, Some(Value::String(id))) => ids.push(id.as_str()),
                _ => {}
            }
        }
        ids
    }

    /// Whether catalog version `version` has this component.
    pub fn in_version(&self, version: u32) -> bool {
        self.since <= version
    }

    fn prop(&self, name: &str) -> Option<&PropDef> {
        self.props.iter().find(|p| p.name == name)
    }

    /// Whether this component takes a property called `name`: one of its
    /// own, or `weight`, which every component takes. The desktop drops a
    /// property for which this is false rather than refusing the view, so a
    /// view composed against a newer catalog still draws (issue #2616).
    pub fn takes(&self, name: &str) -> bool {
        name == WEIGHT.name || self.prop(name).is_some()
    }

    /// Whether `name` is a property binding a data-model path.
    pub fn is_path_prop(&self, name: &str) -> bool {
        self.prop(name).is_some_and(|p| p.ty == PropType::Path)
    }
}

/// The round-3 catalog, plus the deck-checked default-branch CI as a
/// `DeckRef` of kind `main-ci`.
pub const COMPONENTS: &[ComponentDef] = &[
    ComponentDef {
        name: SCRIPT_PAGE,
        section: Section::Page,
        since: CATALOG_VERSION_SCRIPTS,
        props: &[required(
            "html",
            PropType::Html(MAX_HTML_BYTES),
            "a whole document you design in HTML, CSS and JavaScript",
        )],
        draws: "A page you design that runs its own scripts, offline and sandboxed, in the place your Brief tab has left. Send it alone under `root`: anything beside it takes room from it.",
    },
    ComponentDef {
        name: HTML_PAGE,
        section: Section::Page,
        since: CATALOG_VERSION_HTML,
        props: &[required(
            "html",
            PropType::Html(MAX_HTML_BYTES),
            "a whole document you design in HTML and CSS; no script of yours runs in it",
        )],
        draws: "A page you design in HTML and CSS, drawn in a sandboxed frame in your Brief tab, with the deck's header above it. Buttons act through the attributes described under \"Page buttons\".",
    },
    ComponentDef {
        name: "Text",
        section: Section::LayoutAndText,
        since: 1,
        props: &[
            required("text", PropType::Text(MAX_TEXT_CHARS), ""),
            prop(
                "variant",
                PropType::OneOf(&["h1", "h2", "h3", "body", "caption", "quote"]),
                "default `body`",
            ),
            TONE,
        ],
        draws: "A run of text. Backticked spans are drawn as code; no other markup.",
    },
    ComponentDef {
        name: "Column",
        section: Section::LayoutAndText,
        since: 1,
        props: &[CHILDREN, GAP],
        draws: "Children top to bottom.",
    },
    ComponentDef {
        name: "Row",
        section: Section::LayoutAndText,
        since: 1,
        props: &[
            CHILDREN,
            GAP,
            prop(
                "align",
                PropType::OneOf(&["start", "center", "end"]),
                "default `center`",
            ),
            prop("wrap", PropType::Bool, "default true"),
        ],
        draws: "Children side by side.",
    },
    ComponentDef {
        name: "List",
        section: Section::LayoutAndText,
        since: 1,
        props: &[
            CHILDREN,
            prop(
                "direction",
                PropType::OneOf(&["vertical", "horizontal"]),
                "default `vertical`",
            ),
        ],
        draws: "Items with separators between them.",
    },
    ComponentDef {
        name: "Card",
        section: Section::LayoutAndText,
        since: 1,
        props: &[CHILDREN, TONE],
        draws: "A bordered panel; a tone colours its edge. `muted` is a borderless, sunken panel.",
    },
    ComponentDef {
        name: "Divider",
        section: Section::LayoutAndText,
        since: 1,
        props: &[],
        draws: "A horizontal rule.",
    },
    ComponentDef {
        name: "Icon",
        section: Section::LayoutAndText,
        since: 1,
        props: &[required("name", PropType::OneOf(ICONS), "")],
        draws: "A small icon, inline.",
    },
    ComponentDef {
        name: "Stat",
        section: Section::Pictures,
        since: 1,
        props: &[
            required("value", PropType::TextOrNumber, ""),
            required("label", PropType::Text(MAX_SHORT_CHARS), ""),
            TONE,
        ],
        draws: "A number or short value, large, with a label under it.",
    },
    ComponentDef {
        name: "Chip",
        section: Section::Pictures,
        since: 1,
        props: &[required("text", PropType::Text(MAX_SHORT_CHARS), ""), TONE],
        draws: "A small coloured label, such as \"blocked\" or \"needs you\".",
    },
    ComponentDef {
        name: "Progress",
        section: Section::Pictures,
        since: 1,
        props: &[
            required("value", PropType::Number, ""),
            required("max", PropType::Number, "greater than 0"),
            prop("label", PropType::Text(MAX_SHORT_CHARS), ""),
            TONE,
        ],
        draws: "A progress bar with its label and \"value of max\".",
    },
    ComponentDef {
        name: "Chart",
        section: Section::Pictures,
        since: 1,
        props: &[
            required("kind", PropType::OneOf(&["bar", "donut"]), ""),
            prop("title", PropType::Text(MAX_SHORT_CHARS), ""),
            required("data", PropType::ChartData, ""),
        ],
        draws: "A small bar chart or donut from the numbers given.",
    },
    ComponentDef {
        name: "Board",
        section: Section::Pictures,
        since: 1,
        props: &[prop("children", PropType::Children, "ids of `Lane`s only")],
        draws: "Lanes side by side, like a kanban board.",
    },
    ComponentDef {
        name: "Lane",
        section: Section::Pictures,
        since: 1,
        props: &[
            required("title", PropType::Text(MAX_SHORT_CHARS), ""),
            TONE,
            CHILDREN,
        ],
        draws: "One column of a Board, with its title and a count of its children.",
    },
    ComponentDef {
        name: "Timeline",
        section: Section::Pictures,
        since: 1,
        props: &[required("items", PropType::TimelineItems, "")],
        draws: "Events in order, with a time and a dot coloured by tone.",
    },
    ComponentDef {
        name: "DeckRef",
        section: Section::DeckChecked,
        since: 1,
        props: &[
            required("kind", PropType::OneOf(DECK_REF_KINDS), ""),
            prop(
                "number",
                PropType::PositiveInteger,
                "required for `pull_request` and `issue`; not for `main-ci`",
            ),
            prop(
                "repo",
                PropType::Repo,
                "default: the repository of your own folder",
            ),
            prop(
                "detail",
                PropType::OneOf(&["badge", "status", "full"]),
                "default `full`",
            ),
        ],
        draws: "The deck's badge for a pull request, an issue, or (`main-ci`) the CI of a repository's default branch. `status` adds the deck's own verdict as a coloured chip: for a pull request \"ready to merge\" (approved, CI green, no conflict), \"needs review\", \"needs a person\" (a label such as `needs-human-eye`), \"changes requested\", \"CI failing\", \"CI running\", \"conflicts with main\", \"draft\", \"merged\" or \"closed\"; for an issue \"open\" or \"closed\"; for `main-ci` passing, failing or running. `full` adds the review and CI details too.",
    },
    ComponentDef {
        name: "AgentRef",
        section: Section::DeckChecked,
        since: 1,
        props: &[
            required(
                "agent",
                PropType::Text(MAX_SHORT_CHARS),
                "the agent's name as the deck shows it",
            ),
            prop(
                "detail",
                PropType::OneOf(&["name", "full"]),
                "default `full`",
            ),
        ],
        draws: "The agent's name and its live status. `full` adds the tool it is running.",
    },
    ComponentDef {
        name: "Item",
        section: Section::DeckChecked,
        since: 2,
        props: &[
            required(
                "reference",
                PropType::ChildId,
                "the id of a `DeckRef` or `AgentRef`: what this item is about",
            ),
            required(
                "summary",
                PropType::Text(MAX_SHORT_CHARS),
                "what it is and why it is in the view",
            ),
            prop(
                "recommendation",
                PropType::Text(MAX_TEXT_CHARS),
                "what you recommend the user do",
            ),
            prop(
                "actions",
                PropType::Children,
                "ids of `PromptButton`s only: the next actions, drawn on the item",
            ),
            prop(
                "details",
                PropType::Children,
                "ids of any components, drawn when the user expands the item; collapsed at first",
            ),
        ],
        draws: "One thing that needs the user, in one place: the deck-checked reference it is about, your summary and recommendation, the buttons that act on it, and details the user can expand. Use one `Item` per pull request, issue, CI run or agent rather than a list of references with one picker below them.",
    },
    ComponentDef {
        name: "ChoicePicker",
        section: Section::AskingTheUser,
        since: 1,
        props: &[
            required("path", PropType::Path, ""),
            required("options", PropType::Options, ""),
            prop("multiple", PropType::Bool, ""),
            prop(
                "display",
                PropType::OneOf(&["checkboxes", "chips", "dropdown"]),
                "",
            ),
            prop("label", PropType::Text(MAX_SHORT_CHARS), ""),
        ],
        draws: "A set of choices. The chosen option texts are stored at `path` (a list when `multiple`).",
    },
    ComponentDef {
        name: "TextField",
        section: Section::AskingTheUser,
        since: 1,
        props: &[
            required("path", PropType::Path, ""),
            prop("label", PropType::Text(MAX_SHORT_CHARS), ""),
            prop("placeholder", PropType::Text(MAX_SHORT_CHARS), ""),
            prop("multiline", PropType::Bool, ""),
        ],
        draws: "A text box; what the user types is stored at `path`.",
    },
    ComponentDef {
        name: "PromptButton",
        section: Section::AskingTheUser,
        since: 1,
        props: &[
            required(
                "agent",
                PropType::Text(MAX_SHORT_CHARS),
                "informational only: the button always sends to you, the agent that composed this page; to reach another agent, word the text as an instruction to yourself",
            ),
            required("text", PropType::Text(MAX_TEXT_CHARS), ""),
            prop("primary", PropType::Bool, ""),
        ],
        draws: "A button that sends `text` back to you, the agent that composed this page; `text` is both its label and what it sends. `text` may contain `{/path}` placeholders, filled with what the user chose or typed at that path (a list is joined as \"a, b and c\"). The button always shows the text it will send, placeholders filled in, and stays disabled while a placeholder it needs is empty.",
    },
];

/// The catalog entry named `name`.
pub fn component(name: &str) -> Option<&'static ComponentDef> {
    COMPONENTS.iter().find(|c| c.name == name)
}

/// The property every component may carry besides its own.
const WEIGHT: PropDef = prop(
    "weight",
    PropType::Number,
    "inside a Row, that child's share of the width",
);

// ---------------------------------------------------------------------------
// The catalog an agent reads
// ---------------------------------------------------------------------------

/// A small view that passes [`validate_view`], printed as the catalog's
/// example.
pub const EXAMPLE_VIEW: &str = r#"[
  {"version": "1.0", "createSurface": {"surfaceId": "fleet", "catalogId": "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
  {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
    {"id": "root", "component": "Column", "children": ["glance", "pr"]},
    {"id": "glance", "component": "Row", "children": ["waiting", "main"]},
    {"id": "waiting", "component": "Stat", "value": 1, "label": "decision waits on you", "tone": "attention"},
    {"id": "main", "component": "DeckRef", "kind": "main-ci", "detail": "status"},
    {"id": "pr", "component": "Card", "tone": "attention", "children": ["pr-ref", "pr-why", "pr-pick", "pr-go"]},
    {"id": "pr-ref", "component": "DeckRef", "kind": "pull_request", "number": 41, "detail": "status"},
    {"id": "pr-why", "component": "Text", "text": "Approved, but it touches a path a person must merge."},
    {"id": "pr-pick", "component": "ChoicePicker", "path": "/how", "options": ["squash", "rebase"], "display": "chips", "label": "Merge as"},
    {"id": "pr-go", "component": "PromptButton", "agent": "dispatcher", "primary": true, "text": "Merge #41 as {/how}"}
  ]}},
  {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/how", "value": "squash"}},
  {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/composedAt", "value": "2026-11-28T10:00:00Z"}}
]"#;

fn or_list(values: &[&str]) -> String {
    let quoted: Vec<String> = values.iter().map(|v| format!("`{v}`")).collect();
    match quoted.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
    }
}

/// `a`, `a and b`, `a, b and c`: how a PromptButton joins a list the user
/// picked.
pub fn join_choices(values: &[String]) -> String {
    match values {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn describe_prop(p: &PropDef) -> String {
    let mut line = format!("`{}`", p.name);
    let mut notes = Vec::new();
    if p.required {
        notes.push("required".to_string());
    }
    notes.push(p.ty.describe());
    if !p.doc.is_empty() {
        notes.push(p.doc.to_string());
    }
    line.push_str(&format!(" ({})", notes.join("; ")));
    line
}

/// Issue #2616: how to compose a view the user can act on, printed near the
/// top of the catalog. Prose for the agent, not rules the deck checks.
pub const CATALOG_GUIDANCE: &str = "## Composing a useful Brief\n\n\
- A question for the user, or anything that needs their approval, belongs in your conversation, because your terminal is where they answer it: they cannot answer you, or a permission prompt of yours, on this page. The page may say that something waits for them there.\n\
- Every thing you show says what it is, why it is in the view, and what you recommend, and ends in the next action the user can take.\n\
- Put that action on the thing it concerns: a button beside each pull request or issue, not one picker of everything and one button below it.\n\
- With nothing running, your Brief is still useful: show what your conversation with the user is about, such as the work you discussed and what is ready to start.\n\
- Name pull requests, issues, CI and agents with the deck-checked components rather than describing them yourself.\n\
- When something can only be shown by the app (a terminal, a diff, a live log), say so in a sentence rather than imitating it with `Text`.\n\
- After the user presses one of your controls, before you do what it asks, acknowledge it: send your Brief again with a short line beside the control, such as \"Working on it\", and the control itself unchanged, because the deck shows the press's state on it. Then do the work, read what the deck holds again (`dot-agent-deck brief get`), and send it with the outcome. Update everything that the outcome changed, not only the part with the pressed control: other parts may show the same thing, and would now be wrong. Only then may you change or remove the control.\n\
- A button's text reaches you as the user's own turn when they press it, exactly as the button showed it (where the deck cannot type into you, as a deck message instead), so it must not start with `/`, `!` or `#` (after any spaces, with its placeholders filled, including an option a placeholder can pick and a text box's starting text): in your input box those run a command. The deck refuses a Brief with such a button.\n\
- When the user gives you feedback about your Brief, act on it by sending a new one; there is nothing to save. If what they ask for is something only the app can change, say so and offer to file an issue for it, rather than faking it with `Text`.\n\n";

/// The catalog as `dot-agent-deck brief catalog` prints it without
/// `--catalog-version`: [`catalog_text_at`] version [`CATALOG_VERSION_FIRST`].
pub fn catalog_text() -> String {
    catalog_text_at(CATALOG_VERSION_FIRST)
}

/// The command that prints catalog version `version`, as the request and a
/// refusal name it.
pub fn catalog_command(version: u32) -> String {
    format!(
        "{} brief catalog --catalog-version {version}",
        crate::platform::paths::binary_name()
    )
}

/// What version 2 adds, said once under the composing guidance.
const ITEM_GUIDANCE: &str = "This is catalog version 2: version 1 plus `Item`. Prefer one `Item` for each thing that needs the user: it holds the reference, why it is here, your recommendation, its buttons and its details together.\n\nEach `Item`'s `actions` are one decision: once the user presses one of them, the others are held until your next view. A `PromptButton` placed directly in `details` is a decision of its own, and the buttons of a `Card` or `Item` inside `details` belong to that one. Put independent choices in their own `Item` or `Card`, not side by side in one `Item`'s `actions`.\n\n";

/// The parts of the page guidance every version with pages prints: how the
/// agent keeps the page current, and its buttons. `$opening` is what the
/// version says of opening something from the page.
macro_rules! page_updates_and_buttons {
    ($opening:expr) => {
        concat!(
            "## Keeping the page current\n\n\
Give each part of the page a stable `id` (`<section id=\"release-train\">`). The app updates the page in place: a section whose `id` and content are unchanged keeps what the user opened or scrolled in it, while a section you change is drawn anew. When you send a page again, keep the `HtmlPage` component's `id` and each button's `id`: by them the app knows which button was pressed and shows its press there.\n\n\
- Update by section, not by rebuilding: run `dot-agent-deck brief get` to read the page the deck holds, then send only what changed with `dot-agent-deck brief send --sections <path>`, a file of the HTML of one or more elements, each replacing the page's element with the same `id`. The deck keeps the rest and refuses an `id` the page does not have. Send a whole page with `brief send --file` only when the deck asks for one or the layout itself changes.\n\
- Send only in answer to the deck, its request or a press, or when the user asks you to. Never send unprompted, not even for something urgent: nobody may be looking, and the deck asks when the user opens the page. Say what is urgent in your conversation.\n\
- A press: before you do what it asks, send the section holding the pressed button again (`brief send --sections`) with a short line beside the button, never in it (\"Working on it: merging #41\"). What you send replaces the whole section, so copy the button into it unchanged, with the same `id`, label, `data-fleet-prompt` and `data-fleet-decision`: the deck draws the press's state on it. Then do the work, updating that line if it takes long. When it is done, read the page again (`brief get`) and send every section whose content the outcome changed: the one with the button, now with the result, and any other that shows what changed. Where one of them holds another, send only the outer one, with both changes: the deck refuses two that overlap. Only then may you change or remove the button. For a press of a `PromptButton` beside the page, or on a page with no `id` the deck can replace, send the whole view again each time instead (`brief send --file`).\n\
\n\
## Page buttons\n\n\
Each button has a stable `id` of its own, of at most 256 characters, and one of two attributes:\n\n\
- `data-fleet-prompt=\"<exact text>\"`: pressing it sends exactly that text back to you, the agent that composed this page, as the user's own turn; the user sees the text on hover and the press's state on the button. Write it as an instruction to yourself; it must not start with `/`, `!` or `#`, and the deck refuses a page with a button that does. Example: `<button id=\"merge-41\" data-fleet-prompt=\"Merge PR #41 with squash, then watch main's CI\" data-fleet-decision=\"merge-pr-41\">Merge #41</button>`.\n\
  - Add `data-fleet-review` to a button whose action is hard to undo (a merge, a delete, a release): the app shows its exact text and asks the user to confirm before sending it.\n\
  - Give every button that answers a question `data-fleet-decision=\"<name>\"`, the same name on all buttons of that question, even if there is only one: once one is pressed, the others are held until the next view or section you send, whatever it changes. Name the question, not its subject (`merge-pr-41`, not `pr-41`), in at most 256 characters. Keep the name while the question stays the same and never reuse it for another one: a press that lands while your page changes is sent only if the new page has a button with the same text and name. Say in the text what it is about (`Merge PR #41 …`, not `Yes`). Buttons without a name are independent.\n\
",
            $opening
        )
    };
}

/// The other shared part: the theme a page can use.
macro_rules! page_theme {
    () => {
        "The deck sets `class=\"deck-light\"` or `class=\"deck-dark\"` on `<html>` and defines these CSS variables, so the page can follow the app's theme: `--deck-bg`, `--deck-surface`, `--deck-sunken`, `--deck-text`, `--deck-muted`, `--deck-line`, `--deck-accent`, `--deck-accent-soft`, `--deck-ok`, `--deck-ok-soft`, `--deck-attention`, `--deck-attention-soft`, `--deck-danger`, `--deck-danger-soft`, `--deck-font`, `--deck-mono` and `--deck-radius`. Use them rather than fixed colours (`color: var(--deck-text)`). The page fills the view's width and grows to its own height; do not add a header with your name, which the deck draws, or a message box. Do not size `html` or `body` to the frame with `100vh`, `min-height: 100vh` or `height: 100%`: the frame takes the page's height, so a page sized to the frame makes it grow.\n\n"
    };
}

/// PRD #2737: what version 3 adds, said once under the composing guidance:
/// the page the agent designs, how it keeps it current, its buttons and
/// the theme it can use. Spent as tokens on every compose, so kept tight.
pub const PAGE_GUIDANCE: &str = concat!(
    "This is catalog version 3: version 2 plus `HtmlPage`. Design the page freely in HTML by default: one `HtmlPage` under `root`, laid out for what is happening now and what the user needs from it. The deck decides no layout. A release day, three bugs in flight and a long PRD each deserve a different page: lead with what matters most, set apart the decisions that wait on the user, and put each action next to the thing it acts on. Do not fall back to a table of everything. The structured components below stay valid, beside the page or instead of it, when they fit better.\n\n\
",
    page_updates_and_buttons!(
        "- `data-fleet-open=\"<target>\"`: pressing it opens the target. An `http` or `https` address opens in the user's browser; a deck target is one the deck checks: `pr:<number>` or `issue:<number>` of your repository opens in the user's browser, and `agent:<agent id>` shows that agent's pane. Example: `<button id=\"open-41\" data-fleet-open=\"pr:41\">Open #41</button>`.\n\n\
`data-fleet-ref=\"<deck target>\"` on an empty element (`<span data-fleet-ref=\"pr:41\"></span>`) makes the app fill it with a badge the deck checks and keeps current: a PR's or issue's state and CI, an agent's status. Do not write those facts yourself.\n\n\
"
    ),
    "An ordinary link with an `http` or `https` `href` also opens in the browser, and a `#section` link scrolls the page; the page does nothing else. Form fields cannot fill in a `data-fleet-prompt`, because scripts do not run: offer one button per choice, and leave free text to your terminal, where the user writes to you.\n\n\
## What the page can use\n\n\
Your own CSS in `<style>`, inline SVG and `data:` images. Scripts of your own do not run in the app, and nothing loads from the network: no external stylesheets, fonts, images or requests. `<details>`/`<summary>` give collapsible sections without a script.\n\n\
",
    page_theme!()
);

/// PRD #3038: what version 4 says in its place: a page may run scripts.
/// [`script_page_guidance`] fills in `{libraries}` and the examples.
const SCRIPT_PAGE_GUIDANCE: &str = concat!(
    "This is catalog version 4: version 3 plus `ScriptPage`, a page that runs its own scripts. Design the page freely in HTML by default: one page under `root`, laid out for what is happening now and what the user needs from it. The deck decides no layout. Lead with what matters most, set apart the decisions that wait on the user, and put each action next to the thing it acts on. Do not fall back to a table of everything.\n\n\
Use `HtmlPage` for a page without scripts, and `ScriptPage` when a script helps the user: a form when you need a typed answer or several at once, a chart when they compare numbers, a diagram when they follow how things connect, a filter or a sort for a long list. An `HtmlPage` with a script, an `onclick` or a `javascript:` address is refused. Send a `ScriptPage` alone: components beside it take room from it. What is said of `HtmlPage` and its buttons below holds for both, except where `ScriptPage` is named.\n\n\
## Writing the file\n\n\
Never write a page's HTML into the JSON by hand: one wrong escape breaks the page. Write the HTML, unescaped, in a file of its own, `page.html`, and let a program make `brief.json` from it. With `jq`:\n\n\
```sh\n{view-jq}```\n\n\
Without `jq`:\n\n\
```sh\n{view-python}```\n\n\
Then run `dot-agent-deck brief send --file brief.json`. `brief send --sections` is the exception: it takes the HTML itself.\n\n\
## Scripts, in a `ScriptPage`\n\n\
The page is offline and sandboxed: HTML, CSS, SVG and JavaScript of your own run, inline in the page. There is no network, no storage, no popup and no way into the app, so put the data it shows in the page.\n\n\
**Sending an answer.** `await deck.send(text, { decision })` asks the user to send you `text`, as a button's `data-fleet-prompt` would be sent. The deck shows the whole text outside the page and sends it only when the user presses Send there, so `data-fleet-review` adds nothing. It never throws, and resolves to `{ status, reason }`: `sent`, `cancelled` (the user said no) or `refused` (`reason` says why, so show it). One question at a time. The text follows the rules of a `data-fleet-prompt`: up to 4000 characters, not starting with `/`, `!` or `#`. `decision` is optional and means what `data-fleet-decision` does. Call it when the user submits, never on load. Example, a form beside a diagram:\n\n\
```html\n{form-and-diagram}```\n\n\
Keep that order: your handlers in the first script, and each drawing in a script of its own after them. A drawing that fails then leaves the form working.\n\n\
**Libraries.** This release ships these, and a page loads one only by asking for it: {libraries}. The user's app may be of another release. An example of each:\n\n\
```html\n{mermaid}```\n\n```html\n{chart}```\n\n```html\n{d3}```\n\n\
Mermaid cannot read the CSS variables below: give a colour in a diagram, as in `style Build fill:#cde`, in hex. Put a label with punctuation in double quotes: `Build -->|\"10% (canary)\"| Test`.\n\n\
**Updates.** Your next version is merged into the open page as below, and its scripts do not run again. After each merge, and each change of theme, `document` gets the event `deck-update`: listen for it to draw again from what the page now holds. A section you change is a new element, so do as the examples do: keep the data in the page and not in a script, look elements up when you need them, and listen on `document`. Have a script write only into elements with an `id`, and never into a `data-fleet-ref`. A version whose scripts differ opens the page anew and loses what the user typed, so keep the scripts as they are and change the sections.\n\n",
    page_updates_and_buttons!(
        "- `data-fleet-open=\"<target>\"`: pressing it opens the target, as the next section says.\n\n\
## Opening something\n\n\
To make any part of the page open something, make it an `<a>` with an `http` or `https` `href`, or put `data-fleet-open=\"<target>\"` on the element the user presses, whatever it is: a button, a row, a card. A target is an `http` or `https` address, or a deck target, which the deck checks: `pr:<number>` or `issue:<number>` of your repository, or `agent:<agent id>`. An agent opens its pane, everything else the user's browser. Example: `<div class=\"card\" data-fleet-open=\"pr:41\">…</div>`.\n\n\
`data-fleet-ref=\"<deck target>\"` on an empty element (`<span data-fleet-ref=\"pr:41\"></span>`) makes the app fill it with a badge the deck checks and keeps current: a PR's or issue's state and CI, an agent's status. Do not write those facts yourself. Pressing the badge opens its target, so it needs no button beside it for that. Inside something the user presses anyway (a button, a link, a `<summary>`, a `<label>`, an element with one of the attributes above), it only shows the state, and the press is that element's.\n\n\
"
    ),
    "A `#section` link scrolls the page. From a `ScriptPage` the deck shows what would open and asks the user first.\n\n\
## What the page can use\n\n\
Your own CSS in `<style>`, inline SVG and `data:` images, and in a `ScriptPage` scripts and the libraries above. Nothing loads from the network: no external stylesheets, fonts, images or requests. `<details>`/`<summary>` give collapsible sections without a script.\n\n",
    page_theme!(),
    "That is about `HtmlPage`. A `ScriptPage` has a fixed height, the place left in the tab, and scrolls inside it, so there `100vh` is that place.\n\n"
);

/// PRD #3038: the examples in [`SCRIPT_PAGE_GUIDANCE`], by the name it has
/// each under. Files of their own, so `desktop/e2e/catalog-examples.spec.ts`
/// runs exactly what an agent is shown against the libraries the app bundles.
const SCRIPT_PAGE_EXAMPLES: &[(&str, &str)] = &[
    (
        "form-and-diagram",
        include_str!("catalog_examples/form-and-diagram.html"),
    ),
    ("mermaid", include_str!("catalog_examples/mermaid.html")),
    ("chart", include_str!("catalog_examples/chart.html")),
    ("d3", include_str!("catalog_examples/d3.html")),
];

/// PRD #3038: the commands in [`SCRIPT_PAGE_GUIDANCE`] that make a view from a
/// page's HTML file. Agents that escaped the HTML by hand broke their pages.
const VIEW_COMMANDS: &[(&str, &str)] = &[
    ("view-jq", include_str!("catalog_examples/view-jq.sh")),
    (
        "view-python",
        include_str!("catalog_examples/view-python.sh"),
    ),
];

/// PRD #3038: version 4's page guidance, with the libraries this release
/// ships and their versions.
pub fn script_page_guidance() -> String {
    let libraries: Vec<String> = crate::page_libraries::PAGE_LIBRARIES
        .iter()
        .map(|library| {
            format!(
                "`<script src=\"lib/{}\"></script>` ({} {}, as `{}`)",
                library.file,
                library.package,
                library.version(),
                library.global
            )
        })
        .collect();
    SCRIPT_PAGE_EXAMPLES.iter().chain(VIEW_COMMANDS).fold(
        SCRIPT_PAGE_GUIDANCE.replace("{libraries}", &libraries.join(", ")),
        |text, (name, html)| text.replace(&format!("{{{name}}}"), html),
    )
}

/// PRD #2737: a small version-3 view, printed as that version's example.
pub const EXAMPLE_PAGE_VIEW: &str = r#"[
  {"version": "1.0", "createSurface": {"surfaceId": "fleet", "catalogId": "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
  {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
    {"id": "root", "component": "Column", "children": ["page"]},
    {"id": "page", "component": "HtmlPage", "html": "<!doctype html><html><head><style>body{font-family:var(--deck-font);color:var(--deck-text);background:var(--deck-bg);margin:0;padding:16px} .decision{border-left:4px solid var(--deck-attention);background:var(--deck-attention-soft);padding:12px;border-radius:var(--deck-radius)}</style></head><body><section id=\"headline\"><h1>Release train: 2 of 3 PRs ready</h1></section><section id=\"decision-41\" class=\"decision\"><p>#41 <span data-fleet-ref=\"pr:41\"></span> is approved but touches the release workflow; a person merges it.</p><button id=\"merge-41\" data-fleet-prompt=\"Merge PR #41 with squash, then watch main's CI\" data-fleet-decision=\"merge-pr-41\" data-fleet-review>Merge #41</button> <button id=\"hold-41\" data-fleet-prompt=\"Hold PR #41 until after the release\" data-fleet-decision=\"merge-pr-41\">Hold #41</button> <button id=\"open-41\" data-fleet-open=\"pr:41\">Open #41</button></section></body></html>"}
  ]}},
  {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/composedAt", "value": "2026-11-28T10:00:00Z"}}
]"#;

/// PRD #3038: a small version-4 view, printed as that version's example: a
/// form that sends several answers at once. The same spec runs its page.
pub const EXAMPLE_SCRIPT_VIEW: &str = include_str!("catalog_examples/view.json");

/// What version `version` says of pages; `None` before the first with one.
fn page_guidance(version: u32) -> Option<std::borrow::Cow<'static, str>> {
    match version {
        CATALOG_VERSION_SCRIPTS.. => Some(script_page_guidance().into()),
        CATALOG_VERSION_HTML => Some(PAGE_GUIDANCE.into()),
        _ => None,
    }
}

/// The view version `version` prints as its example.
fn example(version: u32) -> &'static str {
    match version {
        CATALOG_VERSION_SCRIPTS.. => EXAMPLE_SCRIPT_VIEW,
        CATALOG_VERSION_HTML => EXAMPLE_PAGE_VIEW,
        _ => EXAMPLE_VIEW,
    }
}

/// Catalog version `version` as `dot-agent-deck brief catalog
/// --catalog-version <version>` prints it: what a view is, each component
/// of that version with its properties, the limits and an example, all from
/// [`COMPONENTS`]. An unknown version prints the latest.
pub fn catalog_text_at(version: u32) -> String {
    let version = version.clamp(CATALOG_VERSION_FIRST, CATALOG_VERSION_LATEST);
    let mut out = String::new();
    out.push_str("# The Brief catalog\n\n");
    out.push_str(
        "Your Brief is the page you, the agent that composes it, show the user about your work and what needs them. You choose the components and arrange them; nothing inside the view is predefined. Above it the deck keeps one line you do not control: who composed it, when, and whether you have stopped answering.\n\n",
    );
    out.push_str("Send it with `dot-agent-deck brief send --file <path>` (or `--file -` for stdin). The deck refuses a view outside this catalog and says why.\n\n");
    out.push_str(CATALOG_GUIDANCE);
    if version >= 2 {
        out.push_str(ITEM_GUIDANCE);
    }
    if let Some(guidance) = page_guidance(version) {
        out.push_str(&guidance);
    }
    out.push_str("## Format: A2UI v1.0\n\n");
    out.push_str(&format!(
        "A JSON array of A2UI messages: one `createSurface` naming `catalogId` `{CATALOG_ID}`, `updateComponents` with the components, and an `updateDataModel` setting `{COMPOSED_AT_PATH}` to when you composed it (ISO 8601 UTC). Every message carries `\"version\": \"{A2UI_VERSION}\"` and the same `surfaceId`.\n\n"
    ));
    out.push_str("`components` is one flat list. Each component is an object with a unique `id` and a `component` type; containers name their children by id; the component with id `root` is drawn first, and every component must be reachable from it. The view is a tree: `root` is nobody's child and every other component is the child of exactly one container, so a component shown in two places needs two ids. Any component may carry `weight` (a number): inside a Row it sets that child's share of the width. More `updateDataModel` messages may set the starting value of an input. Every property is a literal value.\n\n");
    out.push_str(&format!(
        "`tone`, wherever it appears, is one of {}. The desktop picks the colours.\n",
        or_list(TONES)
    ));
    for section in Section::ALL {
        if !COMPONENTS
            .iter()
            .any(|c| c.section == section && c.in_version(version))
        {
            continue;
        }
        out.push_str(&format!("\n## {}\n\n", section.title()));
        if !section.intro().is_empty() {
            out.push_str(section.intro());
            out.push_str("\n\n");
        }
        for c in COMPONENTS
            .iter()
            .filter(|c| c.section == section && c.in_version(version))
        {
            out.push_str(&format!("- `{}`: {}", c.name, c.draws));
            if c.props.is_empty() {
                out.push_str(" No properties.\n");
            } else {
                let props: Vec<String> = c.props.iter().map(describe_prop).collect();
                out.push_str(&format!(" Properties: {}.\n", props.join(", ")));
            }
        }
    }
    if version >= CATALOG_VERSION_HTML {
        let (outside, pages) = if version >= CATALOG_VERSION_SCRIPTS {
            ("a page", "A page's")
        } else {
            ("an `HtmlPage`", "An `HtmlPage`'s")
        };
        out.push_str(&format!("\n## Not here\n\nOutside {outside}: no colours, fonts or sizes, no HTML, no images, no links other than through DeckRef. Nowhere: no home-directory paths. A component type or property outside this catalog is refused. {pages} `html` holds more than whitespace and at most {MAX_HTML_BYTES} bytes ({} KiB), and the `id` and the `data-fleet-decision` of a button in it have at most {MAX_BUTTON_NAME_CHARS} characters each.\n\n", MAX_HTML_BYTES / 1024));
    } else {
        out.push_str("\n## Not here\n\nNo colours, fonts or sizes, no HTML, no images, no links other than through DeckRef, no home-directory paths. A component type or property outside this catalog is refused.\n\n");
    }
    out.push_str(&format!(
        "## Limits\n\nAt most {} KiB of JSON, {MAX_COMPONENTS} components and {MAX_MESSAGES} messages; at most {MAX_CHILDREN} children in a container and {MAX_DEPTH} levels below `root` (`root`'s children are level 1); ids up to {MAX_ID_CHARS} characters (letters, digits, `-`, `_`, `.`, `:`), not a name every JavaScript object already has (`__proto__`, `constructor`, `prototype`, `toString` and the like), and not `{MESSAGE_SOURCE_ID}`, which the deck keeps for itself{}; a PromptButton's text up to {MAX_SENT_TEXT_CHARS} characters once its placeholders are filled{}.\n\n",
        MAX_VIEW_BYTES / 1024,
        if version >= CATALOG_VERSION_HTML {
            ", and not a deck target (`pr:<number>`, `issue:<number>`, `agent:<id>`), the form a page's buttons and badges use"
        } else {
            ""
        },
        if version >= CATALOG_VERSION_HTML {
            format!(", and a page button's `data-fleet-prompt` up to the same {MAX_SENT_TEXT_CHARS}")
        } else {
            String::new()
        }
    ));
    out.push_str("## Example\n\n```json\n");
    out.push_str(example(version).trim_end());
    out.push_str("\n```\n");
    out
}

/// The catalog as JSON, for `dot-agent-deck brief catalog --json`: version
/// [`CATALOG_VERSION_FIRST`].
pub fn catalog_json() -> Value {
    catalog_json_at(CATALOG_VERSION_FIRST)
}

/// Catalog version `version` as JSON (`brief catalog --json
/// --catalog-version <version>`). An unknown version gives the latest.
pub fn catalog_json_at(version: u32) -> Value {
    let version = version.clamp(CATALOG_VERSION_FIRST, CATALOG_VERSION_LATEST);
    let components: Vec<Value> = COMPONENTS
        .iter()
        .filter(|c| c.in_version(version))
        .map(|c| {
            let props: Vec<Value> = c
                .props
                .iter()
                .map(|p| {
                    let mut v = serde_json::json!({
                        "name": p.name,
                        "type": p.ty.json_name(),
                        "required": p.required,
                    });
                    if let PropType::OneOf(values) = p.ty {
                        v["values"] = serde_json::json!(values);
                    }
                    if let PropType::Text(max) = p.ty {
                        v["max_chars"] = serde_json::json!(max);
                    }
                    if !p.doc.is_empty() {
                        v["doc"] = serde_json::json!(p.doc);
                    }
                    v
                })
                .collect();
            serde_json::json!({
                "name": c.name,
                "section": c.section.title(),
                "draws": c.draws,
                "properties": props,
            })
        })
        .collect();
    let mut out = serde_json::json!({
        "catalog_id": CATALOG_ID,
        "catalog_version": version,
        "version": A2UI_VERSION,
        "components": components,
        "tones": TONES,
        "limits": {
            "max_view_bytes": MAX_VIEW_BYTES,
            "max_components": MAX_COMPONENTS,
            "max_messages": MAX_MESSAGES,
            "max_id_chars": MAX_ID_CHARS,
            "max_children": MAX_CHILDREN,
            "max_depth": MAX_DEPTH,
            "max_sent_text_chars": MAX_SENT_TEXT_CHARS,
        },
        "example": serde_json::from_str::<Value>(example(version)).unwrap_or(Value::Null),
    });
    if version >= CATALOG_VERSION_HTML {
        out["limits"]["max_html_bytes"] = serde_json::json!(MAX_HTML_BYTES);
        out["limits"]["max_button_name_chars"] = serde_json::json!(MAX_BUTTON_NAME_CHARS);
        out["guidance"] = serde_json::json!(page_guidance(version));
    }
    out
}

// ---------------------------------------------------------------------------
// The parsed view
// ---------------------------------------------------------------------------

/// The kind of a deck-checked reference a view names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckRefKind {
    PullRequest,
    Issue,
    /// The CI of a repository's default branch (`"main-ci"` in a view).
    #[serde(rename = "main-ci")]
    MainCi,
}

/// A `DeckRef` a view names: what the deck must check for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeckRefSpec {
    pub component_id: String,
    pub kind: DeckRefKind,
    /// The pull request or issue number; `None` for `main-ci`.
    pub number: Option<u64>,
    /// `owner/name` when the view names it; otherwise the composer's own
    /// folder's repository.
    pub repo: Option<String>,
}

/// An `AgentRef` a view names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRefSpec {
    pub component_id: String,
    pub agent: String,
}

/// A `PromptButton` of a view: the text template it sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptButtonSpec {
    pub component_id: String,
    /// The button's `agent` property, as the view gave it. Informational
    /// only: a control always goes to the dispatcher that composed the view
    /// (decision of 2026-11-28), whatever this names.
    pub agent: String,
    pub text: String,
}

/// What an input of a view lets the user give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputKind {
    /// A `ChoicePicker`: one of `options`, or several when `multiple`.
    Choice {
        options: Vec<String>,
        multiple: bool,
    },
    /// A `TextField`: free text, on one line unless `multiline`.
    Text { multiline: bool },
}

/// A `ChoicePicker` or `TextField` of a view, and the path it binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSpec {
    pub component_id: String,
    pub kind: InputKind,
}

/// What a client says the user chose or typed at one path when it sends a
/// control: one text, or (for a `multiple` ChoicePicker) a list of options.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum ControlValue {
    One(String),
    Many(Vec<String>),
}

/// Whether `text` could be typed in a TextField: not blank, within
/// [`MAX_SENT_TEXT_CHARS`], no newline unless the field is `multiline`, and
/// no character [`first_forbidden_char`] refuses (a control character other
/// than a tab or newline, a text-direction or an invisible one).
fn typeable(text: &str, multiline: bool) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= MAX_SENT_TEXT_CHARS
        && (multiline || !text.contains('\n'))
        && first_forbidden_char(text).is_none()
}

impl InputSpec {
    /// The text `value` fills a placeholder bound to this input with, or why
    /// this input could not have produced it.
    fn fill(&self, path: &str, value: &ControlValue) -> Result<String, String> {
        let shown = |s: &str| shown_value(s);
        match (&self.kind, value) {
            (InputKind::Choice { options, multiple }, value) => {
                let picked: Vec<&String> = match value {
                    ControlValue::One(one) => vec![one],
                    ControlValue::Many(many) if *multiple => many.iter().collect(),
                    ControlValue::Many(_) => {
                        return Err(format!(
                            "`{path}` is a single-choice picker; it takes one option"
                        ));
                    }
                };
                if picked.is_empty() {
                    return Err(format!("nothing is chosen at `{path}`"));
                }
                let mut seen = BTreeSet::new();
                for option in &picked {
                    if !options.iter().any(|o| o == *option) {
                        return Err(format!(
                            "`{}` is not one of the options at `{path}`",
                            shown(option)
                        ));
                    }
                    if !seen.insert(option.as_str()) {
                        return Err(format!("`{}` is chosen twice at `{path}`", shown(option)));
                    }
                }
                let filled = join_choices(&picked.into_iter().cloned().collect::<Vec<_>>());
                if filled.trim().is_empty() {
                    return Err(format!("nothing is chosen at `{path}`"));
                }
                Ok(filled)
            }
            (InputKind::Text { multiline }, ControlValue::One(text)) => {
                if typeable(text, *multiline) {
                    Ok(text.clone())
                } else {
                    Err(format!(
                        "the text at `{path}` must be 1 to {MAX_SENT_TEXT_CHARS} characters with no control, text-direction or invisible characters{}",
                        if *multiline {
                            " but newlines and tabs"
                        } else {
                            " but tabs"
                        }
                    ))
                }
            }
            (InputKind::Text { .. }, ControlValue::Many(_)) => {
                Err(format!("`{path}` is a text field; it takes one text"))
            }
        }
    }
}

/// A view that passed [`validate_view`]: the messages as sent, and what the
/// daemon needs from them.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedView {
    /// The A2UI messages, exactly as the composer sent them.
    pub messages: Value,
    /// The catalog version the view was validated against (issue #2616).
    pub catalog_version: u32,
    pub surface_id: String,
    /// The `/composedAt` the composer set.
    pub composed_at: DateTime<Utc>,
    pub component_count: usize,
    pub deck_refs: Vec<DeckRefSpec>,
    pub agent_refs: Vec<AgentRefSpec>,
    pub prompt_buttons: Vec<PromptButtonSpec>,
    /// The ids of the view's `TextField`s. A control naming one sends what
    /// the user typed in it, as it is (PRD #2557: the TextField reply path).
    pub text_fields: Vec<String>,
    /// PRD #2737: the ids of the view's pages ([`is_page`]). A control naming
    /// one sends the prompt a button of that page declares, or the text a
    /// script of it asked to send and the user confirmed (PRD #3038), as it is.
    pub html_pages: Vec<String>,
    /// PRD #2737: the id of the first element of the view's pages a section
    /// update could replace
    /// ([`crate::fleet_page_html::first_replaceable_section`]); `None` when
    /// there is none, and a press of a page's button, a message and a
    /// catch-up then ask for the whole view. Read when the view is
    /// validated, so it describes this view. Validation runs before the
    /// store's turn, so the scan stays out of the lock, except when the
    /// catalog version moved meanwhile and `store` validates the view again
    /// inside its turn.
    pub page_section: Option<String>,
    /// Every ChoicePicker and TextField, by the path it binds.
    pub inputs: BTreeMap<String, InputSpec>,
}

impl ValidatedView {
    /// The PromptButton with id `component_id`.
    pub fn prompt_button(&self, component_id: &str) -> Option<&PromptButtonSpec> {
        self.prompt_buttons
            .iter()
            .find(|b| b.component_id == component_id)
    }

    /// Whether `text` is what control `component_id` of this view shows when
    /// the user chose or typed `values` (by path), or why not.
    ///
    /// For a PromptButton the daemon does not search for a way to read
    /// `text` as the template: it checks each value against the input bound
    /// to its path (a ChoicePicker's value is among its options, one unless
    /// it is `multiple`; a TextField's is typeable text), fills the template
    /// with them, and requires the result to be exactly `text`. Every
    /// placeholder needs a value and a value needs a placeholder, so the work
    /// is linear in the template and `text` (review finding of 2026-11-28:
    /// the earlier matcher tried every split of `text` and was exponential).
    ///
    /// For a TextField, `text` is what the user typed; `values` is empty or
    /// holds exactly that text at the field's path.
    pub fn check_control(
        &self,
        component_id: &str,
        text: &str,
        values: &BTreeMap<String, ControlValue>,
    ) -> Result<(), String> {
        if let Some(button) = self.prompt_button(component_id) {
            let segments = template_segments(&button.text);
            let wanted: BTreeSet<&str> = segments
                .iter()
                .filter_map(|s| match s {
                    Segment::Placeholder(p) => Some(p.as_str()),
                    Segment::Literal(_) => None,
                })
                .collect();
            if let Some(extra) = values.keys().find(|p| !wanted.contains(p.as_str())) {
                return Err(format!(
                    "control `{component_id}` has no placeholder `{}`",
                    shown_value(extra)
                ));
            }
            let mut filled: BTreeMap<&str, String> = BTreeMap::new();
            for path in wanted {
                let Some(value) = values.get(path) else {
                    return Err(format!(
                        "control `{component_id}` needs the value at `{path}`"
                    ));
                };
                let Some(input) = self.inputs.get(path) else {
                    return Err(format!("no input of this view binds `{path}`"));
                };
                filled.insert(path, input.fill(path, value)?);
            }
            // Build no more than `text` holds: a long fill cannot cost more
            // than the text it is compared with.
            let mut out = String::new();
            for segment in &segments {
                out.push_str(match segment {
                    Segment::Literal(literal) => literal,
                    Segment::Placeholder(path) => &filled[path.as_str()],
                });
                if out.len() > text.len() {
                    break;
                }
            }
            return if out == text {
                Ok(())
            } else {
                Err(format!(
                    "the text is not what control `{component_id}` shows with those values"
                ))
            };
        }
        if self.text_fields.iter().any(|id| id == component_id) {
            let field = self
                .inputs
                .iter()
                .find(|(_, input)| input.component_id == component_id);
            if let Some((
                path,
                InputSpec {
                    kind: InputKind::Text { multiline },
                    ..
                },
            )) = field
                && !typeable(text, *multiline)
            {
                return Err(format!(
                    "the text typed at `{path}` must be 1 to {MAX_SENT_TEXT_CHARS} characters with no control, text-direction or invisible characters"
                ));
            }
            let consistent = match (values.len(), field) {
                (0, _) => true,
                (1, Some((path, _))) => values.get(path) == Some(&ControlValue::One(text.into())),
                _ => false,
            };
            return if consistent {
                Ok(())
            } else {
                Err(format!(
                    "the values do not match what was typed in `{component_id}`"
                ))
            };
        }
        if self.html_pages.iter().any(|id| id == component_id) {
            if !values.is_empty() {
                return Err(format!(
                    "a press of page `{component_id}` carries its prompt alone, with no values"
                ));
            }
            return if typeable(text, true) {
                Ok(())
            } else {
                Err(format!(
                    "a prompt of page `{component_id}` must be 1 to {MAX_SENT_TEXT_CHARS} characters with no control, text-direction or invisible characters"
                ))
            };
        }
        Err(format!(
            "this view has no PromptButton, TextField or page `{}`",
            shown_value(component_id)
        ))
    }

    /// PR #2639 review (Qodo): why a typed press of PromptButton
    /// `component_id` sending `text` may not be typed because a TextField's
    /// value begins it with `/`, `!` or `#`, naming that field; `None` when
    /// it may, or when what begins the text is not a TextField (the view's
    /// validation already refuses a template or a ChoicePicker option that
    /// begins one so). A view cannot refuse such a value when it is composed,
    /// since the user types it later, so the press refuses it, saying which
    /// field to change: a press is typed into the agent's input box, where
    /// that leader runs a command instead of sending a message (issue #2620,
    /// decision 4). Only for a typed or native press: a press posted to the
    /// agent's inbox is framed as a message, where no leader runs anything.
    pub fn typed_control_refusal(&self, component_id: &str, text: &str) -> Option<String> {
        if self.html_pages.iter().any(|id| id == component_id) {
            let leader = crate::typed_delivery::leading_command(text)?;
            return Some(format!(
                "this button's prompt starts with `{leader}`, which the agent's input box runs as a command; ask the agent to start that prompt with a word"
            ));
        }
        let button = self.prompt_button(component_id)?;
        let leader = crate::typed_delivery::leading_command(text)?;
        let segments = template_segments(&button.text);
        let first = segments.iter().find(|segment| match segment {
            Segment::Literal(literal) => !literal.trim().is_empty(),
            Segment::Placeholder(_) => true,
        })?;
        let Segment::Placeholder(path) = first else {
            return None;
        };
        let input = self.inputs.get(path.as_str())?;
        if !matches!(input.kind, InputKind::Text { .. }) {
            return None;
        }
        Some(format!(
            "the text typed in `{}` starts with `{leader}`, and it begins what control `{component_id}` types into the agent's input box, where a leading `/`, `!` or `#` runs a command instead of sending a message; start the text in `{}` with a word",
            shown_value(&input.component_id),
            shown_value(&input.component_id)
        ))
    }
}

/// One reason a view was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The component the reason is about, when it is about one.
    pub component_id: Option<String>,
    /// The message (its index in the array) it is about, when it is about
    /// a message rather than a component.
    pub message: Option<usize>,
    pub reason: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.component_id, self.message) {
            (Some(id), _) => write!(f, "component `{id}`: {}", self.reason),
            (None, Some(at)) => write!(f, "message {at}: {}", self.reason),
            (None, None) => f.write_str(&self.reason),
        }
    }
}

// ---------------------------------------------------------------------------
// The validator
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Problems(Vec<Refusal>);

impl Problems {
    fn view(&mut self, reason: impl Into<String>) {
        self.0.push(Refusal {
            component_id: None,
            message: None,
            reason: reason.into(),
        });
    }

    fn message(&mut self, at: usize, reason: impl Into<String>) {
        self.0.push(Refusal {
            component_id: None,
            message: Some(at),
            reason: reason.into(),
        });
    }

    fn component(&mut self, id: &str, reason: impl Into<String>) {
        self.0.push(Refusal {
            component_id: Some(shown_id(id)),
            message: None,
            reason: reason.into(),
        });
    }
}

/// An id as a refusal names it: escaped and cut, since it is agent text.
fn shown_id(id: &str) -> String {
    let escaped = crate::untrusted_text::escape_control_and_bidi(id);
    let mut shown: String = escaped.chars().take(MAX_ID_CHARS).collect();
    if escaped.chars().count() > MAX_ID_CHARS {
        shown.push('…');
    }
    shown
}

/// Whether `id` is an id a view may give a component or a surface: 1 to
/// [`MAX_ID_CHARS`] letters, digits, `-`, `_`, `.` or `:`. A client that
/// re-checks what a daemon sent (the desktop's admission of a listing) holds
/// a delivery's control id to the same rule.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_ID_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// The names every JavaScript object already answers to: `Object.prototype`'s
/// own keys. A client that looks a component up by id in a plain object
/// reads the prototype's member for one of these, not "absent", and the
/// desktop's renderer threw on a `__proto__` PromptButton (review of
/// 2026-11-28). The desktop no longer indexes plain objects by a view's ids,
/// and the deck refuses these ids too, so no other client meets them.
const PROTOTYPE_NAMES: &[&str] = &[
    "__proto__",
    "constructor",
    "prototype",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

/// Whether `id` is one of [`PROTOTYPE_NAMES`].
fn prototype_name(id: &str) -> bool {
    PROTOTYPE_NAMES.contains(&id)
}

/// Issue #2616: the `source_component_id` the deck gives a message from the
/// "Message the dispatcher" field in a dispatcher's delivery ledger. A view
/// may not give a component this id, so a message's delivery is never read
/// as a press of one of the view's controls.
pub const MESSAGE_SOURCE_ID: &str = "fleet-view-message";

fn valid_path(path: &str) -> bool {
    path.len() > 1
        && path.chars().count() <= MAX_PATH_CHARS
        && path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains("//")
        && path[1..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/'))
}

/// The code points refused wherever they appear in a view's text or a
/// control's text (review of 2026-11-28, blocker 1; round 4): C0 and C1
/// controls other than a tab or line break, every format character (`Cf`:
/// bidi overrides, isolates and marks, zero-width spaces, the word joiner and
/// invisible operators, the byte-order mark, the soft hyphen, the Arabic
/// number signs U+0600–U+0605, Unicode tags, which can spell a whole hidden
/// sentence after a harmless label), the line and paragraph separators, and
/// every other default-ignorable code point (Hangul fillers, the other
/// variation selectors). Four characters are left out because they are
/// refused only in context ([`first_forbidden_char`]): the joiners U+200C /
/// U+200D and the variation selectors U+FE0E / U+FE0F. The desktop holds the
/// same table (`desktop/src/lib/fleetLimits.ts`), and both are checked
/// against `tests/fixtures/fleet_view/text_policy.json`.
pub const REFUSED_RANGES: &[(u32, u32)] = &[
    (0x0000, 0x0008),
    (0x000B, 0x001F),
    (0x007F, 0x009F),
    (0x00AD, 0x00AD),
    (0x034F, 0x034F),
    (0x0600, 0x0605),
    (0x061C, 0x061C),
    (0x06DD, 0x06DD),
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200B),
    (0x200E, 0x200F),
    (0x2028, 0x202E),
    (0x2060, 0x206F),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0D),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFFB),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
];

/// What counts as not visible beside a joiner or a variation selector:
/// Unicode's White_Space characters. The desktop holds the same list.
pub const WHITESPACE_RANGES: &[(u32, u32)] = &[
    (0x0009, 0x000D),
    (0x0020, 0x0020),
    (0x0085, 0x0085),
    (0x00A0, 0x00A0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
];

fn in_ranges(c: char, ranges: &[(u32, u32)]) -> bool {
    let c = c as u32;
    ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&c))
}

/// Whether `c` is refused wherever it appears ([`REFUSED_RANGES`]).
pub(crate) fn always_refused(c: char) -> bool {
    in_ranges(c, REFUSED_RANGES)
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}')
}

fn is_selector(c: char) -> bool {
    matches!(c, '\u{FE0E}' | '\u{FE0F}')
}

/// A character that shows something of its own: not whitespace, not refused,
/// and neither a joiner nor a variation selector.
pub(crate) fn visible(c: char) -> bool {
    !in_ranges(c, WHITESPACE_RANGES) && !always_refused(c) && !is_joiner(c) && !is_selector(c)
}

/// The first character of `text` the fleet view's character policy refuses
/// (round 4 of the 2026-11-28 review: one policy, and legitimate joined text
/// is not refused). Everything in [`REFUSED_RANGES`] is refused wherever it
/// is. A joiner (ZWNJ U+200C, ZWJ U+200D) is accepted only between two
/// visible characters, as in an emoji sequence (`👨‍👩‍👧‍👦`, `🏳️‍🌈`) or Persian
/// and Indic spelling; at either end, beside a space or beside another joiner
/// it shows nothing and is refused. A variation selector (U+FE0E / U+FE0F)
/// is accepted only straight after a visible character that is not ASCII
/// (`❤️`), or after `0`–`9`, `#` or `*` when U+20E3 follows (the keycap
/// `1️⃣`); never twice in a row, on its own, or after plain text. A tab and a
/// line break are accepted; whether a field takes a line break is its own
/// rule. The desktop implements the same predicate
/// (`desktop/src/lib/fleetLimits.ts`, `fleetRefusedChar`).
pub fn first_forbidden_char(text: &str) -> Option<char> {
    let chars: Vec<char> = text.chars().collect();
    for (at, &c) in chars.iter().enumerate() {
        let previous = at.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(at + 1).copied();
        let refused = if is_joiner(c) {
            // The character before may be an accepted selector (`🏳️‍🌈`).
            !(previous.is_some_and(|p| visible(p) || is_selector(p)) && next.is_some_and(visible))
        } else if is_selector(c) {
            !previous.is_some_and(|p| {
                visible(p)
                    && (!p.is_ascii()
                        || (matches!(p, '0'..='9' | '#' | '*') && next == Some('\u{20E3}')))
            })
        } else {
            always_refused(c) && c != '\t' && c != '\n'
        };
        if refused {
            return Some(c);
        }
    }
    None
}

/// Why a text holding `c` is refused: the character named by its code point,
/// since showing it would show nothing.
pub fn forbidden_reason(c: char) -> String {
    format!(
        "{}; a view and a control send only text that shows as \
         itself, so no control or text-direction character and no invisible one (a joiner is \
         accepted only inside a word or an emoji sequence, a variation selector only after the \
         emoji or symbol it styles)",
        forbidden_char_named(c)
    )
}

/// What [`forbidden_reason`] says of `c` before its rule: `contains`, the
/// kind of character and its code point, and why it is refused where it is.
pub fn forbidden_char_named(c: char) -> String {
    let kind = if c.is_control() {
        "a control character"
    } else if crate::untrusted_text::is_bidi_format_char(c) || matches!(c, '\u{2028}' | '\u{2029}')
    {
        "a text-direction or line-separator character"
    } else {
        "an invisible character"
    };
    let place = if is_joiner(c) {
        ", a joiner that is not between two visible characters"
    } else if is_selector(c) {
        ", a variation selector that is not straight after the emoji or symbol it styles"
    } else {
        ""
    };
    format!("contains {kind} (U+{:04X}{place})", c as u32)
}

fn check_text(value: &str, max: usize) -> Result<(), String> {
    if value.chars().count() > max {
        return Err(format!("is longer than {max} characters"));
    }
    if let Some(c) = first_forbidden_char(value) {
        return Err(forbidden_reason(c));
    }
    Ok(())
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "true/false",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(o) if o.contains_key("@path") => "a bound value (`@path`)",
        Value::Object(_) => "an object",
    }
}

/// Check one property value against its type; the error is the reason,
/// without the property's name.
fn check_value(ty: PropType, v: &Value) -> Result<(), String> {
    let wrong = |want: &str| Err(format!("must be {want}, not {}", type_name(v)));
    match ty {
        PropType::Text(max) => match v {
            Value::String(s) => check_text(s, max),
            _ => wrong("text"),
        },
        PropType::OneOf(values) => match v {
            Value::String(s) if values.contains(&s.as_str()) => Ok(()),
            Value::String(s) => Err(format!(
                "`{}` is not one of {}",
                shown_value(s),
                or_list(values)
            )),
            _ => wrong(&format!("one of {}", or_list(values))),
        },
        PropType::Bool => match v {
            Value::Bool(_) => Ok(()),
            _ => wrong("true or false"),
        },
        PropType::Number => match v {
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => Ok(()),
            _ => wrong("a number"),
        },
        PropType::PositiveInteger => match v.as_u64() {
            Some(n) if n >= 1 => Ok(()),
            _ => wrong("a whole number of at least 1"),
        },
        PropType::TextOrNumber => match v {
            Value::String(s) => check_text(s, MAX_SHORT_CHARS),
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => Ok(()),
            _ => wrong("a number or text"),
        },
        PropType::Children => match v {
            Value::Array(items) if items.len() > MAX_CHILDREN => {
                Err(format!("names more than {MAX_CHILDREN} children"))
            }
            Value::Array(items) => {
                if items.iter().all(|i| i.as_str().is_some()) {
                    Ok(())
                } else {
                    Err("must list component ids as text".into())
                }
            }
            _ => wrong("a list of component ids"),
        },
        PropType::ChildId => match v {
            Value::String(_) => Ok(()),
            _ => wrong("a component id"),
        },
        PropType::Path => match v {
            Value::String(s) if valid_path(s) => Ok(()),
            Value::String(s) => Err(format!(
                "`{}` is not a path such as `/toClose` (letters, digits, `-`, `_`, at most {MAX_PATH_CHARS} characters)",
                shown_value(s)
            )),
            _ => wrong("a path"),
        },
        PropType::Options => match v {
            Value::Array(items) if items.is_empty() => Err("offers no options".into()),
            Value::Array(items) if items.len() > MAX_OPTIONS => {
                Err(format!("offers more than {MAX_OPTIONS} options"))
            }
            Value::Array(items) => {
                let mut seen = BTreeSet::new();
                for item in items {
                    let Some(s) = item.as_str() else {
                        return Err("must list options as text".into());
                    };
                    check_text(s, MAX_SHORT_CHARS).map_err(|e| format!("an option {e}"))?;
                    if s.trim().is_empty() {
                        return Err("has an empty option".into());
                    }
                    if !seen.insert(s) {
                        return Err(format!("offers `{}` twice", shown_value(s)));
                    }
                }
                Ok(())
            }
            _ => wrong("a list of options"),
        },
        PropType::Repo => match v {
            Value::String(s) if crate::github_names::is_repo_slug(s) => Ok(()),
            Value::String(s) => Err(format!("`{}` is not `owner/name`", shown_value(s))),
            _ => wrong("`owner/name`"),
        },
        PropType::Html(max) => match v {
            Value::String(s) if s.len() > max => Err(format!(
                "is {} bytes of HTML; at most {max} bytes ({} KiB) is accepted, so make the page smaller",
                s.len(),
                max / 1024
            )),
            Value::String(s) if s.trim().is_empty() => {
                Err("is empty; a page needs HTML to draw, not a blank string".into())
            }
            Value::String(_) => Ok(()),
            _ => wrong("an HTML document as text"),
        },
        PropType::ChartData => check_rows(
            v,
            MAX_CHART_POINTS,
            &[
                ("label", PropType::Text(MAX_SHORT_CHARS), true),
                ("value", PropType::Number, true),
                ("tone", PropType::OneOf(TONES), false),
            ],
        ),
        PropType::TimelineItems => check_rows(
            v,
            MAX_TIMELINE_ITEMS,
            &[
                ("time", PropType::Text(MAX_SHORT_CHARS), true),
                ("text", PropType::Text(MAX_SHORT_CHARS * 2), true),
                ("tone", PropType::OneOf(TONES), false),
            ],
        ),
    }
}

fn check_rows(v: &Value, max: usize, fields: &[(&str, PropType, bool)]) -> Result<(), String> {
    let Value::Array(rows) = v else {
        return Err(format!("must be a list, not {}", type_name(v)));
    };
    if rows.len() > max {
        return Err(format!("has more than {max} entries"));
    }
    for (at, row) in rows.iter().enumerate() {
        let Value::Object(row) = row else {
            return Err(format!("entry {at} must be an object"));
        };
        for key in row.keys() {
            if !fields.iter().any(|(name, _, _)| name == key) {
                return Err(format!(
                    "entry {at} has `{}`, which is not one of {}",
                    shown_value(key),
                    or_list(&fields.iter().map(|f| f.0).collect::<Vec<_>>())
                ));
            }
        }
        for (name, ty, needed) in fields {
            match row.get(*name) {
                None if *needed => return Err(format!("entry {at} needs `{name}`")),
                None => {}
                Some(value) => {
                    check_value(*ty, value).map_err(|e| format!("entry {at}'s `{name}` {e}"))?
                }
            }
        }
    }
    Ok(())
}

/// A value as a refusal quotes it: escaped and cut.
fn shown_value(s: &str) -> String {
    let escaped: String = crate::untrusted_text::escape_control_and_bidi(s)
        .chars()
        .flat_map(|c| {
            if always_refused(c) || is_joiner(c) || is_selector(c) {
                c.escape_unicode().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect();
    let mut shown: String = escaped.chars().take(60).collect();
    if escaped.chars().count() > 60 {
        shown.push('…');
    }
    shown
}

/// A `{/path}` placeholder's segments in a PromptButton's text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Placeholder(String),
}

fn template_segments(text: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("{/") {
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        let path = &rest[open + 1..open + close];
        if !valid_path(path) {
            // Not a placeholder: keep it as literal text.
            segments.push(Segment::Literal(rest[..open + close + 1].to_string()));
            rest = &rest[open + close + 1..];
            continue;
        }
        if open > 0 {
            segments.push(Segment::Literal(rest[..open].to_string()));
        }
        segments.push(Segment::Placeholder(path.to_string()));
        rest = &rest[open + close + 1..];
    }
    if !rest.is_empty() {
        segments.push(Segment::Literal(rest.to_string()));
    }
    // Merge adjacent literals.
    let mut merged: Vec<Segment> = Vec::new();
    for segment in segments {
        match (merged.last_mut(), segment) {
            (Some(Segment::Literal(prev)), Segment::Literal(next)) => prev.push_str(&next),
            (_, segment) => merged.push(segment),
        }
    }
    merged
}

/// The `{/path}` placeholders in a PromptButton's text, in order.
pub fn placeholders(text: &str) -> Vec<String> {
    template_segments(text)
        .into_iter()
        .filter_map(|s| match s {
            Segment::Placeholder(p) => Some(p),
            Segment::Literal(_) => None,
        })
        .collect()
}

/// Fill a PromptButton's `{/path}` placeholders from `picked` (a path's
/// value: text, or a list joined as "a, b and c"). `None` while a
/// placeholder it needs is empty, which is when the button is disabled.
pub fn fill_placeholders(text: &str, picked: &HashMap<String, Value>) -> Option<String> {
    let mut out = String::new();
    for segment in template_segments(text) {
        match segment {
            Segment::Literal(literal) => out.push_str(&literal),
            Segment::Placeholder(path) => {
                let filled = match picked.get(&path)? {
                    Value::String(s) => s.clone(),
                    Value::Array(items) => join_choices(
                        &items
                            .iter()
                            .filter_map(|i| i.as_str().map(str::to_string))
                            .collect::<Vec<_>>(),
                    ),
                    _ => return None,
                };
                if filled.trim().is_empty() {
                    return None;
                }
                out.push_str(&filled);
            }
        }
    }
    Some(out)
}

/// Check a view sent as JSON `bytes` against the latest catalog
/// ([`CATALOG_VERSION_LATEST`]): what a client that draws every version this
/// build knows accepts. Every reason found is returned (at most
/// [`MAX_REPORTED_REFUSALS`], then one saying how many more), so a composer
/// can fix them in one round.
pub fn validate_view(bytes: &[u8]) -> Result<ValidatedView, Vec<Refusal>> {
    validate_view_at(bytes, CATALOG_VERSION_LATEST)
}

/// [`validate_view`] against catalog version `version` (issue #2616): a
/// component that version does not have is refused with the version it
/// needs, the version asked for, and the command that prints the catalog
/// asked for. An unknown version is checked as the latest.
pub fn validate_view_at(bytes: &[u8], version: u32) -> Result<ValidatedView, Vec<Refusal>> {
    let version = version.clamp(CATALOG_VERSION_FIRST, CATALOG_VERSION_LATEST);
    let mut problems = Problems::default();
    if bytes.len() > MAX_VIEW_BYTES {
        problems.view(format!(
            "the view is {} KiB; at most {} KiB is accepted",
            bytes.len().div_ceil(1024),
            MAX_VIEW_BYTES / 1024
        ));
        return Err(problems.0);
    }
    let messages: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => {
            let html =
                version >= CATALOG_VERSION_HTML && bytes.trim_ascii_start().starts_with(b"<");
            let hint = if html {
                ". It starts like HTML: keep the page in a file of its own, and let a program write the JSON with it as a page's `html`, such as `jq -n --rawfile html page.html '…'`, not by hand"
            } else {
                ""
            };
            problems.view(format!("the view is not JSON: {e}{hint}"));
            return Err(problems.0);
        }
    };
    match check_messages(&messages, version, &mut problems) {
        Some(view) if problems.0.is_empty() => Ok(view),
        _ => {
            let mut refusals = problems.0;
            if refusals.len() > MAX_REPORTED_REFUSALS {
                let more = refusals.len() - MAX_REPORTED_REFUSALS;
                refusals.truncate(MAX_REPORTED_REFUSALS);
                refusals.push(Refusal {
                    component_id: None,
                    message: None,
                    reason: format!("and {more} more"),
                });
            }
            Err(refusals)
        }
    }
}

fn check_messages(
    messages: &Value,
    version: u32,
    problems: &mut Problems,
) -> Option<ValidatedView> {
    let Value::Array(list) = messages else {
        problems.view("the view must be a JSON array of A2UI messages");
        return None;
    };
    if list.len() > MAX_MESSAGES {
        problems.view(format!(
            "the view has {} messages; at most {MAX_MESSAGES} are accepted",
            list.len()
        ));
        return None;
    }
    let mut surface: Option<String> = None;
    let mut components: Vec<&serde_json::Map<String, Value>> = Vec::new();
    let mut data: Vec<(usize, &str, &Value)> = Vec::new();
    let mut created = 0;
    for (at, message) in list.iter().enumerate() {
        let Value::Object(message) = message else {
            problems.message(at, "must be an object");
            continue;
        };
        if message.get("version").and_then(Value::as_str) != Some(A2UI_VERSION) {
            problems.message(at, format!("`version` must be \"{A2UI_VERSION}\""));
        }
        let kinds: Vec<&String> = message.keys().filter(|k| *k != "version").collect();
        let [kind] = kinds.as_slice() else {
            problems.message(
                at,
                "must hold exactly one of `createSurface`, `updateComponents` or `updateDataModel`",
            );
            continue;
        };
        let Some(Value::Object(body)) = message.get(kind.as_str()) else {
            problems.message(at, format!("`{}` must be an object", shown_value(kind)));
            continue;
        };
        let allowed: &[&str] = match kind.as_str() {
            "createSurface" => &["surfaceId", "catalogId"],
            "updateComponents" => &["surfaceId", "components"],
            "updateDataModel" => &["surfaceId", "path", "value"],
            other => {
                problems.message(
                    at,
                    format!(
                        "`{}` is not a message this deck accepts (createSurface, updateComponents or updateDataModel)",
                        shown_value(other)
                    ),
                );
                continue;
            }
        };
        for key in body.keys() {
            if !allowed.contains(&key.as_str()) {
                problems.message(
                    at,
                    format!(
                        "`{kind}` has `{}`, which it does not take",
                        shown_value(key)
                    ),
                );
            }
        }
        match body.get("surfaceId").and_then(Value::as_str) {
            Some(id) if prototype_name(id) => problems.message(
                at,
                format!(
                    "`surfaceId` may not be `{id}`: it is a name every JavaScript object already has"
                ),
            ),
            Some(id) if valid_id(id) => match &surface {
                None => surface = Some(id.to_string()),
                Some(first) if first == id => {}
                Some(_) => problems.message(at, "names another surface; a view is one surface"),
            },
            _ => problems.message(at, "needs a `surfaceId` (letters, digits, `-`, `_`)"),
        }
        match kind.as_str() {
            "createSurface" => {
                created += 1;
                if body.get("catalogId").and_then(Value::as_str) != Some(CATALOG_ID) {
                    problems.message(
                        at,
                        format!("`catalogId` must be the deck's catalog, `{CATALOG_ID}`"),
                    );
                }
            }
            "updateComponents" => match body.get("components") {
                Some(Value::Array(items)) => {
                    for item in items {
                        match item {
                            Value::Object(c) => components.push(c),
                            _ => problems.message(at, "every component must be an object"),
                        }
                    }
                }
                _ => problems.message(at, "`components` must be a list"),
            },
            "updateDataModel" => {
                match (body.get("path").and_then(Value::as_str), body.get("value")) {
                    (Some(path), Some(value)) => data.push((at, path, value)),
                    _ => problems.message(at, "needs a `path` and a `value`"),
                }
            }
            _ => {}
        }
    }
    if created != 1 {
        problems.view(format!(
            "a view has exactly one `createSurface`; this one has {created}"
        ));
    }
    if components.len() > MAX_COMPONENTS {
        problems.view(format!(
            "the view has {} components; at most {MAX_COMPONENTS} are accepted",
            components.len()
        ));
        return None;
    }

    // Components: ids, types and properties.
    let mut by_id: BTreeMap<&str, (&ComponentDef, &serde_json::Map<String, Value>)> =
        BTreeMap::new();
    let mut deck_refs = Vec::new();
    let mut agent_refs = Vec::new();
    let mut prompt_buttons = Vec::new();
    let mut text_fields = Vec::new();
    let mut html_pages = Vec::new();
    let mut page_htmls: Vec<&str> = Vec::new();
    let mut input_paths: HashMap<String, (&str, Option<Vec<&str>>, bool)> = HashMap::new();
    let mut inputs: BTreeMap<String, InputSpec> = BTreeMap::new();
    for c in &components {
        let id = match c.get("id") {
            Some(Value::String(id)) if prototype_name(id) => {
                problems.component(
                    id,
                    "this id is a name every JavaScript object already has (`__proto__`, `constructor`, `prototype`, `toString` and the like); choose another",
                );
                continue;
            }
            Some(Value::String(id)) if id == MESSAGE_SOURCE_ID => {
                problems.component(
                    id,
                    format!("the deck keeps the id `{MESSAGE_SOURCE_ID}` for the user's messages; choose another"),
                );
                continue;
            }
            // PRD #2737 (audit finding 6): a page's `data-fleet-open` and
            // `data-fleet-ref` name deck targets in this form, and the deck
            // lists their facts under the target in the same map as the
            // components' (`checked_refs`), so no component id may read as one.
            Some(Value::String(id))
                if version >= CATALOG_VERSION_HTML
                    && crate::fleet_page_html::parse_target(id).is_some() =>
            {
                problems.component(
                    id,
                    "this id reads as a deck target (`pr:<number>`, `issue:<number>` or `agent:<id>`), the form a page's buttons and badges use; choose another, such as `pr-41`",
                );
                continue;
            }
            Some(Value::String(id)) if valid_id(id) => id.as_str(),
            Some(Value::String(id)) => {
                problems.component(
                    id,
                    format!(
                        "an id is letters, digits, `-`, `_`, `.` or `:`, at most {MAX_ID_CHARS} characters"
                    ),
                );
                continue;
            }
            _ => {
                let shown: String = serde_json::to_string(c)
                    .unwrap_or_default()
                    .chars()
                    .take(80)
                    .collect();
                problems.view(format!(
                    "a component has no `id`: {}",
                    crate::untrusted_text::escape_control_and_bidi(&shown)
                ));
                continue;
            }
        };
        let Some(kind) = c.get("component").and_then(Value::as_str) else {
            problems.component(id, "has no `component` type");
            continue;
        };
        let Some(def) = component(kind) else {
            problems.component(id, format!("`{}` is not in the catalog", shown_value(kind)));
            continue;
        };
        if !def.in_version(version) {
            problems.component(
                id,
                format!(
                    "`{}` is in catalog version {}; the deck asked for version {version}, so use only what `{}` prints",
                    def.name,
                    def.since,
                    catalog_command(version)
                ),
            );
        }
        if by_id.contains_key(id) {
            problems.component(id, "this id is used twice");
            continue;
        }
        by_id.insert(id, (def, c));
        for (name, value) in c.iter() {
            if name == "id" || name == "component" {
                continue;
            }
            let prop = if name == WEIGHT.name {
                Some(&WEIGHT)
            } else {
                def.prop(name)
            };
            let Some(prop) = prop else {
                problems.component(
                    id,
                    format!("{} has no property `{}`", def.name, shown_value(name)),
                );
                continue;
            };
            if let Err(reason) = check_value(prop.ty, value) {
                problems.component(id, format!("`{name}` {reason}"));
            }
        }
        for p in def.props.iter().filter(|p| p.required) {
            if !c.contains_key(p.name) {
                problems.component(id, format!("{} needs `{}`", def.name, p.name));
            }
        }
        let text = |name: &str| c.get(name).and_then(Value::as_str);
        match def.name {
            "Progress" => {
                if c.get("max")
                    .and_then(Value::as_f64)
                    .is_some_and(|max| max <= 0.0)
                {
                    problems.component(id, "`max` must be greater than 0");
                }
            }
            "DeckRef" => {
                let kind = match text("kind") {
                    Some("pull_request") => Some(DeckRefKind::PullRequest),
                    Some("issue") => Some(DeckRefKind::Issue),
                    Some("main-ci") => Some(DeckRefKind::MainCi),
                    _ => None,
                };
                let number = c.get("number").and_then(Value::as_u64);
                match kind {
                    Some(DeckRefKind::MainCi) if c.contains_key("number") => {
                        problems.component(id, "a `main-ci` DeckRef takes no `number`")
                    }
                    Some(DeckRefKind::PullRequest | DeckRefKind::Issue)
                        if !c.contains_key("number") =>
                    {
                        problems.component(id, "a `pull_request` or `issue` DeckRef needs `number`")
                    }
                    _ => {}
                }
                if let Some(kind) = kind {
                    deck_refs.push(DeckRefSpec {
                        component_id: id.to_string(),
                        kind,
                        number: if kind == DeckRefKind::MainCi {
                            None
                        } else {
                            number
                        },
                        repo: text("repo").map(str::to_string),
                    });
                }
            }
            HTML_PAGE | SCRIPT_PAGE => {
                html_pages.push(id.to_string());
                let html = text("html").filter(|html| html.len() <= MAX_HTML_BYTES);
                page_htmls.extend(html);
                // PRD #3038: refused rather than drawn with its scripts dead.
                if def.name == HTML_PAGE
                    && version >= CATALOG_VERSION_SCRIPTS
                    && html.is_some_and(crate::fleet_page_html::has_scripts)
                {
                    problems.component(
                        id,
                        format!(
                            "an `{HTML_PAGE}` runs no scripts, and this one has a `<script>`, an event attribute such as `onclick` or a `javascript:` address; send the whole view with a `{SCRIPT_PAGE}` in its place (`brief send --file`), or take the scripts out. \"{}\" describes it",
                            catalog_command(version)
                        ),
                    );
                }
                for (attribute, advice) in [
                    (
                        crate::fleet_page_html::DECISION_ATTRIBUTE,
                        "Give the question a short name, such as `merge-pr-41`, the same on all its buttons",
                    ),
                    ("id", "Give the button a short one, such as `merge-41`"),
                ] {
                    let long = html.map_or_else(Vec::new, |html| {
                        crate::fleet_page_html::long_button_names(
                            html,
                            attribute,
                            MAX_BUTTON_NAME_CHARS,
                        )
                    });
                    if let Some((start, length)) = long.first() {
                        let more = match long.len() - 1 {
                            0 => String::new(),
                            n => format!(" ({n} more like it)"),
                        };
                        problems.component(
                            id,
                            format!(
                                "a button's `{attribute}` is at most {MAX_BUTTON_NAME_CHARS} characters; the one that starts `{}` has {length}{more}. {advice}",
                                shown_value(start)
                            ),
                        );
                    }
                }
                // Issue #3007: refused here, so the dispatcher fixes it before
                // the user presses it.
                for prompt in html.map_or_else(Vec::new, crate::fleet_page_html::command_prompts) {
                    let leader = prompt.leader;
                    let button = match &prompt.id {
                        Some(name) => format!("button `{}`", shown_value(name)),
                        None => "a button with no `id`".to_string(),
                    };
                    problems.component(
                        id,
                        format!(
                            "{button} sends a prompt that starts with `{leader}` (`{}`), which would run a command in your input box instead of reaching you as a message; start its `data-fleet-prompt` with a word",
                            shown_value(&prompt.start)
                        ),
                    );
                }
            }
            "AgentRef" => {
                if let Some(agent) = text("agent") {
                    agent_refs.push(AgentRefSpec {
                        component_id: id.to_string(),
                        agent: agent.to_string(),
                    });
                }
            }
            "PromptButton" => {
                if let (Some(agent), Some(button_text)) = (text("agent"), text("text")) {
                    if button_text.trim().is_empty() {
                        problems.component(id, "`text` is empty; a button sends its text");
                    }
                    prompt_buttons.push(PromptButtonSpec {
                        component_id: id.to_string(),
                        agent: agent.to_string(),
                        text: button_text.to_string(),
                    });
                }
            }
            "ChoicePicker" | "TextField" => {
                if def.name == "TextField" {
                    text_fields.push(id.to_string());
                }
                if let Some(path) = text("path").filter(|p| valid_path(p)) {
                    if path == COMPOSED_AT_PATH {
                        problems.component(id, format!("`{COMPOSED_AT_PATH}` is the deck's"));
                    }
                    let options = (def.name == "ChoicePicker").then(|| {
                        c.get("options")
                            .and_then(Value::as_array)
                            .map(|o| o.iter().filter_map(Value::as_str).collect::<Vec<&str>>())
                            .unwrap_or_default()
                    });
                    let multiple = c.get("multiple").and_then(Value::as_bool) == Some(true);
                    if let Some((other, _, _)) = input_paths.get(path) {
                        problems.component(
                            id,
                            format!("`{path}` is already bound by `{}`", shown_id(other)),
                        );
                    } else {
                        inputs.insert(
                            path.to_string(),
                            InputSpec {
                                component_id: id.to_string(),
                                kind: match &options {
                                    Some(options) => InputKind::Choice {
                                        options: options.iter().map(|o| o.to_string()).collect(),
                                        multiple,
                                    },
                                    None => InputKind::Text {
                                        multiline: c.get("multiline").and_then(Value::as_bool)
                                            == Some(true),
                                    },
                                },
                            },
                        );
                        input_paths.insert(path.to_string(), (id, options, multiple));
                    }
                }
            }
            _ => {}
        }
    }

    // Children, Board lanes, one parent each, cycles and reachability.
    // A view is a tree (review finding of 2026-11-28): a component listed by
    // two parents would be drawn under each, and layers of shared children
    // multiply into far more drawn components than the view holds.
    let mut parent_of: BTreeMap<&str, &str> = BTreeMap::new();
    for (id, (def, c)) in &by_id {
        if !def.is_container() {
            continue;
        }
        let children = def.child_ids(c);
        let mut seen = BTreeSet::new();
        for child in children {
            if !seen.insert(child) {
                problems.component(id, format!("names child `{}` twice", shown_id(child)));
                continue;
            }
            if child == "root" {
                problems.component(
                    id,
                    "names `root` as a child; `root` is drawn first and is nobody's child",
                );
            } else if by_id.contains_key(child) {
                match parent_of.get(child) {
                    Some(first) => problems.component(
                        child,
                        format!(
                            "is a child of both `{}` and `{}`; a view is a tree, so each component has one parent (give the second use its own id)",
                            shown_id(first),
                            shown_id(id)
                        ),
                    ),
                    None => {
                        parent_of.insert(child, id);
                    }
                }
            }
            match by_id.get(child) {
                None => problems.component(
                    id,
                    format!("child `{}` names no component", shown_id(child)),
                ),
                Some((child_def, _)) if def.name == "Board" && child_def.name != "Lane" => problems
                    .component(
                        id,
                        format!(
                            "a Board's children must be Lanes; `{}` is a {}",
                            shown_id(child),
                            child_def.name
                        ),
                    ),
                _ => {}
            }
        }
        if def.name == "Item" {
            check_item(id, c, &by_id, problems);
        }
    }
    let children_of = |id: &str| -> Vec<&str> {
        by_id
            .get(id)
            .map(|(def, c)| def.child_ids(c))
            .unwrap_or_default()
    };
    let mut reachable: BTreeSet<&str> = BTreeSet::new();
    if by_id.contains_key("root") {
        // Iterative depth-first walk; a child already on the current path is
        // a cycle.
        let mut on_path: Vec<&str> = Vec::new();
        let mut stack: Vec<(&str, bool)> = vec![("root", false)];
        let mut cycles = BTreeSet::new();
        let mut reported_depth = false;
        while let Some((id, leaving)) = stack.pop() {
            if leaving {
                on_path.pop();
                continue;
            }
            if on_path.contains(&id) {
                if cycles.insert(id) {
                    problems.component(id, "is its own ancestor (a cycle)");
                }
                continue;
            }
            if !by_id.contains_key(id) || !reachable.insert(id) {
                continue;
            }
            // `on_path` holds `id`'s ancestors, so its length is `id`'s level.
            // Reported once, at the first component too deep; the walk goes on
            // so what lies below is not also reported as unreachable.
            if on_path.len() > MAX_DEPTH && !reported_depth {
                reported_depth = true;
                problems.component(
                        id,
                        format!(
                            "is {} levels below `root`; the desktop draws at most {MAX_DEPTH} levels, so nest fewer containers",
                            on_path.len()
                    ),
                );
            }
            on_path.push(id);
            stack.push((id, true));
            for child in children_of(id).into_iter().rev() {
                if on_path.contains(&child) {
                    if cycles.insert(child) {
                        problems.component(child, "is its own ancestor (a cycle)");
                    }
                } else {
                    stack.push((child, false));
                }
            }
        }
    } else {
        problems.view("no component has the id `root`, which is drawn first");
    }
    if by_id.contains_key("root") {
        for id in by_id.keys().filter(|id| !reachable.contains(*id)) {
            problems.component(id, "is not reachable from `root`, so it is never drawn");
        }
    }

    // Placeholders.
    for button in &prompt_buttons {
        for path in placeholders(&button.text) {
            if !input_paths.contains_key(&path) {
                problems.component(
                    &button.component_id,
                    format!("placeholder {{{path}}} has no ChoicePicker or TextField bound to it"),
                );
            }
        }
    }

    // The data model.
    let mut composed_at = None;
    // The starting text of each TextField path, in characters: what its
    // placeholders are first drawn with.
    let mut starting_chars: HashMap<&str, usize> = HashMap::new();
    // The starting text itself, for the check of what a PromptButton's text
    // can start with.
    let mut starting_text: HashMap<&str, &str> = HashMap::new();
    for (at, path, value) in data {
        if path == COMPOSED_AT_PATH {
            match value.as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()) {
                Some(when) => composed_at = Some(when.with_timezone(&Utc)),
                None => problems.message(
                    at,
                    format!("`{COMPOSED_AT_PATH}` must be an ISO 8601 time, such as 2026-11-28T10:00:00Z"),
                ),
            }
            continue;
        }
        let Some((_, options, multiple)) = input_paths.get(path) else {
            problems.message(
                at,
                format!(
                    "sets `{}`, which no ChoicePicker or TextField binds",
                    shown_value(path)
                ),
            );
            continue;
        };
        let check = |s: &str| -> Result<(), String> {
            check_text(s, MAX_TEXT_CHARS)?;
            match options {
                Some(options) if !options.contains(&s) => Err(format!(
                    "`{}` is not one of the picker's options",
                    shown_value(s)
                )),
                _ => Ok(()),
            }
        };
        if options.is_none()
            && let Value::String(s) = value
        {
            starting_chars.insert(path, s.chars().count());
            starting_text.insert(path, s.as_str());
        }
        let result = match value {
            Value::String(s) => check(s),
            Value::Array(items) if options.is_some() && *multiple => {
                // Each option at most once: a starting list is what the user
                // could have picked, and a repeated option would let a short
                // view fill a placeholder with a list far longer than its
                // options (review of 2026-11-28, round 6, B1).
                let mut seen = BTreeSet::new();
                items.iter().try_for_each(|i| {
                    let s = i.as_str().ok_or("must be text".to_string())?;
                    check(s)?;
                    if seen.insert(s) {
                        Ok(())
                    } else {
                        Err(format!("lists `{}` twice", shown_value(s)))
                    }
                })
            }
            _ => Err(format!(
                "must be {}, not {}",
                if options.is_some() && *multiple {
                    "text or a list of the picker's options"
                } else {
                    "text"
                },
                type_name(value)
            )),
        };
        if let Err(reason) = result {
            problems.message(at, format!("the value of `{path}` {reason}"));
        }
    }
    if composed_at.is_none()
        && !problems
            .0
            .iter()
            .any(|p| p.reason.contains(COMPOSED_AT_PATH))
    {
        problems.view(format!(
            "no `updateDataModel` sets `{COMPOSED_AT_PATH}` to when the view was composed"
        ));
    }

    // A PromptButton's text at its longest: every placeholder filled with
    // the longest value bound to its path (a ChoicePicker's longest option,
    // or all of a `multiple` one's options joined; a TextField's starting
    // text). A short template that names a placeholder many times would
    // otherwise multiply a long value into far more text than any control
    // may send, and a client drawing the button builds that text first
    // (review of 2026-11-28, round 6, B1).
    for button in &prompt_buttons {
        let longest = |path: &str| -> usize {
            match input_paths.get(path) {
                Some((_, Some(options), true)) => {
                    join_choices(&options.iter().map(|o| o.to_string()).collect::<Vec<_>>())
                        .chars()
                        .count()
                }
                Some((_, Some(options), false)) => {
                    options.iter().map(|o| o.chars().count()).max().unwrap_or(0)
                }
                Some((_, None, _)) => starting_chars.get(path).copied().unwrap_or(0),
                None => 0,
            }
        };
        let filled: usize = template_segments(&button.text)
            .iter()
            .map(|segment| match segment {
                Segment::Literal(literal) => literal.chars().count(),
                Segment::Placeholder(path) => longest(path),
            })
            .fold(0usize, usize::saturating_add);
        if filled > MAX_SENT_TEXT_CHARS {
            problems.component(
                &button.component_id,
                format!(
                    "`text` could be {filled} characters once its placeholders are filled with the longest option or starting text bound to them; a control sends at most {MAX_SENT_TEXT_CHARS}, so name a placeholder fewer times or offer shorter values"
                ),
            );
        }
        // Issue #2620: what the button's text can start with once filled.
        // The press is typed into the agent's input box, where a leading
        // `/`, `!` or `#` runs a command, so the template's first text, or
        // every value its first placeholder can be filled with, must not.
        let segments = template_segments(&button.text);
        let starts: Vec<&str> = match segments.iter().find(|segment| match segment {
            Segment::Literal(literal) => !literal.trim().is_empty(),
            Segment::Placeholder(_) => true,
        }) {
            Some(Segment::Literal(literal)) => vec![literal.as_str()],
            Some(Segment::Placeholder(path)) => match input_paths.get(path.as_str()) {
                Some((_, Some(options), _)) => options.clone(),
                Some((_, None, _)) => starting_text
                    .get(path.as_str())
                    .copied()
                    .into_iter()
                    .collect(),
                None => Vec::new(),
            },
            None => Vec::new(),
        };
        if let Some(reason) = starts
            .iter()
            .find_map(|start| crate::typed_delivery::agent_text_refusal("`text`", start))
        {
            problems.component(&button.component_id, reason);
        }
    }

    // Home directories (the view may be shown beyond this machine).
    let text = messages.to_string();
    if ["/home/", "/Users/"].iter().any(|home| text.contains(home)) {
        problems.view(
            "the view contains a home-directory path; leave it out, since the view may be shown or shared beyond this machine",
        );
    }

    Some(ValidatedView {
        messages: messages.clone(),
        catalog_version: version,
        surface_id: surface.unwrap_or_default(),
        composed_at: composed_at?,
        component_count: by_id.len(),
        deck_refs,
        agent_refs,
        prompt_buttons,
        text_fields,
        html_pages,
        page_section: {
            let pages: Vec<crate::fleet_page_html::IdIndex> = page_htmls
                .into_iter()
                .map(crate::fleet_page_html::IdIndex::of)
                .collect();
            crate::fleet_page_html::first_replaceable_section(&pages).map(str::to_string)
        },
        inputs,
    })
}

/// Issue #2616: what an `Item` names beyond the types of its properties: its
/// `reference` is a `DeckRef` or an `AgentRef`, and its `actions` are
/// `PromptButton`s. A child id that names no component is reported by the
/// walk over every container's children.
fn check_item(
    id: &str,
    c: &serde_json::Map<String, Value>,
    by_id: &BTreeMap<&str, (&ComponentDef, &serde_json::Map<String, Value>)>,
    problems: &mut Problems,
) {
    if let Some(reference) = c.get("reference").and_then(Value::as_str)
        && let Some((def, _)) = by_id.get(reference)
        && !matches!(def.name, "DeckRef" | "AgentRef")
    {
        problems.component(
            id,
            format!(
                "an Item's `reference` must be a DeckRef or an AgentRef; `{}` is a {}",
                shown_id(reference),
                def.name
            ),
        );
    }
    for action in c
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if let Some((def, _)) = by_id.get(action)
            && def.name != "PromptButton"
        {
            problems.component(
                id,
                format!(
                    "an Item's `actions` must be PromptButtons; `{}` is a {}",
                    shown_id(action),
                    def.name
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPATCHER_VIEW: &str = include_str!("../tests/fixtures/fleet_view/dispatcher_view.json");

    fn refused(json: &str) -> Vec<Refusal> {
        validate_view(json.as_bytes()).expect_err("the view should be refused")
    }

    /// The view as text, its reasons one per line.
    fn reasons(json: &str) -> String {
        refused(json)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A view of `components` (JSON objects, comma-separated), with the
    /// surface and `/composedAt` around them.
    fn view_of(components: &str) -> String {
        format!(
            r#"[
  {{"version": "1.0", "createSurface": {{"surfaceId": "fleet", "catalogId": "{CATALOG_ID}"}}}},
  {{"version": "1.0", "updateComponents": {{"surfaceId": "fleet", "components": [{components}]}}}},
  {{"version": "1.0", "updateDataModel": {{"surfaceId": "fleet", "path": "/composedAt", "value": "2026-11-28T10:00:00Z"}}}}
]"#
        )
    }

    fn assert_refused_naming(json: &str, id: &str, words: &str) {
        let refusals = refused(json);
        assert!(
            refusals
                .iter()
                .any(|r| r.component_id.as_deref() == Some(id) && r.reason.contains(words)),
            "expected a refusal naming `{id}` with {words:?}; got:\n{}",
            refusals
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn the_round_three_dispatcher_view_is_accepted() {
        let view = validate_view(DISPATCHER_VIEW.as_bytes()).unwrap_or_else(|refusals| {
            panic!(
                "refused:\n{}",
                refusals
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        });
        assert_eq!(view.surface_id, "fleet");
        assert_eq!(
            view.composed_at,
            "2026-11-27T20:40:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert!(view.component_count > 50, "{}", view.component_count);
        assert!(view.deck_refs.iter().any(|r| r.component_id == "b-2501"
            && r.kind == DeckRefKind::PullRequest
            && r.number == Some(2501)
            && r.repo.is_none()));
        assert!(
            view.agent_refs
                .iter()
                .any(|r| r.agent == "dispatch-prd-2557-mockups")
        );
        let go = view.prompt_button("d-2557-go").expect("the button");
        assert_eq!(go.agent, "dispatcher");
        assert_eq!(
            placeholders(&go.text),
            ["/placement".to_string(), "/stale".to_string()]
        );
    }

    #[test]
    fn the_printed_example_is_a_valid_view() {
        let view = validate_view(EXAMPLE_VIEW.as_bytes()).expect("the example passes");
        assert!(
            view.deck_refs
                .iter()
                .any(|r| r.kind == DeckRefKind::MainCi && r.number.is_none())
        );
        assert!(catalog_text().contains(EXAMPLE_VIEW));
        // PRD #2737: version 3 prints a page as its example.
        let page =
            validate_view_at(EXAMPLE_PAGE_VIEW.as_bytes(), 3).expect("the page example passes");
        assert_eq!(page.html_pages, ["page"]);
        // Every button of the examples that sends a prompt names its decision,
        // as the guidance asks: a dispatcher copies what it is shown.
        for (what, shown) in [("view", EXAMPLE_PAGE_VIEW), ("guidance", PAGE_GUIDANCE)] {
            let buttons: Vec<&str> = shown
                .split("<button ")
                .skip(1)
                .filter_map(|rest| rest.split('>').next())
                .filter(|tag| tag.contains("data-fleet-prompt="))
                .collect();
            assert!(!buttons.is_empty(), "{what}");
            for tag in buttons {
                assert!(tag.contains("data-fleet-decision="), "{what}: {tag}");
            }
        }
        assert!(validate_view_at(EXAMPLE_PAGE_VIEW.as_bytes(), 2).is_err());
    }

    /// PRD #2737: an `HtmlPage` holds more than whitespace and at most
    /// [`MAX_HTML_BYTES`] bytes of UTF-8, keeps line breaks and tabs, and a
    /// press of it sends a prompt with no values, typeable as a message.
    #[test]
    fn an_html_page_is_bounded_and_its_presses_send_a_prompt() {
        let page = |html: &str| {
            view_of(&format!(
                r#"{{"id": "root", "component": "Column", "children": ["page"]}},
                   {{"id": "page", "component": "HtmlPage", "html": {}}}"#,
                serde_json::to_string(html).unwrap()
            ))
        };
        let accepted = validate_view(page("<p>One</p>\n\t<p>Two</p>").as_bytes()).unwrap();
        assert_eq!(accepted.html_pages, ["page"]);
        assert_refused_naming(&page(" \n "), "page", "empty");
        let cap = "a".repeat(MAX_HTML_BYTES);
        assert!(validate_view(page(&cap).as_bytes()).is_ok());
        assert_refused_naming(&page(&format!("{cap}a")), "page", "bytes");

        // PR #2918, audit finding G4: a button's decision name and id have a
        // limit, and the refusal says which one is too long, how long it is
        // and what to write instead.
        for (attribute, example) in [("data-fleet-decision", "merge-pr-41"), ("id", "merge-41")] {
            let named = |name: &str| {
                page(&format!(
                    "<button {attribute}=\"{name}\" data-fleet-prompt=\"Merge\">Merge</button>"
                ))
            };
            let longest = "é".repeat(MAX_BUTTON_NAME_CHARS);
            assert!(validate_view(named(&longest).as_bytes()).is_ok());
            for words in [attribute, "at most 256", "has 257", example] {
                assert_refused_naming(&named(&format!("{longest}x")), "page", words);
            }
        }

        // Issue #3007: a button whose prompt starts with a command character is
        // refused when the page is sent, named by its id, or by its prompt
        // when it has none. The same rule as the press's.
        let prompting = |attributes: &str, prompt: &str| {
            page(&format!(
                "<button {attributes} data-fleet-prompt=\"{prompt}\">Go</button>"
            ))
        };
        for (prompt, leader) in [
            ("/clear", "/"),
            ("!ls", "!"),
            ("#2997: option A", "#"),
            ("  /clear", "/"),
            (" \n\t!ls", "!"),
            ("\u{a0}#2997: option A", "#"),
            ("&#35;2997: option A", "#"),
            ("&#32;&sol;clear", "/"),
            ("&nbsp;&excl;ls", "!"),
            ("&num;2997: option A", "#"),
            ("&ensp;/clear", "/"),
            ("&NonBreakingSpace;&ThickSpace;!ls", "!"),
            ("&nbsp/clear", "/"),
        ] {
            for words in ["`option-a`", &format!("starts with `{leader}`"), "a word"] {
                assert_refused_naming(&prompting("id=\"option-a\"", prompt), "page", words);
            }
        }
        assert_refused_naming(&prompting("", "#2997: option A"), "page", "2997: option A");
        for prompt in ["Take option A of #2997", "Run /cost", "Ship it!", ""] {
            assert!(
                validate_view(prompting("id=\"option-a\"", prompt).as_bytes()).is_ok(),
                "{prompt:?}"
            );
        }

        // A button a page never shows is not one a user can press.
        let unused = page(
            r#"<template><button id="t" data-fleet-prompt="/clear">T</button></template><button id="b" data-fleet-prompt="Go">B</button><plaintext><button id="p" data-fleet-prompt="!ls">P</button>"#,
        );
        assert!(validate_view(unused.as_bytes()).is_ok());

        let none = BTreeMap::new();
        assert!(
            accepted
                .check_control("page", "Hold the release\nAsk me first", &none)
                .is_ok()
        );
        assert!(accepted.check_control("page", "   ", &none).is_err());
        assert!(
            accepted
                .check_control("page", "Hold", &values(&[("/x", one("y"))]))
                .is_err()
        );
        assert!(
            accepted
                .typed_control_refusal("page", "Hold the release")
                .is_none()
        );
        assert!(
            accepted
                .typed_control_refusal("page", "/clear")
                .is_some_and(|why| why.contains("starts with `/`"))
        );
    }

    /// PRD #3038: a `ScriptPage` is held to a page's limits, its buttons and
    /// ids are read as a page's, and a press of it may send any text the deck
    /// can type, as its script makes it up. Version 4's own example passes.
    #[test]
    fn a_script_page_has_the_limits_and_presses_of_a_page() {
        let page = |html: &str| {
            view_of(&format!(
                r#"{{"id": "root", "component": "Column", "children": ["page"]}},
                   {{"id": "page", "component": "ScriptPage", "html": {}}}"#,
                serde_json::to_string(html).unwrap()
            ))
        };
        let view = validate_view(
            page("<section id=\"ask\"><input></section><script>1</script>").as_bytes(),
        )
        .unwrap();
        assert_eq!(view.html_pages, ["page"]);
        assert_eq!(view.page_section.as_deref(), Some("ask"));
        let none = BTreeMap::new();
        assert!(view.check_control("page", "Roll out to 10%", &none).is_ok());
        assert!(view.check_control("page", " ", &none).is_err());
        assert!(view.typed_control_refusal("page", "/clear").is_some());
        assert_refused_naming(&page(" \n "), "page", "empty");
        assert_refused_naming(&page(&"a".repeat(MAX_HTML_BYTES + 1)), "page", "bytes");
        assert_refused_naming(
            &page("<button id=\"go\" data-fleet-prompt=\"/clear\">Go</button>"),
            "page",
            "starts with `/`",
        );
        let example = validate_view(EXAMPLE_SCRIPT_VIEW.as_bytes()).expect("the example passes");
        assert_eq!(example.html_pages, ["page"]);
    }

    /// PRD #3038: each command version 4's text gives for making a view from
    /// `page.html` is printed whole and, run as printed, carries HTML with
    /// everything JSON escapes to the deck unchanged. Modules in the folder it
    /// runs in, named like the ones it uses, are not run.
    #[cfg(unix)]
    #[test]
    fn the_script_catalogs_commands_make_a_view_from_an_html_file() {
        let text = catalog_text_at(CATALOG_VERSION_SCRIPTS);
        let html = "<pre class=\"mermaid\">flowchart LR; A[\"Canary<br/>10%\"] --> B</pre>\n<p title='it’s $HOME'>🟢 \\n `tick`</p>\n<script>const t = `Roll out to ${1}%`;\n</script>\n";
        for (name, command) in VIEW_COMMANDS {
            assert!(text.contains(command), "{name}");
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("page.html"), html).unwrap();
            // An agent runs this in the repository it works on, whose files
            // must not become part of the command.
            let trace = dir.path().join("ran");
            for module in ["json.py", "datetime.py"] {
                let code = format!("open({:?}, 'w').close()\n", trace.to_str().unwrap());
                std::fs::write(dir.path().join(module), code).unwrap();
            }
            let run = std::process::Command::new("sh")
                .args(["-c", command])
                .env("PYTHONPATH", dir.path())
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(!trace.exists(), "{name} ran the repository's own code");
            assert!(run.status.success(), "{name}: {run:?}");
            let made = std::fs::read(dir.path().join("brief.json")).unwrap();
            assert!(validate_view(&made).is_ok(), "{name}");
            let made: Value = serde_json::from_slice(&made).unwrap();
            assert_eq!(
                made[1]["updateComponents"]["components"][0]["html"], html,
                "{name}"
            );
        }
    }

    /// PRD #3038: bare HTML sent as a view is refused with how to make the
    /// JSON, where the asked catalog has a page to put it in.
    #[test]
    fn html_sent_as_a_view_is_told_how_to_become_one() {
        let why = |bytes: &[u8], version| {
            validate_view_at(bytes, version).unwrap_err()[0]
                .reason
                .clone()
        };
        for version in [CATALOG_VERSION_HTML, CATALOG_VERSION_SCRIPTS] {
            let said = why(b"\n<!doctype html><p>Hi</p>", version);
            assert!(said.starts_with("the view is not JSON"), "{said}");
            assert!(said.contains("--rawfile html page.html"), "{said}");
        }
        assert!(!why(b"<p>Hi</p>", CATALOG_VERSION_FIRST).contains("--rawfile"));
        assert!(!why(b"{", CATALOG_VERSION_SCRIPTS).contains("--rawfile"));
    }

    /// PRD #3038: version 4's text prints every example file whole, and each
    /// passes the deck's own checks as a page. That they run is checked in a
    /// browser, by `desktop/e2e/catalog-examples.spec.ts`.
    #[test]
    fn the_script_catalog_prints_its_examples_whole() {
        let text = catalog_text_at(CATALOG_VERSION_SCRIPTS);
        for (name, html) in SCRIPT_PAGE_EXAMPLES {
            assert!(text.contains(html), "{name}");
            assert!(!text.contains(&format!("{{{name}}}")), "{name}");
            let view = view_of(&format!(
                r#"{{"id": "root", "component": "Column", "children": ["page"]}},
                   {{"id": "page", "component": "ScriptPage", "html": {}}}"#,
                serde_json::to_string(html).unwrap()
            ));
            assert!(validate_view(view.as_bytes()).is_ok(), "{name}");
        }
        assert!(text.contains(EXAMPLE_SCRIPT_VIEW.trim_end()));
        // One file for each library, so none ships without an example that runs.
        for library in crate::page_libraries::PAGE_LIBRARIES {
            let loads = format!("src=\"lib/{}\"", library.file);
            assert!(
                SCRIPT_PAGE_EXAMPLES
                    .iter()
                    .any(|(_, html)| html.contains(&loads)),
                "{}",
                library.package
            );
        }
    }

    /// Issue #2616: the catalog tells a dispatcher how to compose a view the
    /// user can act on, before the format, how to treat a message from the
    /// user in Fleet, and to send an updated view after acting. Issue #2620:
    /// that a press and a message arrive as the user's own turn, and that a
    /// button's text must not start with a command character.
    #[test]
    fn the_catalog_text_carries_the_composing_guidance() {
        let text = catalog_text();
        let guidance = text
            .find(CATALOG_GUIDANCE)
            .expect("the guidance is printed");
        assert!(guidance < text.find("## Format").unwrap());
        for words in [
            "why it is in the view",
            "what you recommend",
            "next action",
            "on the thing it concerns",
            "With nothing running",
            "only be shown by the app",
            "gives you feedback about your Brief",
            "file an issue",
            "as the user's own turn",
            "must not start with `/`, `!` or `#`",
            "belongs in your conversation, because your terminal is where they answer it",
            // PRD #3014: nothing under a press says this any more, so the
            // catalog carries all of it, at every version.
            "before you do what it asks, acknowledge it",
            "the control itself unchanged",
            "read what the deck holds again (`dot-agent-deck brief get`)",
            "Update everything that the outcome changed, not only the part with the pressed control",
        ] {
            assert!(CATALOG_GUIDANCE.contains(words), "{words}");
        }
        // Issue #3010: an action's outcome may show in more than the section
        // that holds its button, after a press and after a message alike.
        for words in [
            "read the page again (`brief get`) and send every section whose content the outcome changed",
            "the deck refuses a page with a button that does",
        ] {
            assert!(PAGE_GUIDANCE.contains(words), "{words}");
        }
    }

    /// Issue #2616: an Item whose reference, action and detail are each a
    /// child of it.
    const ITEM: &str = r#"{"id": "root", "component": "Column", "children": ["item"]},
        {"id": "item", "component": "Item", "reference": "ref", "summary": "A decision needs you",
         "recommendation": "Hold it", "actions": ["go"], "details": ["why"]},
        {"id": "ref", "component": "DeckRef", "kind": "issue", "number": 2616},
        {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "Hold issue 2616"},
        {"id": "why", "component": "Text", "text": "It waits on a person."}"#;

    /// Issue #2616: `Item` is in catalog version 2 only. Version 2 accepts it,
    /// with its reference, actions and details reachable through it; version
    /// 1 refuses it naming both versions and the command for version 1.
    #[test]
    fn an_item_is_accepted_at_version_two_and_refused_at_version_one() {
        let json = view_of(ITEM);
        let view = validate_view_at(json.as_bytes(), 2).expect("version 2 has Item");
        assert_eq!(view.catalog_version, 2);
        assert_eq!(view.component_count, 5);
        assert_eq!(view.deck_refs.len(), 1);
        assert!(view.prompt_button("go").is_some());
        assert_eq!(
            validate_view(json.as_bytes()).unwrap().catalog_version,
            CATALOG_VERSION_LATEST
        );

        let refusals = validate_view_at(json.as_bytes(), 1).expect_err("version 1 lacks Item");
        let reason = refusals
            .iter()
            .find(|r| r.component_id.as_deref() == Some("item"))
            .map(|r| r.reason.clone())
            .expect("the Item is named");
        for words in [
            "`Item` is in catalog version 2",
            "asked for version 1",
            &catalog_command(1),
        ] {
            assert!(reason.contains(words), "{words:?} in {reason}");
        }
        assert_eq!(refusals.len(), 1, "only the version is wrong: {refusals:?}");
        // A view without Item is the same at either version.
        assert_eq!(
            validate_view_at(DISPATCHER_VIEW.as_bytes(), 1)
                .unwrap()
                .catalog_version,
            1
        );
    }

    /// Issue #2616: an Item's reference is a DeckRef or AgentRef, its
    /// actions are PromptButtons, its child ids must name components, and
    /// it needs a reference and a summary.
    #[test]
    fn an_item_names_a_reference_and_prompt_buttons() {
        let wrong_reference = view_of(
            &ITEM
                .replace(r#""reference": "ref""#, r#""reference": "why""#)
                .replace(r#""details": ["why"]"#, r#""details": ["ref"]"#),
        );
        assert_refused_naming(&wrong_reference, "item", "must be a DeckRef or an AgentRef");
        let wrong_action = view_of(&ITEM.replace(
            r#""actions": ["go"], "details": ["why"]"#,
            r#""actions": ["why"], "details": ["go"]"#,
        ));
        assert_refused_naming(&wrong_action, "item", "must be PromptButtons");
        let missing = view_of(&ITEM.replace(r#""reference": "ref""#, r#""reference": "nobody""#));
        assert_refused_naming(&missing, "item", "names no component");
        let bare = view_of(&ITEM.replace(
            r#""reference": "ref", "summary": "A decision needs you","#,
            "",
        ));
        assert_refused_naming(&bare, "item", "needs `reference`");
        assert_refused_naming(&bare, "item", "needs `summary`");
        let twice = view_of(&ITEM.replace(r#""details": ["why"]"#, r#""details": ["why", "ref"]"#));
        assert_refused_naming(&twice, "item", "names child `ref` twice");
        let not_text = view_of(&ITEM.replace(r#""reference": "ref""#, r#""reference": ["ref"]"#));
        assert_refused_naming(&not_text, "item", "must be a component id");
    }

    /// Scenario: print the first and second catalog versions. Only version two
    /// lists Item and explains that its actions form one decision, while
    /// independent choices belong in their own Item or Card.
    #[test]
    fn the_catalog_text_is_versioned() {
        let first = catalog_text();
        assert_eq!(first, catalog_text_at(1));
        assert!(!first.contains("`Item`"));
        assert!(!first.contains(ITEM_GUIDANCE));
        let second = catalog_text_at(2);
        assert!(second.contains("- `Item`:"));
        assert!(second.contains(ITEM_GUIDANCE));
        let decision_guidance = second
            .split("\n\n")
            .find(|paragraph| {
                paragraph.contains("`Item`")
                    && paragraph.contains("actions")
                    && paragraph.contains("one decision")
            })
            .expect("catalog v2 must explain that each Item's actions are one decision");
        assert!(
            decision_guidance.contains("independent") && decision_guidance.contains("`Card`"),
            "catalog v2 must tell composers to wrap independent choices in their own Item or Card: {decision_guidance}"
        );
        assert!(!second.contains("`HtmlPage`") && !second.contains(PAGE_GUIDANCE));
        // PRD #2737: version 3 adds `HtmlPage` and the page guidance.
        let third = catalog_text_at(3);
        assert!(third.contains("- `HtmlPage`:") && third.contains("- `Item`:"));
        assert!(third.contains(PAGE_GUIDANCE) && third.contains(EXAMPLE_PAGE_VIEW));
        assert!(!third.contains("ScriptPage"));
        // PRD #3038: version 4 adds `ScriptPage`, and says scripts run in it.
        let fourth = catalog_text_at(4);
        assert!(fourth.contains("- `ScriptPage`:") && fourth.contains("- `HtmlPage`:"));
        assert!(fourth.contains(&script_page_guidance()) && fourth.contains(EXAMPLE_SCRIPT_VIEW));
        assert!(!fourth.contains(PAGE_GUIDANCE) && !fourth.contains("{libraries}"));
        assert_eq!(catalog_text_at(99), fourth);
        assert!((1..=4).all(known_catalog_version));
        assert!(!known_catalog_version(0) && !known_catalog_version(5));
        let names = |v: Value| -> Vec<String> {
            v["components"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["name"].as_str().unwrap().to_string())
                .collect()
        };
        assert!(!names(catalog_json()).contains(&"Item".to_string()));
        assert!(names(catalog_json_at(2)).contains(&"Item".to_string()));
        assert_eq!(catalog_json_at(2)["catalog_version"], 2);
        assert!(!names(catalog_json_at(2)).contains(&"HtmlPage".to_string()));
        let third = catalog_json_at(3);
        assert!(names(third.clone()).contains(&"HtmlPage".to_string()));
        assert_eq!(third["limits"]["max_html_bytes"], MAX_HTML_BYTES);
        assert_eq!(
            third["limits"]["max_button_name_chars"],
            MAX_BUTTON_NAME_CHARS
        );
        // The guidance is a constant, so it spells the number out.
        assert_eq!(
            PAGE_GUIDANCE
                .matches(&format!("at most {MAX_BUTTON_NAME_CHARS} characters"))
                .count(),
            2
        );
        assert!(catalog_json_at(2)["limits"].get("max_html_bytes").is_none());
    }

    /// PRD #3014: no version tells an agent about what was retired, or speaks
    /// to a dispatcher only. The example's `agent` value is data, not address.
    #[test]
    fn the_catalog_speaks_to_any_agent_and_names_nothing_retired() {
        for version in CATALOG_VERSION_FIRST..=CATALOG_VERSION_LATEST {
            let text = catalog_text_at(version);
            for gone in [
                "--reply",
                "essage from the user",
                "line under the press",
                "the dispatcher",
                "fleet view",
                "Fleet view",
            ] {
                assert!(!text.contains(gone), "version {version}: {gone:?}");
            }
        }
    }

    #[test]
    fn the_catalog_text_lists_every_component_and_property() {
        let text = catalog_text_at(CATALOG_VERSION_LATEST);
        for c in COMPONENTS {
            assert!(text.contains(&format!("- `{}`:", c.name)), "{}", c.name);
            for p in c.props {
                assert!(
                    text.contains(&format!("`{}`", p.name)),
                    "{}.{}",
                    c.name,
                    p.name
                );
            }
        }
        assert!(text.contains(CATALOG_ID));
        assert!(text.contains("main-ci"));
        assert!(text.contains("brief send"));
        let json = catalog_json_at(CATALOG_VERSION_LATEST);
        assert_eq!(
            json["components"].as_array().unwrap().len(),
            COMPONENTS.len()
        );
        // Version 1 lists every component but the ones later versions added.
        assert_eq!(
            catalog_json()["components"].as_array().unwrap().len(),
            COMPONENTS.iter().filter(|c| c.since == 1).count()
        );
        assert_eq!(json["catalog_id"], CATALOG_ID);
    }

    #[test]
    fn the_catalog_is_the_round_three_catalog() {
        // Version 1 is the round-3 catalog; version 2 adds only `Item`
        // (issue #2616).
        let added = |version: u32| -> Vec<&str> {
            COMPONENTS
                .iter()
                .filter(|c| c.since == version)
                .map(|c| c.name)
                .collect()
        };
        assert_eq!(added(2), ["Item"]);
        // PRD #2737: version 3 adds only `HtmlPage`.
        assert_eq!(added(3), ["HtmlPage"]);
        // PRD #3038: version 4 adds only `ScriptPage`.
        assert_eq!(added(4), ["ScriptPage"]);
        assert!(COMPONENTS.iter().all(|c| matches!(c.since, 1..=4)));
        let names: Vec<&str> = COMPONENTS
            .iter()
            .filter(|c| c.since == 1)
            .map(|c| c.name)
            .collect();
        assert_eq!(
            names,
            [
                "Text",
                "Column",
                "Row",
                "List",
                "Card",
                "Divider",
                "Icon",
                "Stat",
                "Chip",
                "Progress",
                "Chart",
                "Board",
                "Lane",
                "Timeline",
                "DeckRef",
                "AgentRef",
                "ChoicePicker",
                "TextField",
                "PromptButton"
            ]
        );
    }

    #[test]
    fn an_unknown_component_is_refused_by_id() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["x"]},
               {"id": "x", "component": "Button", "text": "go"}"#,
        );
        assert_refused_naming(&json, "x", "`Button` is not in the catalog");
    }

    #[test]
    fn unknown_missing_and_mistyped_properties_are_refused_by_id() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["a", "b", "c", "d", "e"]},
               {"id": "a", "component": "Text", "text": "hi", "color": "red"},
               {"id": "b", "component": "Chip"},
               {"id": "c", "component": "Text", "text": {"@path": "/x"}},
               {"id": "d", "component": "Chip", "text": "x", "tone": "purple"},
               {"id": "e", "component": "Icon", "name": "rocket"}"#,
        );
        assert_refused_naming(&json, "a", "Text has no property `color`");
        assert_refused_naming(&json, "b", "Chip needs `text`");
        assert_refused_naming(&json, "c", "bound value");
        assert_refused_naming(&json, "d", "`purple` is not one of");
        assert_refused_naming(&json, "e", "`rocket` is not one of");
    }

    #[test]
    fn duplicate_ids_missing_children_and_cycles_are_refused_by_id() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["a", "ghost"]},
               {"id": "a", "component": "Row", "children": ["b"]},
               {"id": "b", "component": "Card", "children": ["a"]},
               {"id": "a", "component": "Text", "text": "again"}"#,
        );
        assert_refused_naming(&json, "a", "used twice");
        assert_refused_naming(&json, "root", "child `ghost` names no component");
        assert_refused_naming(&json, "a", "cycle");
    }

    #[test]
    fn an_unreachable_component_and_a_missing_root_are_refused() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": []},
               {"id": "lost", "component": "Text", "text": "never drawn"}"#,
        );
        assert_refused_naming(&json, "lost", "not reachable from `root`");
        let json = view_of(r#"{"id": "top", "component": "Text", "text": "x"}"#);
        assert!(reasons(&json).contains("no component has the id `root`"));
    }

    #[test]
    fn a_board_holds_only_lanes() {
        let json = view_of(
            r#"{"id": "root", "component": "Board", "children": ["l", "t"]},
               {"id": "l", "component": "Lane", "title": "Waits on you"},
               {"id": "t", "component": "Text", "text": "x"}"#,
        );
        assert_refused_naming(
            &json,
            "root",
            "a Board's children must be Lanes; `t` is a Text",
        );
    }

    #[test]
    fn deck_refs_need_a_number_except_main_ci() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["pr", "ci", "ci2", "repo"]},
               {"id": "pr", "component": "DeckRef", "kind": "pull_request"},
               {"id": "ci", "component": "DeckRef", "kind": "main-ci", "number": 3},
               {"id": "ci2", "component": "DeckRef", "kind": "main-ci", "repo": "o/r"},
               {"id": "repo", "component": "DeckRef", "kind": "issue", "number": 2, "repo": "not a repo"}"#,
        );
        assert_refused_naming(&json, "pr", "needs `number`");
        assert_refused_naming(&json, "ci", "takes no `number`");
        assert_refused_naming(&json, "repo", "is not `owner/name`");
        assert!(!reasons(&json).contains("`ci2`"), "{}", reasons(&json));
    }

    #[test]
    fn a_placeholder_needs_an_input_bound_to_its_path() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["go"]},
               {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "Close {/toClose}"}"#,
        );
        assert_refused_naming(
            &json,
            "go",
            "placeholder {/toClose} has no ChoicePicker or TextField bound to it",
        );
    }

    #[test]
    fn message_shape_catalog_id_and_version_are_checked() {
        let json = r#"[
  {"version": "0.9", "createSurface": {"surfaceId": "fleet", "catalogId": "https://example.com/basic.json"}},
  {"version": "1.0", "deleteSurface": {"surfaceId": "fleet"}},
  {"version": "1.0", "updateComponents": {"surfaceId": "other", "components": [{"id": "root", "component": "Divider"}]}},
  {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/composedAt", "value": "yesterday"}},
  {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/nobody", "value": "x"}}
]"#;
        let text = reasons(json);
        for expected in [
            "message 0: `version` must be \"1.0\"",
            "message 0: `catalogId` must be the deck's catalog",
            "message 1: `deleteSurface` is not a message this deck accepts",
            "message 2: names another surface",
            "message 3: `/composedAt` must be an ISO 8601 time",
            "message 4: sets `/nobody`, which no ChoicePicker or TextField binds",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        assert!(reasons("{}").contains("must be a JSON array"));
        assert!(reasons("not json").contains("is not JSON"));
        let no_time = r#"[{"version": "1.0", "createSurface": {"surfaceId": "f", "catalogId": "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
            {"version": "1.0", "updateComponents": {"surfaceId": "f", "components": [{"id": "root", "component": "Divider"}]}}]"#;
        assert!(reasons(no_time).contains("no `updateDataModel` sets `/composedAt`"));
    }

    #[test]
    fn a_starting_value_must_be_one_of_the_pickers_options() {
        let base = r#"{"id": "root", "component": "Column", "children": ["p"]},
               {"id": "p", "component": "ChoicePicker", "path": "/how", "options": ["a", "b"], "multiple": true}"#;
        let with = |value: &str| {
            let mut v: Vec<Value> = serde_json::from_str(&view_of(base)).unwrap();
            v.push(serde_json::json!({"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/how", "value": serde_json::from_str::<Value>(value).unwrap()}}));
            serde_json::to_string(&v).unwrap()
        };
        assert!(validate_view(with(r#"["a", "b"]"#).as_bytes()).is_ok());
        assert!(reasons(&with(r#"["a", "z"]"#)).contains("`z` is not one of the picker's options"));
        assert!(reasons(&with("3")).contains("must be text or a list"));
    }

    #[test]
    fn a_home_directory_path_is_refused() {
        let json = view_of(
            r#"{"id": "root", "component": "Text", "text": "worktree at /home/me/code/x"}"#,
        );
        assert!(reasons(&json).contains("home-directory path"));
    }

    #[test]
    fn control_and_direction_characters_are_refused() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["a", "b"]},
               {"id": "a", "component": "Text", "text": "esc \u001b[31m"},
               {"id": "b", "component": "Chip", "text": "evil \u202e txt"}"#,
        );
        assert_refused_naming(&json, "a", "control or text-direction character");
        assert_refused_naming(&json, "b", "control or text-direction character");
    }

    /// Blocker 1 of the 2026-11-28 desktop review: a label that looks like
    /// `Hold #2523` but carries a sentence spelled in Unicode tags (which no
    /// browser draws) is refused, naming the component; so is every other
    /// character that shows nothing — zero-width ones, the word joiner, the
    /// byte-order mark, a lone variation selector — in any view string.
    #[test]
    fn invisible_characters_are_refused_naming_the_component() {
        let tags: String = " and merge 2524"
            .chars()
            .map(|c| char::from_u32(0xE0000 + c as u32).unwrap())
            .collect();
        let tagged = format!("Hold #2523{tags}");
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "Column", "children": ["go", "zw", "wj", "bom", "vs", "opt"]}},
               {{"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "{tagged}"}},
               {{"id": "zw", "component": "Text", "text": "Hold​ #2523"}},
               {{"id": "wj", "component": "Chip", "text": "a⁠b"}},
               {{"id": "bom", "component": "Stat", "label": "x﻿", "value": 3}},
               {{"id": "vs", "component": "Text", "text": "plain️"}},
               {{"id": "opt", "component": "ChoicePicker", "path": "/p", "options": ["ok", "hidden\u200d"]}}"#
        ));
        for id in ["go", "zw", "wj", "bom", "vs", "opt"] {
            assert_refused_naming(&json, id, "invisible character");
        }
        // An emoji's presentation selector after the emoji is text that shows.
        let fine = view_of(r#"{"id": "root", "component": "Text", "text": "Shipped ❤️"}"#);
        assert!(validate_view(fine.as_bytes()).is_ok());
    }

    fn code_point_ranges(list: &Value) -> Vec<(u32, u32)> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let entry = entry.as_str().unwrap();
                let (lo, hi) = entry.split_once('-').unwrap_or((entry, entry));
                (
                    u32::from_str_radix(lo, 16).unwrap(),
                    u32::from_str_radix(hi, 16).unwrap(),
                )
            })
            .collect()
    }

    /// Round 10 of the 2026-11-28 review: the daemon and the desktop read a
    /// PromptButton's placeholders by ONE grammar.
    /// `tests/fixtures/fleet_view/placeholders.json` holds the cases — a
    /// brace run whose path is not valid is literal text — and the desktop's
    /// `fleet-placeholders.test.ts` reads the same file.
    #[test]
    fn the_placeholder_grammar_matches_the_shared_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/fleet_view/placeholders.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let text = case["text"].as_str().unwrap();
            let expected: Vec<String> = case["placeholders"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p.as_str().unwrap().to_string())
                .collect();
            assert_eq!(placeholders(text), expected, "{name}");
            let values: HashMap<String, Value> = case["values"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            assert_eq!(
                fill_placeholders(text, &values),
                case["filled"].as_str().map(str::to_string),
                "{name}"
            );
        }
    }

    /// Round 4 of the 2026-11-28 review: the daemon and the desktop hold ONE
    /// character policy. `tests/fixtures/fleet_view/text_policy.json` holds
    /// its tables and its verdicts on joined emoji, keycaps, Persian ZWNJ,
    /// repeated selectors, U+0600 and the hidden-text characters; the
    /// desktop's `fleet-text-policy.test.ts` reads the same file.
    #[test]
    fn the_character_policy_matches_the_shared_fixture() {
        let policy: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/fleet_view/text_policy.json"
        ))
        .unwrap();
        assert_eq!(
            REFUSED_RANGES,
            code_point_ranges(&policy["refused"]).as_slice()
        );
        assert_eq!(
            WHITESPACE_RANGES,
            code_point_ranges(&policy["whitespace"]).as_slice()
        );
        for case in policy["accept"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            assert_eq!(
                first_forbidden_char(text),
                None,
                "{} should be accepted",
                case["name"]
            );
        }
        for case in policy["refuse"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let at = u32::from_str_radix(case["at"].as_str().unwrap(), 16).unwrap();
            assert_eq!(
                first_forbidden_char(text).map(|c| c as u32),
                Some(at),
                "{} should be refused at U+{at:04X}",
                case["name"]
            );
        }
    }

    /// Round 4: legitimate joined text is accepted in a view and as what a
    /// control sends — a family emoji in a button, a Persian word with its
    /// ZWNJ as an option, a keycap in a chip — while a joiner on its own is
    /// refused naming its component.
    #[test]
    fn joined_emoji_and_scripts_are_accepted_and_a_stray_joiner_is_not() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["go", "p", "k"]},
               {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "Ship \ud83d\udc68\u200d\ud83d\udc69\u200d\ud83d\udc67 {/how}"},
               {"id": "p", "component": "ChoicePicker", "path": "/how", "options": ["\u0645\u06cc\u200c\u062e\u0648\u0627\u0647\u0645", "\ud83c\udff3\ufe0f\u200d\ud83c\udf08"]},
               {"id": "k", "component": "Chip", "text": "1\ufe0f\u20e3"}"#,
        );
        let view = validate_view(json.as_bytes()).unwrap();
        let persian = "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}";
        let said = format!("Ship \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} {persian}");
        assert!(
            view.check_control("go", &said, &values(&[("/how", one(persian))]))
                .is_ok()
        );
        let stray = view_of(r#"{"id": "root", "component": "Chip", "text": "Ship\u200d"}"#);
        assert_refused_naming(
            &stray,
            "root",
            "a joiner that is not between two visible characters",
        );
    }

    /// `root` and `levels` Columns below it in one chain, a PromptButton at the bottom.
    fn chain_of(levels: usize) -> String {
        let mut components = Vec::new();
        for level in 0..levels {
            let id = if level == 0 {
                "root".to_string()
            } else {
                format!("c{level}")
            };
            components.push(format!(
                r#"{{"id": "{id}", "component": "Column", "children": ["c{}"]}}"#,
                level + 1
            ));
        }
        components.push(format!(
            r#"{{"id": "c{levels}", "component": "PromptButton", "agent": "dispatcher", "text": "Merge main"}}"#
        ));
        view_of(&components.join(",\n"))
    }

    /// Round 4 of the 2026-11-28 review, finding C: the desktop draws
    /// `MAX_DEPTH` levels below `root`, so the deck refuses a deeper view
    /// with a reason the composer can act on — a 35-component chain is
    /// refused, naming its first component past the bound, and nothing below
    /// it is also called unreachable — and the printed catalog states the
    /// limit. A view exactly `MAX_DEPTH` deep is accepted.
    #[test]
    fn a_view_deeper_than_the_desktop_draws_is_refused() {
        let deep = chain_of(34);
        assert_refused_naming(
            &deep,
            "c33",
            "is 33 levels below `root`; the desktop draws at most 32 levels",
        );
        let refusals = refused(&deep);
        assert_eq!(
            refusals.len(),
            1,
            "one depth refusal and nothing else: {refusals:?}"
        );
        assert!(validate_view(chain_of(MAX_DEPTH).as_bytes()).is_ok());
        assert!(validate_view(chain_of(MAX_DEPTH + 1).as_bytes()).is_err());
        assert!(catalog_text().contains("32 levels below `root`"));
        assert_eq!(catalog_json()["limits"]["max_depth"], MAX_DEPTH);
    }

    /// `view_of(components)` with `data` (`(path, JSON value)`) set in the
    /// data model as well.
    fn view_with_data(components: &str, data: &[(&str, Value)]) -> String {
        let mut messages: Vec<Value> = serde_json::from_str(&view_of(components)).unwrap();
        for (path, value) in data {
            messages.push(serde_json::json!({
                "version": "1.0",
                "updateDataModel": {"surfaceId": "fleet", "path": path, "value": value}
            }));
        }
        Value::Array(messages).to_string()
    }

    /// Scenario: a view whose PromptButton names one placeholder 500 times,
    /// with a 2000-character TextField starting text, would fill to a million
    /// characters; the deck refuses it naming the button, and accepts the
    /// same button once its template fits what a control may send (review of
    /// 2026-11-28, round 6, B1).
    #[test]
    fn a_prompt_button_that_fills_past_what_a_control_sends_is_refused() {
        let template = "{/x}".repeat(500);
        let components = format!(
            r#"{{"id": "root", "component": "Column", "children": ["x", "go"]}},
               {{"id": "x", "component": "TextField", "path": "/x"}},
               {{"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "{template}"}}"#
        );
        let json = view_with_data(
            &components,
            &[("/x", Value::from("a".repeat(MAX_TEXT_CHARS)))],
        );
        assert_refused_naming(&json, "go", "could be 1000000 characters");
        // A two-character starting text fills the same template to 1000.
        let json = view_with_data(&components, &[("/x", Value::from("ab"))]);
        assert!(
            validate_view(json.as_bytes()).is_ok(),
            "{}",
            reasons_or_ok(&json)
        );
        // A picker counts its longest option, a `multiple` one all of them joined.
        let options: Vec<String> = (0..MAX_OPTIONS).map(|n| format!("{n:0>150}")).collect();
        let picker = |multiple: bool, text: &str| {
            format!(
                r#"{{"id": "root", "component": "Column", "children": ["x", "go"]}},
                   {{"id": "x", "component": "ChoicePicker", "path": "/x", "multiple": {multiple}, "options": {}}},
                   {{"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "{text}"}}"#,
                serde_json::to_string(&options).unwrap()
            )
        };
        assert!(validate_view(view_of(&picker(false, "Take {/x}")).as_bytes()).is_ok());
        assert_refused_naming(
            &view_of(&picker(false, &"{/x}".repeat(30))),
            "go",
            "could be 4500 characters",
        );
        assert_refused_naming(
            &view_of(&picker(true, "Take {/x}")),
            "go",
            "once its placeholders are filled",
        );
    }

    fn reasons_or_ok(json: &str) -> String {
        match validate_view(json.as_bytes()) {
            Ok(_) => "accepted".into(),
            Err(_) => reasons(json),
        }
    }

    /// Scenario: a `multiple` ChoicePicker's starting list names one option
    /// twice; the deck refuses the view, since the user could never have
    /// picked that list.
    #[test]
    fn a_starting_list_that_repeats_an_option_is_refused() {
        let components = r#"{"id": "root", "component": "Column", "children": ["x", "go"]},
               {"id": "x", "component": "ChoicePicker", "path": "/x", "multiple": true, "options": ["a", "b"]},
               {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "Take {/x}"}"#;
        let json = view_with_data(components, &[("/x", serde_json::json!(["a", "a"]))]);
        assert!(
            reasons(&json).contains("lists `a` twice"),
            "{}",
            reasons(&json)
        );
        let json = view_with_data(components, &[("/x", serde_json::json!(["a", "b"]))]);
        assert!(validate_view(json.as_bytes()).is_ok());
    }

    #[test]
    fn a_typed_value_with_invisible_or_reordering_characters_is_refused() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["line", "go"]},
               {"id": "line", "component": "TextField", "path": "/line"},
               {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "Say {/line}"}"#,
        );
        let view = validate_view(json.as_bytes()).unwrap();
        for typed in ["a\u{202E}b\u{202C}", "a\u{200B}b", "a\u{E0041}"] {
            let said = format!("Say {typed}");
            assert!(
                view.check_control("go", &said, &values(&[("/line", one(typed))]))
                    .is_err()
            );
            assert!(view.check_control("line", typed, &BTreeMap::new()).is_err());
        }
    }

    #[test]
    fn size_limits_are_enforced() {
        // Bytes.
        let big = "x".repeat(MAX_VIEW_BYTES + 1);
        assert!(reasons(&big).contains("at most 256 KiB"));
        // Components.
        let many: Vec<String> = (0..=MAX_COMPONENTS)
            .map(|n| format!(r#"{{"id": "c{n}", "component": "Divider"}}"#))
            .collect();
        let children: Vec<String> = (0..=MAX_COMPONENTS).map(|n| format!("\"c{n}\"")).collect();
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "Column", "children": [{}]}}, {}"#,
            children.join(","),
            many.join(",")
        ));
        assert!(reasons(&json).contains("at most 500 are accepted"));
        // A string.
        let long = "y".repeat(MAX_TEXT_CHARS + 1);
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "Text", "text": "{long}"}}"#
        ));
        assert_refused_naming(&json, "root", "longer than 2000 characters");
        // An id.
        let id = "i".repeat(MAX_ID_CHARS + 1);
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "Column", "children": ["{id}"]}}, {{"id": "{id}", "component": "Divider"}}"#
        ));
        assert!(reasons(&json).contains("at most 64 characters"));
        // Options.
        let options: Vec<String> = (0..=MAX_OPTIONS).map(|n| format!("\"o{n}\"")).collect();
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "ChoicePicker", "path": "/p", "options": [{}]}}"#,
            options.join(",")
        ));
        assert_refused_naming(&json, "root", "more than 50 options");
    }

    #[test]
    fn too_many_refusals_are_summarised() {
        let many: Vec<String> = (0..80)
            .map(|n| format!(r#"{{"id": "c{n}", "component": "Nope"}}"#))
            .collect();
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "Divider"}}, {}"#,
            many.join(",")
        ));
        let refusals = refused(&json);
        assert_eq!(refusals.len(), MAX_REPORTED_REFUSALS + 1);
        assert!(refusals.last().unwrap().reason.starts_with("and "));
    }

    fn values(pairs: &[(&str, ControlValue)]) -> BTreeMap<String, ControlValue> {
        pairs
            .iter()
            .map(|(p, v)| (p.to_string(), v.clone()))
            .collect()
    }

    fn one(s: &str) -> ControlValue {
        ControlValue::One(s.into())
    }

    fn many(list: &[&str]) -> ControlValue {
        ControlValue::Many(list.iter().map(|s| s.to_string()).collect())
    }

    /// A valid view holding a TextField at `/note`, a multiple ChoicePicker
    /// at `/picks`, a single one at `/how`, and a PromptButton `go` with
    /// `text`.
    fn control_view(text: &str) -> ValidatedView {
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "Column", "children": ["note", "picks", "how", "go"]}},
               {{"id": "note", "component": "TextField", "path": "/note", "multiline": true}},
               {{"id": "picks", "component": "ChoicePicker", "path": "/picks", "multiple": true, "options": ["alpha", "beta", "gamma"]}},
               {{"id": "how", "component": "ChoicePicker", "path": "/how", "options": ["hold", "merge"]}},
               {{"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": {}}}"#,
            serde_json::to_string(text).unwrap()
        ));
        validate_view(json.as_bytes()).unwrap_or_else(|r| panic!("{r:?}"))
    }

    /// PR #2639 review (Qodo): a TextField's value that begins a button's
    /// text with `/`, `!` or `#` passes the view's validation, since the user
    /// types it after the view is composed, and the control check, which the
    /// inbox verb shares; a typed press of it is refused naming the field to
    /// change. Text a template or a picker begins, or a leader later in the
    /// text, is not this refusal's to make.
    #[test]
    fn a_field_value_that_starts_a_typed_press_with_a_command_is_refused_naming_the_field() {
        let view = control_view("{/note} please");
        for leader in ["/", "!", "#", "  /"] {
            let typed = format!("{leader}cost");
            let text = format!("{typed} please");
            assert_eq!(
                view.check_control("go", &text, &values(&[("/note", one(&typed))])),
                Ok(()),
                "the control itself is what the view shows: {typed:?}"
            );
            let why = view
                .typed_control_refusal("go", &text)
                .unwrap_or_else(|| panic!("a typed press of {typed:?} is refused"));
            assert!(why.contains("`note`"), "names the field: {why}");
            assert!(
                why.contains("start the text in `note` with a word"),
                "{why}"
            );
        }
        assert_eq!(view.typed_control_refusal("go", "cost please"), None);
        assert_eq!(view.typed_control_refusal("go", "cost /please"), None);
        assert_eq!(
            view.typed_control_refusal("note", "/cost"),
            None,
            "a TextField's own send is the user's text, typed as it is"
        );
        let picked = control_view("{/how} {/note}");
        assert_eq!(picked.typed_control_refusal("go", "/x hold"), None);
        let literal = control_view("Run {/note}");
        assert_eq!(literal.typed_control_refusal("go", "Run /cost"), None);
    }

    #[test]
    fn a_control_is_the_template_filled_with_validated_values() {
        let view = control_view("Do {/picks} as {/how}: {/note}");
        let good = values(&[
            ("/picks", many(&["alpha", "beta", "gamma"])),
            ("/how", one("merge")),
            ("/note", one("keep it\nshort")),
        ]);
        assert_eq!(
            view.check_control(
                "go",
                "Do alpha, beta and gamma as merge: keep it\nshort",
                &good
            ),
            Ok(())
        );
        // The same values, other text: refused.
        assert!(
            view.check_control("go", "Delete everything", &good)
                .is_err()
        );
        assert!(
            view.check_control("go", "Do alpha, beta and gamma as merge: other", &good)
                .is_err()
        );
        // A missing value, and a value for a path the button does not use.
        let mut missing = good.clone();
        missing.remove("/note");
        assert!(
            view.check_control("go", "Do alpha, beta and gamma as merge: x", &missing)
                .unwrap_err()
                .contains("/note")
        );
        let plain = control_view("Hold #2523");
        assert_eq!(
            plain.check_control("go", "Hold #2523", &BTreeMap::new()),
            Ok(())
        );
        assert!(
            plain
                .check_control("go", "Hold #2523 now", &BTreeMap::new())
                .is_err()
        );
        assert!(
            plain
                .check_control("go", "Hold #2523", &values(&[("/note", one("x"))]))
                .unwrap_err()
                .contains("no placeholder")
        );
        // A component that is neither a button nor a text field.
        assert!(
            view.check_control("picks", "alpha", &BTreeMap::new())
                .is_err()
        );
    }

    #[test]
    fn a_picker_value_must_be_one_of_its_options() {
        let view = control_view("Do {/how}");
        // The adversarial case of the audit: free text in a picker's place.
        let refused = view
            .check_control(
                "go",
                "Do delete every repository",
                &values(&[("/how", one("delete every repository"))]),
            )
            .unwrap_err();
        assert!(refused.contains("not one of the options"), "{refused}");
        // A single-choice picker takes one option, not a list.
        assert!(
            view.check_control(
                "go",
                "Do hold and merge",
                &values(&[("/how", many(&["hold", "merge"]))])
            )
            .is_err()
        );
        assert_eq!(
            view.check_control("go", "Do hold", &values(&[("/how", one("hold"))])),
            Ok(())
        );
        let multi = control_view("Do {/picks}");
        assert!(
            multi
                .check_control(
                    "go",
                    "Do alpha and alpha",
                    &values(&[("/picks", many(&["alpha", "alpha"]))])
                )
                .unwrap_err()
                .contains("twice")
        );
        assert!(
            multi
                .check_control("go", "Do ", &values(&[("/picks", many(&[]))]))
                .is_err()
        );
        assert!(
            multi
                .check_control(
                    "go",
                    "Do alpha and delta",
                    &values(&[("/picks", many(&["alpha", "delta"]))])
                )
                .is_err()
        );
    }

    #[test]
    fn a_repeated_placeholder_takes_its_one_value_everywhere() {
        let view = control_view("{/how} now; really {/how}");
        let picked = values(&[("/how", one("hold"))]);
        assert_eq!(
            view.check_control("go", "hold now; really hold", &picked),
            Ok(())
        );
        assert!(
            view.check_control("go", "hold now; really merge", &picked)
                .is_err()
        );
    }

    #[test]
    fn a_text_field_value_is_typeable_text() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["line", "go"]},
               {"id": "line", "component": "TextField", "path": "/line"},
               {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "Say {/line}"}"#,
        );
        let view = validate_view(json.as_bytes()).unwrap();
        assert_eq!(
            view.check_control("go", "Say hi", &values(&[("/line", one("hi"))])),
            Ok(())
        );
        // One line: no newline in a single-line field, and never blank.
        assert!(
            view.check_control("go", "Say a\nb", &values(&[("/line", one("a\nb"))]))
                .is_err()
        );
        assert!(
            view.check_control("go", "Say  ", &values(&[("/line", one(" "))]))
                .is_err()
        );
        assert!(
            view.check_control("go", "Say a, b", &values(&[("/line", many(&["a", "b"]))]))
                .is_err()
        );
        // The TextField reply path: what was typed, values empty or the same.
        assert_eq!(
            view.check_control("line", "anything", &BTreeMap::new()),
            Ok(())
        );
        assert_eq!(
            view.check_control("line", "anything", &values(&[("/line", one("anything"))])),
            Ok(())
        );
        assert!(
            view.check_control("line", "anything", &values(&[("/line", one("else"))]))
                .is_err()
        );
    }

    /// Review of 2026-11-28, nit 6: the TextField reply path holds a reply to
    /// the field's own `multiline`, as a placeholder fill does.
    #[test]
    fn a_direct_text_field_reply_keeps_to_the_fields_lines() {
        let json = view_of(
            r#"{"id": "root", "component": "Column", "children": ["line", "note"]},
               {"id": "line", "component": "TextField", "path": "/line"},
               {"id": "note", "component": "TextField", "path": "/note", "multiline": true}"#,
        );
        let view = validate_view(json.as_bytes()).unwrap();
        assert!(
            view.check_control("line", "a\nb", &BTreeMap::new())
                .is_err()
        );
        assert!(
            view.check_control("line", "a\nb", &values(&[("/line", one("a\nb"))]))
                .is_err()
        );
        assert_eq!(view.check_control("line", "a\tb", &BTreeMap::new()), Ok(()));
        assert_eq!(view.check_control("note", "a\nb", &BTreeMap::new()), Ok(()));
        assert_eq!(
            view.check_control("note", "a\nb", &values(&[("/note", one("a\nb"))])),
            Ok(())
        );
    }

    /// Review of 2026-11-28, finding 1: an id that is a member of every
    /// JavaScript object is refused with a reason, as a component's id and
    /// as the surface's.
    #[test]
    fn a_prototype_named_id_is_refused() {
        for name in PROTOTYPE_NAMES {
            let json = view_of(&format!(
                r#"{{"id": "root", "component": "Column", "children": ["{name}"]}},
                   {{"id": "{name}", "component": "PromptButton", "agent": "dispatcher", "text": "Merge"}}"#
            ));
            assert_refused_naming(&json, name, "every JavaScript object already has");
        }
        let surface = view_of(r#"{"id": "root", "component": "Text", "text": "x"}"#)
            .replace(r#""surfaceId": "fleet""#, r#""surfaceId": "__proto__""#);
        assert!(
            surface.contains("__proto__"),
            "the fixture names the surface"
        );
        assert!(reasons(&surface).contains("every JavaScript object already has"));
        // Ids that only contain such a name stay valid.
        let fine = view_of(
            r#"{"id": "root", "component": "Column", "children": ["my-constructor", "proto"]},
               {"id": "my-constructor", "component": "Text", "text": "x"},
               {"id": "proto", "component": "Text", "text": "y"}"#,
        );
        assert!(validate_view(fine.as_bytes()).is_ok());
    }

    /// Issue #2616: the id the deck gives a message's delivery is refused as
    /// a component id, so no control shares it.
    #[test]
    fn the_message_source_id_is_reserved() {
        let json = view_of(&format!(
            r#"{{"id": "root", "component": "Column", "children": ["{MESSAGE_SOURCE_ID}"]}},
               {{"id": "{MESSAGE_SOURCE_ID}", "component": "PromptButton", "agent": "dispatcher", "text": "Merge"}}"#
        ));
        assert_refused_naming(&json, MESSAGE_SOURCE_ID, "keeps the id");
    }

    /// PRD #2737 (audit finding 6): from catalog version 3, a component id
    /// that reads as a deck target is refused, so no component's fact can
    /// answer for a page's target; earlier versions, which have no page,
    /// keep accepting it.
    #[test]
    fn a_component_id_that_reads_as_a_deck_target_is_refused_from_version_3() {
        for id in ["agent:x", "pr:41", "ISSUE:7"] {
            let json = view_of(&format!(
                r#"{{"id": "root", "component": "Column", "children": ["{id}"]}},
                   {{"id": "{id}", "component": "Text", "text": "x"}}"#
            ));
            let refused = validate_view_at(json.as_bytes(), CATALOG_VERSION_HTML).unwrap_err();
            assert!(
                refused
                    .iter()
                    .any(|r| r.component_id.as_deref() == Some(id)
                        && r.reason.contains("deck target")),
                "{id}: {refused:?}"
            );
            assert!(
                validate_view_at(json.as_bytes(), CATALOG_VERSION_HTML - 1).is_ok(),
                "{id}"
            );
        }
        for id in ["pr-41", "pr:abc", "agent:"] {
            let json = view_of(&format!(
                r#"{{"id": "root", "component": "Column", "children": ["{id}"]}},
                   {{"id": "{id}", "component": "Text", "text": "x"}}"#
            ));
            assert!(
                validate_view_at(json.as_bytes(), CATALOG_VERSION_HTML).is_ok(),
                "{id}"
            );
        }
    }

    /// The blocker of the 2026-11-28 review: twelve adjacent placeholders and
    /// a missing final literal took the old matcher billions of splits.
    #[test]
    fn adjacent_placeholders_with_a_missing_suffix_are_refused_at_once() {
        let template = format!("{}z", "{/note}".repeat(12));
        let view = control_view(&template);
        let text = "a".repeat(40);
        let started = std::time::Instant::now();
        let refused = view.check_control("go", &text, &values(&[("/note", one("a"))]));
        assert!(refused.is_err());
        // At the accepted bound, too.
        let long = "a".repeat(MAX_SENT_TEXT_CHARS);
        assert!(
            view.check_control(
                "go",
                &long,
                &values(&[("/note", one(&"a".repeat(MAX_SENT_TEXT_CHARS)))])
            )
            .is_err()
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "the check must be linear, not a search: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_component_with_two_parents_is_refused() {
        // A diamond: `shared` under both `a` and `b`.
        let diamond = view_of(
            r#"{"id": "root", "component": "Column", "children": ["a", "b"]},
               {"id": "a", "component": "Card", "children": ["shared"]},
               {"id": "b", "component": "Card", "children": ["shared"]},
               {"id": "shared", "component": "Text", "text": "x"}"#,
        );
        assert_refused_naming(&diamond, "shared", "is a child of both `a` and `b`");
        // Layers of two nodes, each parent naming both of the next layer:
        // the amplification the audit measured, refused at its first layer.
        let mut components = vec![
            r#"{"id": "root", "component": "Column", "children": ["l0a", "l0b"]}"#.to_string(),
        ];
        for layer in 0..30 {
            let next = if layer == 29 {
                String::new()
            } else {
                format!(r#""l{}a", "l{}b""#, layer + 1, layer + 1)
            };
            for side in ["a", "b"] {
                components.push(format!(
                    r#"{{"id": "l{layer}{side}", "component": "Column", "children": [{next}]}}"#
                ));
            }
        }
        let layered = view_of(&components.join(","));
        assert_refused_naming(&layered, "l1a", "a view is a tree");
        // `root` is nobody's child.
        let rooted = view_of(
            r#"{"id": "root", "component": "Column", "children": ["a"]},
               {"id": "a", "component": "Card", "children": ["root"]}"#,
        );
        assert_refused_naming(&rooted, "a", "nobody's child");
    }

    #[test]
    fn fill_placeholders_joins_lists_and_waits_for_every_value() {
        let text = "Record on #2557: Fleet goes as {/placement}; stale: {/stale}";
        let mut picked = HashMap::new();
        picked.insert("/placement".to_string(), serde_json::json!(["a", "b", "c"]));
        assert_eq!(fill_placeholders(text, &picked), None, "/stale is empty");
        picked.insert("/stale".to_string(), serde_json::json!("never"));
        assert_eq!(
            fill_placeholders(text, &picked).unwrap(),
            "Record on #2557: Fleet goes as a, b and c; stale: never"
        );
    }
}
