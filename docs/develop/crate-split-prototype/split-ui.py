#!/usr/bin/env python3
"""Cut 1 of the crate split (issue #3123): put the TUI and the CLI commands in a
crate above the rest of the library. Run from the repository root, on a clean tree.

    split-ui.py [--patch FILE]     do the split, then `git apply` FILE
    split-ui.py --check            only the checks at the end, on a split tree
    split-ui.py --widen FILE       make `pub` what rustc's JSON errors in FILE name

Everything is computed from the tree it runs on, so it is repeatable on a newer
`main`. It compiles nothing. It stops, naming the place, where the tree no
longer has the shape a step expects.
"""
import collections, json, os, re, subprocess, sys

# The modules that move to src/app. Every other module stays where it is, so a
# module added to `main` later lands in core; `check` fails when core then names
# one of these.
MOVE = """agent_permission_prompt clipboard copy_mode daemon_proxy_stdio daemon_status
daemon_supervise daemon_upgrade_batch embedded_docs fleet_view_cli hook_override init
instance_cli interrupted_cli keybindings logging painted_cursor palette pane_cli
plugin_errors remote_doctor remote_setup schedule_cli star_prompt
startup_notice system_browser tab tab_layout terminal_hangup terminal_widget trust_cli
trust_diff trust_prompt ui upgrade_all_dialog upgrade_dialog waiting_cli watch whats_new
whats_new_cli wide_glyph_backend""".split()
# Test helpers core offers to the upper crate's unit tests under `test-support`.
# `test_isolation` is not one: its constructor clears the environment, and the
# binary the integration tests run is built with that feature too.
SHARED_HELPERS = "test_temp test_links test_budget test_paths test_pty_wait".split()
CORE_PKG, CORE = "dot-agent-deck-core", "dot_agent_deck_core"
SUPPORT = 'any(test, feature = "test-support")'

# Items of moved files that core names: (from, to, item patterns, header of a new
# file or None, how the old file names them afterwards).
RELOCATE = [
    ("src/ui.rs", "src/state.rs", ["const DEAD_SLOT_PREFIX", "fn is_dead_slot_pane_id"], None,
     "pub use crate::state::{DEAD_SLOT_PREFIX, is_dead_slot_pane_id};"),
    ("src/ui.rs", "src/event.rs", ["impl fmt::Display for crate::event::AgentType"], None, ""),
    ("src/ui.rs", "src/osc52.rs", ["fn base64_encode"], None, "use crate::osc52::base64_encode;"),
    ("src/ui.rs", "src/embedded_pane.rs",
     ["const SCROLL_NOTICE_MIN_SCREENFULS", "fn synthetic_decstbm_repaint_stream"], None,
     "pub use crate::embedded_pane::{SCROLL_NOTICE_MIN_SCREENFULS, synthetic_decstbm_repaint_stream};"),
    ("src/ui.rs", "src/agent_pty.rs", ["fn user_byte_submits_input_box"], None, ""),
    ("src/ui.rs", "src/key_bytes.rs",
     ["fn ctrl_c0_byte", "fn editing_chord_bytes", "fn csi_modifier_param", "fn keyevent_to_bytes",
      "fn keyevent_to_pane_bytes"],
     "//! The bytes a key press is sent to an agent's pane as. The TUI sends them, and\n"
     "//! `agent_pty`'s tests read them back, so they sit below both.\n\n"
     "use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};\n",
     "use crate::key_bytes::keyevent_to_pane_bytes;\n#[cfg(test)]\nuse crate::key_bytes::{ctrl_c0_byte, editing_chord_bytes, keyevent_to_bytes};"),
    ("src/upgrade_dialog.rs", "src/self_upgrade/check.rs",
     ["struct UpgradeCheck", "impl UpgradeCheck", "fn is_this_tui", "struct RunResult", "impl RunResult"],
     "//! What a check for a newer release found and what an upgrade did, in the core's\n"
     "//! words. The TUI's dialog shows both, and `AppState` holds the last check.\n\n"
     "use super::{CopyKind, Outcome, PlanAction, PlanLine, UpgradeError, UpgradePlan};\n",
     "pub use crate::self_upgrade::check::{RunResult, UpgradeCheck, is_this_tui};"),
]
# Replacements in core after the relocations: (file, old, new).
CORE_EDITS = [
    ("src/event.rs", "impl fmt::Display for crate::event::AgentType", "impl std::fmt::Display for AgentType"),
    ("src/event.rs", "f: &mut fmt::Formatter<'_>) -> fmt::Result {\n        // PRD #20 M2: the human label",
     "f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        // PRD #20 M2: the human label"),
    # A seam the upper crate's tests set has to be read there too.
    ("src/orchestrator_context.rs", "    #[cfg(test)]\n    if let Some(why) = TEAM_FOLDER_REFUSAL", f"    #[cfg({SUPPORT})]\n    if let Some(why) = TEAM_FOLDER_REFUSAL"),
    # Clippy sees these helpers outside a test build, and as public, from now on.
    ("src/test_pty_wait.rs", "fn line_ends_reading_cursor_jumps(bytes: &[u8]", "#[cfg(test)]\nfn line_ends_reading_cursor_jumps(bytes: &[u8]"),
    ("src/test_pty_wait.rs", "fn cursor_position(bytes: &[u8])", "#[cfg(test)]\nfn cursor_position(bytes: &[u8])"),
    ("src/test_paths.rs", "\nmod tests {", "\n#[cfg(test)]\nmod tests {"),
    ("src/platform/ipc/unix.rs", "        pub(crate) fn new() -> Self {\n            let dir = tempfile::tempdir()", "        #[allow(clippy::new_without_default)]\n        pub(crate) fn new() -> Self {\n            let dir = tempfile::tempdir()"),
]

# Lines whose path stays: what an imagined agent edited or a tool printed, and a comment in the
# plugin that is installed for a user, where a changed byte asks for a new template revision.
SAMPLES = {"tests/render_dashboard.rs": [
    'detail: Some("src/ui.rs".to_string()),', '("Edit", "src/ui.rs"),',
    'for tool in ["Read — src/main.rs", "Edit — src/ui.rs"] {'],
    "xtask/linkage-check/src/affected_checks.rs": ['paths(&["src/ui.rs", "xtask/a/src/b.rs", "/elsewhere/c.rs"])'],
    "src/inbox_receiver.js": ["// directory (src/plugin_errors.rs)."], "pi-extension/src/inbox-receiver.js": ["// directory (src/plugin_errors.rs)."]}

