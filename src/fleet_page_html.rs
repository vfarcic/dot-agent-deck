//! PRD #2737: what the deck reads in the HTML of a fleet view's page (`HtmlPage`,
//! `ScriptPage`)
//! — the elements a section update replaces, by `id`, and the deck targets
//! the page's `data-fleet-open` and `data-fleet-ref` attributes name.
//!
//! This is a tag scanner, not an HTML parser: it finds start tags, end tags,
//! comments and the raw text of the elements a scripted frame reads as raw
//! text ([`RAW_TEXT`]), and reads attributes. `/>` closes a void element or
//! one in SVG or MathML content, and is ignored elsewhere, as a browser
//! ignores it. An element ends at the end tag that balances its own name
//! ([`element_ends`]), so an element whose end tag the page leaves implicit
//! (an unclosed `<p>`) cannot be a section; the refusal says so. A known
//! limit: a `<p id="a">` that holds a `<div>` and then `</p>` is one element
//! here, while a browser closes the `<p>` at the `<div>`. A section update is
//! a string splice: every byte outside the replaced elements stays as the
//! dispatcher sent it.

use std::collections::HashMap;

/// The most sections one update may carry.
pub const MAX_SECTIONS_PER_UPDATE: usize = 64;

/// The most deck targets one page makes the deck check
/// ([`page_targets`]); the rest are ignored.
pub const MAX_PAGE_TARGETS: usize = 32;

/// The attributes whose value may be a deck target.
pub const TARGET_ATTRIBUTES: [&str; 2] = ["data-fleet-open", "data-fleet-ref"];

/// The attribute that makes an element of a page a button that sends its value.
pub const PROMPT_ATTRIBUTE: &str = "data-fleet-prompt";

/// The attribute that names the decision a page's button answers.
pub const DECISION_ATTRIBUTE: &str = "data-fleet-decision";

#[derive(Debug, Clone, PartialEq, Eq)]
enum TagKind {
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    End {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tag {
    kind: TagKind,
    /// Byte offset of its `<`.
    start: usize,
    /// Byte offset just past its `>`.
    end: usize,
}

impl Tag {
    fn id(&self) -> Option<&str> {
        match &self.kind {
            TagKind::Start { attrs, .. } => attrs
                .iter()
                .find(|(name, _)| name == "id")
                .map(|(_, value)| value.as_str()),
            TagKind::End { .. } => None,
        }
    }
}

/// Elements that never have an end tag.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

/// Elements whose content is raw text, up to their own end tag, in a frame
/// that runs scripts (the Fleet page's does). Not in SVG or MathML content,
/// where these names are ordinary elements.
const RAW_TEXT: &[&str] = &[
    "script", "style", "textarea", "title", "noscript", "xmp", "iframe", "noembed",
];

/// Elements that start SVG or MathML content, where `/>` closes any element.
const FOREIGN: &[&str] = &["svg", "math"];

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'_' | b'.')
}

/// Every tag of `html`, in order, skipping comments, doctypes and raw text.
/// One pass over `html`: each byte is read a bounded number of times.
fn tags(html: &str) -> Vec<Tag> {
    tags_reading(html, RAW_TEXT)
}

/// [`tags`], with the elements whose content is raw text.
fn tags_reading(html: &str, raw_text: &[&str]) -> Vec<Tag> {
    let bytes = html.as_bytes();
    // Lowercased once: an ASCII case change keeps every byte offset.
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    // How deep the scan is inside SVG or MathML content.
    let mut foreign = 0usize;
    while let Some(offset) = html[at..].find('<') {
        let start = at + offset;
        let rest = &html[start..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            at = comment
                .find("-->")
                .map_or(html.len(), |e| start + 4 + e + 3);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            at = rest.find('>').map_or(html.len(), |e| start + e + 1);
            continue;
        }
        let closing = rest.starts_with("</");
        let name_from = start + if closing { 2 } else { 1 };
        if !bytes.get(name_from).is_some_and(u8::is_ascii_alphabetic) {
            at = start + 1;
            continue;
        }
        let mut name_to = name_from;
        while bytes.get(name_to).copied().is_some_and(is_name_byte) {
            name_to += 1;
        }
        let name = lower[name_from..name_to].to_string();
        let (attrs, slash, end) = attributes(html, name_to);
        if closing {
            if foreign > 0 && FOREIGN.contains(&name.as_str()) {
                foreign -= 1;
            }
            out.push(Tag {
                kind: TagKind::End { name },
                start,
                end,
            });
            at = end;
            continue;
        }
        let opens_foreign = FOREIGN.contains(&name.as_str());
        let self_closing = slash && (foreign > 0 || opens_foreign || VOID.contains(&name.as_str()));
        let raw = foreign == 0 && !self_closing && raw_text.contains(&name.as_str());
        if opens_foreign && !self_closing {
            foreign += 1;
        }
        at = end;
        if raw {
            // Up to its own end tag, which is then read as a tag.
            at = raw_text_end(&lower, at, &name);
        }
        out.push(Tag {
            kind: TagKind::Start {
                name,
                attrs,
                self_closing,
            },
            start,
            end,
        });
    }
    out
}

/// Where the raw text of a `name` element that starts at `from` ends: the
/// `<` of its end tag, matched in any case, or the end of `lower`, which is
/// the page lowercased.
fn raw_text_end(lower: &str, from: usize, name: &str) -> usize {
    let mut at = from;
    while let Some(offset) = lower[at..].find("</") {
        let start = at + offset;
        let after = start + 2 + name.len();
        if lower[start + 2..].starts_with(name)
            && !lower
                .as_bytes()
                .get(after)
                .copied()
                .is_some_and(is_name_byte)
        {
            return start;
        }
        at = start + 2;
    }
    lower.len()
}

