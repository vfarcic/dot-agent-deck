//! What a page is served with, and where it may go: nowhere.

use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;

use wry::http::{Request, Response, StatusCode};

use crate::protections::{Boundary, Protections};

/// The scheme only a page's own view answers.
pub(crate) const SCHEME: &str = "deckpage";

/// WebKit's content rules, in place before the page: they drop the requests to
/// `http` and `ws` addresses. The page's own address and `data:` match none.
#[cfg(not(windows))]
pub(crate) const FILTER: &str = r#"[
  {"trigger": {"url-filter": "^http"}, "action": {"type": "block"}},
  {"trigger": {"url-filter": "^ws"}, "action": {"type": "block"}}
]"#;

/// The page's address: on WebView2 Wry serves a custom scheme as a host of an
/// `https` address. It turns one into the other only for a view that
/// is built with its address, and a page's is given one later.
pub(crate) const DOCUMENT: &str = if cfg!(windows) {
    "https://deckpage.page/"
} else {
    "deckpage://page/"
};

/// The scripts a page may load by name, from `lib/<name>`.
pub type Libraries = Arc<dyn Fn(&str) -> Option<Cow<'static, [u8]>> + Send + Sync>;

/// It allows a page no request off the machine: its own scripts and styles run
/// inline, pictures and fonts come as `data:`, and scripts load only from the
/// deck's libraries.
/// `sandbox` gives it an origin of its own, so no storage, and no popups.
/// Nothing here stops WebRTC, or a connection made ahead of a request.
fn policy(protections: &Protections) -> Option<String> {
    if !protections.hold(Boundary::Policy) {
        return None;
    }
    let mut policy = format!(
        "default-src 'none'; script-src 'unsafe-inline' {DOCUMENT}lib/; \
         style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; \
         frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; \
         base-uri 'none'; form-action 'none'"
    );
    if protections.hold(Boundary::Sandbox) {
        policy.push_str("; sandbox allow-scripts allow-forms");
    }
    Some(policy)
}

/// Answers one request of a page's own scheme: the page, a library, or nothing.
pub(crate) fn serve(
    request: &Request<Vec<u8>>,
    html: &str,
    libraries: &Libraries,
    protections: &Protections,
) -> Response<Cow<'static, [u8]>> {
    let path = request.uri().path();
    let (kind, body) = if path == "/" {
        (
            "text/html; charset=utf-8",
            Some(Cow::Owned(html.as_bytes().to_vec())),
        )
    } else {
        let name = path.strip_prefix("/lib/").filter(|name| is_library(name));
        ("text/javascript", name.and_then(|name| libraries(name)))
    };
    let Some(body) = body else {
        return nothing();
    };
    let mut response = Response::new(Cow::Borrowed(&[] as &[u8]));
    let headers = response.headers_mut();
    let mut set = |name: &'static str, value: &str| {
        headers.insert(name, value.parse().expect("a header value of ours"));
    };
    set("Content-Type", kind);
    set("X-Content-Type-Options", "nosniff");
    if let Some(policy) = policy(protections) {
        set("Content-Security-Policy", &policy);
    }
    *response.body_mut() = body;
    response
}

pub(crate) fn nothing() -> Response<Cow<'static, [u8]>> {
    let mut response = Response::new(Cow::Borrowed(&[] as &[u8]));
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
}

