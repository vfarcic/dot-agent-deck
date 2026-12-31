// The mock-ups' screens and the images made of them. Every name in here is invented.
const icon = (name, size = 20, extra = "") => `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" ${extra}>${ICONS[name]}</svg>`;
const LOGO = "../../../desktop/src/assets/logo.svg";
const qrSvg = (cls = "") => `<svg class="${cls}" viewBox="-4 -4 ${QR.length + 8} ${QR.length + 8}" shape-rendering="crispEdges"><path fill="#fff" d="M-4-4h${QR.length + 8}v${QR.length + 8}h-${QR.length + 8}z"/><path fill="#111" d="${QR.flatMap((row, y) => [...row].map((c, x) => (c === "#" ? `M${x} ${y}h1v1h-1z` : ""))).join("")}"/></svg>`;

/* ---------- parts ---------- */
const WORDS = { needs_input: "needs input" };
const status = (s) => `<span class="status-label status-${s}">${WORDS[s] ?? s}</span>`;
const mark = (s) => `<span class="agent-state-mark status-${s}"></span>`;
const sys = (time = "14:06") => `<div class="sys"><span>${time}</span><span><svg viewBox="0 0 18 12" fill="currentColor"><path d="M0 8h3v4H0zM5 5.500h3V12H5zM10 3h3v9h-3zM15 0h3v12h-3z"/></svg><svg viewBox="0 0 27 13"><rect x=".5" y=".5" width="22" height="12" rx="3.500" fill="none" stroke="currentColor" opacity=".5"/><rect x="2" y="2" width="17" height="9" rx="2" fill="currentColor"/><path d="M24 4.500v4c1.300-.3 1.300-3.700 0-4z" fill="currentColor"/></svg></span></div>`;
const HOME = `<div class="homebar"><i></i></div>`;
const phone = (body, { cls = "", time } = {}) => `<div class="phone ${cls}">${sys(time)}${body}${HOME}</div>`;
const button = (label, kind = "secondary", cls = "") => `<button class="button ${kind} ${cls}">${label}</button>`;

/* ---------- the agent list ---------- */
const row = (s, name, line, { role = "", lineClass = "" } = {}) => `<div class="arow">${mark(s)}<div><strong>${name}${role && `<span class="role ${role === "DISPATCHER" ? "disp" : ""}">${role}</span>`}</strong><small class="${lineClass}">${line}</small></div>${status(s)}${icon("chevron-right", 17)}</div>`;
const group = (kicker, title, rows) => `<div class="grp ${kicker === "ORCHESTRATION" ? "orch" : ""}"><header><span class="section-kicker">${kicker}</span><strong>${title}</strong></header>${rows}</div>`;
const listHead = (sub) => `<div class="list-head"><img src="${LOGO}" alt=""><div><h1>Agents</h1><small>${sub}</small></div><i>${icon("settings", 22)}</i></div>`;
const NEED = `<section class="need"><header>${icon("bell", 18)} Needs you: 3</header>
  ${row("needs_input", "Checkout flow", "Question, 4m · workstation", { lineClass: "ask" })}
  ${row("needs_input", "Tester", "Question, 1m · workstation", { lineClass: "ask" })}
  ${row("blocked", "API docs", "Claude Code, 22m · build-box", { lineClass: "bad" })}</section>`;
const WORKSTATION = `<section class="dsec"><header><span class="lamp"></span><strong>workstation</strong><small>7 agents</small></header>
  ${group("NO TAB", "Standalone agents",
    row("working", "Release desk", "Claude Code · now", { role: "DISPATCHER" }) + row("needs_input", "Checkout flow", "Question, 4m", { lineClass: "ask" }) + row("idle", "Contract review", "Codex · 4m ago"))}
  ${group("ORCHESTRATION", "Refund emails",
    row("waiting", "Lead", "Claude Code · 2m ago", { role: "ORCHESTRATOR" }) + row("working", "Coder", "Claude Code · now") + row("needs_input", "Tester", "Question, 1m", { lineClass: "ask" }) + row("idle", "Reviewer", "Codex · 11m ago"))}</section>`;
const BUILDBOX = `<section class="dsec"><header><span class="lamp"></span><strong>build-box</strong><small>4 agents</small></header>
  ${group("NO TAB", "Standalone agents",
    row("blocked", "API docs", "Claude Code, 22m", { lineClass: "bad" }) + row("error", "Benchmark", "OpenCode · 32m ago"))}
  ${group("ORCHESTRATION", "Faster indexing",
    row("thinking", "Planner", "Claude Code · now", { role: "ORCHESTRATOR" }) + row("working", "Builder", "Pi · now"))}</section>`;
const OFFLINE = `<section class="dsec is-off"><header><span class="lamp is-off"></span><strong>spare-mini</strong><small>agents not known</small></header>
  <div class="off-note"><p><b>Daemon disconnected.</b> This phone cannot reach spare-mini. It last answered at 11:52.</p>${button(`${icon("refresh-cw", 17)} Reconnect`)}</div></section>`;
const COUNTS = "11 agents · 2 of 3 decks answering";
const list = () => phone(`${listHead(COUNTS)}<div class="phone-body">${NEED}${WORKSTATION}</div>`);
const listScrolled = () => phone(`${listHead(COUNTS)}<div class="phone-body" style="justify-content:flex-end">${WORKSTATION}${BUILDBOX}${OFFLINE}${button(`${icon("plus", 18)} Pair with another deck`, "accent", "is-full")}<div></div></div>`);
const listFilter = () => phone(`${listHead(COUNTS)}<div class="phone-body"><div class="seg"><span class="on">All</span><span>Needs you <b>3</b></span></div>${WORKSTATION}${BUILDBOX}</div>`);