/// The attributes of a tag whose name ends at `from`, whether it closes
/// itself (`/>`), and the offset just past its `>` (the end of `html` when it
/// has none).
fn attributes(html: &str, from: usize) -> (Vec<(String, String)>, bool, usize) {
    let bytes = html.as_bytes();
    let mut attrs = Vec::new();
    let mut at = from;
    let mut self_closing = false;
    loop {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        match bytes.get(at) {
            None => return (attrs, self_closing, html.len()),
            Some(b'>') => return (attrs, self_closing, at + 1),
            Some(b'/') => {
                at += 1;
                self_closing = bytes.get(at) == Some(&b'>');
                continue;
            }
            _ => {}
        }
        self_closing = false;
        let name_from = at;
        while bytes
            .get(at)
            .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/'))
        {
            at += 1;
        }
        // A lone `"` or `'` would otherwise stall the scan.
        if at == name_from {
            at += 1;
            continue;
        }
        let name = html[name_from..at].to_ascii_lowercase();
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if bytes.get(at) != Some(&b'=') {
            attrs.push((name, String::new()));
            continue;
        }
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let value = match bytes.get(at) {
            Some(&quote @ (b'"' | b'\'')) => {
                let from = at + 1;
                let to = html[from..]
                    .find(quote as char)
                    .map_or(html.len(), |e| from + e);
                at = (to + 1).min(html.len());
                html[from..to].to_string()
            }
            _ => {
                let from = at;
                while bytes
                    .get(at)
                    .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
                {
                    at += 1;
                }
                html[from..at].to_string()
            }
        };
        attrs.push((name, value));
    }
}

/// Where each element of `tags` ends, by the index of its start tag: just
/// past the end tag that balances its name, or the start tag itself for a
/// void or self-closing element; `None` for an end tag, and for an element
/// the page never closes. One pass, pairing each end tag with the nearest
/// open element of its name.
fn element_ends(tags: &[Tag]) -> Vec<Option<usize>> {
    let mut ends = vec![None; tags.len()];
    let mut open: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, tag) in tags.iter().enumerate() {
        match &tag.kind {
            TagKind::Start {
                name, self_closing, ..
            } => {
                if *self_closing || VOID.contains(&name.as_str()) {
                    ends[index] = Some(tag.end);
                } else {
                    open.entry(name.as_str()).or_default().push(index);
                }
            }
            TagKind::End { name } => {
                if let Some(opened) = open.get_mut(name.as_str()).and_then(Vec::pop) {
                    ends[opened] = Some(tag.end);
                }
            }
        }
    }
    ends
}

/// One section of an update: its id and its whole element, as sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub id: String,
    pub html: String,
}