die = lambda *a: sys.exit("split-ui: " + " ".join(map(str, a)))
def git(*a): return subprocess.run(["git", *a], check=True, capture_output=True, text=True).stdout
def read(f): return open(f, encoding="utf-8").read()
stats = collections.Counter()
def write(f, s):
    os.makedirs(os.path.dirname(f) or ".", exist_ok=True)
    open(f, "w", encoding="utf-8").write(s)
def once(s, old, new, where):
    if s.count(old) != 1: die(f"{where}: expected one `{old[:70]}`, found {s.count(old)}")
    return s.replace(old, new)

# --- a small Rust reader: comments and strings blanked, offsets kept -----------
TOK = re.compile(r'''//[^\n]*|/\*|b?r(#*)"|b?"(?:\\.|[^"\\])*"|b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[^}]*\}|.)|[^\\'\n])'|r#[A-Za-z_]''', re.S)
def mask(s):
    out, i, n = [], 0, len(s)
    while (m := TOK.search(s, i)):
        a, t = m.start(), m.group(); out.append(s[i:a])
        if t == "/*":
            d, k = 1, m.end()
            while d:
                x = re.compile(r"/\*|\*/").search(s, k)
                if not x: k = n; break
                d += 1 if x.group() == "/*" else -1; k = x.end()
        elif m.group(1) is not None:
            e = '"' + m.group(1); k = s.find(e, m.end()); k = n if k < 0 else k + len(e)
        elif t.startswith("r#"): out.append(t); i = m.end(); continue
        else: k = m.end()
        out.append(re.sub(r"[^\n]", " ", s[a:k])); i = k
    return "".join(out) + s[i:]
def match(m, i, o, c):
    d = 0
    for x in re.compile("[" + re.escape(o + c) + "]").finditer(m, i):
        d += 1 if x.group() == o else -1
        if d == 0: return x.end()
    die("unbalanced", o, "at", i)
def item_end(m, i):
    d = 0
    for x in re.compile(r"[{}()\[\];]").finditer(m, i):
        c = x.group()
        if c in "([": d += 1
        elif c in ")]": d -= 1
        elif c == "{" and d == 0:
            e = match(m, x.start(), "{", "}")
            if re.match(r"\s*(pub(\([^)]*\))?\s+)?(use|const|static|let)\b", m[i:x.start()]) and not re.match(
                    r"\s*(pub(\([^)]*\))?\s+)?const\s+(async\s+)?(unsafe\s+)?fn\b", m[i:x.start()]):
                return m.index(";", e) + 1
            return e
        elif c == ";" and d == 0: return x.end()
        elif c == "}" and d == 0: return x.start()
    return len(m)
def item_start(s, m, i):
    """Back over the attributes and comments directly above the item at i."""
    i = m.rfind("\n", 0, i) + 1
    while i:
        p = s.rfind("\n", 0, i - 1) + 1
        line = s[p:i].strip()
        if line.startswith(("///", "//", "#[")): i = p; continue
        if line.endswith("]") :  # the end of an attribute over several lines
            q = m.rfind("#[", 0, i)
            if q >= 0 and m[match(m, q + 1, "[", "]"):i].strip() == "" and "\n\n" not in m[q:i]:
                i = m.rfind("\n", 0, q) + 1; continue
        return i
    return 0
def is_test_attr(a):
    a = re.sub(r"\s", "", a)
    if a == "#[test]" or a.startswith("#[tokio::test"): return True
    x = re.match(r"#\[cfg\((.*)\)\]$", a)
    return bool(x) and (x[1] == "test" or (x[1].startswith("all(") and re.search(r"[(,]test[,)]", x[1]) is not None
                        and "any(" not in x[1] and "not(test" not in x[1]))
def test_ranges(s, m):
    """[(start of the attribute, start of the item, end)] of test-only items, outermost."""
    out = []
    for x in re.finditer(r"#!?\[", m):
        e = match(m, x.end() - 1, "[", "]")
        if not is_test_attr(s[x.start():e].replace("#!", "#")): continue
        if s[x.start() + 1] == "!": return [(0, 0, len(m))]
        if out and x.start() < out[-1][2]: continue
        k = e
        while (y := re.compile(r"\s*#\[").match(m, k)): k = match(m, y.end() - 1, "[", "]")
        k += len(m[k:]) - len(m[k:].lstrip())
        out.append((x.start(), k, item_end(m, k)))
    return out

# --- 1. moves ------------------------------------------------------------------
def moved_files(tracked):
    """The modules' files, their directories and the `#[path]` files they name."""
    files = []
    for mod in list(MOVE):
        got = [f for f in (f"src/{mod}.rs", *(t for t in tracked if t.startswith(f"src/{mod}/"))) if f in tracked]
        if not got: print("not in this tree, skipped:", mod); MOVE.remove(mod); continue
        files += got
    for f in files:
        if not f.endswith(".rs"): continue
        for p in re.findall(r'#\[path = "([^"]+)"\]', read(f)):
            g = os.path.normpath(os.path.join(os.path.dirname(f), p))
            if g in tracked and g not in files: files.append(g)
    snaps = [t for t in tracked if t.startswith("src/snapshots/dot_agent_deck__")
             and t.split("__")[1] in MOVE]
    return files + snaps

def new_name(f): return "src/app/" + f[len("src/"):]

