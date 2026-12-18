//! The HTML pages beside the published Markdown (issue #2664).
//!
//! Every manifest page is also rendered to HTML, from the same Markdown the
//! `.md` URL serves, at a clean URL: `/docs/<route>/`, where the route is the
//! slug, or its directory for a `<dir>/index` page (`desktop/index` →
//! `/docs/desktop/`). That is the URL form the Docusaurus site served, so a
//! link from before the Markdown move lands on a readable page again, and it
//! is the form both deploy targets serve from a directory's `index.html` with
//! no rule of their own. The `.md` stays byte for byte as it was, for agents.
//!
//! Each page carries its title and description from `docs/published.toml`, a
//! canonical link, an alternate link to its Markdown, Open Graph tags, the
//! [`AGENT_LINE_HTML`] header line, navigation in manifest order and a static
//! search box. Links between pages are rewritten to the HTML URLs in the HTML
//! only. The stylesheet and the one script are [`CSS`] and [`JS`], from
//! `site/docs-html/`; the search index is built by [`search_index`].

use std::collections::BTreeMap;
use std::path::Path;

use pulldown_cmark::{CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::published_docs::Page;
use crate::{anchor_base, html_escape, normalize};

/// The product's name, as the HTML pages give it in `og:site_name` and the
/// header brand: DOT Deck, the maintainer's naming decision on issue #2664.
pub const SITE_NAME: &str = "DOT Deck";

/// The first mention of the name on a page, its `<title>` suffix: the name
/// with the binary's, which commands and file names keep.
pub const SITE_NAME_FIRST: &str = "DOT Deck (dot-agent-deck)";

/// The line at the top of every HTML page, above the content: how to use these
/// docs, which are written so an AI agent can act on them.
pub const AGENT_LINE_HTML: &str = "These docs are complete enough for an AI agent to act on, so \
the quickest way to use them is to ask your agent: it can read them with \
<code>dot-agent-deck docs</code> or from <a href=\"/llms.txt\">llms.txt</a>.";

/// The stylesheet every HTML page links, published at [`CSS_PATH`].
pub const CSS: &str = include_str!("../../../site/docs-html/docs.css");
/// The script every HTML page loads (theme toggle and search), published at
/// [`JS_PATH`]. The content is in the served HTML; the script only adds to it.
pub const JS: &str = include_str!("../../../site/docs-html/docs.js");
/// Output paths of the stylesheet, the script and the search index.
pub const CSS_PATH: &str = "docs.css";
pub const JS_PATH: &str = "docs.js";
pub const SEARCH_INDEX_PATH: &str = "docs-search.json";

/// The route of a page: its slug, or the directory of a `<dir>/index` page.
pub fn route(page: &Page) -> &str {
    page.slug.strip_suffix("/index").unwrap_or(&page.slug)
}

/// A page's HTML URL path, root-absolute, with its trailing slash.
pub fn html_url_path(page: &Page) -> String {
    format!("/docs/{}/", route(page))
}

/// The output file holding a page's HTML.
pub fn html_file(page: &Page) -> String {
    format!("docs/{}/index.html", route(page))
}

/// One searchable section of a page: the text under one heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The heading's text; the page title for the text above the first `##`.
    pub heading: String,
    /// The heading's anchor; empty for the page's first section.
    pub anchor: String,
    /// The section's plain text, whitespace collapsed.
    pub text: String,
}

/// A page's Markdown rendered: the content HTML and its search sections.
#[derive(Debug, Clone)]
pub struct Rendered {
    pub content: String,
    pub sections: Vec<Section>,
}

/// What every page's render needs to know about the whole site.
pub struct Context<'a> {
    pub pages: &'a [Page],
    pub base_url: &'a str,
    /// Last-commit dates by slug, shown on the page when known.
    pub lastmod: &'a BTreeMap<String, String>,
    /// Whether `/img/favicon.ico` and `/img/logo.svg` are published.
    pub favicon: bool,
    pub logo: bool,
    /// Whether the site has a landing page at `/`, which the brand links to;
    /// without one (a test fixture), it links to the first page.
    pub landing: bool,
}