/// The sections `fragment` holds: one or more elements, each with an `id`,
/// side by side; whitespace and comments between them are ignored. Every
/// reason it is not that, otherwise.
pub fn sections(fragment: &str) -> Result<Vec<Section>, Vec<String>> {
    let tags = tags(fragment);
    let ends = element_ends(&tags);
    let mut out: Vec<Section> = Vec::new();
    let mut problems = Vec::new();
    let mut at = 0;
    let mut index = 0;
    let stray = |from: usize, to: usize, problems: &mut Vec<String>| {
        let text = strip_comments(&fragment[from..to]);
        let text = text.trim();
        if !text.is_empty() {
            let shown: String = text.chars().take(60).collect();
            problems.push(format!(
                "text outside an element with an `id`: `{shown}`; send each section as one element whose `id` is in the page"
            ));
        }
    };
    while index < tags.len() {
        let tag = &tags[index];
        stray(at, tag.start, &mut problems);
        let TagKind::Start { name, .. } = &tag.kind else {
            problems.push(format!(
                "an end tag with no element: `{}`",
                &fragment[tag.start..tag.end]
            ));
            at = tag.end;
            index += 1;
            continue;
        };
        let Some(end) = ends[index] else {
            problems.push(format!(
                "a `<{name}>` that is never closed; close every section with its end tag"
            ));
            return Err(problems);
        };
        match tag.id() {
            Some(id) if is_section_id(id) => {
                if out.iter().any(|s| s.id == id) {
                    problems.push(format!("section `{id}` is sent twice"));
                } else {
                    out.push(Section {
                        id: id.to_string(),
                        html: fragment[tag.start..end].to_string(),
                    });
                }
            }
            _ => problems.push(format!(
                "a `<{name}>` with no `id`; each section needs the `id` of the element it replaces"
            )),
        }
        at = end;
        while index < tags.len() && tags[index].start < end {
            index += 1;
        }
    }
    stray(at, fragment.len(), &mut problems);
    if out.is_empty() && problems.is_empty() {
        problems.push(
            "no section: send one or more elements, each with the `id` of the element it replaces"
                .to_string(),
        );
    }
    if out.len() > MAX_SECTIONS_PER_UPDATE {
        problems.push(format!(
            "{} sections; at most {MAX_SECTIONS_PER_UPDATE} in one update",
            out.len()
        ));
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

fn strip_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("<!--") {
        out.push_str(&rest[..at]);
        rest = rest[at + 4..]
            .find("-->")
            .map_or("", |e| &rest[at + 4 + e + 3..]);
    }
    out.push_str(rest);
    out
}

/// Where each `id` names an element of one page, read in one scan.
#[derive(Debug, Default)]
pub struct IdIndex {
    /// Each id's elements, in page order: `(start, end)`, or `None` for one
    /// the page never closes.
    spans: HashMap<String, Vec<Option<(usize, usize)>>>,
    /// The ids, in the order they first appear.
    order: Vec<String>,
}

impl IdIndex {
    /// The index of `html`.
    pub fn of(html: &str) -> Self {
        let tags = tags(html);
        let ends = element_ends(&tags);
        let mut index = IdIndex::default();
        for (at, tag) in tags.iter().enumerate() {
            let Some(id) = tag.id() else { continue };
            let span = ends[at].map(|end| (tag.start, end));
            match index.spans.get_mut(id) {
                Some(spans) => spans.push(span),
                None => {
                    index.spans.insert(id.to_string(), vec![span]);
                    index.order.push(id.to_string());
                }
            }
        }
        index
    }

    /// How many elements `id` names.
    pub fn count(&self, id: &str) -> usize {
        self.spans.get(id).map_or(0, Vec::len)
    }

    /// The ids, in the order they first appear.
    pub fn ids(&self) -> &[String] {
        &self.order
    }

    /// The bytes of the one element `id` names.
    pub fn span(&self, id: &str) -> Result<(usize, usize), SpliceRefusal> {
        match self.spans.get(id).map(Vec::as_slice) {
            None | Some([]) => Err(SpliceRefusal::Missing),
            Some([one]) => one.ok_or(SpliceRefusal::Unclosed),
            Some(more) => Err(SpliceRefusal::Ambiguous(more.len())),
        }
    }
}

/// Whether `id` can name a section: not blank.
fn is_section_id(id: &str) -> bool {
    !id.trim().is_empty()
}

/// Where the one element `id` names across `pages`, the [`IdIndex`] of each
/// page of one view, sits: the page and its bytes. An id must name exactly
/// one element across all of them, and that element must close, for a
/// section with that id to replace it.
pub fn locate(pages: &[IdIndex], id: &str) -> Result<(usize, (usize, usize)), SpliceRefusal> {
    let total = pages.iter().map(|page| page.count(id)).sum::<usize>();
    let page = pages
        .iter()
        .position(|page| page.count(id) > 0)
        .ok_or(SpliceRefusal::Missing)?;
    replaceable(total, &pages[page], id).map(|span| (page, span))
}

/// The bytes of the element `id` names in `page`, when `total` elements of
/// the view's pages have that id: the one rule [`locate`] and
/// [`first_replaceable_section`] share.
fn replaceable(total: usize, page: &IdIndex, id: &str) -> Result<(usize, usize), SpliceRefusal> {
    match total {
        0 => Err(SpliceRefusal::Missing),
        1 => page.span(id),
        more => Err(SpliceRefusal::Ambiguous(more)),
    }
}

/// PRD #2737: the first element of `pages`, the [`IdIndex`] of each page of
/// one view, in page order, that a section update could replace, by its id:
/// an id a section may have ([`sections`]) that names exactly one element
/// across the pages, and an element that closes, as [`locate`] requires.
/// `None` when there is none, and the deck then asks a dispatcher for the
/// whole view instead of a section it would refuse. Each id is counted once,
/// in one map, so the scan is linear in the pages' ids.
///
/// It reads ids, not what they are for: an id that is no use as a section,
/// such as an icon's `<linearGradient id>` or a button's own id, counts too.
/// So a page whose only such id is one of those is still asked by section,
/// and its dispatcher falls back to the whole view, as it does for a button
/// outside every element with an id (a press names the page, not the
/// button).
pub fn first_replaceable_section(pages: &[IdIndex]) -> Option<&str> {
    let mut totals: HashMap<&str, usize> = HashMap::new();
    for page in pages {
        for (id, spans) in &page.spans {
            *totals.entry(id.as_str()).or_default() += spans.len();
        }
    }
    pages.iter().find_map(|page| {
        page.ids()
            .iter()
            .find(|id| {
                is_section_id(id)
                    && replaceable(totals.get(id.as_str()).copied().unwrap_or(0), page, id).is_ok()
            })
            .map(String::as_str)
    })
}

/// How often `id` names an element of `html`.
pub fn id_count(html: &str, id: &str) -> usize {
    IdIndex::of(html).count(id)
}

/// Why `section` cannot replace its element in `page`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpliceRefusal {
    /// No element of the page has the id.
    Missing,
    /// More than one element of the page has it.
    Ambiguous(usize),
    /// The page's element never closes.
    Unclosed,
}

/// `page` with the bytes of each `(span, html)` replaced by `html`, and
/// every other byte unchanged. The spans come from one [`IdIndex`] of
/// `page` and do not overlap; the result is built in one pass, in offset
/// order, so no splice moves another's offsets.
pub fn splice_all(page: &str, mut edits: Vec<((usize, usize), &str)>) -> String {
    edits.sort_by_key(|((start, _), _)| *start);
    let added: usize = edits.iter().map(|(_, html)| html.len()).sum();
    let mut out = String::with_capacity(page.len() + added);
    let mut at = 0;
    for ((start, end), html) in edits {
        out.push_str(&page[at..start]);
        out.push_str(html);
        at = end;
    }
    out.push_str(&page[at..]);
    out
}

/// `page` with the element whose `id` is `section.id` replaced by
/// `section.html`, byte for byte; everything else unchanged.
pub fn splice(page: &str, section: &Section) -> Result<String, SpliceRefusal> {
    let span = IdIndex::of(page).span(&section.id)?;
    Ok(splice_all(page, vec![(span, section.html.as_str())]))
}

/// A deck target a page names in `data-fleet-open` or `data-fleet-ref`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PageTarget {
    /// `pr:<number>`: a pull request of the dispatcher's repository.
    PullRequest(u64),
    /// `issue:<number>`: an issue of the dispatcher's repository.
    Issue(u64),
    /// `agent:<id>`: an agent of this deck, by agent id, name or pane id.
    Agent(String),
}