def rewrite_paths(files):
    """Every tracked text that names a moved file by its path, comments included."""
    names = {f: new_name(f) for f in files}
    for mod in ("whats_new",): names[f"src/{mod}/"] = f"src/app/{mod}/"
    rx = re.compile(r"(?<![\w.-])(?<![\w-]/)((?:\.\./)*|/)?(" + "|".join(map(re.escape, sorted(names, key=len, reverse=True))) + r")(?!\w)")
    for f in git("ls-files", "-z").split("\0"):
        if not f or not os.path.isfile(f) or os.path.islink(f): continue
        # Records of the past, and compiled workflow files whose checksum covers their source.
        if f.startswith(("changelog.d/", "vendor/", "audit/", ".dot-agent-deck/")) or f == "CHANGELOG.md" or f.endswith(".lock.yml"): continue
        try: s = read(f)
        except UnicodeDecodeError: continue
        # Sample data stays: a card that shows a tool's `src/ui.rs`, and the lines a
        # snapshot records, whose border a longer path would move. Only the header
        # of a snapshot names the real file.
        keep = lambda x: f in SAMPLES and s[s.rfind("\n", 0, x.start()) + 1:].split("\n")[0].strip() in SAMPLES[f] \
            or f.endswith(".snap") and not s[s.rfind("\n", 0, x.start()) + 1:].startswith("source: ")
        kept = sum(map(bool, map(keep, rx.finditer(s))))
        t, n = rx.subn(lambda x: x[0] if keep(x) else (x[1] or "") + names[x[2]], s); n -= kept
        stats["sample paths left alone"] += kept
        if n: write(f, t); stats["path names rewritten"] += n; stats["files with a rewritten path"] += 1

# --- 2. lib roots --------------------------------------------------------------
def split_lib_rs(app_names):
    s = read("src/lib.rs"); m = mask(s)
    head_end = m.index("mod agent_hook_config") if "mod agent_hook_config" in m else die("src/lib.rs changed shape")
    head = s[:item_start(s, m, head_end)].rstrip() + "\n"
    out, cuts = [], []
    for x in re.finditer(r"^(pub(?:\(crate\))? )?mod (\w+);[^\n]*\n", m, re.M):
        a = item_start(s, m, x.start())
        if x[2] in MOVE: cuts.append((a, x.end(), "")); out.append(s[a:x.end()])
        elif x[2] in SHARED_HELPERS:
            t = once(s[a:x.end()], "#[cfg(test)]", f"#[cfg({SUPPORT})]", x[2])
            cuts.append((a, x.end(), t.replace(f"\nmod {x[2]}", f"\npub mod {x[2]}")))
        elif x[1] != "pub " and x[2] in app_names and x[2] != "test_isolation":
            cuts.append((a, x.end(), s[a:x.start()] + f"pub mod {x[2]};\n")); stats["modules made pub"] += 1
    if len(out) != len(MOVE): die("src/lib.rs declares", len(out), "of", len(MOVE), "modules to move")
    for a, b, t in reversed(cuts): s = s[:a] + t + s[b:]
    s = s.rstrip() + ("\n\n// The bytes a key press is sent as; see the module.\npub mod key_bytes;\n"
                      "// Whether this process is one of the upper crate's unit tests; see the module.\n"
                      "pub mod unit_test_process;\n")
    write("src/lib.rs", s)
    write("src/app/lib.rs",
          "//! The TUI and the command line: the crate above `dot-agent-deck-core`\n"
          "//! (`src/lib.rs`), which holds everything the daemon runs. An edit here compiles\n"
          "//! this crate alone. Core must not name anything declared here.\n\n" + head +
          "\n// The rest of the library under its old paths, `crate::state` in this crate and\n"
          "// `dot_agent_deck::state` outside it.\n"
          f"pub use {CORE}::*;\n\n" + "".join(out) +
          "\n// Compiled into both crates: its constructor detaches this test process.\n"
          '#[cfg(test)]\n#[path = "../test_isolation.rs"]\nmod test_isolation;\n\n'
          "// Core is built without `cfg(test)` here, so it is told this is a unit test.\n"
          "#[cfg(test)]\nctor::declarative::ctor! {\n    #[ctor(unsafe)]\n"
          f"    fn mark_unit_test_process() {{\n        {CORE}::unit_test_process::mark();\n    }}\n}}\n")
    write("src/unit_test_process.rs", '''//! Whether this process runs unit tests.
//!
//! `cfg(test)` answers that for core's own tests. The upper crate's unit tests
//! link core as an ordinary dependency, built without it, so their constructor
//! calls [`mark`]. The binary the integration tests run is built with the
//! `test-support` feature as well and never calls it, so it behaves as shipped:
//! a guard asks [`is_unit_test`], never the feature.

#[cfg(feature = "test-support")]
static MARKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This process runs the upper crate's unit tests.
#[cfg(feature = "test-support")]
pub fn mark() {
    MARKED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this process is a unit-test binary of either crate.
pub fn is_unit_test() -> bool {
    #[cfg(feature = "test-support")]
    if MARKED.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    cfg!(test)
}
''')