/* ---------- an agent's Brief ---------- */
const nav = (name, s, deck) => `<div class="nav"><i>${icon("chevron-left", 28)}</i><div><h2>${name}</h2><small>${deck}</small></div>${status(s)}</div>`;
const deckLine = (words) => `<header class="fleet-deck-line"><span>${words}</span>${button(`${icon("refresh-cw", 16)} Refresh`)}</header>`;
const composer = (name, { text = "", hint = "" } = {}) => `<div class="composer"><div class="box ${text ? "has is-on" : ""}">${text ? `<p>${text}<span class="caret"></span></p>` : `<p class="ph">Write to ${name}…</p>`}<span class="go">${icon("arrow-up", 22)}</span></div>${hint && `<div class="hint">${hint}</div>`}</div>`;
const agent = (name, s, deck, body, foot = composer(name), opts) => phone(`${nav(name, s, deck)}<div class="phone-body fleet-view ${opts?.end ? "at-end" : ""}">${body}</div>${foot}`, opts);
const stat = (n, words, tone) => `<div class="fleet-stat tone-${tone}"><strong>${n}</strong><span>${words}</span></div>`;
const chip = (words, tone) => `<span class="fleet-chip tone-${tone}">${words}</span>`;
const pr = (n, title, state, tone) => `<div class="pr ${state === "merged" ? "is-merged" : ""}">${icon(state === "merged" ? "git-merge" : "git-pull-request", 17)}<span>#${n} ${title}</span>${chip(state, tone)}</div>`;
const prompt = (text, kind = "secondary", cls = "") => `<button class="button ${kind} fleet-prompt-button ${cls}">${text}</button>`;
const h2 = (text) => `<p class="fleet-text-run v-h2">${text}</p>`;

const REVIEW_TOP = `${h2("The payments API is safe to change, after one fix")}
  <div class="fleet-row gap-m">${stat(14, "endpoints checked", "ok")}${stat(1, "breaking change", "danger")}${stat(2, "notes to read", "attention")}</div>
  <div class="fleet-progress tone-default"><div class="fleet-progress-head"><span>Contract tests</span><small>42 of 45 pass</small></div><div class="fleet-progress-track"><i style="width:93%"></i></div></div>`;
const REVIEW_CARD = (first = "", second = "") => `<div class="fleet-card tone-danger">${pr(218, "Add a retry field to payments", "CI failing", "danger")}
  <p class="fleet-text-run">The new field is required, so the mobile clients already released fail with it.</p>
  ${prompt("Make the field optional and run the contract tests again", "primary", first)}${prompt("Keep it required; I will tell the mobile team", "secondary", second)}</div>`;
const REVIEW_LOG = `<ol class="fleet-timeline"><li><i class="fleet-dot tone-ok"></i><time>13:40</time><span>Read the 14 endpoints</span></li><li><i class="fleet-dot tone-danger"></i><time>13:55</time><span>Three contract tests failed</span></li></ol>`;
const OFF_BAR = `<div class="offbar">${icon("lock", 20)}<span><b>Sending from this phone to workstation is off.</b> To switch it on, open Phones in the desktop app or the TUI on workstation.</span></div>`;
const readOnly = () => agent("Contract review", "idle", "workstation", `${deckLine("composed 14:02 · 4m ago")}${REVIEW_TOP}${REVIEW_CARD("is-dim", "is-dim")}`, OFF_BAR, { cls: "reads" });
const brief = () => agent("Contract review", "idle", "workstation", `${deckLine("composed 14:02 · 4m ago")}${REVIEW_TOP}${REVIEW_CARD()}${REVIEW_LOG}`);

const DESK_TOP = `${deckLine("composed 14:05 · 1m ago")}
  <div class="fleet-row gap-m">${stat(2, "decisions for you", "attention")}${stat(4, "open pull requests", "info")}${stat(3, "units started", "ok")}</div>
  ${h2("Decisions")}
  <div class="fleet-card tone-attention">${pr(231, "Keep the basket when a payment fails", "ready to merge", "ok")}
    <p class="fleet-text-run">Approved, and every check is green.</p>
    <div class="fleet-row gap-s">${prompt("Merge #231", "primary")}${prompt("Hold #231")}</div></div>
  <div class="fleet-card tone-attention"><p class="fleet-text-run v-h3">Two issues are ready to start. Which goes first?</p>
    <div class="fleet-picker"><span class="fleet-choice-chip is-chosen">#240 Slow search</span><span class="fleet-choice-chip">#236 Receipts</span></div>
    ${prompt("Start #240 Slow search next")}</div>`;
const lane = (title, n, tone, rows) => `<section class="fleet-lane tone-${tone}"><header><span>${title}</span><b>${n}</b></header><div class="fleet-lane-body">${rows}</div></section>`;
const DESK_END = `${h2("In progress")}
  <div class="fleet-card"><div><div class="agent-line">${mark("needs_input")}<span>Checkout flow</span>${status("needs_input")}</div><div class="agent-line">${mark("waiting")}<span>Refund emails: Lead</span>${status("waiting")}</div><div class="agent-line">${mark("idle")}<span>Contract review</span>${status("idle")}</div></div></div>
  ${lane("CI running", 2, "info", pr(229, "Refund email templates", "CI running", "info") + pr(233, "Update the date library", "CI running", "info"))}
  ${lane("Merged today", 2, "ok", pr(224, "Show delivery dates", "merged", "ok") + pr(226, "Fix the empty basket page", "merged", "ok"))}`;