/// `value` as a deck target, when it is one: `pr:<number>`,
/// `issue:<number>` or `agent:<id>`, the forms the desktop opens
/// (`fleetPageTarget` in `desktop/src/lib/fleetPage.ts`). `value` is an
/// attribute's value as the page reads it ([`target_key`]), and ASCII
/// whitespace at its ends is ignored.
///
/// The whole value must be a valid component id
/// ([`crate::fleet_view::valid_id`]: at most 64 letters, digits, `-`, `_`,
/// `.` or `:`), since the deck lists its fact under it and a client drops a
/// fact whose key is not one. So `pr: 41` and `agent:Build Worker` are not
/// targets. The kind is read in any case; a number is `[1-9][0-9]{0,9}`; an
/// agent's id is what follows the first `:`, and is not empty. Anything else,
/// a web address included, is not a target.
pub fn parse_target(value: &str) -> Option<PageTarget> {
    let value = value.trim_ascii();
    if !crate::fleet_view::valid_id(value) {
        return None;
    }
    let (kind, rest) = value.split_once(':')?;
    // The desktop's `^[1-9]\d{0,9}$`.
    let number = || {
        (!rest.is_empty()
            && rest.len() <= 10
            && !rest.starts_with('0')
            && rest.bytes().all(|b| b.is_ascii_digit()))
        .then(|| rest.parse::<u64>().ok())
        .flatten()
    };
    // The kind in any case, as the desktop reads it.
    match kind.to_ascii_lowercase().as_str() {
        "pr" => number().map(PageTarget::PullRequest),
        "issue" => number().map(PageTarget::Issue),
        "agent" if !rest.is_empty() => Some(PageTarget::Agent(rest.to_string())),
        _ => None,
    }
}

/// The key a target attribute's raw `value` is read and listed under: the
/// value as the page's DOM reads it (`getAttribute`, character references
/// decoded), with ASCII whitespace (tab, line feed, form feed, carriage
/// return, space) trimmed from both ends. The desktop looks a target's fact
/// up by the same string, so `pr&#58;41` and ` pr:41 ` are both `pr:41`.
pub fn target_key(value: &str) -> String {
    decode_char_refs(value).trim_ascii().to_string()
}

/// `value` with its character references decoded as a browser decodes them
/// in an attribute: numeric ones (`&#58;`, `&#x3a;`, the `;` optional) in
/// full, and of the named ones exactly those that decode to a character a
/// target may hold or to ASCII whitespace: `&colon;`, `&period;`,
/// `&lowbar;`, `&UnderBar;`, `&Tab;`, `&NewLine;` and `&fjlig;` (`fj`), the
/// whole list in the HTML table (checked against Python's
/// `html.entities.html5`), and those [`command_prompts`] looks for: `&sol;`,
/// `&excl;`, `&num;` and the ones that are white space, `&nbsp` also without
/// its `;` where a browser reads it so in an attribute. No other named reference decodes to a
/// character a target holds, so leaving it as written (its `&` refuses the
/// value just the same) gives every value the same verdict and every target
/// the same key as a full decoder would. A numeric reference to no character
/// (zero, a surrogate, past U+10FFFF) is U+FFFD, as in a browser; one in
/// U+0080 to U+009F is kept, where a browser maps most of them to other
/// characters, none of which a target holds either.
pub fn decode_char_refs(value: &str) -> std::borrow::Cow<'_, str> {
    const NAMED: [(&str, &str); 24] = [
        ("colon;", ":"),
        ("period;", "."),
        ("lowbar;", "_"),
        ("UnderBar;", "_"),
        ("Tab;", "\t"),
        ("NewLine;", "\n"),
        ("fjlig;", "fj"),
        // What [`command_prompts`] looks for, and every reference that is
        // white space, which may precede it. No target holds one either.
        ("sol;", "/"),
        ("excl;", "!"),
        ("num;", "#"),
        ("nbsp;", "\u{a0}"),
        ("NonBreakingSpace;", "\u{a0}"),
        ("ensp;", "\u{2002}"),
        ("emsp;", "\u{2003}"),
        ("emsp13;", "\u{2004}"),
        ("emsp14;", "\u{2005}"),
        ("numsp;", "\u{2007}"),
        ("puncsp;", "\u{2008}"),
        ("thinsp;", "\u{2009}"),
        ("ThinSpace;", "\u{2009}"),
        ("hairsp;", "\u{200a}"),
        ("VeryThinSpace;", "\u{200a}"),
        ("MediumSpace;", "\u{205f}"),
        ("ThickSpace;", "\u{205f}\u{200a}"),
    ];
    if !value.contains('&') {
        return std::borrow::Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(numeric) = after.strip_prefix('#') {
            let (hex, digits) = match numeric.strip_prefix(['x', 'X']) {
                Some(hex) => (true, hex),
                None => (false, numeric),
            };
            let len = digits
                .bytes()
                .take_while(|b| {
                    if hex {
                        b.is_ascii_hexdigit()
                    } else {
                        b.is_ascii_digit()
                    }
                })
                .count();
            if len > 0 {
                let code = u32::from_str_radix(&digits[..len], if hex { 16 } else { 10 })
                    .ok()
                    .filter(|&c| c != 0);
                out.push(code.and_then(char::from_u32).unwrap_or('\u{FFFD}'));
                let tail = &digits[len..];
                rest = tail.strip_prefix(';').unwrap_or(tail);
                continue;
            }
        } else if let Some((name, text)) = NAMED.iter().find(|(name, _)| after.starts_with(name)) {
            out.push_str(text);
            rest = &after[name.len()..];
            continue;
        } else if let Some(tail) = after.strip_prefix("nbsp")
            && !tail.starts_with(|c: char| c == '=' || c.is_ascii_alphanumeric())
        {
            out.push('\u{a0}');
            rest = tail;
            continue;
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// The deck targets `html` names in [`TARGET_ATTRIBUTES`], each once, in
/// the order they first appear, as `(its key, the target)`, the key being
/// [`target_key`] of the attribute's value; at most [`MAX_PAGE_TARGETS`]. A
/// value that is not a deck target is skipped.
pub fn page_targets(html: &str) -> Vec<(String, PageTarget)> {
    let mut out: Vec<(String, PageTarget)> = Vec::new();
    for tag in tags(html) {
        let TagKind::Start { attrs, .. } = &tag.kind else {
            continue;
        };
        for (name, value) in attrs {
            if !TARGET_ATTRIBUTES.contains(&name.as_str()) {
                continue;
            }
            let key = target_key(value);
            if out.iter().any(|(k, _)| *k == key) {
                continue;
            }
            if let Some(target) = parse_target(&key) {
                if out.len() >= MAX_PAGE_TARGETS {
                    return out;
                }
                out.push((key, target));
            }
        }
    }
    out
}

/// PRD #3038: whether `html` has scripts of its own: a `<script>` element, an
/// event attribute (`onclick`) or a `javascript:` address, inside a
/// `<template>` too. The same question as the desktop's `agentPageHasScripts`
/// (`desktop/src/lib/agentPage.ts`), which asks the browser's parser; the
/// cases both must answer alike are in
/// `tests/fixtures/fleet_view/page_script_cases.json`.
///
/// This scanner can differ from that parser on malformed HTML. Mostly it says
/// yes where the browser finds none (a tag left open at the end, one after
/// `<plaintext>`), and the agent is told to use `ScriptPage`, which draws such
/// a page as an `HtmlPage` is drawn. It says no where a comment ends in a way
/// only a browser accepts (`<!-->`, `--!>`) and a script follows. Neither lets
/// a script run: this only decides what is refused, and the desktop draws
/// every `HtmlPage` in the frame that takes scripts out.
pub fn has_scripts(html: &str) -> bool {
    // The desktop's parser has scripts off, where `<noscript>` holds elements.
    const RAW: &[&str] = &[
        "script", "style", "textarea", "title", "xmp", "iframe", "noembed",
    ];
    tags_reading(html, RAW).iter().any(|tag| {
        let TagKind::Start { name, attrs, .. } = &tag.kind else {
            return false;
        };
        name == "script"
            || attrs.iter().any(|(name, value)| {
                name.starts_with("on")
                    || matches!(
                        name.as_str(),
                        "href" | "xlink:href" | "action" | "formaction"
                    ) && is_script_address(value)
            })
    })
}

/// Whether an attribute's raw `value` is a `javascript:` address as a browser
/// reads one: without spaces and control characters ahead of it, or tabs and
/// line breaks in it.
fn is_script_address(value: &str) -> bool {
    let address = decode_char_refs(value).replace(['\t', '\n', '\r'], "");
    address
        .trim_start_matches(|c: char| c <= ' ')
        .get(..11)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("javascript:"))
}

/// The attributes of each start tag of `html` that the page can show, in
/// order: not one inside a `<template>`, which the desktop takes out of the
/// page, nor one after `<plaintext>`, which makes the rest of a page text.
fn shown_tags(html: &str) -> Vec<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut templates = 0usize;
    for tag in tags(html) {
        match tag.kind {
            TagKind::Start { name, .. } if name == "plaintext" => break,
            TagKind::Start {
                name, self_closing, ..
            } if name == "template" => templates += usize::from(!self_closing),
            TagKind::Start { attrs, .. } if templates == 0 => out.push(attrs),
            TagKind::End { name } if name == "template" => templates = templates.saturating_sub(1),
            _ => {}
        }
    }
    out
}