# --- 3. relocations ------------------------------------------------------------
def relocate():
    for src, dst, items, header, back in RELOCATE:
        s = read(src); cut = []
        for it in items:
            m = mask(s)
            hits = [x for x in re.finditer(r"^(?:pub(?:\([a-z]+\))? )?" + re.escape(it) + r"\b", m, re.M)]
            if len(hits) != 1: die(f"{src}: expected one `{it}`, found {len(hits)}")
            a, b = item_start(s, m, hits[0].start()), item_end(m, hits[0].start())
            text = s[a:b]; s = s[:a].rstrip("\n") + "\n\n" + s[b:].lstrip("\n")
            line = re.compile(r"^(?:pub(?:\([a-z]+\))? )?(?=" + re.escape(it) + ")", re.M)
            if not it.startswith("impl"): text = line.sub("pub ", text, count=1)
            cut.append(text)
            stats["lines relocated to core"] += text.count("\n") + 1
        if back:
            m = mask(s); x = re.search(r"^(pub )?use crate::", m, re.M)
            s = s[:x.start()] + back + "\n" + s[x.start():]
        write(src, s)
        body = "\n\n".join(cut)
        if header is not None: write(dst, header + "\n" + body + "\n"); continue
        d = read(dst); m = mask(d)
        tests = [t for t in test_ranges(d, m) if d.rfind("\n", 0, t[0]) + 1 == t[0] and re.match(r"(pub(\([a-z]+\))? )?mod ", m[t[1]:])]
        at = item_start(d, m, tests[0][1]) if tests else len(d)
        write(dst, d[:at].rstrip("\n") + "\n\n" + body + "\n\n" + d[at:])
    s = read("src/self_upgrade/mod.rs"); m = mask(s)
    x = re.search(r"^pub mod \w+;", m, re.M) or die("src/self_upgrade/mod.rs declares no `pub mod`")
    a = item_start(s, m, x.start()); write("src/self_upgrade/mod.rs", s[:a] + "pub mod check;\n" + s[a:])
    s = read("src/key_bytes.rs"); s = s.replace("#[cfg(test)]", f"#[cfg({SUPPORT})]"); write("src/key_bytes.rs", s)
    for f, old, new in CORE_EDITS: write(f, once(read(f), old, new, f))
    s = read("src/agent_pty.rs")
    s = s.replace("crate::ui::user_byte_submits_input_box", "user_byte_submits_input_box")
    s = s.replace("crate::ui::keyevent_to_bytes_for_test", "crate::key_bytes::keyevent_to_bytes"); write("src/agent_pty.rs", s)
    s = read("src/ui.rs"); m = mask(s); x = re.search(r"^pub\(crate\) fn keyevent_to_bytes_for_test", m, re.M) or die("no wrapper")
    write("src/ui.rs", s[:item_start(s, m, x.start())] + s[item_end(m, x.start()):].lstrip("\n"))
    for f, a, b in [("src/state.rs", "crate::ui::is_dead_slot_pane_id", "is_dead_slot_pane_id"),
                    ("src/state.rs", "crate::upgrade_dialog::UpgradeCheck", "crate::self_upgrade::check::UpgradeCheck"),
                    ("src/osc52.rs", "crate::ui::base64_encode", "crate::osc52::base64_encode"),
                    ("src/embedded_pane.rs", "crate::ui::SCROLL_NOTICE", "crate::embedded_pane::SCROLL_NOTICE"),
                    ("src/embedded_pane.rs", "crate::ui::synthetic_dec", "crate::embedded_pane::synthetic_dec"),
                    ("src/self_upgrade/agent_hooks.rs", "crate::upgrade_dialog::RunResult", "crate::self_upgrade::check::RunResult")]:
        t = read(f)
        if a not in t: die(f"{f} no longer names {a}")
        write(f, t.replace(a, b))

# --- 4. visibility -------------------------------------------------------------
IDENT = r"(?:r#)?[A-Za-z_]\w*"
ITEM = re.compile(r"\bpub\s*\((crate|super)\)\s+((?:(?:default|async|unsafe|const|extern(?:\s*\"[^\"]*\")?)\s+)*)"
                  r"(?:(fn|struct|enum|union|type|trait|mod|static|const|use)\s+(?:mut\s+)?)?(" + IDENT + r"|\{|\*)?")
def used_names(texts):
    p, me, fi = set(), set(), set()
    for m in texts:
        p |= set(re.findall(r"::\s*(" + IDENT + ")", m)); me |= set(re.findall(r"\.\s*(" + IDENT + r")\s*(?:::<[^>]*>)?\(", m))
        for u in re.findall(r"\buse\s+([^;]+);", m): p |= set(re.findall(IDENT, u))
        fi |= set(re.findall(r"\.\s*(" + IDENT + r")\b(?!\s*\()", m)) | set(re.findall(r"\b(" + IDENT + r")\s*:(?!:)", m))
        fi |= set(re.findall(r"[{,]\s*(?:ref\s+|mut\s+)*(" + IDENT + r")\s*(?=[,}])", m))
    return p, me, fi
def widen_visibility(core, app):
    """`pub(crate)` to `pub` for each core item whose name the upper crate uses in a
    way that could reach it, then for each type and import those items name. By name,
    so it widens somewhat too much; `--widen` adds what it missed."""
    p, me, fi = used_names([mask(read(f)) for f in app])
    text = {f: read(f) for f in core}; masked = {f: mask(s) for f, s in text.items()}
    items, by_name = [], collections.defaultdict(list)
    for f, m in masked.items():
        depth1 = f.count("/") == 1 or f.endswith("/mod.rs") and f.count("/") == 2
        for x in ITEM.finditer(m):
            if x[1] == "super" and (not depth1 or m[m.rfind("\n", 0, x.start()) + 1:x.start()].strip() == "" and m[m.rfind("\n", 0, x.start()) + 1] == " "): continue
            kind, name = x[3], x[4]
            # `const X` reads as a qualifier and a name, because of `const fn`.
            if kind is None: kind = "const" if re.search(r"\bconst\s*$", x[2]) else "field"
            e = m.find("\n", x.end()) if kind == "field" else item_end(m, x.end(3) if x[3] else x.start(4))
            body = m[x.start():e]
            sig = body.split("{")[0] if kind == "fn" else body if kind != "mod" else ""
            names = re.findall(IDENT, body)[2:] if kind == "use" else [name]
            it = dict(f=f, at=x.start(), kind=kind, names=names, sig=sig, method=kind == "fn" and bool(re.search(r"\(\s*(?:&\s*(?:'\w+\s+)?)?(?:mut\s+)?self\b", sig)))
            items.append(it)
            for n in names if kind != "use" else (): by_name[n].append(it)
    pick, todo = set(), []
    def take(i):
        if (i["f"], i["at"]) not in pick: pick.add((i["f"], i["at"])); todo.append(i)
    for i in items:
        hit = fi if i["kind"] == "field" else (me | p) if i["method"] else p
        if any(n in hit for n in i["names"]): take(i)
    stats["pub(crate) items the ui names"] = len(pick)
    while todo:
        i = todo.pop()
        for n in set(re.findall(r"\b[A-Z]\w*", i["sig"])) | (set(i["names"]) if i["kind"] == "use" else set()):
            for j in by_name.get(n, ()):
                if j["kind"] in ("struct", "enum", "union", "type", "trait") or i["kind"] == "use" and j["kind"] != "field": take(j)
    for f in {f for f, _ in pick}:
        s = text[f]
        for at in sorted((a for g, a in pick if g == f), reverse=True):
            s = s[:at] + re.sub(r"^pub\s*\((crate|super)\)", "pub", s[at:at + 40]) + s[at + 40:]
        write(f, s)
    stats["pub(crate) made pub"] = len(pick); stats["pub(crate) in core"] = len(items)