/// `html` with no shadow tree in its markup: `selection.js` is not told of one, so a
/// field in it would be selected, and with that copied, when a script focuses it.
/// The attribute that declares one gets another name, and what stays is a
/// `<template>` like any other, which is not shown.
///
/// Whether the engine takes a `<template` for a tag depends on everything ahead of
/// it: in a script, a style or a comment it is text, but which of those the engine is
/// in, odd markup can hide. So this does not ask. **Each `<template` counts as a tag,
/// wherever it is**, and is read as the engine reads one, to where it closes. That
/// can rename the word in a script's own `"<template shadowrootmode=open>"`; the word
/// anywhere else is left alone. A tag the engine sees always has its name written
/// out, so none is missed.
pub(crate) fn without_declared_shadows(html: &str) -> String {
    const TAG: &[u8] = b"<template";
    const NAME: &[u8] = b"shadowrootmode";
    // Where in a tag the engine can be, as the HTML standard's tokenizer has it. One
    // bit each, as an opening may be inside another's value and both are followed.
    const BEFORE_NAME: u8 = 1;
    const IN_NAME: u8 = 1 << 1;
    const AFTER_NAME: u8 = 1 << 2;
    const BEFORE_VALUE: u8 = 1 << 3;
    const DOUBLE_QUOTED: u8 = 1 << 4;
    const SINGLE_QUOTED: u8 = 1 << 5;
    const UNQUOTED: u8 = 1 << 6;

    let bytes = html.as_bytes();
    let is_at = |at: usize, word: &[u8]| {
        bytes
            .get(at..at + word.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(word))
    };
    let space = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c');
    let mut kept = String::with_capacity(html.len());
    let mut from = 0;
    let mut states = 0;
    for (at, &byte) in bytes.iter().enumerate() {
        if states & (BEFORE_NAME | AFTER_NAME) != 0
            && is_at(at, NAME)
            && bytes
                .get(at + NAME.len())
                .is_none_or(|&next| space(next) || matches!(next, b'/' | b'>' | b'='))
        {
            kept.push_str(&html[from..at]);
            kept.push_str("data-");
            from = at;
        }
        let mut next = 0;
        for state in (0..7).map(|bit| 1 << bit).filter(|bit| states & bit != 0) {
            next |= match (state, byte) {
                (DOUBLE_QUOTED, b'"') | (SINGLE_QUOTED, b'\'') => BEFORE_NAME,
                (DOUBLE_QUOTED | SINGLE_QUOTED, _) => state,
                // The tag closes.
                (_, b'>') => 0,
                (IN_NAME, byte) if space(byte) => AFTER_NAME,
                (UNQUOTED, byte) if space(byte) => BEFORE_NAME,
                (UNQUOTED, _) => UNQUOTED,
                (_, byte) if space(byte) => state,
                (BEFORE_VALUE, b'"') => DOUBLE_QUOTED,
                (BEFORE_VALUE, b'\'') => SINGLE_QUOTED,
                (BEFORE_VALUE, _) => UNQUOTED,
                (_, b'/') => BEFORE_NAME,
                (IN_NAME | AFTER_NAME, b'=') => BEFORE_VALUE,
                _ => IN_NAME,
            };
        }
        if (space(byte) || byte == b'/') && at >= TAG.len() && is_at(at - TAG.len(), TAG) {
            next |= BEFORE_NAME;
        }
        states = next;
    }
    kept + &html[from..]
}

