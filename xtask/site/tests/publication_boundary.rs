use std::fs;
use std::path::{Path, PathBuf};

use xtask_site::{SiteConfig, build, html, published_docs};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn develop_markdown(docs: &Path) -> Vec<(String, Vec<u8>)> {
    fn visit(dir: &Path, root: &Path, pages: &mut Vec<(String, Vec<u8>)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, root, pages);
            } else if path.extension().is_some_and(|extension| extension == "md") {
                pages.push((
                    path.strip_prefix(root).unwrap().display().to_string(),
                    fs::read(&path).unwrap(),
                ));
            }
        }
    }
    let mut pages = Vec::new();
    visit(&docs.join("develop"), docs, &mut pages);
    assert!(
        !pages.is_empty(),
        "expected maintainer pages under docs/develop/"
    );
    pages
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }

    let last = needle.len() - 1;
    let mut shifts = [needle.len(); 256];
    for (index, &byte) in needle[..last].iter().enumerate() {
        shifts[usize::from(byte)] = last - index;
    }

    let mut offset = 0;
    while offset <= haystack.len() - needle.len() {
        let window = &haystack[offset..offset + needle.len()];
        if window[last] == needle[last] && window == needle {
            return true;
        }
        offset += shifts[usize::from(window[last])];
    }
    false
}

/// Scenario: Build the real site and compare every generated file with each
/// maintainer Markdown page. No full maintainer page may enter the site or the
/// two LLM indexes, even when it is published under a harmless-looking name.
#[test]
fn site_excludes_develop_page_content() {
    let config = SiteConfig::from_workspace(&workspace_root());
    let site = build(&config).unwrap();
    for (source, body) in develop_markdown(&config.docs_dir) {
        for (output, bytes) in &site.files {
            assert!(
                !contains_bytes(bytes, &body),
                "{output} contains all bytes of {source}"
            );
        }
    }
}

/// Scenario: Parse manifest entries that try to spell a maintainer path with
/// dot segments, backslashes or different letter case. Each entry must fail
/// before the site or binary can use it.
#[test]
fn manifest_rejects_alternate_develop_spellings() {
    for slug in [
        "./develop/secret",
        "other/../develop/secret",
        "develop\\secret",
        "Develop/secret",
        "DEVELOP/secret",
        "develop/../secret",
    ] {
        let manifest =
            format!("[[page]]\nslug = {slug:?}\ntitle = \"Secret\"\ndescription = \"No\"\n");
        assert!(
            published_docs::parse(&manifest).is_err(),
            "accepted alternate maintainer slug {slug:?}"
        );
    }
}

/// Scenario: A published page aliases a maintainer page through a symlink
/// inside docs. The site build must reject that alias rather than copying the
/// private content under the published slug.
#[cfg(unix)]
#[test]
fn site_rejects_symlinked_develop_page() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let docs = root.path().join("docs");
    fs::create_dir_all(docs.join("develop")).unwrap();
    fs::create_dir_all(docs.join("img")).unwrap();
    fs::write(
        docs.join("develop/secret.md"),
        "# Secret\nprivate sentinel\n",
    )
    .unwrap();
    symlink("develop/secret.md", docs.join("alias.md")).unwrap();
    fs::write(
        docs.join("published.toml"),
        "[[page]]\nslug = \"alias\"\ntitle = \"Secret\"\ndescription = \"Alias\"\n",
    )
    .unwrap();
    let config = SiteConfig {
        docs_dir: docs,
        base_url: "https://example.test".to_string(),
    };
    match build(&config) {
        Err(error) => assert!(
            error.contains("develop") || error.contains("symlink"),
            "{error}"
        ),
        Ok(site) => panic!(
            "symlink into docs/develop/ was published as docs/alias.md: {}",
            site.text("docs/alias.md").unwrap_or("<missing>")
        ),
    }
}

/// Scenario: A published page links to a maintainer Markdown page with a
/// relative URL. The site build must reject the page instead of shipping a
/// link to material outside the published manifest.
#[test]
fn site_rejects_links_into_develop() {
    let root = tempfile::tempdir().unwrap();
    let docs = root.path().join("docs");
    fs::create_dir_all(docs.join("develop")).unwrap();
    fs::create_dir_all(docs.join("img")).unwrap();
    fs::write(
        docs.join("develop/secret.md"),
        "# Secret\nprivate sentinel\n",
    )
    .unwrap();
    fs::write(
        docs.join("start.md"),
        "# Start\n[private](develop/secret.md)\n",
    )
    .unwrap();
    fs::write(
        docs.join("published.toml"),
        "[[page]]\nslug = \"start\"\ntitle = \"Start\"\ndescription = \"Start\"\n",
    )
    .unwrap();
    let config = SiteConfig {
        docs_dir: docs,
        base_url: "https://example.test".to_string(),
    };
    match build(&config) {
        Err(error) => assert!(
            error.contains("develop") || error.contains("unpublished"),
            "{error}"
        ),
        Ok(site) => panic!(
            "link into docs/develop/ was published in docs/start.md: {}",
            site.text("docs/start.md").unwrap_or("<missing>")
        ),
    }
}