def open_seams(core, app):
    """Core's test-only items that the upper crate's unit tests use: offered under
    `test-support`. Only whole items; a branch inside a function is the patch's."""
    texts = [mask(read(f)) for f in app]; p, me, _ = used_names(texts); opened, test_defs = [], {}
    defn = re.compile(r"\s*(?:pub(?:\((\w+)\))?\s+)?(?:(?:async|unsafe|const)\s+)*(fn|struct|enum|mod|static|const|type|use|thread_local!)\s*(\w+)?")
    app_defs = set(re.findall(r"\b(?:fn|struct|enum|mod|static|const|type|trait)\s+(\w+)", "\n".join(texts)))
    # A name that shipped code defines too is taken to mean that definition.
    shipped = set()
    for f in core:
        m = mask(read(f)); last = 0
        for a, _, e in test_ranges(read(f), m) + [(len(m), 0, len(m))]:
            shipped |= set(re.findall(r"\b(?:fn|struct|enum|mod|static|const|type|trait)\s+(\w+)", m[last:a])); last = e
    for f in core:
        s = read(f); m = mask(s); edits = []
        for a, i, e in test_ranges(s, m):
            d = defn.match(m, i)
            if not d: continue
            name = d[3]
            if d[2] == "thread_local!": name = (re.search(r"pub(?:\(crate\))? static (\w+)", m[i:e]) or [None, None])[1]
            vis = m[i:e].lstrip().startswith("pub") or d[2] == "thread_local!"
            if not name or d[2] == "use" or name in shipped: continue
            if name != "tests": test_defs.setdefault(name, f)
            method = "self" in m[i:e].split("{")[0]
            if not vis or name == "tests" or name in app_defs or name not in ((me | p) if method else p): continue
            if f.endswith(("test_isolation.rs",)): continue
            opened.append((f, name, m[i:e])); edits.append((a, i, e))
        for a, i, e in reversed(edits):
            attr = s[a:i]
            new = re.sub(r"cfg\(\s*test\s*\)", f"cfg({SUPPORT})", attr)
            new = re.sub(r"(cfg\(\s*all\([^\]]*?)\btest\b", lambda x: x[1] + SUPPORT, new) if new == attr else new
            s = s[:a] + new + re.sub(r"\bpub\(crate\)", "pub", s[i:e]) + s[e:]
        if edits: write(f, s)
    for h in SHARED_HELPERS:
        f = f"src/{h}.rs"; write(f, re.sub(r"^pub\(crate\)", "pub", read(f), flags=re.M))
    names = {n for _, n, _ in opened}
    print("test seams opened under test-support:", ", ".join(f"{n} ({f})" for f, n, _ in opened))
    for f, n, body in opened:
        need = {x for x in re.findall(r"\b\w+\b", body) if x in test_defs and x not in names and x not in SHARED_HELPERS}
        need |= {"super::tests"} if re.search(r"super::tests", body) else set()
        if need: print(f"  {n} still needs test-only: {', '.join(sorted(need))}")
    stats["test seams opened"] = len(opened)

# --- 5. manifests and build script ---------------------------------------------
def sections(s):
    out = []; name = None; buf = []
    for line in s.splitlines(True):
        x = re.match(r"\[+([^\]]+(?:\][^\]]+)*)\]+\s*$", line)
        if x and not line.startswith(" "):
            # comments directly above a header belong to it
            k = len(buf)
            while k and buf[k - 1].startswith("#"): k -= 1
            out.append((name, buf[:k])); buf = buf[k:] + [line]; name = line.strip()
        else: buf.append(line)
    return out + [(name, buf)]
def dep_entries(lines):
    """[(dependency, its lines with the comment above it)] after a section header."""
    out, buf, depth = [], [], 0
    for line in lines:
        buf.append(line); code = "" if line.lstrip().startswith("#") else re.sub(r'"[^"]*"', '""', line)
        start = depth == 0 and re.match(r"([\w-]+)\s*=", code)
        if start: dep = start[1]
        depth += code.count("[") + code.count("{") - code.count("]") - code.count("}")
        if code.strip() and depth == 0: out.append((dep, "".join(buf))); buf = []
    return out, "".join(buf)
def uses(dep, texts):
    n = dep.replace("-", "_"); rx = re.compile(r"(?<![\w:.])(?:::)?" + n + r"\s*::|\b(?:use|extern crate)\s+(?:::)?" + n + r"\b")
    return any(rx.search(t) for t in texts)
