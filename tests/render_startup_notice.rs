//! PRD #2974 — how the TUI draws the startup notice. L1: in-process
//! `TestBackend` and `insta`, no PTY. Its keys, links and place among the
//! startup prompts are unit tests beside it (`src/app/ui_startup_notice_tests.rs`),
//! and the spawned binary is `tests/e2e_startup_notice.rs`.

use dot_agent_deck::ui::render_startup_notice_to_buffer;
use spec::spec;

const NOTICE: &str = "\
# Windows support is a preview

DOT Deck on Windows is **new**, and *some things* do not work yet. Run `dot-agent-deck --version` before you report a problem.

## What to know

- The installer is not signed, so Windows may warn before it runs. Choose **More info**, then **Run anyway**.
- Known problems:
  1. Panes ~~never~~ rarely restore.
  2. See [the Windows page](https://example.com/windows).

> Anything else? [Open an issue](https://example.com/issues).

```
dot-agent-deck --version
```

---

Thanks!
";

fn screen(scroll: usize, width: u16, height: u16) -> String {
    let buffer = render_startup_notice_to_buffer(NOTICE, scroll, width, height);
    let area = buffer.area();
    let mut out = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

/// Scenario: Draw a notice with headings, lists, emphasis, links, a quote and
/// a code block on a screen it fits. Every part is shown under the title
/// `Notice from DOT Deck`, its Markdown marks gone, above `[Dismiss Esc]` and
/// `[Don't show again d]`.
#[spec("startup-notice/render/001")]
#[test]
fn startup_notice_render_001_markdown_is_drawn_whole() {
    let screen = screen(0, 90, 34);
    insta::assert_snapshot!("startup_notice_render_001", screen);
    for mark in ["**", "~~", "# ", "](", "```"] {
        assert!(!screen.contains(mark), "{mark:?} is drawn:\n{screen}");
    }
    assert!(!screen.contains("scroll"), "it fits:\n{screen}");
}

/// Scenario: Draw the same notice on a screen too short for it. The buttons
/// stay on screen, the border says how many rows are below, and the key line
/// offers `j/k scroll`; scrolled past the end it stops at the last line.
#[spec("startup-notice/render/002")]
#[test]
fn startup_notice_render_002_a_long_notice_scrolls_above_its_buttons() {
    let top = screen(0, 60, 16);
    insta::assert_snapshot!("startup_notice_render_002_top", top);
    let end = screen(1_000, 60, 16);
    insta::assert_snapshot!("startup_notice_render_002_end", end);
    for part in [&top, &end] {
        assert!(
            part.contains("[Dismiss Esc] [Don't show again d]"),
            "{part}"
        );
        assert!(part.contains("j/k scroll"), "{part}");
    }
    assert!(
        end.contains("Thanks!") && !end.contains('\u{2193}'),
        "{end}"
    );
}