/// The values of `attribute` on the prompt buttons of `html` with more than
/// `max` characters, each once, in the order they first appear, as `(its first
/// 40 characters, its length)`. A value's length is the one it has with the
/// references [`decode_char_refs`] knows decoded; every other reference is
/// written with more characters than it stands for, so a value within `max`
/// here is within it for the page too.
pub fn long_button_names(html: &str, attribute: &str, max: usize) -> Vec<(String, usize)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for attrs in shown_tags(html) {
        // The first of two attributes with one name is the one a page reads.
        let first = |wanted: &str| attrs.iter().find(|(name, _)| name == wanted);
        let (Some(_), Some((_, value))) = (first(PROMPT_ATTRIBUTE), first(attribute)) else {
            continue;
        };
        let name = decode_char_refs(value);
        let length = name.chars().count();
        if length > max && seen.insert(name.to_string()) {
            out.push((name.chars().take(40).collect(), length));
        }
    }
    out
}

/// A page's button whose prompt starts with a command character
/// ([`command_prompts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPrompt {
    /// The button's `id`, when it has one that is not blank.
    pub id: Option<String>,
    /// The start of its prompt, at most 40 characters.
    pub start: String,
    /// The character the prompt starts with.
    pub leader: char,
}

/// Issue #3007: the buttons of `html` whose prompt starts with a character
/// that runs a command in an agent's input box, in page order. The prompt is
/// read as a browser reads the attribute, and judged by the rule a press is
/// ([`crate::typed_delivery::leading_command`]).
pub fn command_prompts(html: &str) -> Vec<CommandPrompt> {
    let mut out = Vec::new();
    for attrs in shown_tags(html) {
        // The first of two attributes with one name is the one a page reads.
        let first = |wanted: &str| {
            attrs
                .iter()
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| decode_char_refs(value))
        };
        let Some(prompt) = first(PROMPT_ATTRIBUTE) else {
            continue;
        };
        if let Some(leader) = crate::typed_delivery::leading_command(&prompt) {
            out.push(CommandPrompt {
                id: first("id")
                    .filter(|id| !id.trim().is_empty())
                    .map(|id| id.into_owned()),
                start: prompt.trim_start().chars().take(40).collect(),
                leader,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PRD #3038: the cases `page_script_cases.json` does not have: what the
    /// scanner reads as the browser does past them, and the two ways it errs.
    #[test]
    fn scripts_are_found_as_the_desktop_finds_them() {
        for scripted in [
            "<noscript><script>run()</script></noscript>",
            "<a href=javascript:run()>Go</a>",
            "<a href='\u{1} javascript&colon;run()'>Go</a>",
            "<a/onclick=run()>Go</a>",
        ] {
            assert!(has_scripts(scripted), "{scripted}");
        }
        for inert in [
            "<textarea><script>run()</script></textarea>",
            "<a href=\"java script:run()\">Go</a>",
            "<a title=\"javascript:run()\" href=\"#on\">Go</a>",
            "<a href=\"é\">Go</a>",
        ] {
            assert!(!has_scripts(inert), "{inert}");
        }
        // Read otherwise than a browser reads them, without harm.
        assert!(has_scripts("<plaintext><script>"));
        assert!(!has_scripts("<!--><script>run()</script>"));
    }

    const PAGE: &str = "<!doctype html><html><head><style>p{} /* <section id=\"a\"> */</style></head><body><!-- <section id=\"b\"></section> --><section id=\"a\"><h2>A</h2><section id=\"inner\"><p>x</p></section><p>after</p></section><section id='b' class=x><img src=\"data:,\"><p>b</p></section></body></html>";

    fn section(html: &str) -> Section {
        sections(html).unwrap().remove(0)
    }

    #[test]
    fn a_section_replaces_its_element_and_nothing_else() {
        let new_a = "<section id=\"a\"><p>new a</p></section>";
        let merged = splice(PAGE, &section(new_a)).unwrap();
        assert!(merged.contains(new_a));
        assert!(!merged.contains("<h2>A</h2>") && !merged.contains("inner"));
        // The rest is byte-identical: the head, the comment and section b.
        let (before, after) = PAGE.split_once("<section id=\"a\"><h2>").unwrap();
        assert!(merged.starts_with(before));
        let tail = &after[after.find("</section><p>after</p></section>").unwrap()
            + "</section><p>after</p></section>".len()..];
        assert!(merged.ends_with(tail), "{merged}");
    }

    #[test]
    fn ids_in_comments_and_raw_text_are_not_elements() {
        assert_eq!(id_count(PAGE, "a"), 1);
        assert_eq!(id_count(PAGE, "b"), 1);
        assert_eq!(id_count(PAGE, "inner"), 1);
        let new_b = section("<section id=\"b\"><p>new b</p></section>");
        let merged = splice(PAGE, &new_b).unwrap();
        assert!(merged.contains("<!-- <section id=\"b\"></section> -->"));
        assert!(merged.contains("<section id=\"b\"><p>new b</p></section></body>"));
    }

    #[test]
    fn a_nested_section_is_replaced_inside_its_parent() {
        let merged = splice(PAGE, &section("<section id=\"inner\">y</section>")).unwrap();
        assert!(merged.contains("<h2>A</h2><section id=\"inner\">y</section><p>after</p>"));
    }

    #[test]
    fn a_missing_duplicated_or_unclosed_element_is_refused() {
        let missing = section("<div id=\"zz\"></div>");
        assert_eq!(splice(PAGE, &missing), Err(SpliceRefusal::Missing));
        let twice = "<p id=\"d\">1</p><p id=\"d\">2</p>";
        assert_eq!(
            splice(twice, &section("<p id=\"d\">3</p>")),
            Err(SpliceRefusal::Ambiguous(2))
        );
        assert_eq!(
            splice("<div><p id=\"u\">open</div>", &section("<p id=\"u\">x</p>")),
            Err(SpliceRefusal::Unclosed)
        );
    }

    #[test]
    fn an_update_holds_elements_with_ids_and_nothing_else() {
        let two = sections(
            "\n<!-- c --><section id=\"a\">1</section>\n <div id=\"b\"><div>2</div></div>\n",
        )
        .unwrap();
        assert_eq!(
            two.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(two[1].html, "<div id=\"b\"><div>2</div></div>");
        for bad in [
            "",
            "   ",
            "loose text",
            "<section>no id</section>",
            "<section id=\"a\">x</section> trailing",
            "<section id=\"a\">never closed",
            "<p id=\"a\">1</p><p id=\"a\">2</p>",
            "</section>",
        ] {
            assert!(sections(bad).is_err(), "{bad:?}");
        }
        let many: String = (0..=MAX_SECTIONS_PER_UPDATE)
            .map(|n| format!("<p id=\"s{n}\">x</p>"))
            .collect();
        assert!(sections(&many).is_err());
    }

    #[test]
    fn targets_are_read_from_both_attributes_once_each_and_capped() {
        let html = "<a data-fleet-open=\"https://example.com\">web</a><button data-fleet-open=\"pr:41\">o</button><span data-fleet-ref='pr:41'></span><span data-fleet-ref=\"issue:7\"></span><span data-fleet-ref=\"agent:12\"></span><span data-fleet-ref=\"pr:abc\"></span><span data-fleet-ref=\"agent:has space\"></span><!-- <span data-fleet-ref=\"pr:99\"> -->";
        assert_eq!(
            page_targets(html),
            vec![
                ("pr:41".to_string(), PageTarget::PullRequest(41)),
                ("issue:7".to_string(), PageTarget::Issue(7)),
                ("agent:12".to_string(), PageTarget::Agent("12".to_string())),
            ]
        );
        let many: String = (1..=MAX_PAGE_TARGETS + 5)
            .map(|n| format!("<i data-fleet-ref=\"pr:{n}\"></i>"))
            .collect();
        assert_eq!(page_targets(&many).len(), MAX_PAGE_TARGETS);
        for bad in [
            "pr:",
            "pr:0",
            "pr:041",
            "issue:#7",
            "issue:-1",
            "agent:",
            "pr:41x",
            "https://x/pr:1",
        ] {
            assert!(parse_target(bad).is_none(), "{bad}");
        }
    }

    /// PR #2918, audit finding G4: a button's id or decision name is measured
    /// in characters, decoded, and each long one is reported once; text that
    /// only looks like a button, and an element that sends nothing, are not
    /// counted.
    #[test]
    fn a_long_button_name_is_found_once_with_its_length() {
        for attribute in [DECISION_ATTRIBUTE, "id"] {
            let long_ones = |html: &str| long_button_names(html, attribute, 8);
            let button = |name: &str| {
                format!("<button data-fleet-prompt=\"Go\" {attribute}=\"{name}\">b</button>")
            };
            let at_limit = "é".repeat(8);
            assert!(long_ones(&button(&at_limit)).is_empty());
            assert!(long_ones(&button(&"&#58;".repeat(8))).is_empty());
            let long = format!("{}z", "é".repeat(50));
            let html = format!(
                "{}{}{}<!-- {} --><p {attribute}=\"not-a-button\">Read</p>",
                button(&at_limit),
                button(&long),
                button(&long),
                button(&"c".repeat(9))
            );
            assert_eq!(long_ones(&html), [("é".repeat(40), 51)]);
        }
    }

    /// Review of PR #2918 (Qodo 5): a target is read as the page reads it,
    /// references decoded and ASCII whitespace trimmed, and keyed by that
    /// string; a value with whitespace inside, or that is no valid id, is no
    /// target, so the deck never checks one a client would drop.
    #[test]
    fn a_target_is_read_as_the_page_reads_it_and_keyed_by_that() {
        let html = concat!(
            "<b data-fleet-ref=\"pr&#58;41\"></b>",
            "<b data-fleet-open=' pr:41\t'></b>",
            "<b data-fleet-ref=\"issue&colon;7\"></b>",
            "<b data-fleet-ref=\"&#x20;ISSUE&#x3A;8&NewLine;\"></b>",
            "<b data-fleet-ref=\"agent:build&period;worker\"></b>",
            "<b data-fleet-ref=\"agent&#58;w&lowbar;1\"></b>",
        );
        assert_eq!(
            page_targets(html),
            vec![
                ("pr:41".to_string(), PageTarget::PullRequest(41)),
                ("issue:7".to_string(), PageTarget::Issue(7)),
                ("ISSUE:8".to_string(), PageTarget::Issue(8)),
                (
                    "agent:build.worker".to_string(),
                    PageTarget::Agent("build.worker".to_string())
                ),
                (
                    "agent:w_1".to_string(),
                    PageTarget::Agent("w_1".to_string())
                ),
            ]
        );
        assert_eq!(target_key("\r\n\x0c pr:41 \t"), "pr:41");
        let longest = format!("agent:{}", "a".repeat(crate::fleet_view::MAX_ID_CHARS - 6));
        assert_eq!(
            parse_target(&longest),
            Some(PageTarget::Agent(
                "a".repeat(crate::fleet_view::MAX_ID_CHARS - 6)
            ))
        );
        for bad in [
            "pr: 41".to_string(),
            "pr :41".to_string(),
            "pr:4 1".to_string(),
            "agent:Build Worker".to_string(),
            "agent: w1".to_string(),
            format!("{longest}a"),
            "\u{a0}pr:41".to_string(),
            "pr:41\u{a0}".to_string(),
            "agent:a&b".to_string(),
        ] {
            assert!(parse_target(&target_key(&bad)).is_none(), "{bad:?}");
        }
        for (raw, refused) in [
            (
                "<b data-fleet-ref=\"pr&#58; 41\"></b>",
                "a space after the decoded colon",
            ),
            (
                "<b data-fleet-ref=\"&nbsp;pr:41\"></b>",
                "a no-break space is not ASCII",
            ),
            (
                "<b data-fleet-ref=\"pr&amp;#58;41\"></b>",
                "an escaped ampersand stays one",
            ),
            (
                "<b data-fleet-ref=\"agent:Build&#32;Worker\"></b>",
                "a decoded space",
            ),
        ] {
            assert_eq!(page_targets(raw), vec![], "{refused}: {raw}");
        }
    }

    /// The decoder decodes numeric references in full and the named ones a
    /// target can hold, and leaves everything else as written.
    #[test]
    fn character_references_decode_as_a_browser_decodes_them_in_an_attribute() {
        for (raw, decoded) in [
            ("plain", "plain"),
            ("pr&#58;41", "pr:41"),
            ("pr&#x3a;41", "pr:41"),
            ("pr&#X3A;41", "pr:41"),
            ("pr&#58 x", "pr: x"),
            ("a&period;b&lowbar;c&UnderBar;d", "a.b_c_d"),
            ("&Tab;&NewLine;", "\t\n"),
            ("&fjlig;ord", "fjord"),
            ("&#0;", "\u{FFFD}"),
            ("&#xD800;", "\u{FFFD}"),
            ("&#x110000;", "\u{FFFD}"),
            ("&#99999999999999999999;", "\u{FFFD}"),
            ("&#x;", "&#x;"),
            ("&#;", "&#;"),
            ("&colon", "&colon"),
            ("&Colon;", "&Colon;"),
            ("&amp;colon;", "&amp;colon;"),
            ("a & b &", "a & b &"),
            ("&sol;&excl;&num;", "/!#"),
            ("&ensp;&nbsp;&ThickSpace;", "\u{2002}\u{a0}\u{205f}\u{200a}"),
            ("&nbsp/x &nbsp", "\u{a0}/x \u{a0}"),
            ("&nbsp=x &nbspx", "&nbsp=x &nbspx"),
        ] {
            assert_eq!(decode_char_refs(raw), decoded, "{raw}");
        }
    }

    #[test]
    fn the_scanner_survives_malformed_markup() {
        for html in [
            "<", "<<<", "<a", "<a b=\"", "<a b='x", "</", "<!--", "<script>", "<p \"'>", "<a/b>",
            "é<é>",
        ] {
            let _ = tags(html);
            let _ = page_targets(html);
            let _ = sections(html);
        }
    }

    /// Audit finding 2: a page full of raw-text elements is scanned in one
    /// pass, and an end tag closes raw text in any case but only as a whole
    /// name.
    #[test]
    fn raw_text_ends_at_its_own_end_tag_in_one_pass() {
        let count = crate::fleet_view::MAX_HTML_BYTES / "<title></title>".len();
        let page = "<title></title>".repeat(count);
        assert_eq!(tags(&page).len(), 2 * count);
        let html = "<TITLE><p id=\"in\"></titlex></TiTlE><p id=\"out\"></p>";
        assert_eq!(id_count(html, "in"), 0);
        assert_eq!(id_count(html, "out"), 1);
    }

    /// Review finding 8: `noscript`, `xmp`, `iframe` and `noembed` hold raw
    /// text, as a frame that runs scripts reads them; inside SVG, `title`
    /// and `style` are ordinary elements.
    #[test]
    fn the_raw_text_elements_are_the_scripted_frames() {
        for name in [
            "noscript", "xmp", "iframe", "noembed", "script", "style", "textarea", "title",
        ] {
            let html = format!("<{name}><p id=\"hidden\"></p></{name}><p id=\"seen\"></p>");
            assert_eq!(id_count(&html, "hidden"), 0, "{name}");
            assert_eq!(id_count(&html, "seen"), 1, "{name}");
        }
        let svg = "<svg><title><g id=\"g\"></g></title></svg>";
        assert_eq!(id_count(svg, "g"), 1);
    }

    /// Review finding 8: `/>` closes a void element or one in SVG or MathML
    /// content, and is ignored on any other element, as a browser does.
    #[test]
    fn a_slash_closes_only_void_and_foreign_elements() {
        let page = "<div id=\"x\"/><p>kept inside</p></div><i>after</i>";
        let index = IdIndex::of(page);
        let (start, end) = index.span("x").unwrap();
        assert_eq!(&page[start..end], "<div id=\"x\"/><p>kept inside</p></div>");
        let svg = "<svg id=\"s\"><path id=\"p\"/><circle id=\"c\"/></svg>";
        let index = IdIndex::of(svg);
        let (start, end) = index.span("p").unwrap();
        assert_eq!(&svg[start..end], "<path id=\"p\"/>");
        let (start, end) = index.span("s").unwrap();
        assert_eq!(&svg[start..end], svg);
        let closed = "<svg id=\"s\"/><b id=\"b\"></b>";
        assert_eq!(IdIndex::of(closed).span("s").unwrap(), (0, 13));
        // Past the SVG content, `/>` is ignored again.
        let after = "<svg></svg><div id=\"d\"/></div>";
        let (start, end) = IdIndex::of(after).span("d").unwrap();
        assert_eq!(&after[start..end], "<div id=\"d\"/></div>");
    }

    /// Audit finding 1: one scan of a page finds every id's element, counts
    /// an id that names several, and marks an unclosed one; the splices of
    /// one update are applied together, every other byte unchanged.
    #[test]
    fn one_scan_indexes_every_id_and_the_splices_apply_together() {
        let page = "<a id=\"one\">1</a><b id=\"two\">2</b><i id=\"dup\"></i><i id=\"dup\"></i><p id=\"open\">";
        let index = IdIndex::of(page);
        assert_eq!(index.ids(), ["one", "two", "dup", "open"]);
        assert_eq!(index.count("dup"), 2);
        assert_eq!(index.span("dup"), Err(SpliceRefusal::Ambiguous(2)));
        assert_eq!(index.span("open"), Err(SpliceRefusal::Unclosed));
        assert_eq!(index.span("none"), Err(SpliceRefusal::Missing));
        let one = index.span("one").unwrap();
        let two = index.span("two").unwrap();
        let merged = splice_all(
            page,
            vec![
                (two, "<b id=\"two\">TWO</b>"),
                (one, "<a id=\"one\">ONE</a>"),
            ],
        );
        assert_eq!(
            merged,
            "<a id=\"one\">ONE</a><b id=\"two\">TWO</b><i id=\"dup\"></i><i id=\"dup\"></i><p id=\"open\">"
        );
    }

    /// PRD #2737: the first replaceable section is the first id, in page
    /// order, that names one element across every page and closes; a blank,
    /// shared or unclosed id is passed over, and a page with none has none.
    #[test]
    fn the_first_replaceable_section_skips_what_a_section_update_refuses() {
        let first = |pages: &[&str]| {
            let indexes: Vec<IdIndex> = pages.iter().map(|html| IdIndex::of(html)).collect();
            first_replaceable_section(&indexes).map(str::to_string)
        };
        assert_eq!(first(&["<h1>No id</h1><button>Go</button>"]), None);
        assert_eq!(first(&["<p id=\" \">Blank</p>"]), None);
        assert_eq!(first(&["<p id=\"a\">1</p><p id=\"a\">2</p>"]), None);
        assert_eq!(first(&["<div id=\"open\">left open"]), None);
        assert_eq!(
            first(&[
                "<p id=\"a\">1</p><p id=\"a\">2</p><div id=\"open\"><section id=\"b\">B</section>"
            ]),
            Some("b".to_string())
        );
        assert_eq!(
            first(&[
                "<p id=\"shared\">1</p>",
                "<p id=\"shared\">2</p><p id=\"c\">C</p>"
            ]),
            Some("c".to_string())
        );
        assert_eq!(
            first(&["<p id=\"x\">X</p>", "<p id=\"y\">Y</p>"]),
            Some("x".to_string())
        );
        let many: String = (0..2000).map(|i| format!("<i id=\"d\">{i}</i>")).collect();
        assert_eq!(
            first(&[&many, "<b id=\"last\">L</b>"]),
            Some("last".to_string())
        );
    }
}