/// Render `page`'s Markdown `body` to its content HTML, rewriting links to
/// other published pages to their HTML URLs and giving every heading the
/// GitHub-style anchor ([`crate::heading_anchors`]) as its `id`.
pub fn render_markdown(pages: &[Page], page: &Page, body: &str, base_url: &str) -> Rendered {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_GFM;
    let mut events: Vec<Event> = Vec::new();
    let mut sections = vec![Section {
        heading: page.title.clone(),
        anchor: String::new(),
        text: String::new(),
    }];
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    // Inside a heading: its level and the text collected so far.
    let mut heading: Option<(HeadingLevel, String)> = None;
    let mut in_metadata = false;
    for (event, range) in Parser::new_ext(body, options).into_offset_iter() {
        match event {
            Event::Start(Tag::MetadataBlock(kind)) => {
                in_metadata = true;
                events.push(Event::Start(Tag::MetadataBlock(kind)));
            }
            Event::End(TagEnd::MetadataBlock(kind)) => {
                in_metadata = false;
                events.push(Event::End(TagEnd::MetadataBlock(kind)));
            }
            Event::Start(Tag::Heading {
                level,
                classes,
                attrs,
                ..
            }) => {
                let raw = body[range].lines().next().unwrap_or("").trim();
                let text = if raw.starts_with('#') {
                    raw.trim_start_matches('#')
                        .trim()
                        .trim_end_matches('#')
                        .trim()
                } else {
                    raw
                };
                let base = anchor_base(text);
                let count = seen.entry(base.clone()).or_insert(0);
                let anchor = if *count == 0 {
                    base.clone()
                } else {
                    format!("{base}-{count}")
                };
                *count += 1;
                if matches!(level, HeadingLevel::H2 | HeadingLevel::H3) {
                    sections.push(Section {
                        heading: String::new(),
                        anchor: anchor.clone(),
                        text: String::new(),
                    });
                }
                heading = Some((level, anchor.clone()));
                events.push(Event::Start(Tag::Heading {
                    level,
                    id: Some(CowStr::from(anchor)),
                    classes,
                    attrs,
                }));
            }
            Event::End(TagEnd::Heading(level)) => {
                if let Some((_, anchor)) = heading.take()
                    && level != HeadingLevel::H1
                {
                    events.push(Event::Html(CowStr::from(format!(
                        "<a class=\"headingLink\" href=\"#{anchor}\" aria-label=\"Link to this \
                         section\">#</a>"
                    ))));
                }
                if let Some(last) = sections.last_mut() {
                    last.heading = last.heading.trim().to_string();
                }
                collect(&mut sections, false, " ");
                events.push(Event::End(TagEnd::Heading(level)));
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => events.push(Event::Start(Tag::Link {
                link_type,
                dest_url: CowStr::from(rewrite_target(pages, page, &dest_url, base_url)),
                title,
                id,
            })),
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => events.push(Event::Start(Tag::Image {
                link_type,
                dest_url: CowStr::from(rewrite_target(pages, page, &dest_url, base_url)),
                title,
                id,
            })),
            Event::Html(raw) => events.push(Event::Html(CowStr::from(rewrite_html_attrs(
                pages, page, &raw, base_url,
            )))),
            Event::InlineHtml(raw) => events.push(Event::InlineHtml(CowStr::from(
                rewrite_html_attrs(pages, page, &raw, base_url),
            ))),
            Event::Text(text) => {
                if !in_metadata {
                    collect(&mut sections, section_heading(&heading), &text);
                }
                events.push(Event::Text(text));
            }
            Event::Code(text) => {
                collect(&mut sections, section_heading(&heading), &text);
                events.push(Event::Code(text));
            }
            Event::SoftBreak | Event::HardBreak => {
                collect(&mut sections, section_heading(&heading), " ");
                events.push(event);
            }
            Event::End(
                end @ (TagEnd::Paragraph
                | TagEnd::Item
                | TagEnd::TableCell
                | TagEnd::CodeBlock
                | TagEnd::BlockQuote(_)),
            ) => {
                collect(&mut sections, false, " ");
                events.push(Event::End(end));
            }
            other => events.push(other),
        }
    }
    let mut content = String::with_capacity(body.len() * 3 / 2);
    pulldown_cmark::html::push_html(&mut content, events.into_iter());
    for section in &mut sections {
        section.text = section
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    }
    sections.retain(|s| !s.text.is_empty() || !s.anchor.is_empty());
    Rendered { content, sections }
}

/// Whether text now belongs to a section's heading: inside a `##` or `###`,
/// the levels that start a section.
fn section_heading(heading: &Option<(HeadingLevel, String)>) -> bool {
    matches!(heading, Some((HeadingLevel::H2 | HeadingLevel::H3, _)))
}

/// Add text to the current section: to its heading while inside one.
fn collect(sections: &mut [Section], in_heading: bool, text: &str) {
    if let Some(section) = sections.last_mut() {
        if in_heading {
            section.heading.push_str(text);
        } else {
            section.text.push_str(text);
        }
    }
}

/// A link or image target as the HTML page needs it. The Markdown's targets
/// are written for `/docs/<slug>.md`; the HTML lives one directory deeper, at
/// `/docs/<route>/`, so every site-relative target becomes root-absolute, and
/// one that names a published page's `.md` becomes that page's HTML URL, its
/// `#fragment` kept. In-page anchors and external URLs are left alone; a
/// target that resolves outside the site is too, for the link check to report.
pub fn rewrite_target(pages: &[Page], page: &Page, target: &str, base_url: &str) -> String {
    if target.starts_with('#') {
        return target.to_string();
    }
    let local = match crate::strip_site_origin(target, base_url) {
        Some(rest) if rest.starts_with('/') => rest,
        _ => target,
    };
    if local.contains("://") || local.starts_with("mailto:") || local.starts_with("data:") {
        return target.to_string();
    }
    let split = local.find(['#', '?']).unwrap_or(local.len());
    let (path, suffix) = local.split_at(split);
    if path.is_empty() {
        return target.to_string();
    }
    let resolved = if let Some(rooted) = path.strip_prefix('/') {
        rooted.to_string()
    } else {
        let dir = Path::new("docs").join(Path::new(&page.slug).parent().unwrap_or(Path::new("")));
        match normalize(&dir, path) {
            Some(resolved) => resolved,
            None => return target.to_string(),
        }
    };
    let linked = resolved
        .strip_prefix("docs/")
        .and_then(|rest| rest.strip_suffix(".md"))
        .and_then(|slug| pages.iter().find(|p| p.slug == slug));
    match linked {
        Some(linked) => format!("{}{suffix}", html_url_path(linked)),
        None => format!("/{resolved}{suffix}"),
    }
}

/// [`rewrite_target`] for every double-quoted `href` and `src` value in a
/// piece of raw HTML inside the Markdown.
fn rewrite_html_attrs(pages: &[Page], page: &Page, raw: &str, base_url: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    loop {
        let next = [" href=\"", " src=\""]
            .iter()
            .filter_map(|attr| rest.find(attr).map(|at| (at, attr.len())))
            .min();
        let Some((at, len)) = next else { break };
        let value_start = at + len;
        let Some(end) = rest[value_start..].find('"') else {
            break;
        };
        out.push_str(&rest[..value_start]);
        out.push_str(&rewrite_target(
            pages,
            page,
            &rest[value_start..value_start + end],
            base_url,
        ));
        rest = &rest[value_start + end..];
    }
    out.push_str(rest);
    out
}

/// The whole HTML document for one page.
pub fn page_html(ctx: &Context, page: &Page, content: &str) -> String {
    let title = html_escape(&page.title);
    let description = html_escape(&page.description);
    let canonical = html_escape(&format!("{}{}", ctx.base_url, html_url_path(page)));
    let markdown = format!("/docs/{}", page.file_name());
    let markdown_abs = html_escape(&format!("{}{markdown}", ctx.base_url));
    let favicon = if ctx.favicon {
        "<link rel=\"icon\" href=\"/img/favicon.ico\">\n"
    } else {
        ""
    };
    let logo = if ctx.logo {
        "<img src=\"/img/logo.svg\" alt=\"\" width=\"32\" height=\"32\">"
    } else {
        ""
    };
    let first = ctx.pages.first().map(html_url_path).unwrap_or_default();
    let home = if ctx.landing { "/" } else { first.as_str() };
    let nav = nav_html(ctx.pages, page);
    let index = ctx.pages.iter().position(|p| p.slug == page.slug);
    let pager = pager_html(ctx.pages, index);
    let updated = ctx
        .lastmod
        .get(&page.slug)
        .map(|date| format!(" · Last updated <time datetime=\"{date}\">{date}</time>"))
        .unwrap_or_default();
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} — {SITE_NAME_FIRST}</title>
<meta name="description" content="{description}">
<link rel="canonical" href="{canonical}">
<link rel="alternate" type="text/markdown" href="{markdown_abs}" title="This page as Markdown">
<link rel="alternate" type="text/plain" href="/llms.txt" title="Documentation index for AI agents">
<meta property="og:type" content="article">
<meta property="og:site_name" content="{SITE_NAME}">
<meta property="og:title" content="{title}">
<meta property="og:description" content="{description}">
<meta property="og:url" content="{canonical}">
{favicon}<link rel="stylesheet" href="/{CSS_PATH}">
<script>
  try {{
    var saved = localStorage.getItem('theme');
    if (saved === 'light' || saved === 'dark') {{
      document.documentElement.setAttribute('data-theme', saved);
    }}
  }} catch (e) {{}}
</script>
</head>
<body>
<a class="skipLink" href="#content">Skip to content</a>
<header class="navbar">
  <div class="navbarInner">
    <a class="navbarBrand" href="{home}">{logo}<span>{SITE_NAME}</span></a>
    <nav class="navbarLinks" aria-label="Main">
      <a href="{first}">Docs</a>
      <a href="#docs-nav" class="pagesLink">Pages</a>
      <a href="/llms.txt">llms.txt</a>
    </nav>
    <div class="search" id="docs-search" hidden>
      <input type="search" id="docs-search-input" role="combobox" aria-autocomplete="list" aria-controls="docs-search-results" aria-expanded="false" placeholder="Search the docs" aria-label="Search the docs" autocomplete="off" spellcheck="false">
      <div class="searchResults" id="docs-search-results" role="listbox" hidden></div>
    </div>
    <div class="navbarRight">
      <a href="https://github.com/vfarcic/dot-agent-deck">GitHub</a>
      <button type="button" class="themeToggle" id="theme-toggle" hidden aria-label="Switch between dark and light mode">
        <svg class="iconSun" viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><circle cx="12" cy="12" r="4" fill="none" stroke="currentColor" stroke-width="2"/><path stroke="currentColor" stroke-width="2" stroke-linecap="round" d="M12 2v2M12 20v2M2 12h2M20 12h2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>
        <svg class="iconMoon" viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><path fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" d="M20 14.5A8 8 0 0 1 9.5 4 8 8 0 1 0 20 14.5z"/></svg>
      </button>
    </div>
  </div>
</header>
<p class="agentLine">{AGENT_LINE_HTML}</p>
<div class="docsLayout">
  <nav class="docsNav" id="docs-nav" aria-label="Documentation pages">
{nav}  </nav>
  <main class="docsMain" id="content">
    <article class="docsContent">
{content}    </article>
    <p class="pageMeta">This page as Markdown: <a href="{markdown}">{markdown}</a>{updated}</p>
{pager}  </main>
</div>
<footer class="footer">
  <div class="footerInner">
    <div class="footerCol">
      <p class="footerTitle">For agents</p>
      <ul>
        <li><a href="/llms.txt">llms.txt</a></li>
        <li><a href="/llms-full.txt">llms-full.txt</a></li>
      </ul>
    </div>
    <div class="footerCol">
      <p class="footerTitle">Community</p>
      <ul>
        <li><a href="https://github.com/vfarcic/dot-agent-deck/issues">GitHub Issues</a></li>
        <li><a href="https://github.com/vfarcic/dot-agent-deck/releases">Releases</a></li>
      </ul>
    </div>
  </div>
  <p class="footerCopyright">Copyright © DevOps Toolkit. MIT License.</p>
</footer>
<script src="/{JS_PATH}" defer></script>
</body>
</html>
"##
    )
}