def manifests(core, app):
    root_src = app + [f for f in git("ls-files", "src/main.rs", "src/bin", "tests", "examples", "build.rs").split() if f.endswith(".rs") and not f.startswith("tests/common/")]
    rt, ct = [mask(read(f)) for f in root_src], [mask(read(f)) for f in core]
    root, new = [], []
    for name, lines in sections(read("Cargo.toml")):
        body = "".join(lines)
        if name and "dependencies]" in name and name != "[build-dependencies]":
            hdr = next(k for k, l in enumerate(lines) if l.strip() == name)
            entries, tail = dep_entries(lines[hdr + 1:])
            r, c = [t for d, t in entries if uses(d, rt) or d.startswith(("dot-agent", "xtask"))], [t for d, t in entries if uses(d, ct)]
            for d, _ in entries:
                if not uses(d, rt) and not uses(d, ct) and not d.startswith(("dot-agent", "xtask")): r += [t for e, t in entries if e == d]; print(f"left alone: {name} {d}, which nothing in either crate uses")
            stats["dependencies only core keeps"] += len(entries) - len(r)
            if name == "[dependencies]":
                r.append(f"# Everything below the TUI and the CLI. Its library has this one's name, so log\n# targets, `RUST_LOG` filters and `scripts/rustc-gate.sh` read as before; hence the\n# rename.\n{CORE} = {{ package = \"{CORE_PKG}\", path = \"src\" }}\n")
                c.append("# For `test-support` alone.\ntempfile = { version = \"3\", optional = true }\n")
            if name == "[dev-dependencies]":
                r.append(f"{CORE} = {{ package = \"{CORE_PKG}\", path = \"src\", features = [\"test-support\"] }}\n")
                # Nothing names it: it is there for the tokio feature it turns on.
                c += ["# Turns on tokio's `test-util`, which the paused-clock tests need.\n" + t.lstrip("\n") for d, t in entries if d == "tokio-test"]
            pre = "".join(lines[:hdr + 1])
            if r: root.append(pre + "".join(r) + tail)
            if c: new.append(name + "\n" + re.sub(r'path = "', 'path = "../', "".join(c)) + "\n")
            continue
        if name == "[workspace]": body = once(body, '    ".",\n', '    ".",\n    # Issue #3123: the library below the TUI and the CLI, everything the daemon runs.\n    "src",\n', "Cargo.toml")
        if name == "[features]":
            body = once(body, 'e2e = ["dot-agent-deck-test-harness/e2e"]', f'e2e = ["{CORE}/e2e", "dot-agent-deck-test-harness/e2e"]', "Cargo.toml")
            body = once(body, "e2e-live = []", f'e2e-live = ["{CORE}/e2e-live"]', "Cargo.toml")
        if name == "[[example]]" and not any("[lib]" in r for r in root):
            root.append('# The TUI and the CLI. `src/lib.rs` is the core package\'s.\n[lib]\nname = "dot_agent_deck"\npath = "src/app/lib.rs"\n\n')
        root.append(body)
    write("Cargo.toml", "".join(root))
    x = re.search(r'^version = "([^"]+)"\nedition = "([^"]+)"', read("Cargo.toml"), re.M)
    write("src/Cargo.toml", f'''# Issue #3123: the library below the TUI and the CLI. The root package re-exports it.
[package]
name = "{CORE_PKG}"
version = "{x[1]}"
edition = "{x[2]}"
rust-version.workspace = true
publish = false
build = "build.rs"
# This directory also holds the root package's `main.rs`, `bin/` and `app/`.
autobins = false
autoexamples = false
autotests = false
autobenches = false

[lib]
name = "dot_agent_deck"
path = "lib.rs"

''' + "".join(new) + '''[build-dependencies]
semver = "1"

[features]
e2e = []
e2e-live = []
# What the root package's unit tests use of this crate's test code. Its
# dev-dependency turns this on, so the binary the integration tests run has it
# too: it may add items and must not change what existing code does.
test-support = ["dep:tempfile"]
''')
    lock(core)
def lock(core):
    s = read("Cargo.lock"); x = re.search(r'\[\[package\]\]\nname = "dot-agent-deck"\nversion = "([^"]+)"\ndependencies = \[\n(.*?)\n\]\n', s, re.S)
    listed = {re.match(r' "([^" ]+)', l)[1]: l for l in x[2].split("\n")}
    def want(f):
        out = set()
        for n, lines in sections(read(f)):
            if n and "dependencies]" in n:
                hdr = next(k for k, l in enumerate(lines) if l.strip() == n)
                out |= {CORE_PKG if d == CORE else d for d, _ in dep_entries(lines[hdr + 1:])[0]}
        return out
    listed[CORE_PKG] = f' "{CORE_PKG}",'
    def entry(name, f):
        miss = want(f) - set(listed)
        if miss: die("not in Cargo.lock's entry:", miss)
        return f'[[package]]\nname = "{name}"\nversion = "{x[1]}"\ndependencies = [\n' + "\n".join(listed[d] for d in sorted(want(f))) + "\n]\n"
    s = s[:x.start()] + entry("dot-agent-deck", "Cargo.toml") + "\n" + entry(CORE_PKG, "src/Cargo.toml") + s[x.end():]
    write("Cargo.lock", s)

def build_scripts():
    """The version half of build.rs in a file both build scripts compile."""
    s = read("build.rs"); m = mask(s)
    keep = {"embed_published_docs", "check_whats_new", "reserve_main_thread_stack", "main"}
    fns = [(item_start(s, m, x.start()), item_end(m, x.start()), x[1]) for x in re.finditer(r"^fn (\w+)", m, re.M)]
    a, b, _ = next(f for f in fns if f[2] == "main"); body = s[a:b]
    calls = "    let published = embed_published_docs();\n    check_whats_new(&published);\n    reserve_main_thread_stack();\n\n"
    if calls not in body: die("build.rs: main() changed shape")
    uses_at = re.search(r"^use build_version_resolve::\{.*?\};\n", s, re.S | re.M)
    shared = (f"//! Emits `DAD_VERSION`, `DAD_BUILD_ID` and `DAD_REPO_ROOT` for the crate being\n//! built. Compiled into the root package's build script and core's.\n\n"
              "use std::path::Path;\nuse std::process::Command;\n\n" + uses_at[0].replace("use build_version_resolve", "use crate::build_version_resolve")
              + "\n/// `root` is the repository root, which is not core's manifest directory.\n"
              + re.sub(r"^fn main\(\) \{", 'pub fn emit(root: &Path) {\n    emit_rustc_env("DAD_REPO_ROOT", &root.to_string_lossy());\n', body.replace(calls, ""), count=1, flags=re.M) + "\n"
              + "".join("\n" + re.sub(r"^fn emit_rerun_if_changed_path", "pub fn emit_rerun_if_changed_path", s[p:q], flags=re.M) + "\n" for p, q, n in fns if n not in keep))
    if re.search(r"\bPathBuf\b", mask(shared)): shared = shared.replace("use std::path::Path;", "use std::path::{Path, PathBuf};", 1)
    write("build_version_emit.rs", shared)
    for p, q, n in reversed(fns):
        if n == "main": s = s[:p] + "fn main() {\n" + calls.replace("stack();\n\n", "stack();\n") + '    build_version_emit::emit(Path::new(env!("CARGO_MANIFEST_DIR")));\n}' + s[q:]
        elif n not in keep: s = s[:p].rstrip("\n") + "\n\n" + s[q:].lstrip("\n")
    s = s.replace(uses_at[0], "use build_version_emit::emit_rerun_if_changed_path;\n").replace("use std::process::Command;\n", "")
    s = once(s, "mod build_version_resolve;\n", "mod build_version_resolve;\n// Issue #3123: the version variables, emitted by core's build script too.\nmod build_version_emit;\n", "build.rs")
    write("build.rs", s.rstrip("\n") + "\n")
    write("src/build.rs", '''//! Core's build script: the version variables, from the code the root package's
//! `build.rs` emits them with, so the two crates cannot disagree.

use std::path::Path;

#[path = "../build_version_emit.rs"]
mod build_version_emit;
#[allow(dead_code)]
#[path = "../build_version_resolve.rs"]
mod build_version_resolve;

fn main() {
    let core = Path::new(env!("CARGO_MANIFEST_DIR"));
    build_version_emit::emit(core.parent().expect("core sits in the repository root"));
}
''')