const dispatcher = () => agent("Release desk", "working", "workstation · dispatcher", DESK_TOP);
const dispatcherEnd = () => agent("Release desk", "working", "workstation · dispatcher", `<div class="scrolled fleet-view" style="padding-top:12px">${DESK_END}</div>`);

const emptyWaiting = () => agent("Builder", "working", "build-box", `${deckLine("no page yet · page requested 14:06")}<div class="empty-mid"><span class="brief-waiting-page"><i></i><i></i><i></i><i></i></span><p>Waiting for the agent's page…</p></div>`);
const emptyNone = () => agent("Benchmark", "error", "build-box", `${deckLine("no page yet")}<div class="empty-mid"><p>This agent has not sent a page yet. Press Refresh to ask it for one.</p></div>`);

/* ---------- pressing a button on a page the agent designed ---------- */
const OPTION_A = "Go with option A, the nightly rebuild. Write the plan.";
const own = (a, b) => `<div class="own"><div class="ey">Faster indexing · search</div><h1>The options are ready. <em>One decision is yours.</em></h1><p class="lede">A full rebuild takes 40 minutes, and search is slow while it runs.</p>
  <div class="c pick"><h3>A. Rebuild at night <span class="pill">recommended</span></h3><p>Nothing changes for users, and the index can be a day old.</p>${a}</div>
  <div class="c"><h3>B. Rebuild in small parts</h3><p>The index stays fresh. It needs a queue, and about a week more work.</p>${b}</div></div>`;
const ownPage = () => agent("Planner", "idle", "build-box", `${deckLine("composed 15:18 · 2m ago")}${own(button("Go with A", "primary"), button("Go with B"))}`, composer("Planner"), { time: "15:20" });
const pressSheet = () => ownPage().replace(/<\/div>$/, `<div class="scrim"><div class="bsheet"><h3>Sends to Planner</h3><blockquote>${OPTION_A}</blockquote>${button("Send this text", "primary", "is-full")}${button("Cancel", "secondary", "is-full")}</div></div></div>`);
const pressed = () => agent("Planner", "working", "build-box", `${deckLine("composed 15:18 · 2m ago")}${own(button(`${icon("cog", 18)} Go with A`, "secondary", "is-sent"), button("Go with B", "secondary", "is-dim"))}
  ${sent("ok", "Delivered", OPTION_A, "15:20 · Planner is working on it")}`, composer("Planner"), { time: "15:20", end: true });

/* ---------- replying ---------- */
const TYPED = "Make it optional. Also add a line to the changelog for the mobile team.";
const sent = (kind, title, text, why = "") => `<div class="sent ${kind}">${icon(kind === "ok" ? "circle-check" : "circle-x", 21)}<div><b>${title}</b>${why && `<span>${why}</span>`}<q>“${text}”</q></div></div>`;
const KEYS = `<div class="keys">${["qwertyuiop", "asdfghjkl"].map((r) => `<div>${[...r].map((k) => `<b>${k}</b>`).join("")}</div>`).join("")}<div><b class="m">⇧</b>${[..."zxcvbnm"].map((k) => `<b>${k}</b>`).join("")}<b class="m">${icon("delete", 21)}</b></div><div><b class="m">123</b><b class="w">space</b><b class="m" style="flex-basis:86px">return</b></div></div>`;
const replyEmpty = () => agent("Contract review", "idle", "workstation", `${deckLine("composed 14:02 · 5m ago")}${REVIEW_TOP}${REVIEW_CARD()}${REVIEW_LOG}`, composer("Contract review"), { time: "14:07" });
const replyTyped = () => agent("Contract review", "idle", "workstation", `${deckLine("composed 14:02 · 6m ago")}${REVIEW_TOP}${REVIEW_CARD()}`, composer("Contract review", { text: TYPED, hint: "Goes to Contract review as your own message." }) + KEYS, { time: "14:08" });
const delivered = () => agent("Contract review", "working", "workstation", `${deckLine("composed 14:02 · 6m ago")}${REVIEW_TOP}${REVIEW_CARD()}${sent("ok", "Delivered", TYPED, "14:08 · Contract review is working on it")}`, composer("Contract review"), { time: "14:08", end: true });
const pageChanged = () => agent("Contract review", "idle", "workstation", `${deckLine("composed 14:12 · just now")}${h2("The field is optional now, and every test passes")}
  <div class="fleet-row gap-m">${stat(14, "endpoints checked", "ok")}${stat(0, "breaking changes", "ok")}${stat(2, "notes to read", "attention")}</div>
  <div class="fleet-card tone-ok">${pr(218, "Add a retry field to payments", "needs review", "attention")}<p class="fleet-text-run">All 45 contract tests pass.</p>${prompt("Ask for a review of #218", "primary")}</div>
  ${sent("no", "Nothing was sent", "Keep it required; I will tell the mobile team", "Not sent: the agent sent a newer view first. Press again in the new view if you still want it.")}`, composer("Contract review"), { time: "14:12" });