/// The page list, in manifest order, the current page marked.
fn nav_html(pages: &[Page], current: &Page) -> String {
    let mut out = String::from("    <ul>\n");
    for page in pages {
        let nested = page.slug.contains('/') && !page.slug.ends_with("/index");
        let class = if nested { " class=\"navNested\"" } else { "" };
        let aria = if page.slug == current.slug {
            " aria-current=\"page\""
        } else {
            ""
        };
        out.push_str(&format!(
            "      <li{class}><a href=\"{}\"{aria}>{}</a></li>\n",
            html_url_path(page),
            html_escape(&page.title)
        ));
    }
    out.push_str("    </ul>\n");
    out
}

/// Previous and next page, in manifest order.
fn pager_html(pages: &[Page], index: Option<usize>) -> String {
    let Some(index) = index else {
        return String::new();
    };
    let link = |page: &Page, rel: &str, label: &str| {
        format!(
            "      <a class=\"pager{label}\" rel=\"{rel}\" href=\"{}\"><span>{label}</span>{}</a>\n",
            html_url_path(page),
            html_escape(&page.title)
        )
    };
    let mut out = String::new();
    if let Some(prev) = index.checked_sub(1).and_then(|i| pages.get(i)) {
        out.push_str(&link(prev, "prev", "Previous"));
    }
    if let Some(next) = pages.get(index + 1) {
        out.push_str(&link(next, "next", "Next"));
    }
    if out.is_empty() {
        return out;
    }
    format!("    <nav class=\"pager\" aria-label=\"Previous and next page\">\n{out}    </nav>\n")
}

