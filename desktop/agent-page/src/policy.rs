//! What a page is served with, and where it may go: nowhere.

use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;

use wry::http::{Request, Response, StatusCode};

use crate::protections::{Boundary, Protections};

/// The scheme only a page's own view answers.
pub(crate) const SCHEME: &str = "deckpage";

/// WebKit's content rules, in place before the page: they drop every request
/// that could leave the machine. The page's own address and `data:` match none.
#[cfg(not(windows))]
pub(crate) const FILTER: &str = r#"[
  {"trigger": {"url-filter": "^http"}, "action": {"type": "block"}},
  {"trigger": {"url-filter": "^ws"}, "action": {"type": "block"}}
]"#;

/// The page's address: WebView2 has no custom schemes, so Wry serves one there as
/// a host of an `https` address. It turns one into the other only for a view that
/// is built with its address, and a page's is given one later.
pub(crate) const DOCUMENT: &str = if cfg!(windows) {
    "https://deckpage.page/"
} else {
    "deckpage://page/"
};

/// The scripts a page may load by name, from `lib/<name>`.
pub type Libraries = Arc<dyn Fn(&str) -> Option<Cow<'static, [u8]>> + Send + Sync>;

/// No request leaves a page: its own scripts and styles run inline, pictures and
/// fonts come as `data:`, and scripts load only from the deck's libraries.
/// `sandbox` gives it an origin of its own, so no storage, and no popups.
/// No engine has a directive that stops WebRTC.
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
/// The parser knows the attribute by its plain name alone, in any case. What stays
/// is a `<template>` like any other, which is not shown.
pub(crate) fn without_declared_shadows(html: &str) -> String {
    const NAME: &str = "shadowrootmode";
    let small = html.to_ascii_lowercase();
    let mut kept = String::with_capacity(html.len());
    let mut from = 0;
    for (at, _) in small.match_indices(NAME) {
        kept.push_str(&html[from..at]);
        kept.push_str("data-");
        from = at;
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