const gone = () => phone(`<div class="nav"><i>${icon("chevron-left", 28)}</i><div><h2>Contract review</h2><small>workstation</small></div></div><div class="phone-body fleet-view" style="padding-top:12px">${sent("no", "Nothing was sent", TYPED, "Not sent: Contract review exited or was replaced before it was sent.")}${button(`${icon("copy", 18)} Copy your text`, "secondary", "is-full")}
  <div class="empty-mid"><h2>This agent has ended or was replaced</h2><p>There is no Brief to show and nothing can be asked of it.</p>${button("Back to agents", "primary")}</div></div>`, { time: "14:15" });

/* ---------- answering what an agent waits on ---------- */
const ask = (title, age, body) => `<section class="ask-card"><header>${icon("circle-question-mark", 19)} ${title}<span class="question-badge">QUESTION ${age}</span></header><div>${body}</div></section>`;
const opt = (title, line, on) => `<div class="opt ${on ? "on" : ""}"><i></i><span><b>${title}</b>${line && `<small>${line}</small>`}</span></div>`;
const TESTER_END = `${deckLine("composed 14:01 · 5m ago")}${h2("Refund emails: 9 of 12 checks done")}<div class="fleet-progress tone-default"><div class="fleet-progress-head"><span>Checks</span><small>9 of 12</small></div><div class="fleet-progress-track"><i style="width:75%"></i></div></div>`;
const COMMAND = `<h3>Run this command?</h3><div class="cmd"><small>Bash · ~/storefront</small>npm run test:e2e -- refund-emails</div>`;
const permission = () => agent("Tester", "needs_input", "workstation · Refund emails", `${ask("Tester asks permission", "1m", `${COMMAND}${button("Allow once", "primary", "is-full")}${button("Deny", "danger", "is-full")}`)}${TESTER_END}`);
const denyOnly = () => agent("Tester", "needs_input", "workstation · Refund emails", `${ask("Tester asks permission", "1m", `<h3>Run this command?</h3><div class="cmd"><small>Bash · ~/storefront</small>node scripts/seed.js --orders 40 <span>--refunds</span> 12 --currency EUR <span>--mail-to</span> outbox &amp;&amp; npm run test:e2e -- refu…</div>
  <div class="where">${icon("triangle-alert", 22)}<span>This phone did not get the whole command, so you cannot allow it here. Deny it, or answer it at the computer.</span></div>${button("Deny", "danger", "is-full")}`)}${TESTER_END}`);
const readOnlyAsk = () => agent("Tester", "needs_input", "workstation · Refund emails", `${ask("Tester asks permission", "1m", `${COMMAND}${button("Allow once", "primary", "is-full is-dim")}${button("Deny", "danger", "is-full is-dim")}`)}${TESTER_END}`, OFF_BAR, { cls: "reads" });
const QUESTION_TEXT = "How should the checkout retry a failed payment?";
const question = () => agent("Checkout flow", "needs_input", "workstation", `${ask("Checkout flow asks you", "4m", `<h3>${QUESTION_TEXT}</h3>
  ${opt("Once, after ten seconds", "Simple, and covers a short outage.")}${opt("Three times, waiting longer each time", "Covers longer outages. The customer waits up to a minute.", true)}${opt("Let the customer press Retry", "Nothing happens on its own.")}${opt("Type your own answer", "")}${button("Send answer", "primary", "is-full")}`)}
  ${deckLine("composed 13:58 · 8m ago")}${h2("Checkout keeps the basket now")}`);
const opened = () => agent("Checkout flow", "needs_input", "workstation", `${ask("Checkout flow asks you", "4m", `<h3>${QUESTION_TEXT}</h3>${opt("Once, after ten seconds", "Simple, and covers a short outage.")}${opt("Three times, waiting longer each time", "Covers longer outages. The customer waits up to a minute.")}${opt("Let the customer press Retry", "Nothing happens on its own.")}${opt("Type your own answer", "")}<button class="button primary is-full" style="opacity:.5">Send answer</button>`)}
  ${deckLine("composed 13:58 · 8m ago")}${h2("Checkout keeps the basket now")}`);
const computer = () => agent("Planner", "needs_input", "build-box · Faster indexing", `${ask("Planner asks you", "6m", `<h3>Would you like to proceed with this plan?</h3>
  <ul class="shown"><li>Yes, and accept edits</li><li>Yes, and approve edits one by one</li><li>No, keep planning</li></ul>
  <div class="where">${icon("monitor", 22)}<span><strong>Answer it at the computer.</strong> Planner takes this answer only in its own terminal. Open it on <b>build-box</b>, in the desktop app or the TUI.</span></div>`)}
  ${deckLine("composed 15:31 · 7m ago")}${h2("The plan for the nightly rebuild is written")}<p class="fleet-text-run">Five steps, about two days of work. Search stays up during all of them.</p>`, composer("Planner", { hint: "Your message goes in after its question is answered." }), { time: "15:38" });

/* ---------- confirming who you are ---------- */
const typed = () => agent("Contract review", "idle", "workstation", `${deckLine("composed 14:02 · 6m ago")}${REVIEW_TOP}${REVIEW_CARD()}`, composer("Contract review", { text: TYPED, hint: "Goes to Contract review as your own message." }), { time: "14:08" });
const over = (html) => typed().replace(/<\/div>$/, `${html}</div>`);
const faceId = () => over(`<div class="scrim is-mid"><div class="face">${icon("scan-face", 76)}<b>Face ID</b></div></div>`);
const fingerprint = () => over(`<div class="scrim"><div class="bsheet is-print"><h3>Confirm it is you</h3><p>To send to Contract review</p><i>${icon("fingerprint-pattern", 52)}</i><p>Touch the fingerprint sensor</p>${button("Use PIN", "quiet")}</div></div>`);