/// The static search index: every page's title and URL, and each section's
/// heading, anchor and text, as JSON the page script fetches on first use.
pub fn search_index(pages: &[Page], sections: &[Vec<Section>]) -> String {
    let mut out = String::from("{\"pages\":[");
    for (i, page) in pages.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"t\":{},\"u\":{}}}",
            json_string(&page.title),
            json_string(&html_url_path(page))
        ));
    }
    out.push_str("],\"sections\":[");
    let mut first = true;
    for (p, page_sections) in sections.iter().enumerate() {
        for section in page_sections {
            if !first {
                out.push(',');
            }
            first = false;
            out.push_str(&format!(
                "\n{{\"p\":{p},\"h\":{},\"a\":{},\"x\":{}}}",
                json_string(&section.heading),
                json_string(&section.anchor),
                json_string(&section.text)
            ));
        }
    }
    out.push_str("\n]}\n");
    out
}

/// A JSON string literal.
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // `<` too, so the index can never close a <script> it is put in.
            c if (c as u32) < 0x20 || c == '<' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<Page> {
        crate::published_docs::parse(
            "[[page]]\nslug = \"start\"\ntitle = \"Start\"\ndescription = \"Begin.\"\n\
             [[page]]\nslug = \"desktop/index\"\ntitle = \"Desktop\"\ndescription = \"App.\"\n\
             [[page]]\nslug = \"desktop/settings\"\ntitle = \"Settings\"\ndescription = \"Configure.\"\n",
        )
        .unwrap()
    }

    #[test]
    fn routes_and_files_follow_the_docusaurus_url_forms() {
        let pages = pages();
        assert_eq!(html_url_path(&pages[0]), "/docs/start/");
        assert_eq!(html_file(&pages[0]), "docs/start/index.html");
        assert_eq!(html_url_path(&pages[1]), "/docs/desktop/");
        assert_eq!(html_file(&pages[1]), "docs/desktop/index.html");
        assert_eq!(html_url_path(&pages[2]), "/docs/desktop/settings/");
    }

    #[test]
    fn links_to_published_pages_become_html_urls() {
        let pages = pages();
        let base = "https://example.test";
        let settings = &pages[2];
        let start = &pages[0];
        for (from, target, want) in [
            (
                start,
                "desktop/settings.md#talk",
                "/docs/desktop/settings/#talk",
            ),
            (start, "desktop/index.md", "/docs/desktop/"),
            (settings, "../start.md", "/docs/start/"),
            (settings, "index.md?x=1#a", "/docs/desktop/?x=1#a"),
            (settings, "/docs/start.md", "/docs/start/"),
            (
                settings,
                "https://example.test/docs/start.md#b",
                "/docs/start/#b",
            ),
            (settings, "#local", "#local"),
            (
                settings,
                "https://other.test/x.md",
                "https://other.test/x.md",
            ),
            (settings, "../img/x.png", "/docs/img/x.png"),
            (settings, "/img/x.png", "/img/x.png"),
            (start, "missing.md", "/docs/missing.md"),
            (start, "../../escape.md", "../../escape.md"),
        ] {
            assert_eq!(rewrite_target(&pages, from, target, base), want, "{target}");
        }
    }

    #[test]
    fn headings_get_github_anchors_and_sections() {
        let pages = pages();
        let body = "---\ntitle: x\n---\n# Start\n\nIntro `code` text.\n\n## The `foo` option\n\nFoo body \
                    [link](desktop/settings.md).\n\n## The foo option\n\n```sh\nrun me\n```\n";
        let rendered = render_markdown(&pages, &pages[0], body, "https://example.test");
        assert!(
            rendered.content.contains("<h1 id=\"start\">Start</h1>"),
            "{}",
            rendered.content
        );
        assert!(
            rendered.content.contains("<h2 id=\"the-foo-option\">"),
            "{}",
            rendered.content
        );
        assert!(
            rendered.content.contains("<h2 id=\"the-foo-option-1\">"),
            "{}",
            rendered.content
        );
        assert!(
            rendered
                .content
                .contains("href=\"/docs/desktop/settings/\"")
        );
        assert!(
            !rendered.content.contains("title: x"),
            "front matter rendered"
        );
        assert_eq!(
            rendered.sections,
            vec![
                Section {
                    heading: "Start".into(),
                    anchor: String::new(),
                    text: "Start Intro code text.".into()
                },
                Section {
                    heading: "The foo option".into(),
                    anchor: "the-foo-option".into(),
                    text: "Foo body link.".into()
                },
                Section {
                    heading: "The foo option".into(),
                    anchor: "the-foo-option-1".into(),
                    text: "run me".into()
                },
            ]
        );
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(
            json_string("a\"b\\c\n</script>"),
            "\"a\\\"b\\\\c\\n\\u003c/script>\""
        );
    }
}
