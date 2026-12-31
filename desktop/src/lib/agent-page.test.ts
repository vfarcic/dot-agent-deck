import { describe, expect, it } from "vitest";
import { pageHasScripts } from "../test/agentPage";
import scriptCases from "../../../tests/fixtures/fleet_view/page_script_cases.json";

describe("desktop/agent-page — choosing the view for a page", () => {
  /// Scenario: read the same page examples as the Rust catalog validator, including scripts, handlers, links and inert mentions. The app agrees which pages need scripts, so catalog four cannot accept an HtmlPage the app would classify as scripted.
  it.each(scriptCases)("desktop/agent-page/001: shared catalog example $name", async ({ html, scripted }) => {
    expect((await pageHasScripts())(html)).toBe(scripted);
  });
  /// Scenario: receive HTML with a script element, an event attribute or a javascript address, including SVG and mixed case. The page is identified as needing the separate native view, so executable content is not put in the app's iframe.
  it.each([
    ["script", "<script>run()</script>"],
    ["mixed-case script", "<ScRiPt>run()</sCrIpT>"],
    ["script source", '<script src="lib/mermaid.min.js"></script>'],
    ["SVG script", "<svg><script>run()</script></svg>"],
    ["HTML event handler", '<button onclick="run()">Go</button>'],
    ["mixed-case event handler", '<img src="data:image/png;base64,AA==" oNeRrOr="run()">'],
    ["SVG event handler", '<svg onload="run()"><circle r="3"/></svg>'],
    ["empty event handler", '<body onload=""><p>Ready</p></body>'],
    ["javascript link", '<a href="javascript:run()">Go</a>'],
    ["mixed-case javascript link", '<a href=" \tJaVaScRiPt:run()">Go</a>'],
    ["character reference in javascript", '<a href="java&#x73;cript:run()">Go</a>'],
    ["SVG javascript link", '<svg><a href="javascript:run()"><text>Go</text></a></svg>'],
    ["SVG legacy javascript link", '<svg xmlns:xlink="http://www.w3.org/1999/xlink"><a xlink:href="javascript:run()"><text>Go</text></a></svg>'],
  ])("desktop/agent-page/001: %s uses the native view", async (_kind, html) => {
    expect((await pageHasScripts())(html)).toBe(true);
  });

  /// Scenario: receive ordinary prose, CSS, SVG and links, including text and comments that merely mention scripts. The page keeps the existing script-free iframe path.
  it.each([
    ["plain HTML", "<h1>Release notes</h1><p>Ready.</p>"],
    ["CSS", '<style>.script { color: red }</style><div class="script">script</div>'],
    ["SVG", '<svg><path d="M0 0 L10 10"/></svg>'],
    ["web link", '<a href="https://example.com/script">Script docs</a>'],
    ["section link", '<a href="#script">Script</a><h2 id="script">Notes</h2>'],
    ["escaped script", "<pre>&lt;script&gt;run()&lt;/script&gt;</pre>"],
    ["comment", "<!-- <script>run()</script> --><p>Ready</p>"],
    ["script in an attribute's text", '<p title="how to write <script> and javascript:">Notes</p>'],
    ["ordinary data attribute", '<p data-onclick="describes a click">Notes</p>'],
  ])("desktop/agent-page/001: %s keeps the script-free path", async (_kind, html) => {
    expect((await pageHasScripts())(html)).toBe(false);
  });
});

describe("desktop/agent-page — pressing a page's own text again", () => {
  /// Scenario: a text was not confirmed, and the page is asked what presses it again. A text only its script makes up goes again under its decision; one a button declares is that button's; one that was pressed on a button the page has since lost is not offered.
  it("desktop/agent-page/028: offers only the text a script made up", async () => {
    const { agentPageOwnPress } = await import("./agentPage");
    const page = '<button id="keep" data-fleet-prompt="Keep all" data-fleet-decision="retention">Keep</button><script>1</script>';
    const own = { text: "Keep 14 days", decision: "retention" };
    expect(agentPageOwnPress(page, own)).toMatchObject(own);
    expect(agentPageOwnPress(page, own, agentPageOwnPress(page, own)!.key)).toMatchObject(own);
    expect(agentPageOwnPress(page, own, "#withdrawn")).toBeUndefined();
    expect(agentPageOwnPress(page, { text: "Keep all" })).toBeUndefined();
  });
});