/* ---------- notifications ---------- */
const NOTE = { a: ["An agent needs you", "Open DOT Deck to see it."], b: ["Checkout flow needs you", "On workstation"] };
const lockIos = (v) => phone(`<div class="clock">Tuesday 12 January<b>14:06</b></div><div class="grow"></div><div class="note"><img src="${LOGO}" alt=""><div><b><span>${NOTE[v][0]}</span><time>4m ago</time></b>${NOTE[v][1]}</div></div><div style="height:150px"></div><div class="tools"><i>${icon("flashlight", 22)}</i><i>${icon("camera", 22)}</i></div>`, { cls: "lock" });
const lockAndroid = (v) => phone(`<div class="clock"><b>14:06</b>Tue, 12 Jan</div><div class="note"><img src="${LOGO}" alt=""><div><small>DOT Deck · 4m</small><b>${NOTE[v][0]}</b>${NOTE[v][1]}</div></div><div class="grow"></div>`, { cls: "lock android" });

const toggle = (on) => `<span class="tog ${on ? "on" : ""}"></span>`;
const phoneSettings = () => phone(`<div class="nav"><i>${icon("chevron-left", 28)}</i><div><h2>Settings</h2></div></div><div class="phone-body" style="padding-top:18px"><span class="section-kicker">NOTIFICATIONS</span>
  <div class="setlist"><div><span><b>Tell me when an agent needs me</b></span>${toggle(true)}</div><div><span><b>Show names</b><small>Adds the agent's and the deck's names. Anyone who sees your lock screen can read them.</small></span>${toggle(false)}</div></div></div>`);

/* ---------- pairing, on the phone ---------- */
const firstRun = () => phone(`<div class="first"><img src="${LOGO}" alt=""><h1>Your AI coding agents, in your pocket</h1><p>DOT Deck shows what your agents are doing and what they need while you are away from the computer.</p>
  <div class="steps"><b>First, on your computer:</b><div>${icon("monitor", 22)}<span><b>In the desktop app</b>Settings → Phones → Pair a phone</span></div><div>${icon("square-terminal", 22)}<span><b>In the TUI</b>Press p, then choose Pair a phone</span></div></div>
  <div class="grow"></div>${button(`${icon("scan-qr-code", 20)} Scan the code`, "primary", "is-full")}</div>`, { time: "9:41" });
const scan = () => `<div class="phone"><div class="cam"><div class="screen">Pair a phone${qrSvg()}</div><div class="finder"></div></div><div class="cam-ui">${sys("9:41")}<div class="nav"><i>${icon("x", 26)}</i><div><h2>Scan the code</h2></div></div><div class="say">Point the camera at the code on your computer.</div></div><div style="color:#fff;position:relative">${HOME}</div></div>`;
const phoneConfirm = () => phone(`<div class="nav"><i>${icon("x", 26)}</i><div><h2>Pair with workstation</h2></div></div><div class="empty-mid">${icon("shield-check", 56, 'style="color:var(--teal)"')}<h2>Check the number on your computer</h2><div class="code">482 913</div><p>If it shows the same number, press <b style="color:var(--ink)">Pair</b> there. If it does not, press Cancel.</p><p style="font-size:15.5px">This phone is named <b style="color:var(--ink)">Work phone</b>. You have 1:38 to confirm it.</p></div><div style="padding:0 18px 8px">${button("Cancel", "secondary", "is-full")}</div>`, { time: "9:42" });
const paired = () => phone(`<div class="empty-mid">${icon("circle-check", 64, 'style="color:var(--green)"')}<h2>Paired with workstation</h2><p>You can read its agents and their Briefs on this phone.</p><p>Sending from this phone to workstation is off. You can switch it on there, under Phones.</p></div><div style="padding:0 18px 8px;display:grid;gap:10px">${button(`${icon("bell", 19)} Tell me when an agent needs me`, "primary", "is-full")}${button("Not now", "secondary", "is-full")}</div>`, { time: "9:42" });
const codeUsed = () => phone(`<div class="nav"><i>${icon("x", 26)}</i><div><h2>Pair with workstation</h2></div></div><div class="empty-mid">${icon("circle-x", 60, 'style="color:var(--red)"')}<h2>This code was already used</h2><p>If you did not use it, someone else may have. Press <b style="color:var(--ink)">Cancel</b> on your computer, then ask it for a new code.</p></div><div style="padding:0 18px 8px">${button(`${icon("scan-qr-code", 20)} Scan a new code`, "primary", "is-full")}</div>`, { time: "9:42" });
const revokedOnly = () => phone(`<div class="empty-mid">${icon("link-2-off", 56, 'style="color:var(--red)"')}<h2>This phone was revoked</h2><p>workstation no longer accepts it, and its agents are gone from this phone. To use it again, pair it again from your computer.</p></div><div style="padding:0 18px 8px">${button(`${icon("scan-qr-code", 20)} Scan the code`, "primary", "is-full")}</div>`, { time: "18:20" });
const revokedOne = () => phone(`${listHead("4 agents · 1 deck answering")}<div class="phone-body"><section class="dsec is-off"><header><span class="lamp is-off"></span><strong>workstation</strong></header><div class="off-note"><p><b>This phone was revoked.</b> workstation no longer accepts it. To use it again, pair it again from your computer.</p><div class="seg">${button(`${icon("scan-qr-code", 18)} Scan the code`)}${button("Remove")}</div></div></section><section class="need"><header>${icon("bell", 18)} Needs you: 1</header>${row("blocked", "API docs", "Claude Code, 22m · build-box", { lineClass: "bad" })}</section>${BUILDBOX}</div>`, { time: "18:20" });