/// A plain file name, never a path.
fn is_library(name: &str) -> bool {
    !name.starts_with('.')
        && !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

/// Lets the first load of the page through, and after it only a link to a place
/// inside the page, which loads nothing.
#[derive(Default)]
pub(crate) struct Gate {
    loaded: Cell<bool>,
}

impl Gate {
    pub(crate) fn allows(&self, url: &str) -> bool {
        match url.strip_prefix(DOCUMENT) {
            Some("") => !self.loaded.replace(true),
            Some(rest) => rest.starts_with('#') && self.loaded.get(),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(path: &str, libraries: Libraries) -> Response<Cow<'static, [u8]>> {
        let request = Request::builder()
            .uri(format!("{DOCUMENT}{path}"))
            .body(Vec::new())
            .unwrap();
        serve(&request, "<p>Hi</p>", &libraries, &Protections::default())
    }

    fn none() -> Libraries {
        Arc::new(|_| None)
    }

    #[test]
    fn the_page_is_served_with_the_whole_policy() {
        let page = get("", none());
        assert_eq!(page.body().as_ref(), b"<p>Hi</p>");
        assert_eq!(
            page.headers()["Content-Security-Policy"],
            format!(
                "default-src 'none'; script-src 'unsafe-inline' {DOCUMENT}lib/; \
                 style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; \
                 frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; \
                 base-uri 'none'; form-action 'none'; sandbox allow-scripts allow-forms"
            )
            .as_str()
        );
    }

    #[test]
    fn a_library_is_served_by_its_plain_name_and_nothing_else_is() {
        let libraries: Libraries = Arc::new(|name| {
            assert!(!name.contains('/'), "{name}");
            (name == "chart.min.js").then_some(Cow::Borrowed(b"draw()" as &[u8]))
        });
        let found = get("lib/chart.min.js", libraries.clone());
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(found.headers()["Content-Type"], "text/javascript");
        for path in [
            "lib/other.js",
            "lib/",
            "lib/.env",
            "lib/a/b.js",
            "lib/..%2fx",
            "x",
        ] {
            let status = get(path, libraries.clone()).status();
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[test]
    fn markup_makes_no_shadow_tree() {
        assert_eq!(
            without_declared_shadows(
                "é<template ShadowRootMode=open><input><template shadowrootmode>"
            ),
            "é<template data-ShadowRootMode=open><input><template data-shadowrootmode>"
        );
        assert_eq!(without_declared_shadows("<p>Hi"), "<p>Hi");
    }

    #[test]
    fn a_page_that_only_says_the_word_is_left_as_it_is() {
        for html in [
            "<script>const shadowrootmode = 'open'; use({ shadowrootmode })</script>",
            "<p>Set shadowrootmode=open on a &lt;template shadowrootmode=open&gt;.</p>",
            "<style>.shadowrootmode { color: red }</style>",
            "<div shadowrootmode=open></div>",
            "<template title='shadowrootmode' id=shadowrootmode class=\"a shadowrootmode b\"></template>",
            "<template data-shadowrootmode=open xshadowrootmode shadowrootmodes></template>",
            "<template></template shadowrootmode><templates shadowrootmode>",
            "<template class=a>shadowrootmode</template> shadowrootmode",
        ] {
            assert_eq!(without_declared_shadows(html), html);
        }
    }

    #[test]
    fn odd_markup_makes_no_shadow_tree_either() {
        for html in [
            "<TEMPLATE\n\tSHADOWROOTMODE\n=\n'open'>",
            "<template/shadowrootmode=open>",
            "<template / id / shadowrootmode=open>",
            "<template id=a shadowrootmode=open>",
            "<template id=a/b shadowrootmode=open>",
            "<template id='>' shadowrootmode=open>",
            "<template id=\">\"shadowrootmode=open>",
            "<template id=''shadowrootmode=open>",
            "<template a='\"' shadowrootmode='open' b='\"'>",
            "<template \" shadowrootmode=open>",
            "<template = shadowrootmode=open>",
            "<template id shadowrootmode>",
            "<template\x0cshadowrootmode/>",
            "<template\rshadowrootmode=open>",
            // What the engine takes for text, or for markup, depends on what is
            // around it. Here it is taken for markup wherever it could be.
            "<style><template shadowrootmode=open></style>",
            "<svg><style><p><template shadowrootmode=open>",
            "<textarea><xmp></textarea><template shadowrootmode=open>",
            "<!--><template shadowrootmode=open>-->",
            "<script>'<template shadowrootmode=open>'</script>",
            "<template title=\"<template shadowrootmode=open>\">",
            "<template title='<template \"' shadowrootmode=open>",
        ] {
            let kept = without_declared_shadows(html);
            assert_eq!(
                kept.to_ascii_lowercase()
                    .matches("data-shadowrootmode")
                    .count(),
                1,
                "{html}: {kept}"
            );
            assert_eq!(kept.replacen("data-", "", 1), html);
        }
        let twice = "<template shadowrootmode=open SHADOWROOTMODE=closed>";
        assert_eq!(
            without_declared_shadows(twice),
            "<template data-shadowrootmode=open data-SHADOWROOTMODE=closed>"
        );
    }

    /// Each opening could begin a tag that nothing closes.
    #[test]
    fn a_page_full_of_openings_is_read_once() {
        let html = "<template a=\"".repeat(200_000);
        let began = std::time::Instant::now();
        assert_eq!(without_declared_shadows(&html), html);
        assert!(began.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn the_page_loads_once_and_goes_nowhere_after() {
        let gate = Gate::default();
        assert!(!gate.allows("https://example.com/"));
        assert!(!gate.allows(&format!("{DOCUMENT}#early")));
        assert!(gate.allows(DOCUMENT));
        assert!(gate.allows(&format!("{DOCUMENT}#section")));
        for url in [
            DOCUMENT,
            "about:blank",
            "data:text/html,x",
            "blob:null/0",
            "mailto:someone@example.com",
            "javascript:alert(1)",
            "https://example.com/#section",
            "tauri://localhost/",
            &format!("{DOCUMENT}lib/x.js"),
            &format!("{DOCUMENT}?a#b"),
        ] {
            assert!(!gate.allows(url), "{url}");
        }
    }
}
