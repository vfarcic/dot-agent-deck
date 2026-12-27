//! `llms-<area>.txt`: the published pages in a few bundles by area (issue
//! #2664), for an agent that wants one area whole without the whole of
//! `llms-full.txt`, which stays for tools that want everything. `llms.txt`
//! links each bundle.

use crate::published_docs::Page;
use crate::{SUMMARY, SiteConfig};

/// One bundle: its file is `llms-<id>.txt`.
#[derive(Debug, Clone, Copy)]
pub struct Area {
    pub id: &'static str,
    pub title: &'static str,
    /// The slugs in this area. An entry ending in `*` matches every slug that
    /// starts with what comes before it, so a page split into `orchestration-…`
    /// stays in its area.
    pub slugs: &'static [&'static str],
}

/// The areas, in the order `llms.txt` lists them. A page goes to the first
/// area with an entry matching its slug, and a page no entry matches goes to
/// the first area, so a new page is always in some bundle;
/// `every_real_page_is_named_by_an_area` fails `cargo test-fast` until it is
/// named in the right one.
pub const AREAS: &[Area] = &[
    Area {
        id: "start",
        title: "Getting started, sessions and help",
        slugs: &[
            "getting-started",
            "installation",
            "agent-hooks",
            "upgrading",
            "whats-new",
            "session-management",
            "keyboard-shortcuts",
            "troubleshooting*",
            "license",
        ],
    },
    Area {
        id: "orchestration",
        title: "Orchestration, dispatch and schedules",
        slugs: &[
            "orchestration*",
            "project-trust",
            "idle-workers-and-notifications",
            "dispatcher-mode*",
            "fleet-view",
            "closing-agents",
            "interrupted-work*",
            "scheduled-tasks*",
        ],
    },
    Area {
        id: "desktop",
        title: "The desktop app",
        slugs: &["desktop/*"],
    },
    Area {
        id: "remote",
        title: "Remote machines and the daemon service",
        slugs: &[
            "remote-*",
            "daemon-service",
            "substrate",
            "substrate-teams",
            "substrate-credentials",
        ],
    },
    Area {
        id: "config",
        title: "Configuration and telemetry",
        slugs: &["configuration*", "telemetry*"],
    },
];

/// Whether an area entry names `slug`.
pub fn entry_matches(entry: &str, slug: &str) -> bool {
    match entry.strip_suffix('*') {
        Some(prefix) => slug.starts_with(prefix),
        None => entry == slug,
    }
}

/// The area a page's bundle is: the first naming it, else the first area.
pub fn area_of(slug: &str) -> &'static Area {
    AREAS
        .iter()
        .find(|area| area.slugs.iter().any(|e| entry_matches(e, slug)))
        .unwrap_or(&AREAS[0])
}

/// A bundle's output path.
pub fn bundle_file(area: &Area) -> String {
    format!("llms-{}.txt", area.id)
}

/// Each area holding at least one page, with its pages and their bodies in
/// manifest order.
pub fn grouped<'a>(
    pages: &'a [Page],
    bodies: &'a [String],
) -> Vec<(&'static Area, Vec<(&'a Page, &'a String)>)> {
    AREAS
        .iter()
        .map(|area| {
            let members = pages
                .iter()
                .zip(bodies)
                .filter(|(page, _)| std::ptr::eq(area_of(&page.slug), area))
                .collect::<Vec<_>>();
            (area, members)
        })
        .filter(|(_, members)| !members.is_empty())
        .collect()
}

/// One bundle's text: the same layout as `llms-full.txt`, for its pages only.
pub fn bundle_txt(config: &SiteConfig, area: &Area, members: &[(&Page, &String)]) -> String {
    let mut out = format!("# dot-agent-deck documentation: {}\n\n", area.title);
    out.push_str(&format!("> {SUMMARY}\n\n"));
    out.push_str(&format!(
        "The pages of the user documentation for the latest release in this area, in reading \
         order. Each page starts after a line of the form `<!-- page: <topic> <url> -->`, and \
         relative links inside a page resolve against that page's URL. The index of every page \
         and every area is {base}/llms.txt; every page in one file is {base}/llms-full.txt.\n",
        base = config.base_url
    ));
    for (page, body) in members {
        out.push_str(&format!(
            "\n<!-- page: {} {}/docs/{} -->\n\n",
            page.slug,
            config.base_url,
            page.file_name()
        ));
        out.push_str(body);
        if !body.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// The lines `llms.txt` lists the bundles with, one per non-empty area.
pub fn llms_txt_lines(config: &SiteConfig, pages: &[Page]) -> String {
    let bodies = vec![String::new(); pages.len()];
    let mut out = String::new();
    for (area, members) in grouped(pages, &bodies) {
        let titles = members
            .iter()
            .map(|(page, _)| page.title.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "- {}: [{}]({}/{}) ({titles})\n",
            area.title,
            bundle_file(area),
            config.base_url,
            bundle_file(area)
        ));
    }
    out
}