/* ---------- the desktop app ---------- */
const SECTIONS = [["palette", "Appearance"], ["server", "Daemons"], ["smartphone", "Phones"], ["zoom-in", "Zoom"], ["bell", "Notifications"], ["sparkles", "What's new"]];
const PHONES = [["Work phone", "iPhone", "12 January", "now", true], ["Spare phone", "Android", "3 December", "9d ago", false]];
const settings = (phones) => `<div class="sheet-backdrop"><section class="config-sheet settings-sheet"><header class="sheet-header is-title-only"><h2>Settings</h2><button class="icon-button">${icon("x", 18)}</button></header><div class="settings-layout"><aside class="settings-sections"><nav>${SECTIONS.map(([i, name]) => `<button class="${name === "Phones" ? "is-selected" : ""}">${icon(i, 15)}<span>${name}</span></button>`).join("")}</nav></aside><div class="settings-active"><div class="settings-body">
  <div class="settings-row"><label>Daemon</label><select><option>This machine</option></select></div>
  <div class="phones-head"><p>A paired phone can read workstation. It can send to workstation only while Sending is on for that phone.</p>${button(`${icon("plus", 14)} Pair a phone`, "primary", "compact")}</div>
  ${phones.length ? `<div class="plist">${phones.map(([name, os, since, seen, sends]) => `<div>${icon("smartphone", 20)}<span><strong>${name}</strong><small>${os} · paired ${since} · last seen ${seen}</small></span><label class="switch-field">Sending<input type="checkbox" ${sends ? "checked" : ""}><span></span></label>${button("Revoke", "danger", "compact")}</div>`).join("")}</div>` : `<div class="plist"><div><p>No phone is paired.</p></div></div>`}
  </div></div></div></section></div>`;
// The sign that phone access is on sits beside the deck's own name.
const SIGN = `<button class="button secondary compact phone-sign">${icon("smartphone", 13)}<span>Phone access on</span></button>`;
const shell = (on) => (on ? DESKTOP_SHELL.replace('<div class="daemon-pips">', `${SIGN}<div class="daemon-pips">`) : DESKTOP_SHELL);
const desktopSign = () => `<div class="desk">${shell(true).replace('<button class="">', '<button class="is-active">').replace('<button class="is-active"><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="lucide lucide-settings-2">', '<button><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="lucide lucide-settings-2">')}</div>`;
const desk = (phones, dialog = "") => `<div class="desk">${shell(phones.length > 0)}${settings(phones)}${dialog && `<div class="dialog-backdrop"><section class="confirm-dialog pair">${dialog}</section></div>`}</div>`;
const actions = (...buttons) => `<div>${buttons.join("")}</div>`;
const desktopPair = () => desk([], `<h2>Pair a phone</h2><p style="margin-bottom:0">Open DOT Deck on the phone, press Scan the code, and point it at this.</p>${qrSvg("qr")}<p>This code works once and expires in 1:42.</p>${actions(button("Cancel"), button("New code"))}`);
const desktopConfirm = () => desk([], `<h2>Pair “Work phone”?</h2><p>Check that the phone shows this number:</p><div class="code">482 913</div><p>Once paired, it can read workstation's agents, Briefs and questions until you revoke it. Sending from this phone to workstation stays off until you switch it on.</p><p>Confirm within 1:38.</p>${actions(button("Cancel"), button("Pair", "primary"))}`);
const desktopPhones = () => desk(PHONES);
const desktopRevoke = () => desk(PHONES, `<h2>Revoke “Spare phone”?</h2><p>It is cut off at once and can no longer read this deck or send to it. Instructions an agent already received are not undone. To use it again, pair it again.</p>${actions(button("Cancel"), button("Revoke", "danger", "leads"))}`);

