//! What a page is served with, and where it may go: nowhere.

use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;

use wry::http::{Request, Response, StatusCode};

use crate::protections::{Boundary, Protections};

/// The scheme only a page's own view answers.
pub(crate) const SCHEME: &str = "deckpage";

/// The page's address as Wry is given it.
pub(crate) const DOCUMENT: &str = "deckpage://page/";

/// WebKit's content rules, in place before the page: they drop every request
/// that could leave the machine. The page's own address and `data:` match none.
#[cfg(not(windows))]
pub(crate) const FILTER: &str = r#"[
  {"trigger": {"url-filter": "^http"}, "action": {"type": "block"}},
  {"trigger": {"url-filter": "^ws"}, "action": {"type": "block"}}
]"#;

/// The page's address as the engine reports it: WebView2 has no custom schemes,
/// so Wry serves one there as a host of an `https` address.
pub(crate) const ENGINE_DOCUMENT: &str = if cfg!(windows) {
    "https://deckpage.page/"
} else {
    DOCUMENT
};

/// The scripts a page may load by name, from `lib/<name>`. None are bundled yet.
pub type Libraries = Arc<dyn Fn(&str) -> Option<Cow<'static, [u8]>> + Send + Sync>;

/// No request leaves a page: its own scripts and styles run inline, pictures and
/// fonts come as `data:`, and scripts load only from the deck's libraries.
/// `sandbox` gives it an origin of its own, so no storage, and no popups.
/// `webrtc` is Chromium's; WebKit has no such directive and does not know it.
fn policy(protections: &Protections) -> Option<String> {
    if !protections.hold(Boundary::Policy) {
        return None;
    }
    let mut policy = format!(
        "default-src 'none'; script-src 'unsafe-inline' {ENGINE_DOCUMENT}lib/; \
         style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; \
         frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; \
         base-uri 'none'; form-action 'none'"
    );
    if cfg!(windows) && protections.hold(Boundary::WebRtc) {
        policy.push_str("; webrtc 'block'");
    }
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
    let mut response = Response::new(Cow::Borrowed(&[] as &[u8]));
    let Some(body) = body else {
        *response.status_mut() = StatusCode::NOT_FOUND;
        return response;
    };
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
        match url.strip_prefix(ENGINE_DOCUMENT) {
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
        let webrtc = if cfg!(windows) {
            "; webrtc 'block'"
        } else {
            ""
        };
        assert_eq!(
            page.headers()["Content-Security-Policy"],
            format!(
                "default-src 'none'; script-src 'unsafe-inline' {ENGINE_DOCUMENT}lib/; \
                 style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; \
                 frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; \
                 base-uri 'none'; form-action 'none'{webrtc}; sandbox allow-scripts allow-forms"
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
    fn the_page_loads_once_and_goes_nowhere_after() {
        let gate = Gate::default();
        assert!(!gate.allows("https://example.com/"));
        assert!(!gate.allows(&format!("{ENGINE_DOCUMENT}#early")));
        assert!(gate.allows(ENGINE_DOCUMENT));
        assert!(gate.allows(&format!("{ENGINE_DOCUMENT}#section")));
        for url in [
            ENGINE_DOCUMENT,
            "about:blank",
            "data:text/html,x",
            "blob:null/0",
            "mailto:someone@example.com",
            "javascript:alert(1)",
            "https://example.com/#section",
            "tauri://localhost/",
            &format!("{ENGINE_DOCUMENT}lib/x.js"),
            &format!("{ENGINE_DOCUMENT}?a#b"),
        ] {
            assert!(!gate.allows(url), "{url}");
        }
    }
}