def compile_time_env(core):
    """Core's manifest directory is `src`, and its package name is not the command's."""
    for f in core + ["src/test_isolation.rs"]:
        s = read(f)
        if f == "src/page_libraries.rs":  # also compiled by packages without the variable
            t = s.replace('env!("CARGO_MANIFEST_DIR")', 'option_env!("DAD_REPO_ROOT").unwrap_or(env!("CARGO_MANIFEST_DIR"))')
        else: t = s.replace('env!("CARGO_MANIFEST_DIR")', 'env!("DAD_REPO_ROOT")')
        t = t.replace('env!("CARGO_PKG_NAME")', '"dot-agent-deck"')
        if t != s: stats["compile-time env! rewritten"] += s.count('env!("CARGO_MANIFEST_DIR")') + s.count('env!("CARGO_PKG_NAME")'); write(f, t)

# --- 6. checks -----------------------------------------------------------------
def tests_in(files):
    out = []
    for f in files:
        s = read(f); m = mask(s)
        for x in re.finditer(r"#\[(?:test|tokio::test)\b", m):
            y = re.compile(r"\bfn\s+(\w+)").search(m, x.end()); out.append(y[1])
    return out
def src_files(): return [f for f in subprocess.run(["git", "ls-files", "-co", "--exclude-standard", "src"], capture_output=True, text=True).stdout.split() if f.endswith(".rs") and os.path.exists(f)]
def use_paths(tree, head=()):
    """Every path of a `use` tree, as tuples of names."""
    tree = tree.strip(); out = []
    x = re.match(r"((?:\w+\s*::\s*)*)\{(.*)\}$", tree, re.S)
    if not x: return [head + tuple(re.findall(r"\w+|\*", re.sub(r"\bas\s+\w+", "", tree)))] if tree else []
    head += tuple(re.findall(r"\w+", x[1])); d = 0; part = ""
    for c in x[2] + ",":
        if c == "," and d == 0: out += use_paths(part, head); part = ""; continue
        d += (c == "{") - (c == "}"); part += c
    return out
def hidden_from_upper(core, app):
    """Core items the upper crate names by path that are not `pub`: a privacy error
    at the first build. Only items at the top level of a file's module."""
    defs = {}
    for f in core:
        mod = tuple(re.sub(r"^src/|(/mod)?\.rs$", "", f).split("/"))
        for x in re.finditer(r"^(pub(?:\([^)]*\))?\s+)?(?:(?:async|unsafe|const|extern \"C\")\s+)*?(?:fn|struct|enum|union|trait|type|const|static|mod)\s+(?:mut\s+)?(\w+)", mask(read(f)), re.M):
            defs.setdefault(mod + (x[2],), set()).add((x[1] or "private").strip())
    out = {}
    for f in app:
        m = mask(read(f)); paths = [tuple(re.findall(r"\w+", x)) for x in re.findall(r"\bcrate\s*::\s*(\w+(?:\s*::\s*\w+)+)", m)]
        for u in re.findall(r"\buse\s+crate\s*::\s*([^;]+);", m): paths += use_paths(u)
        for q in paths:
            for n in range(2, len(q) + 1):
                v = defs.get(q[:n])
                if v and "pub" not in v and q[0] != "test_isolation": out.setdefault("::".join(q[:n]), f)
    return out
def debug_only(core, app):
    """Core's `pub` items under `debug_assertions` without `test-support` that the
    upper crate names: its tests then do not compile in the release profile."""
    text = "\n".join(mask(read(f)) for f in app); out = []
    for f in core:
        s = read(f); m = mask(s)
        for x in re.finditer(r"#\[", m):
            e = match(m, x.end() - 1, "[", "]"); attr = s[x.start():e]
            if "debug_assertions" not in attr or "not(debug_assertions)" in attr or "test-support" in attr or "cfg_attr" in attr: continue
            d = re.compile(r"(?:\s*#\[[^\]]*\])*\s*pub(?:\([^)]*\))?\s+(?:(?:async|unsafe|const)\s+)*(?:fn|struct|enum|mod|static|const|type)\s+(\w+)").match(m, e)
            if d and re.search(r"\b" + d[1] + r"\b", text): out.append((d[1], f"{f}:{m.count(chr(10), 0, x.start()) + 1}"))
    return out

def check(by_hand=True):
    bad = 0; files = src_files()
    app = [f for f in files if f.startswith("src/app/")]
    core = [f for f in files if f not in app and f not in ("src/main.rs", "src/build.rs") and not f.startswith("src/bin/")]
    rx = re.compile(r"\bcrate\s*::\s*(?:(" + "|".join(MOVE) + r")\b|\{([^;]*)\}\s*;)")
    for f in core:
        s = read(f); m = mask(s)
        for x in rx.finditer(m):
            n = x[1] or next((w for w in re.findall(r"(?:^|,)\s*(\w+)", re.sub(r"\{[^{}]*\}", "", x[2])) if w in MOVE), None)
            if n: bad += 1
            if n and bad <= 40: print(f"CORE NAMES THE UPPER CRATE {f}:{m.count(chr(10), 0, x.start()) + 1}: {n}")
    for name, f in sorted(hidden_from_upper(core, app).items()): bad += 1; print(f"NOT PUB IN CORE {name}, which {f} names")
    for name, at in debug_only(core, app): bad += by_hand; print(f"DEBUG BUILDS ONLY {at}: {name}, which the upper crate names")
    for f in core + app:
        for x in re.finditer(r"""include(?:_str|_bytes)?!\(\s*"([^"]+)\"""", read(f)):
            if not os.path.exists(os.path.join(os.path.dirname(f), x[1])) and "$" not in x[1] and mask(read(f))[x.start():x.start() + 3] == "inc": bad += 1; print(f"MISSING INCLUDE {f}: {x[1]}")
    return bad, core, app

