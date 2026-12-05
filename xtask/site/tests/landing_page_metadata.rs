//! The landing page's name and its metadata for search engines and link
//! previews (issue #2664): the product is DOT Deck, first named as
//! "DOT Deck (dot-agent-deck)", and the page carries a canonical link, Open
//! Graph and Twitter card tags, and JSON-LD describing a `SoftwareApplication`.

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

/// The `content` of the first `<meta>` whose `attr` is `name`.
fn meta<'a>(html: &'a str, attr: &str, name: &str) -> &'a str {
    let key = format!("<meta {attr}=\"{name}\" content=\"");
    let start = html
        .find(&key)
        .unwrap_or_else(|| panic!("the landing page has no <meta {attr}=\"{name}\">"))
        + key.len();
    &html[start..start + html[start..].find('"').unwrap()]
}

/// The title, the meta description and the first words a visitor sees name
/// DOT Deck together with the command, and the bare two-word name another
/// project owns appears nowhere on the page.
#[test]
fn the_landing_page_names_dot_deck() {
    let site = site();
    let html = site.text("index.html").unwrap();
    let title = &html[html.find("<title>").expect("no <title>") + "<title>".len()
        ..html.find("</title>").unwrap()];
    assert!(
        title.starts_with("DOT Deck (dot-agent-deck)"),
        "the title does not lead with the name: {title}"
    );
    assert!(
        meta(html, "name", "description").starts_with("DOT Deck (dot-agent-deck)"),
        "the meta description does not lead with the name"
    );
    let brand = html
        .find("<a class=\"navbarBrand\"")
        .map(|at| &html[at..at + html[at..].find("</a>").unwrap()])
        .expect("the landing page lost its navbar brand");
    assert!(
        brand.contains("<span>DOT Deck</span>"),
        "the navbar brand, the first visible text, is not DOT Deck: {brand}"
    );
    let eyebrow = html
        .find("<p class=\"eyebrow\">")
        .map(|at| &html[at..at + html[at..].find("</p>").unwrap()])
        .expect("the landing page lost its eyebrow");
    assert!(
        eyebrow.contains("DOT Deck (dot-agent-deck)"),
        "the hero does not name DOT Deck with its command: {eyebrow}"
    );
    let bare = ["Agent", " Deck"].concat();
    assert!(
        !html.contains(&bare),
        "the landing page says `{bare}` without DOT, another project's name"
    );
}

/// A canonical link, Open Graph and Twitter card tags, all pointing at the
/// site's own origin, and a preview image the site itself serves.
#[test]
fn the_landing_page_has_canonical_open_graph_and_twitter_tags() {
    let site = site();
    let html = site.text("index.html").unwrap();
    let home = format!("{DEFAULT_BASE_URL}/");
    assert!(
        html.contains(&format!("<link rel=\"canonical\" href=\"{home}\">")),
        "no canonical link to {home}"
    );
    assert_eq!(meta(html, "property", "og:url"), home);
    assert_eq!(meta(html, "property", "og:type"), "website");
    assert!(meta(html, "property", "og:title").starts_with("DOT Deck"));
    assert!(!meta(html, "property", "og:description").is_empty());
    assert_eq!(meta(html, "name", "twitter:card"), "summary_large_image");
    assert!(meta(html, "name", "twitter:title").starts_with("DOT Deck"));
    for image in [
        meta(html, "property", "og:image"),
        meta(html, "name", "twitter:image"),
    ] {
        let path = image
            .strip_prefix(&format!("{DEFAULT_BASE_URL}/"))
            .unwrap_or_else(|| panic!("the preview image is not on the site: {image}"));
        assert!(
            site.files.contains_key(path),
            "the preview image {path} is not in the built site"
        );
    }
}

/// The JSON-LD block parses and describes the application under its name,
/// with the command as its alternate name.
#[test]
fn the_landing_page_json_ld_describes_a_software_application() {
    let site = site();
    let html = site.text("index.html").unwrap();
    let open = "<script type=\"application/ld+json\">";
    let start = html.find(open).expect("the landing page has no JSON-LD") + open.len();
    let json = &html[start..start + html[start..].find("</script>").unwrap()];
    let ld: serde_json::Value = serde_json::from_str(json)
        .unwrap_or_else(|e| panic!("the landing page's JSON-LD does not parse: {e}\n{json}"));
    assert_eq!(ld["@context"], "https://schema.org");
    assert_eq!(ld["@type"], "SoftwareApplication");
    assert_eq!(ld["name"], "DOT Deck");
    assert_eq!(ld["alternateName"], "dot-agent-deck");
    assert_eq!(ld["url"], format!("{DEFAULT_BASE_URL}/"));
    assert_eq!(ld["applicationCategory"], "DeveloperApplication");
    assert_eq!(
        ld["description"].as_str(),
        Some(meta(html, "name", "description")),
        "the JSON-LD description drifted from the meta description"
    );
}

/// A site built for another origin (`--base-url`) names that origin in its
/// canonical link, its link-preview tags and its JSON-LD, never the default
/// one, so a staging or renamed site does not claim to be the production one.
#[test]
fn the_landing_page_metadata_follows_the_base_url() {
    let mut config = SiteConfig::from_workspace(&workspace_root());
    config.base_url = "https://staging.example.test".to_string();
    let site = build(&config).unwrap();
    let html = site.text("index.html").unwrap();
    assert!(
        html.contains("<link rel=\"canonical\" href=\"https://staging.example.test/\">"),
        "the canonical link does not follow the base URL"
    );
    assert_eq!(
        meta(html, "property", "og:url"),
        "https://staging.example.test/"
    );
    assert_eq!(
        meta(html, "property", "og:image"),
        "https://staging.example.test/img/orchestration-desktop-home.png"
    );
    let head = &html[..html.find("</head>").expect("no </head>")];
    assert!(
        !head.contains(DEFAULT_BASE_URL),
        "the head still names the default origin {DEFAULT_BASE_URL}"
    );
}
