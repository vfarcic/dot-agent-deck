//! How the landing page and the installation guide present the two clients
//! (issue #2664): each machine runs its own daemon, so nothing says "one
//! daemon"; the desktop app comes first in every pair of client frames and is
//! the link preview; and an installing agent is told to ask which client the
//! user wants before it installs one.

use std::path::{Path, PathBuf};

use xtask_site::{DEFAULT_BASE_URL, Site, SiteConfig, build};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn site() -> Site {
    build(&SiteConfig::from_workspace(&workspace_root())).unwrap()
}

/// The text between the first `open` at or after `from` and the next `close`.
fn between<'a>(html: &'a str, open: &str, close: &str) -> &'a str {
    let start = html
        .find(open)
        .unwrap_or_else(|| panic!("the landing page has no `{open}`"));
    let end = start + html[start..].find(close).unwrap();
    &html[start..end]
}

/// The hero and the clients band say a daemon runs on each machine, and the
/// page nowhere says the agents run under one daemon.
#[test]
fn the_landing_page_does_not_claim_one_daemon() {
    let site = site();
    let html = site.text("index.html").unwrap();
    let lower = html.to_lowercase();
    // "One daemon" itself stays legitimate where it is true: the terminal UI
    // attaches to one daemon at a time.
    for claim in [
        "under one daemon",
        "under one background daemon",
        "clients, one daemon",
        "a single daemon",
    ] {
        assert!(!lower.contains(claim), "the landing page says `{claim}`");
    }
    let lede = between(html, "<p class=\"heroLede\">", "</p>");
    assert!(
        lede.contains("in a background daemon on each machine"),
        "the hero no longer says each machine runs a daemon: {lede}"
    );
    let clients = between(html, "<section class=\"clients\"", "</section>");
    assert!(
        clients.contains("Two clients, the same agents"),
        "the clients band lost its heading: {clients}"
    );
}

/// In the hero's pair of windows, in each story step's pair of frames and in
/// the clients band, the desktop app comes before the terminal UI.
#[test]
fn the_desktop_app_comes_first_in_every_pair() {
    let site = site();
    let html = site.text("index.html").unwrap();
    let mut pairs = vec![
        (
            "showcase",
            between(
                html,
                "<div class=\"showcasePair\"",
                "<p class=\"showcaseCaption\">",
            ),
        ),
        (
            "clients",
            between(html, "<section class=\"clients\"", "</section>"),
        ),
    ];
    let story = between(html, "<section class=\"story\"", "</section>");
    let mut steps = 0;
    for (at, _) in story.match_indices("<div class=\"storyFigures\">") {
        let figures = &story[at..at + story[at..].find("</div>").unwrap()];
        pairs.push(("story step", figures));
        steps += 1;
    }
    assert!(steps >= 4, "found only {steps} story steps with two frames");
    for (name, pair) in pairs {
        let desktop = pair
            .find("Desktop app")
            .unwrap_or_else(|| panic!("the {name} pair has no desktop app: {pair}"));
        let tui = pair
            .find("Terminal UI")
            .unwrap_or_else(|| panic!("the {name} pair has no terminal UI: {pair}"));
        assert!(
            desktop < tui,
            "the terminal UI comes before the desktop app in the {name} pair: {pair}"
        );
    }
}

/// The Open Graph, Twitter card and JSON-LD images are one desktop app
/// screenshot, and it is the one the hero shows first.
#[test]
fn the_link_preview_is_a_desktop_app_screenshot() {
    let site = site();
    let html = site.text("index.html").unwrap();
    let preview = format!("{DEFAULT_BASE_URL}/img/orchestration-desktop-home.png");
    for key in [
        "<meta property=\"og:image\" content=\"",
        "<meta name=\"twitter:image\" content=\"",
        "\"image\": \"",
    ] {
        let start = html
            .find(key)
            .unwrap_or_else(|| panic!("the landing page has no `{key}`"))
            + key.len();
        let image = &html[start..start + html[start..].find('"').unwrap()];
        assert_eq!(image, preview, "`{key}` names another image");
    }
    let showcase = between(
        html,
        "<div class=\"showcasePair\"",
        "<p class=\"showcaseCaption\">",
    );
    let first = between(showcase, "<img ", ">");
    assert!(
        first.contains("src=\"/img/orchestration-desktop-home.png\""),
        "the hero's first window is not the preview image: {first}"
    );
}

/// The agent prompt, llms.txt and the installation guide each have the agent
/// ask which client to install before it installs one.
#[test]
fn an_installing_agent_asks_which_client_first() {
    let site = site();
    let html = site.text("index.html").unwrap();
    let prompt = between(html, "<pre id=\"agent-prompt-text\">", "</pre>");
    let ask = prompt
        .find("ask me whether I want the desktop app, the terminal UI or both")
        .unwrap_or_else(|| panic!("the prompt does not ask which client: {prompt}"));
    assert!(
        ask < prompt.find("install dot-agent-deck").unwrap(),
        "the prompt installs before it asks: {prompt}"
    );
    let llms = site.text("llms.txt").unwrap();
    assert!(
        llms.contains(
            "before installing, ask the user whether they want the desktop app, the terminal UI \
             or both"
        ),
        "llms.txt does not tell an installing agent to ask:\n{llms}"
    );
    let guide = std::fs::read_to_string(workspace_root().join("docs/installation.md")).unwrap();
    let choose_client = guide
        .find("\n## Choose a client\n")
        .expect("the installation guide lost its Choose a client section");
    let choose_method = guide
        .find("\n## Choose an install method\n")
        .expect("the installation guide lost its Choose an install method section");
    assert!(
        choose_client < choose_method,
        "the installation guide offers install methods before the choice of client"
    );
    assert!(
        guide[choose_client..choose_method]
            .contains("ask them whether they want the desktop app, the terminal UI, or both"),
        "the Choose a client section no longer tells an agent to ask"
    );
}