def widen_from_rustc(path):
    """rustc --error-format=json (cargo's --message-format=json): each privacy error
    names the definition in a secondary span; make that `pub(crate)` or private item pub."""
    where = set(); fields = set()
    for line in open(path):
        try: d = json.loads(line)
        except ValueError: continue
        d = d.get("message", d) if isinstance(d.get("message"), dict) else d
        if (d.get("code") or {}).get("code") not in ("E0603", "E0616", "E0624", "E0364", "E0365", "E0446", "private_interfaces", "E0451"): continue
        # These two name a field and its type, and never where the field is defined.
        fields |= set(re.findall(r"field `(\w+)` of (?:struct|union) `(?:\w+::)*(\w+)", d["message"])) | {
            (a, b) for b in re.findall(r"of (?:struct|union) `(?:\w+::)*(\w+)", d["message"]) for sp in d.get("spans", []) for a in re.findall(r"^field `(\w+)` is private", sp.get("label") or "")}
        for sp in d.get("spans", []) + [s for c in d.get("children", []) for s in c.get("spans", [])]:
            if sp["file_name"].startswith("src/") and not sp["file_name"].startswith("src/app/"): where.add((sp["file_name"], sp["line_start"]))
    for f in (src_files() if fields else ()):
        if f.startswith("src/app/"): continue
        m = mask(read(f))
        for field, ty in fields:
            for x in re.finditer(r"\b(?:struct|union)\s+" + ty + r"\b[^;{(]*\{", m):
                y = re.compile(r"^\s*pub\s*\([^)]*\)\s+" + field + r"\s*:", re.M).search(m, x.end(), match(m, x.end() - 1, "{", "}"))
                if y: where.add((f, m.count("\n", 0, m.index("pub", y.start())) + 1))
    n = 0
    for f, l in sorted(where):
        ls = read(f).split("\n"); new = re.sub(r"\bpub\s*\([^)]*\)", "pub", ls[l - 1], count=1)
        if new != ls[l - 1]: ls[l - 1] = new; write(f, "\n".join(ls)); n += 1; print(f"widened {f}:{l}")
    for field, ty in sorted(fields): print(f"named as private: field {field} of {ty}")
    print(n, "items made pub;", len(where) - n, "named places left as they were")

def main():
    args = sys.argv[1:]
    if args[:1] == ["--widen"]: return widen_from_rustc(args[1])
    if args[:1] == ["--check"]:
        bad, core, app = check(); print(bad, "problems;", len(core), "core files,", len(app), "upper files"); return sys.exit(bool(bad))
    if not os.path.exists("src/lib.rs"): die("run it from the repository root")
    if git("status", "--porcelain"): die("the tree is not clean")
    if os.path.exists("src/app"): die("already split")
    tracked = set(git("ls-files").split("\n")); all_rs = [f for f in tracked if f.startswith("src/") and f.endswith(".rs")]
    before = collections.Counter(tests_in([f for f in all_rs if f != "src/main.rs" and not f.startswith("src/bin/")]))
    files = moved_files(tracked)
    relocate()
    is_core = lambda f: f not in files and f != "src/main.rs" and not f.startswith("src/bin/")
    core = sorted({f for f in all_rs if is_core(f)} | {"src/key_bytes.rs", "src/self_upgrade/check.rs"})
    app = [f for f in files if f.endswith(".rs")]
    roots = set()
    for f in app + ["src/test_isolation.rs"]:
        m = mask(read(f)); roots |= set(re.findall(r"\bcrate\s*::\s*(\w+)", m))
        for u in re.findall(r"\buse\s+crate\s*::\s*\{([^;]*)\}\s*;", m): roots |= set(re.findall(IDENT, u))
    split_lib_rs(roots)
    compile_time_env([f for f in core if f != "src/test_isolation.rs"])
    open_seams([f for f in core if f != "src/lib.rs"], app + ["src/test_isolation.rs"])
    widen_visibility([f for f in core if f not in ("src/lib.rs", "src/test_isolation.rs")], app + ["src/test_isolation.rs"])
    manifests(core, app); build_scripts()
    for f in files:
        if f.endswith(".rs"):
            s = read(f); t = re.sub(r'(include(?:_str|_bytes)?!\(\s*")\.\./', r"\1../../", s)
            if t != s: write(f, t)
        os.makedirs(os.path.dirname(new_name(f)), exist_ok=True); git("mv", f, new_name(f))
    rewrite_paths(files)
    # `cargo fmt` compiles nothing; it also proves that every file still parses.
    def fmt():
        r = subprocess.run(["cargo", "fmt"], capture_output=True, text=True)
        if r.returncode: die("cargo fmt:\n" + r.stderr[:4000])
    fmt()
    if "--patch" in args:  # made against the formatted tree, which is the first commit
        r = subprocess.run(["git", "apply", args[args.index("--patch") + 1]], capture_output=True, text=True)
        if r.returncode: die("the hand-made patch does not apply:\n" + r.stderr)
        fmt()
    bad, core, app = check(by_hand="--patch" in args)  # the part by hand opens the debug-only ones
    after = collections.Counter(tests_in(core + app))
    if before != after: print("TESTS DIFFER lost:", dict(before - after), "gained:", dict(after - before)); bad += 1
    print("tests in src before and after:", before.total(), after.total(), "| core", len(tests_in(core)), "upper", len(tests_in(app)))
    for k, v in stats.items(): print(f"{k}: {v}")
    lines = lambda fs: sum(read(f).count("\n") for f in fs)
    print("lines: core", lines(core), "upper", lines(app), "| moved files", len(files))
    sys.exit(bool(bad))
if __name__ == "__main__": main()