/// The visible text of an HTML document or fragment: tags dropped, the
/// entities the renderer writes decoded, whitespace collapsed, and the
/// headings' `#` self-links left out.
fn visible_text(html: &str) -> String {
    let html = html.replace(
        "aria-label=\"Link to this section\">#</a>",
        "aria-label=\"Link to this section\"></a>",
    );
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                text.push(' ');
            }
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Scenario: Build the real site, render every maintainer page to HTML the way
/// a published page would be, and compare its whole visible text with every
/// HTML page the site publishes and every page's text in the search index. No
/// maintainer page may reach the HTML or the search, whose bytes differ from
/// the Markdown the byte-for-byte check above compares.
#[test]
fn site_html_and_search_exclude_develop_page_content() {
    let config = SiteConfig::from_workspace(&workspace_root());
    let site = build(&config).unwrap();
    let published: Vec<(String, String)> = site
        .files
        .keys()
        .filter(|path| path.ends_with(".html"))
        .map(|path| (path.clone(), visible_text(site.text(path).unwrap())))
        .collect();
    assert!(published.len() > 2, "expected the HTML pages");
    let index: serde_json::Value =
        serde_json::from_str(site.text(html::SEARCH_INDEX_PATH).unwrap()).unwrap();
    let mut indexed: Vec<String> = vec![String::new(); index["pages"].as_array().unwrap().len()];
    for section in index["sections"].as_array().unwrap() {
        let page = section["p"].as_u64().unwrap() as usize;
        indexed[page].push_str(section["x"].as_str().unwrap());
        indexed[page].push(' ');
    }
    // The control: a published page, rendered the same way, IS found, so a
    // miss below means the content is absent rather than the comparison blind.
    let pages = published_docs::read(&config.docs_dir).unwrap();
    let first = &pages[0];
    let body = fs::read_to_string(config.docs_dir.join(first.file_name())).unwrap();
    let control =
        visible_text(&html::render_markdown(&pages, first, &body, &config.base_url).content);
    assert!(
        published
            .iter()
            .any(|(path, text)| *path == html::html_file(first) && text.contains(&control)),
        "the comparison does not find a published page's own text"
    );
    assert!(
        indexed[0].contains(
            &html::render_markdown(&pages, first, &body, &config.base_url)
                .sections
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        ),
        "the comparison does not find a published page's own search text"
    );
    let stand_in = published_docs::parse(
        "[[page]]\nslug = \"maintainer\"\ntitle = \"Maintainer\"\ndescription = \"No\"\n",
    )
    .unwrap();
    for (source, body) in develop_markdown(&config.docs_dir) {
        let body = String::from_utf8(body).unwrap();
        let rendered = html::render_markdown(&stand_in, &stand_in[0], &body, &config.base_url);
        let text = visible_text(&rendered.content);
        if text.len() < 200 {
            continue;
        }
        for (output, published_text) in &published {
            assert!(
                !published_text.contains(&text),
                "{output} carries the text of {source}"
            );
        }
        let searchable: String = rendered
            .sections
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        for (page, text) in indexed.iter().enumerate() {
            assert!(
                !text.contains(&searchable),
                "the search index's page {page} carries {source}"
            );
        }
    }
}

/// Scenario: A docs tree holds a maintainer page with a sentinel beside a
/// published page. Building it must publish an HTML page for the published
/// page only, and the sentinel must reach no HTML page, no search index entry
/// and no `llms` bundle.
#[test]
fn site_html_output_never_carries_a_develop_sentinel() {
    let root = tempfile::tempdir().unwrap();
    let docs = root.path().join("docs");
    fs::create_dir_all(docs.join("develop")).unwrap();
    fs::create_dir_all(docs.join("img")).unwrap();
    fs::write(
        docs.join("develop/secret.md"),
        "# Secret\n\nprivate-html-sentinel\n\n## Internals\n\nprivate-html-sentinel again\n",
    )
    .unwrap();
    fs::write(docs.join("start.md"), "# Start\n\nPublic text.\n").unwrap();
    fs::write(
        docs.join("published.toml"),
        "[[page]]\nslug = \"start\"\ntitle = \"Start\"\ndescription = \"Start\"\n",
    )
    .unwrap();
    let config = SiteConfig {
        docs_dir: docs,
        base_url: "https://example.test".to_string(),
    };
    let site = build(&config).unwrap();
    let html: Vec<&String> = site.files.keys().filter(|p| p.ends_with(".html")).collect();
    assert_eq!(html, ["docs/start/index.html"]);
    for (path, bytes) in &site.files {
        assert!(
            !contains_bytes(bytes, b"private-html-sentinel"),
            "{path} carries the maintainer page"
        );
        assert!(!path.contains("develop"), "published {path}");
    }
}