/* ---------- the TUI ---------- */
const COLS = 124;
const text = (s) => s.replace(/<[^>]+>/g, "").replace(/&gt;/g, ">");
const pad = (s, n) => s + " ".repeat(Math.max(0, n - [...text(s)].length));
const BAR = `<span class="inv"> COMMAND </span> [Back to Pane d/Ctrl+D] [New Agent n/Ctrl+N] [Help ?] [Quit Ctrl+C] [Filter /] [Schedules s] <span class="c"><b>[Phones p]</b></span>`;
/** One dialog in the middle of the terminal, drawn as today's dialogs are. */
function tui(title, lines, width, height = 40) {
  const left = " ".repeat(Math.floor((COLS - width) / 2));
  const y = (s) => `<span class="y">${s}</span>`;
  const box = [y(`┌ <b>${title}</b> ${"─".repeat(width - 4 - title.length)}┐`), ...lines.map((l) => `${y("│")} ${pad(l, width - 4)} ${y("│")}`), y(`└${"─".repeat(width - 2)}┘`)].map((l) => left + l);
  const above = Math.floor((height - 1 - box.length) / 2);
  const rows = [...Array(above).fill(""), ...box, ...Array(height - 1 - box.length - above).fill(""), BAR];
  return `<pre class="tui">${rows.map((r) => pad(r, COLS)).join("\n")}</pre>`;
}
const choice = (on, name, what) => (on ? `<span class="y"><b>&gt; ${name}</b></span>` : `  ${name}`)+ (what ? (on ? `<span class="y"><b> — ${what}</b></span>` : ` — ${what}`) : "");
const hint = (s) => `<span class="hint">${s}</span>`;
const B = (s) => `<b>${s}</b>`;
function qrRows() {
  const n = QR.length + 4;
  const light = (x, yy) => { const r = QR[yy - 2]; return !r || r[x - 2] !== "#"; };
  const rows = [];
  for (let yy = 0; yy < n; yy += 2) {
    let s = "";
    for (let x = 0; x < n; x += 1) { const a = light(x, yy); const b = yy + 1 < n && light(x, yy + 1); s += a && b ? "█" : a ? "▀" : b ? "▄" : " "; }
    rows.push(`<span class="q">${s}</span>`);
  }
  return rows;
}
const tuiPair = () => {
  const words = [B("Pair a phone"), "", "Open DOT Deck on the phone, press", "Scan the code, and point it at this.", "", "This code works once and expires in", "1:42.", "", "", choice(true, "Cancel  ", "close, pairing nothing"), choice(false, "New code", "replace this one"), "", hint("↑/↓ choose · Enter confirms"), hint("Esc closes")];
  const rows = qrRows();
  return tui("Phones", ["", ...rows.map((r, i) => `${r}   ${words[i - 3] ?? ""}`), ""], QR.length + 4 + 3 + 40 + 4);
};
const tuiConfirm = () => tui("Pair “Work phone”?", ["", "Check that the phone shows this number:", "", `    ${B("482 913")}`, "", "Once paired, it can read workstation's agents, Briefs and questions until", "you revoke it. Sending from this phone to workstation stays off until you", "switch it on.", "", "Confirm within 1:38.", "", choice(true, "Cancel", "close, pairing nothing"), choice(false, "Pair  ", "let this phone in"), "", hint("↑/↓ choose · Enter confirms · Esc closes")], 80);
const phoneLine = (on, [name, os, since, seen, sends]) => { const s = `${pad(name, 14)}${pad(os, 10)}${pad(`paired ${since}`, 22)}${pad(`last seen ${seen}`, 29)}Sending ${sends ? "on" : "off"}`; return on ? `<span class="y"><b>&gt; ${s}</b></span>` : `  ${s}`; };
const tuiPhones = () => tui("Phones", ["", "A paired phone can read workstation. It can send to workstation only while", "Sending is on for that phone.", "", phoneLine(false, PHONES[0]), phoneLine(true, PHONES[1]), "", "[Pair a phone a]  [Sending s]  [Revoke x]  [Close]", "", hint("↑/↓ choose · Esc closes")], 94);
const tuiRevoke = () => tui("Revoke “Spare phone”?", ["", "It is cut off at once and can no longer read this deck or send to it.", "Instructions an agent already received are not undone.", "To use it again, pair it again.", "", choice(true, "Cancel", "close, changing nothing"), choice(false, "Revoke", "cut this phone off now"), "", hint("↑/↓ choose · Enter confirms · Esc closes")], 80);

/** Today's dashboard, with the sign after the agent count. */
const tuiSign = () => {
  const W = 58; const R = COLS - W - 1;
  const card = (n, kind, kc, name, state, c, promptText, on) => {
    const [tl, h, tr, v, bl, br] = on ? [..."┏━┓┃┗┛"] : [..."┌─┐│└┘"];
    const edge = (x) => (on ? B(x) : `<span class="${c}">${x}</span>`);
    const head = `${on ? " ▸" : ""} ${n} `; const right = ` ● ${state} `; const foot = " Last: 6s  Tools: 3 ";
    const dash = W - 2 - head.length - kind.length - 3 - name.length - 1 - right.length;
    const line = (x) => `${edge(v)}${pad(x, W - 2)}${edge(v)}`;
    return [`${edge(tl)}${head}<span class="${kc}">${B(kind)}</span> · ${B(name)} ${edge(h.repeat(dash))}<span class="${c}">${right}</span>${edge(tr)}`, line("Dir:  storefront"), line(`Prmt: ${promptText}`), line(""), line(""), line(""), `${edge(bl)}${edge(h.repeat(W - 2 - foot.length))}${foot}${edge(br)}`];
  };
  const left = [` <span class="c">${B("dot-agent-deck")}</span> — 4 agent(s) · <span class="c">${B("phone access on")}</span>`,
    ...card(1, "ClaudeCode", "m", "Release desk", "Working", "g", "Take the ready issues, one at a time."),
    ...card(2, "Codex", "y", "Contract review", "Idle", "d", "Check the payments API for changes.", true),
    ...card(3, "ClaudeCode", "m", "Checkout flow", "Needs Input", "m", "Keep the basket when a payment fails."),
    ...card(4, "ClaudeCode", "m", "Coder", "Working", "g", "Write the refund email templates.")];
  while (left.length < 38) left.push("");
  left.push(` <span class="c">${B("4 active")}</span>  │  <span class="g">2 working</span>  │  <span class="m">1 needs input</span>  │  1 idle`);
  const g = (x) => `<span class="g">${B(x)}</span>`;
  const pane = ["&gt; Check the payments API for changes.", "", "• Read 14 endpoints", "• Ran the contract tests: 42 of 45 pass", "", "One field became required, so clients already", "released fail. Make it optional, or keep it?"];
  const right = [g(`┏${B("Contract review")}${"━".repeat(R - 17)}┓`), ...Array.from({ length: 37 }, (_, i) => `${g("┃")}<span class="hint">${pad(pane[i] ?? "", R - 2)}</span>${g("┃")}`), g(`┗${"━".repeat(R - 2)}┛`)];
  return `<pre class="tui">${[...left.map((l, i) => `${pad(l, W + 1)}${right[i]}`), pad(BAR, COLS)].join("\n")}</pre>`;
};

