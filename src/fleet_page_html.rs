//! PRD #2737: what the deck reads in the HTML of a fleet view's `HtmlPage`
//! — the elements a section update replaces, by `id`, and the deck targets
//! the page's `data-fleet-open` and `data-fleet-ref` attributes name.
//!
//! This is a tag scanner, not an HTML parser: it finds start tags, end tags,
//! comments and the raw text of `script`, `style`, `textarea` and `title`,
//! and reads attributes. An element ends at the end tag that balances its own
//! name ([`element_end`]), so an element whose end tag the page leaves
//! implicit (an unclosed `<p>`) cannot be a section; the refusal says so. A
//! section update is a string splice: every byte outside the replaced
//! element stays as the dispatcher sent it.

/// The most sections one update may carry.
pub const MAX_SECTIONS_PER_UPDATE: usize = 64;

/// The most deck targets one page makes the deck check
/// ([`page_targets`]); the rest are ignored.
pub const MAX_PAGE_TARGETS: usize = 32;

/// The attributes whose value may be a deck target.
pub const TARGET_ATTRIBUTES: [&str; 2] = ["data-fleet-open", "data-fleet-ref"];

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

/// Elements whose content is raw text, up to their own end tag.
const RAW_TEXT: &[&str] = &["script", "style", "textarea", "title"];

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'_' | b'.')
}

/// Every tag of `html`, in order, skipping comments, doctypes and raw text.
fn tags(html: &str) -> Vec<Tag> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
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
        let name = html[name_from..name_to].to_ascii_lowercase();
        let (attrs, self_closing, end) = attributes(html, name_to);
        if closing {
            out.push(Tag {
                kind: TagKind::End { name },
                start,
                end,
            });
            at = end;
            continue;
        }
        let raw = RAW_TEXT.contains(&name.as_str()) && !self_closing;
        out.push(Tag {
            kind: TagKind::Start {
                name: name.clone(),
                attrs,
                self_closing,
            },
            start,
            end,
        });
        at = end;
        if raw {
            // Up to its own end tag, which is then read as a tag.
            let close = format!("</{name}");
            at = html[at..]
                .to_ascii_lowercase()
                .find(&close)
                .map_or(html.len(), |e| at + e);
        }
    }
    out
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

/// Where the element opened by `tags[index]` ends: just past the end tag
/// that balances its name, or the start tag itself for a void or
/// self-closing element. `None` when the page never closes it.
fn element_end(tags: &[Tag], index: usize) -> Option<usize> {
    let TagKind::Start {
        name, self_closing, ..
    } = &tags[index].kind
    else {
        return None;
    };
    if *self_closing || VOID.contains(&name.as_str()) {
        return Some(tags[index].end);
    }
    let mut depth = 0usize;
    for tag in &tags[index + 1..] {
        match &tag.kind {
            TagKind::Start {
                name: other,
                self_closing: false,
                ..
            } if other == name => depth += 1,
            TagKind::End { name: other } if other == name => {
                if depth == 0 {
                    return Some(tag.end);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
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
        let Some(end) = element_end(&tags, index) else {
            problems.push(format!(
                "a `<{name}>` that is never closed; close every section with its end tag"
            ));
            return Err(problems);
        };
        match tag.id() {
            Some(id) if !id.trim().is_empty() => {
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

/// How often `id` names an element of `html`.
pub fn id_count(html: &str, id: &str) -> usize {
    tags(html).iter().filter(|t| t.id() == Some(id)).count()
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

/// `page` with the element whose `id` is `section.id` replaced by
/// `section.html`, byte for byte; everything else unchanged.
pub fn splice(page: &str, section: &Section) -> Result<String, SpliceRefusal> {
    let tags = tags(page);
    let found: Vec<usize> = tags
        .iter()
        .enumerate()
        .filter(|(_, t)| t.id() == Some(section.id.as_str()))
        .map(|(i, _)| i)
        .collect();
    let index = match found.as_slice() {
        [] => return Err(SpliceRefusal::Missing),
        [one] => *one,
        more => return Err(SpliceRefusal::Ambiguous(more.len())),
    };
    let end = element_end(&tags, index).ok_or(SpliceRefusal::Unclosed)?;
    let start = tags[index].start;
    let mut out = String::with_capacity(page.len() - (end - start) + section.html.len());
    out.push_str(&page[..start]);
    out.push_str(&section.html);
    out.push_str(&page[end..]);
    Ok(out)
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
/// (`fleetPageTarget` in `desktop/src/lib/fleetPage.ts`). An agent target's
/// whole value must be a valid component id ([`crate::fleet_view::valid_id`]),
/// since the deck lists its fact under it. Anything else, a web address
/// included, is not.
pub fn parse_target(value: &str) -> Option<PageTarget> {
    let value = value.trim();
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
        "agent" if !rest.is_empty() && crate::fleet_view::valid_id(value) => {
            Some(PageTarget::Agent(rest.to_string()))
        }
        _ => None,
    }
}

/// The deck targets `html` names in [`TARGET_ATTRIBUTES`], each once, in
/// the order they first appear, as `(the attribute's value, the target)`;
/// at most [`MAX_PAGE_TARGETS`]. A value that is not a deck target is
/// skipped.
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
            let key = value.clone();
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