const SCREENS = { readOnly, readOnlyAsk, denyOnly, computer, faceId, fingerprint, phoneSettings, codeUsed, desktopSign, tuiSign, list, listScrolled, listFilter, brief, dispatcher, dispatcherEnd, emptyWaiting, emptyNone, pressSheet, pressed, replyEmpty, replyTyped, delivered, pageChanged, gone, permission, question, opened, iosA: () => lockIos("a"), iosB: () => lockIos("b"), androidA: () => lockAndroid("a"), androidB: () => lockAndroid("b"), firstRun, scan, phoneConfirm, paired, revokedOnly, revokedOne, desktopPair, desktopConfirm, desktopPhones, desktopRevoke, tuiPair, tuiConfirm, tuiPhones, tuiRevoke };

/* ---------- the images ---------- */
// A board is [screen, theme, label] per phone; any other image is one screen of a computer.
const IMAGES = Object.fromEntries([
  ["pair-phone-start", [["firstRun", "dark", "First run"], ["scan", "dark", "Scanning the code"]]],
  ["pair-desktop-code", "desktopPair"],
  ["pair-tui-code", "tuiPair"],
  ["pair-phone-confirm", [["phoneConfirm", "dark", "Comparing the number"], ["paired", "dark", "Paired"]]],
  ["pair-desktop-confirm", "desktopConfirm"],
  ["pair-tui-confirm", "tuiConfirm"],
  ["pair-code-used", [["codeUsed", "dark", "The code was already used"]]],
  ["access-on-desktop", "desktopSign"],
  ["access-on-tui", "tuiSign"],
  ["agents", [["list", "light", "Light"], ["list", "dark", "Dark"]]],
  ["agents-end-of-list", [["listScrolled", "dark", "The same list, scrolled to its end"]]],
  ["agents-alternative", [["list", "dark", "A. “Needs you” on top"], ["listFilter", "dark", "B. A filter, and no list on top"]]],
  ["brief", [["brief", "light", "Light"], ["brief", "dark", "Dark"]]],
  ["brief-dispatcher", [["dispatcher", "dark", "A dispatcher's Brief"], ["dispatcherEnd", "dark", "The same page, scrolled"]]],
  ["brief-empty", [["emptyWaiting", "dark", "The first page is on its way"], ["emptyNone", "dark", "No page was sent"]]],
  ["sending-off-phone", [["readOnly", "dark", "Sending is off: a Brief"], ["readOnlyAsk", "dark", "Sending is off: a question"]]],
  ["phones-desktop", "desktopPhones"],
  ["phones-tui", "tuiPhones"],
  ["reply", [["replyEmpty", "dark", "The reply box, empty"], ["replyTyped", "dark", "With text typed"]]],
  ["confirm-identity", [["faceId", "dark", "iOS"], ["fingerprint", "dark", "Android"]]],
  ["reply-result", [["delivered", "dark", "Delivered"], ["pageChanged", "dark", "Refused: the page changed"]]],
  ["reply-agent-gone", [["gone", "dark", "Refused: the agent is gone"]]],
  ["press-button", [["pressSheet", "dark", "After a tap on “Go with A”"], ["pressed", "dark", "After “Send this text”"]]],
  ["answer", [["permission", "dark", "A permission prompt"], ["question", "dark", "A question with options"]]],
  ["answer-deny-only", [["denyOnly", "dark", "Not the whole command"]]],
  ["answer-at-computer", [["computer", "dark", "<b>Proposal</b> Answer it at the computer"]]],
  ["notification-generic", [["iosA", "dark", "iOS, without names"], ["androidA", "dark", "Android, without names"]]],
  ["notification-names", [["iosB", "dark", "iOS, with names"], ["androidB", "dark", "Android, with names"]]],
  ["notification-opens", [["opened", "dark", "What a tap on it opens"], ["phoneSettings", "dark", "The switch that adds names"]]],
  ["revoke-desktop", "desktopRevoke"],
  ["revoke-tui", "tuiRevoke"],
  ["revoked-phone", [["revokedOnly", "dark", "It was the phone's only deck"], ["revokedOne", "dark", "Another deck is still paired"]]],
].map(([name, screens], i) => [`${String(i + 1).padStart(2, "0")}-${name}`, screens]));

const imageHtml = (name) => (typeof IMAGES[name] === "string"
  ? SCREENS[IMAGES[name]]()
  : `<div class="board">${IMAGES[name].map(([screen, theme, label]) => `<figure><figcaption>${label}</figcaption><iframe src="?screen=${screen}&theme=${theme}"></iframe></figure>`).join("")}</div>`);
const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get("theme") ?? "dark";
if (params.has("screen")) document.body.innerHTML = SCREENS[params.get("screen")]();
else if (params.has("image")) document.body.innerHTML = imageHtml(params.get("image"));
else document.body.innerHTML = Object.keys(IMAGES).map((name) => `<h2>${name}</h2>${imageHtml(name)}`).join("");
if (!params.has("screen") && Array.isArray(IMAGES[params.get("image")])) document.body.className = "is-board";
