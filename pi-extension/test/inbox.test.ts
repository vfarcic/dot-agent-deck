/**
 * Tests the Pi extension's inbox glue against a stand-in watcher speaking the
 * deck's receipt protocol and a stand-in Pi with Pi 0.84.4's event contract
 * (PRD #1666). Pins named `pi_NNN` are run one at a time by the `inbox/pi/NNN`
 * wrappers in `src/orchestrator_ext.rs`.
 */
import assert from "node:assert/strict";
import childProcess from "node:child_process";
import { EventEmitter } from "node:events";
import { existsSync, readFileSync } from "node:fs";
import { registerHooks, stripTypeScriptTypes, syncBuiltinESMExports } from "node:module";
import { afterEach, beforeEach, mock, test } from "node:test";

// The generated receiver runs only an absolute path to an executable file.
process.env.DOT_AGENT_DECK_EXE = process.execPath;
delete process.env.DOT_AGENT_DECK_BIN;
// Pi resolves typebox from its own runtime. These tests need its schema
// builders only to register the unrelated tools, not to validate tool inputs.
const hooks = registerHooks({
	resolve(specifier, context, nextResolve) {
		if (specifier === "typebox") {
			return { url: "data:text/javascript,export const Type = new Proxy({}, {get:()=> (...args)=>({args})});", shortCircuit: true };
		}
		return nextResolve(specifier, context);
	},
});
const { default: extension, DOORBELL_REGISTER_WAIT_MS, INBOX_UNSEEN_RECHECK_MS, INBOX_VERSION } = await import("../src/index.ts");
/** Another released receipt version than this module's, as a reload that changes version finds it. */
const OTHER_VERSION = INBOX_VERSION + 1;
hooks.deregister();

type Handler = (event: any, ctx: any) => unknown;
type Ref = { id: string; a: number; e: number };
const PROCESS = Symbol.for("dot-agent-deck.pi-receiver");
const ID = "m-k3xzq2ab-173ce9ac54b742c9";
const ID2 = "m-k3xzq2ab-bbbbbbbb54b742c9";
const block = (id = ID) => `[dot-agent-deck message ${id} from the orchestrator]\nWrite a sentinel.\n[end of dot-agent-deck message ${id}]`;
const ref = (id = ID, a = 1, e = 1): Ref => ({ id, a, e });
const settle = async (rounds = 6) => {
	for (let i = 0; i < rounds; i++) await new Promise((resolve) => setImmediate(resolve));
};

/** A watcher as the receiver sees it: lines in on stdout, controls out on stdin. */
class Watcher extends EventEmitter {
	stdout = Object.assign(new EventEmitter(), { setEncoding: (_encoding: string) => this.stdout });
	pid: number;
	lines: any[] = [];
	ended = false;
	signals: string[] = [];
	exitCode: number | null = null;
	signalCode: string | null = null;
	/** Answer every `may` at once: `true` grants, `false` refuses, `undefined` leaves it unanswered. */
	grant: boolean | undefined = true;
	stdin = {
		writableEnded: false,
		destroyed: false,
		write: (line: string) => {
			const control = JSON.parse(String(line));
			this.lines.push(control);
			if (control.may && this.grant !== undefined) {
				const answer = this.grant;
				queueMicrotask(() => this.say({ grant: { q: control.may.q, ok: answer } }));
			}
			return true;
		},
		end: () => { this.ended = true; this.stdin.writableEnded = true; },
		on: () => this.stdin,
	};
	constructor(pid: number) { super(); this.pid = pid; }
	kill(signal = "SIGTERM") { this.signals.push(signal); return true; }
	say(reply: unknown) { this.stdout.emit("data", Buffer.from(JSON.stringify(reply) + "\n")); }
	register(rx = 7, extra: Record<string, unknown> = {}) { this.say({ registered: { rx, keepalive_ms: 1000 }, ...extra }); }
	hand(...refs: Ref[]) { this.say({ messages: refs.map((r, i) => ({ ...r, d: i + 1, text: block(r.id) })) }); }
	exit(code: number | null = 1) { this.exitCode = code; this.emit("exit", code, null); }
	/** The controls of `kind` the receiver wrote. */
	sent(kind: string): any[] { return this.lines.filter((l) => kind in l).map((l) => l[kind]); }
	/** The refs every control of `kind` carried, flattened. */
	refs(kind: string): Ref[] { return this.sent(kind).flat().map((r: Ref) => ({ id: r.id, a: r.a, e: r.e })); }
}

let spawned: { bin: string; argv: string[]; options: any; child: Watcher }[];
beforeEach(() => {
	freshProcess();
	mock.method(childProcess, "spawn", (bin: string, argv: string[], options: any) => {
		const child = new Watcher(41000 + spawned.length);
		if (argv.includes("wait")) {
			spawned.push({ bin, argv, options, child });
		} else {
			// A report the CLI is spawned for (a turn's reply on stdin)
			// finishes, as the real CLI does.
			setImmediate(() => child.emit("close", 0, null));
		}
		return child;
	});
	syncBuiltinESMExports();
});
afterEach(() => {
	const proc = (globalThis as any)[PROCESS];
	if (proc) proc.disposed = true;
	mock.restoreAll();
	syncBuiltinESMExports();
});

/** One extension instance on a stand-in Pi. */
function instance(load = extension) {
	const handlers = new Map<string, Handler>();
	const sends: { text: string; options: any }[] = [];
	const execs: string[][] = [];
	const ctx: any = { cwd: "/scratch/pi-inbox", signal: undefined, isIdle: () => true, hasPendingMessages: () => false };
	/** When set, Pi runs the `input` gate inside `sendUserMessage`, as it does for an idle agent. */
	let gateInline = false;
	const gated: unknown[] = [];
	const pi: any = {
		registerTool() {},
		on(name: string, handler: Handler) { handlers.set(name, handler); },
		exec: async (_bin: string, argv: string[]) => { execs.push(argv); return { code: 0, stdout: "", stderr: "", killed: false }; },
		sendUserMessage(text: string, options: any) {
			sends.push({ text, options });
			if (gateInline) void Promise.resolve(handlers.get("input")!({ text, source: "extension" }, ctx)).then((a: unknown) => gated.push(a));
			return undefined;
		},
	};
	load(pi);
	const emit = async (name: string, event: any = {}) => handlers.get(name)?.(event, ctx);
	/** Run the gate on the hand-over `i` sent, as Pi's `input` hooks would. */
	const gate = (i = sends.length - 1) => emit("input", { text: sends[i].text, source: "extension" }) as Promise<any>;
	/** The user message carrying `ids` started: their commit. */
	const start = (...ids: string[]) => emit("message_start", { message: { role: "user", content: [{ type: "text", text: ids.map(block).join("\n\n") }] } });
	return { handlers, sends, execs, ctx, pi, emit, gate, start, gated, inline: (on: boolean) => { gateInline = on; } };
}

/**
 * While `during` runs, `pi` reads a run active with something queued behind
 * it, so a hand-over that passes the gate then is seen waiting in Pi's queue
 * (`watchQueue`) and the next one is handed over behind it, as Pi admits a
 * second hand-over only once the first is decided (`pi_036`).
 */
async function behindRun(pi: ReturnType<typeof instance>, during: () => Promise<unknown>) {
	const { isIdle, hasPendingMessages } = pi.ctx;
	pi.ctx.isIdle = () => false;
	pi.ctx.hasPendingMessages = () => true;
	try {
		await during();
		await settle();
	} finally {
		pi.ctx.isIdle = isIdle;
		pi.ctx.hasPendingMessages = hasPendingMessages;
	}
}

/** The watcher the process's receiver is running now. */
const watcher = () => {
	const found = spawned.slice().reverse().find((s) => s.argv.includes("wait"));
	assert.ok(found, "the receiver runs an inbox wait --stream watcher");
	return found.child;
};

/** Forget the process's receiver, as a new Pi process would start without one. */
function freshProcess() {
	const old = (globalThis as any)[PROCESS];
	if (old) { old.disposed = true; for (const t of old.rechecks?.values() ?? []) clearTimeout(t); }
	delete (globalThis as any)[PROCESS];
	spawned = [];
}

/** A new Pi process's first session, whose watcher registered. */
async function started(reason = "startup") {
	freshProcess();
	const pi = instance();
	await pi.emit("session_start", { reason });
	const child = watcher();
	child.register();
	await settle();
	return { pi, child };
}

/// Scenario: Pi's first session starts the receiver's watcher on the receipt stream at the deck's adapter integration, and a respawned watcher registers as resumed. A doorbell fetch names that integration and the receiver it is for.
test("pi_005 the watcher and the doorbell fetch declare the receipt integration", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { pi, child } = await started();
	assert.deepEqual(spawned[0].argv, ["inbox", "wait", "--agent", "pi", "--stream", "--adapter-integration", "3"]);
	assert.equal(spawned[0].options.stdio[0], "pipe", "EOF must end an orphaned watcher");
	child.exit(1);
	t.mock.timers.tick(1000);
	assert.deepEqual(spawned[1].argv, ["inbox", "wait", "--agent", "pi", "--stream", "--adapter-integration", "3", "--resumed"]);
	watcher().register(9);
	await settle();
	pi.pi.exec = async (_bin: string, argv: string[]) => { pi.execs.push(argv); return { code: 0, stdout: JSON.stringify({ messages: [] }), stderr: "", killed: false }; };
	await pi.emit("input", { text: `dot-agent-deck: message ${ID} waiting, run: dot-agent-deck inbox fetch`, source: "interactive" });
	assert.deepEqual(pi.execs.find((argv) => argv[1] === "fetch"), ["inbox", "fetch", "--json", "--doorbell", ID, "--adapter-integration", "3", "--rx", "9"]);
});

/// Scenario: The deck hands one attempt to Pi's receiver, then the same attempt again, then a marked repeat of it. Pi gets one follow-up for the attempt and one for the repeat, each behind the deck's approval.
test("pi_007 a repeated hand-out is sent once, and a marked repeat is its own attempt", async () => {
	const { pi, child } = await started();
	child.hand(ref());
	await settle();
	child.hand(ref());
	await settle();
	assert.equal(pi.sends.length, 1, "the same attempt is handed to Pi once");
	assert.deepEqual(pi.sends[0].options, { deliverAs: "followUp" });
	assert.ok(pi.sends[0].text.includes(block()));
	assert.deepEqual(child.refs("may"), [ref()], "asked once, before the call");
	child.hand(ref(ID, 1, 2));
	await settle();
	child.hand(ref(ID, 1, 2));
	await settle();
	assert.equal(pi.sends.length, 2, "the marked repeat is its own attempt, sent once");
});

/// Scenario: The deck hands Pi's receiver a press marked verbatim (issue #2620): the user's text alone, starting with a slash. Pi gets exactly that text as a follow-up user message behind the hand-over tag, with no framing, and the gate passes it untagged. When Pi starts the user message carrying that text, the attempt is reported committed and nothing is left held.
test("pi_037 a press marked verbatim is the user's text and commits when Pi starts it", async () => {
	const { pi, child } = await started();
	const text = "/review the PR\nand say what you found";
	child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	assert.equal(pi.sends.length, 1, "handed to Pi once");
	assert.deepEqual(pi.sends[0].options, { deliverAs: "followUp" });
	assert.ok(pi.sends[0].text.endsWith(`]\n${text}`), "exactly the user's text after the hand-over tag");
	assert.ok(!pi.sends[0].text.includes("dot-agent-deck message"), "no framing");
	const passed = await pi.gate();
	assert.deepEqual(passed, { action: "transform", text }, "the gate hands Pi the text alone");
	await pi.emit("message_start", { message: { role: "user", content: [{ type: "text", text }] } });
	assert.deepEqual(child.refs("committed"), [ref()], "the user message is the press's hand-over");
	assert.deepEqual(child.sent("possess").at(-1).held, [], "nothing is left held");
});

/// Scenario: The deck hands Pi's receiver a press marked verbatim, and an assistant message with the same text, then a user message with other text, start. Neither commits the press: only a user message whose text is the press's does.
test("pi_037 only a user message with the press's text commits it", async () => {
	const { pi, child } = await started();
	const text = "Keep the file";
	child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	await pi.gate();
	await pi.emit("message_start", { message: { role: "assistant", content: [{ type: "text", text }] } });
	await pi.emit("message_start", { message: { role: "user", content: [{ type: "text", text: "Delete the file" }] } });
	assert.deepEqual(child.refs("committed"), [], "neither is the press's hand-over");
	await pi.emit("message_start", { message: { role: "user", content: [{ type: "text", text }] } });
	assert.deepEqual(child.refs("committed"), [ref()]);
});

/// Scenario: A native press passes the deck's tagged gate and waits in another input handler. An independent equal-text human turn completes first; it must not report the still-paused press committed, including when that press is later consumed by the other handler.
test("typed_015 an equal-text human turn after the tagged gate cannot commit the paused native press", async (t) => {
	for (const nativeOutcome of ["handled", "start"] as const) {
		await t.test(nativeOutcome, async () => {
			const { pi, child } = await started();
			const text = "Keep the file";
			let release!: () => void;
			const held = new Promise<void>((resolve) => { release = resolve; });
			let pastGate!: () => void;
			const atGate = new Promise<void>((resolve) => { pastGate = resolve; });
			const startedTurns: string[] = [];
			// Pi awaits input handlers independently for each concurrent prompt.
			// This second handler holds only the native invocation, after the deck's gate.
			const submit = async (input: string, source: string) => {
				const answer: any = await pi.emit("input", { text: input, source });
				if (answer?.action === "handled") return;
				const prompt = answer?.action === "transform" ? answer.text : input;
				if (source === "extension") {
					assert.equal(prompt, text, "the tagged gate passed exactly the native text");
					pastGate();
					await held;
					if (nativeOutcome === "handled") return;
				}
				startedTurns.push(source);
				await pi.emit("before_agent_start", { prompt });
				await pi.emit("agent_start");
				await pi.emit("message_start", { message: { role: "user", content: [{ type: "text", text: prompt }] } });
				await pi.emit("agent_settled");
			};
			child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
			await settle();
			assert.equal(pi.sends.length, 1);
			const native = submit(pi.sends[0].text, "extension");
			await atGate;
			try {
				await submit(text, "interactive");
				await settle();
				assert.deepEqual(startedTurns, ["interactive"], "only the independent human turn started");
				assert.deepEqual(child.refs("committed"), [], "an equal-text human turn after the tagged gate must not commit a native press still paused in another input handler");
			} finally {
				release();
				await native;
			}
			if (nativeOutcome === "handled") assert.deepEqual(child.refs("committed"), [], "a consumed native submission never committed");
			// Without a per-submission identity, leaving the native turn unconfirmed is valid.
			else assert.ok(child.refs("committed").length <= 1, "its own start may commit it once");
		});
	}
});

/// Scenario: A process runs the actual pre-fix v5 extension and receiver from bb8bac93, and a native press passes its tagged gate. Reloading the current extension must replace that receiver, so a whitespace-distinct human message cannot acknowledge the held press.
test("typed_015 reload replaces the actual pre-fix receiver before matching human text", async () => {
	// Archive source rather than reading git at runtime: CI can use a shallow checkout.
	const archived = new URL("./fixtures/inbox-v5/index.ts.txt", import.meta.url);
	const source = readFileSync(archived, "utf8").replace(/from "\.\/([^\"]+)"/g, (_match, name: string) => {
		const url = name === "inbox-receiver.js"
			? new URL("./fixtures/inbox-v5/inbox-receiver.js", import.meta.url)
			: new URL(`../src/${name}`, import.meta.url);
		return `from ${JSON.stringify(archivedImport(name, url))}`;
	});
	const types = registerHooks({ resolve(specifier, context, next) {
		if (specifier === "typebox") return { url: "data:text/javascript,export const Type = new Proxy({}, {get:()=> (...args)=>({args})});", shortCircuit: true };
		return next(specifier, context);
	} });
	let previous: typeof extension;
	try {
		previous = (await import(`data:text/javascript;base64,${Buffer.from(stripTypeScriptTypes(source)).toString("base64")}`)).default;
	} finally { types.deregister(); }
	freshProcess();
	const oldPi = instance(previous);
	await oldPi.emit("session_start", { reason: "startup" });
	const oldWatcher = watcher();
	oldWatcher.register();
	await settle();
	const text = "Keep the file";
	oldWatcher.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	assert.deepEqual(await oldPi.gate(), { action: "transform", text });
	const old = (globalThis as any)[PROCESS];
	assert.deepEqual(old.receiver.verbatimIds(`  ${text}  `), [ID], "the actual old receiver still trims text");
	await oldPi.emit("session_shutdown", { reason: "reload" });
	const next = instance();
	const start = next.emit("session_start", { reason: "reload" });
	await settle();
	// A replacement awaits the old watcher's drain; a same-version reload keeps it.
	if (oldWatcher.ended) oldWatcher.exit(0);
	await start;
	const currentWatcher = watcher();
	if (currentWatcher !== oldWatcher) {
		currentWatcher.register(8, { resume: [ref()] });
		await settle();
	}
	await next.emit("message_start", { message: { role: "user", content: [{ type: "text", text: `  ${text}  ` }] } });
	assert.deepEqual(currentWatcher.refs("committed"), [], "reload must activate the exact-text matcher; whitespace-distinct human text cannot commit the native press");
	assert.notEqual((globalThis as any)[PROCESS].receiver, old.receiver, "reload must replace the pre-fix receiver");
	assert.equal(oldWatcher.ended, true, "the pre-fix watcher is drained");
});

/**
 * Pi's `prompt` for one submission from this extension's `input` hook on: a
 * later `input` handler may pause it (`hold`), then consume it (`later`
 * returns `undefined`) or change its text, as another extension's handler or
 * a prompt template does; otherwise its run starts and settles.
 */
async function piSubmit(
	pi: ReturnType<typeof instance>,
	input: string,
	source: string,
	{ hold, later }: { hold?: Promise<void>; later?: (text: string) => string | undefined } = {},
): Promise<"handled" | "consumed" | "started"> {
	const answer: any = await pi.emit("input", { text: input, source });
	if (answer?.action === "handled") return "handled";
	let prompt: string | undefined = answer?.action === "transform" ? answer.text : input;
	if (hold) await hold;
	if (later) prompt = later(prompt!);
	if (prompt === undefined) return "consumed";
	await pi.emit("before_agent_start", { prompt });
	await pi.emit("agent_start");
	await pi.emit("message_start", { message: { role: "user", content: [{ type: "text", text: prompt }] } });
	await pi.emit("agent_settled");
	return "started";
}

/** A pause a test releases: `held` resolves once `release` is called. */
function pause() {
	let release!: () => void;
	const held = new Promise<void>((resolve) => { release = resolve; });
	return { held, release };
}

/**
 * Ruling 8's outcome for a press whose start cannot be proved: never reported
 * committed (delivered), never reported not handed (which the deck answers by
 * handing it out again), released from possession (the deck then holds it
 * uncertain and repeats nothing), and submitted to Pi once.
 */
function unproven(child: Watcher, pi: ReturnType<typeof instance>, press = ref()) {
	assert.deepEqual(child.refs("committed"), [], "no evidence that the press's own submission started, so it is not delivered");
	assert.deepEqual(child.refs("not_handed"), [], "a press past its gate is never reported not handed, so the deck does not hand it out again");
	const held = child.sent("possess").at(-1)?.held ?? [];
	assert.ok(!held.some((h: Ref) => h.id === press.id && h.a === press.a && h.e === press.e), "released: uncertain at the deck, which never repeats a native press");
	assert.equal(pi.sends.length, 1, "submitted to Pi once");
}

/// Scenario: A native press passes the deck's tagged gate and is paused in a later input handler. A person submits the same text, which starts and settles first; then the press's own submission starts. Neither user message commits the press, and it is released for the deck to hold uncertain, with no second submission (audit A5-1, ruling 8).
test("typed_015 a rival's settle then the native start leaves the press unconfirmed, not repeated", async () => {
	const { pi, child } = await started();
	const text = "Keep the file";
	child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	const gate = pause();
	const native = piSubmit(pi, pi.sends[0].text, "extension", { hold: gate.held });
	await settle();
	assert.equal(await piSubmit(pi, text, "interactive"), "started");
	await settle();
	assert.deepEqual(child.refs("committed"), [], "the person's equal-text turn does not commit the press");
	gate.release();
	assert.equal(await native, "started");
	await settle();
	unproven(child, pi);
});

/// Scenario: A native press with text S passes its tagged gate and is paused in a later input handler. A person submits other text T, which a later handler turns into S, and that user message starts; the paused press is then consumed or starts. No user message commits the press, and it is released, never repeated (audit A5-2, ruling 8).
test("typed_015 a later handler turning other text into the press's does not deliver it", async (t) => {
	for (const nativeOutcome of ["consumed", "started"] as const) {
		await t.test(nativeOutcome, async () => {
			const { pi, child } = await started();
			const text = "Keep the file";
			child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
			await settle();
			const gate = pause();
			const native = piSubmit(pi, pi.sends[0].text, "extension", {
				hold: gate.held,
				later: (prompt) => (nativeOutcome === "consumed" ? undefined : prompt),
			});
			await settle();
			assert.equal(await piSubmit(pi, "Do something else", "interactive", { later: () => text }), "started");
			await settle();
			assert.deepEqual(child.refs("committed"), [], "the transformed person's message is not the press's");
			gate.release();
			assert.equal(await native, nativeOutcome);
			await settle();
			unproven(child, pi);
		});
	}
});

/// Scenario: A person's input with the press's text reaches the deck's input hook and a later handler consumes it, so it never starts. A native press with that text then passes its gate and starts its own turn: it is not reported delivered, since the consumed input could still have been the message, and it is released, never repeated. After that run settles, a second press with nothing else in flight commits (audit A5-2, ruling 8).
test("typed_015 a consumed human input in flight leaves the next press unconfirmed, and only that one", async () => {
	const { pi, child } = await started();
	const text = "Keep the file";
	assert.equal(await piSubmit(pi, text, "interactive", { later: () => undefined }), "consumed");
	child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	assert.equal(await piSubmit(pi, pi.sends[0].text, "extension"), "started");
	await settle();
	unproven(child, pi);
	child.say({ messages: [{ ...ref(ID2), d: 2, text: "Second press", verbatim: true }] });
	await settle();
	assert.equal(pi.sends.length, 2);
	assert.equal(await piSubmit(pi, pi.sends[1].text, "extension"), "started");
	await settle();
	assert.deepEqual(child.refs("committed"), [ref(ID2)], "with nothing else in flight, the press's own start is proof");
});

/// Scenario: A native press with text S passes its tagged gate and is paused. A person types a prompt-template command that Pi expands to S after the input hooks, and that user message starts first. The press is not reported delivered by it and is released, never repeated (audit A5-2, ruling 8).
test("typed_015 a prompt template expanding to the press's text does not deliver it", async () => {
	const { pi, child } = await started();
	const text = "Review the open pull requests and summarise them";
	child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	const gate = pause();
	const native = piSubmit(pi, pi.sends[0].text, "extension", { hold: gate.held });
	await settle();
	assert.equal(await piSubmit(pi, "/prs", "interactive", { later: (typed) => (typed === "/prs" ? text : typed) }), "started");
	await settle();
	assert.deepEqual(child.refs("committed"), [], "the expanded template is not the press");
	gate.release();
	await native;
	await settle();
	unproven(child, pi);
});

/// Scenario: A process runs the actual v5 extension and receiver, a native press passes its tagged gate, and a person submits the same text, which has not started. The current extension reloads in its place and carries the press over; the person's message then starts and settles. It does not commit the carried press, whose provenance the old version did not track, and the press is released, never repeated (audit A5-3, ruling 8).
test("typed_015 a press carried from the v5 receiver never commits by its text", async () => {
	const archived = new URL("./fixtures/inbox-v5/index.ts.txt", import.meta.url);
	const source = readFileSync(archived, "utf8").replace(/from "\.\/([^\"]+)"/g, (_match, name: string) => {
		const url = name === "inbox-receiver.js"
			? new URL("./fixtures/inbox-v5/inbox-receiver.js", import.meta.url)
			: new URL(`../src/${name}`, import.meta.url);
		return `from ${JSON.stringify(archivedImport(name, url))}`;
	});
	const types = registerHooks({ resolve(specifier, context, next) {
		if (specifier === "typebox") return { url: "data:text/javascript,export const Type = new Proxy({}, {get:()=> (...args)=>({args})});", shortCircuit: true };
		return next(specifier, context);
	} });
	let previous: typeof extension;
	try {
		previous = (await import(`data:text/javascript;base64,${Buffer.from(stripTypeScriptTypes(source)).toString("base64")}`)).default;
	} finally { types.deregister(); }
	freshProcess();
	const oldPi = instance(previous);
	await oldPi.emit("session_start", { reason: "startup" });
	const oldWatcher = watcher();
	oldWatcher.register();
	await settle();
	const text = "Keep the file";
	oldWatcher.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	assert.deepEqual(await oldPi.gate(), { action: "transform", text }, "the press passed the v5 gate");
	await oldPi.emit("input", { text, source: "interactive" });
	await oldPi.emit("session_shutdown", { reason: "reload" });
	const next = instance();
	const start = next.emit("session_start", { reason: "reload" });
	await settle();
	if (oldWatcher.ended) oldWatcher.exit(0);
	await start;
	const currentWatcher = watcher();
	assert.notEqual(currentWatcher, oldWatcher, "the v5 receiver was replaced");
	currentWatcher.register(8, { resume: [ref()] });
	await settle();
	await next.emit("before_agent_start", { prompt: text });
	await next.emit("agent_start");
	await next.emit("message_start", { message: { role: "user", content: [{ type: "text", text }] } });
	await next.emit("agent_settled");
	await settle();
	unproven(currentWatcher, oldPi);
	assert.equal(next.sends.length, 0, "the successor does not submit the carried press again");
});

/**
 * What an archived extension's import of `name`, resolved to `url`, loads.
 * PRD #2875 removed the turn-reply exports the archived extensions still
 * import from today's `orchestrator.ts` (`createTurnReplyTracker`,
 * `execWithStdin`), so that module is wrapped with stand-ins: a tracker with
 * no reply to take, so the archived reporter never reaches `execWithStdin`.
 */
function archivedImport(name: string, url: URL): string {
	if (name !== "orchestrator.ts" || !url.href.includes("/src/")) {
		return url.href;
	}
	const shim = `export * from ${JSON.stringify(url.href)};
export function createTurnReplyTracker() { return { observe() {}, take() { return undefined; } }; }
export function execWithStdin() { return Promise.reject(new Error("retired by PRD #2875")); }`;
	return `data:text/javascript;base64,${Buffer.from(shim).toString("base64")}`;
}

/**
 * The default export of an archived earlier version of `index.ts` under
 * `fixtures/<dir>/`, loaded as Pi loads an extension. Its `./` imports resolve
 * to that fixture's own copy where it has one, else to `../src/`, unchanged
 * since that version.
 */
async function archivedExtension(dir: string): Promise<typeof extension> {
	// Archive source rather than reading git at runtime: CI can use a shallow checkout.
	const source = readFileSync(new URL(`./fixtures/${dir}/index.ts.txt`, import.meta.url), "utf8").replace(/from "\.\/([^\"]+)"/g, (_match, name: string) => {
		const own = new URL(`./fixtures/${dir}/${name}`, import.meta.url);
		const url = existsSync(own) ? own : new URL(`../src/${name}`, import.meta.url);
		return `from ${JSON.stringify(archivedImport(name, url))}`;
	});
	const types = registerHooks({ resolve(specifier, context, next) {
		if (specifier === "typebox") return { url: "data:text/javascript,export const Type = new Proxy({}, {get:()=> (...args)=>({args})});", shortCircuit: true };
		return next(specifier, context);
	} });
	try {
		return (await import(`data:text/javascript;base64,${Buffer.from(stripTypeScriptTypes(source)).toString("base64")}`)).default;
	} finally { types.deregister(); }
}

/**
 * Ruling 8's outcome for a press `press` with text `text` whose start cannot
 * be proved, while other messages also went to Pi: no watcher in `watchers`
 * reports it committed or not handed, and it was submitted to Pi once across
 * the instances `pis`.
 */
function neverDelivered(watchers: Watcher[], pis: ReturnType<typeof instance>[], text: string, press = ref()) {
	const same = (r: Ref) => r.id === press.id && r.a === press.a && r.e === press.e;
	for (const w of watchers) {
		assert.ok(!w.refs("committed").some(same), "no evidence that the press's own submission started, so it is not delivered");
		assert.ok(!w.refs("not_handed").some(same), "a press past its gate is never reported not handed, so the deck does not hand it out again");
	}
	const submitted = pis.flatMap((pi) => pi.sends).filter((send) => send.text.endsWith(`]\n${text}`)).length;
	assert.equal(submitted, 1, "submitted to Pi once, never again on its own");
}

/// Scenario: A process runs the actual v5 extension and receiver, a native press passes its tagged gate and waits in a later handler, and a person submits the same text. The current extension reloads in its place, and the person's message starts while the old watcher is still draining, before the successor's receiver exists. Neither that message nor the press's own later start reports the press delivered, and it is never submitted again (audit A6-1, ruling 8).
test("typed_015 a rival starting while the actual v5 receiver drains does not deliver the carried press", async () => {
	const previous = await archivedExtension("inbox-v5");
	freshProcess();
	const oldPi = instance(previous);
	await oldPi.emit("session_start", { reason: "startup" });
	const oldWatcher = watcher();
	oldWatcher.register();
	await settle();
	const text = "Keep the file";
	oldWatcher.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	assert.deepEqual(await oldPi.gate(), { action: "transform", text }, "the press passed the v5 gate");
	await oldPi.emit("input", { text, source: "interactive" });
	await oldPi.emit("session_shutdown", { reason: "reload" });
	const next = instance();
	const start = next.emit("session_start", { reason: "reload" });
	await settle();
	assert.equal(oldWatcher.ended, true, "the v5 watcher is draining");
	// The person's turn starts in the drain window: the successor witnesses it against the outgoing process.
	await next.emit("agent_start");
	await next.emit("message_start", { message: { role: "user", content: [{ type: "text", text }] } });
	oldWatcher.exit(0);
	await start;
	const currentWatcher = watcher();
	assert.notEqual(currentWatcher, oldWatcher, "the v5 receiver was replaced");
	currentWatcher.register(8, { resume: [ref()] });
	await settle();
	await next.emit("agent_settled");
	await settle();
	neverDelivered([oldWatcher, currentWatcher], [oldPi, next], text);
	// The press's own submission then starts: still not proof, since the person's could have been it.
	await next.emit("before_agent_start", { prompt: text });
	await next.emit("agent_start");
	await next.emit("message_start", { message: { role: "user", content: [{ type: "text", text }] } });
	await next.emit("agent_settled");
	await settle();
	unproven(currentWatcher, oldPi);
	assert.deepEqual(oldWatcher.refs("committed"), [], "nothing was committed against the draining receiver");
	assert.equal(next.sends.length, 0, "the successor does not submit the carried press again");
});

/// Scenario: A native press with text S passes its tagged gate and stalls in a later handler. An ordinary deck message pushed next waits until the deck's 30-second admission check reads Pi idle, then passes its own gate; a later handler rewrites it to S and it starts. The press, then consumed or started, is never reported delivered and never submitted again (audit A6-2, ruling 8).
test("typed_015 an ordinary pushed message rewritten to the press's text does not deliver it", async (t) => {
	for (const nativeOutcome of ["consumed", "started"] as const) {
		await t.test(nativeOutcome, async (t) => {
			t.mock.timers.enable({ apis: ["setTimeout"] });
			const { pi, child } = await started();
			const text = "Keep the file";
			child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
			await settle();
			const gate = pause();
			const native = piSubmit(pi, pi.sends[0].text, "extension", {
				hold: gate.held,
				later: (prompt) => (nativeOutcome === "consumed" ? undefined : prompt),
			});
			await settle();
			child.hand(ref(ID2));
			await settle();
			assert.equal(pi.sends.length, 1, "the ordinary message waits behind the press Pi has not started");
			t.mock.timers.tick(INBOX_UNSEEN_RECHECK_MS);
			await settle();
			assert.equal(pi.sends.length, 2, "the admission check read Pi idle and handed the ordinary message over");
			assert.equal(await piSubmit(pi, pi.sends[1].text, "extension", { later: () => text }), "started");
			await settle();
			neverDelivered([child], [pi], text);
			gate.release();
			assert.equal(await native, nativeOutcome);
			await settle();
			neverDelivered([child], [pi], text);
		});
	}
});

/// Scenario: A native press with text S passes its tagged gate and waits in a later handler. A person submits a doorbell line for an ordinary deck message, which is fetched and passes the gate in place; a later handler rewrites it to S and it starts. The press, then consumed or started, is never reported delivered and never submitted again (audit A6-2, ruling 8).
test("typed_015 an ordinary doorbell-fetched message rewritten to the press's text does not deliver it", async (t) => {
	for (const nativeOutcome of ["consumed", "started"] as const) {
		await t.test(nativeOutcome, async () => {
			const { pi, child } = await started();
			const text = "Keep the file";
			child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
			await settle();
			const gate = pause();
			const native = piSubmit(pi, pi.sends[0].text, "extension", {
				hold: gate.held,
				later: (prompt) => (nativeOutcome === "consumed" ? undefined : prompt),
			});
			await settle();
			pi.pi.exec = async (_bin: string, argv: string[]) => {
				pi.execs.push(argv);
				const messages = argv[1] === "fetch" ? [{ ...ref(ID2), d: 2, text: block(ID2) }] : [];
				return { code: 0, stdout: JSON.stringify({ messages }), stderr: "", killed: false };
			};
			const line = `dot-agent-deck: message ${ID2} waiting, run: dot-agent-deck inbox fetch`;
			assert.equal(await piSubmit(pi, line, "interactive", { later: () => text }), "started");
			assert.deepEqual(child.refs("handed").at(-1), ref(ID2), "the doorbell fetched the ordinary message and passed it in place");
			await settle();
			neverDelivered([child], [pi], text);
			gate.release();
			assert.equal(await native, nativeOutcome);
			await settle();
			neverDelivered([child], [pi], text);
		});
	}
});

/// Scenario: A native press with text S passes its tagged gate and waits in a later handler. A separate submission — a person's paste, or another extension's — carries a top-level deck opener naming the press's inbox id, and it starts while the press is paused; the press is then consumed or starts. That opener is not the press's start: the press is never reported delivered and never submitted again (audit A7-1, ruling 8).
test("typed_015 a rival's block naming a paused native press is not its start", async (t) => {
	for (const nativeOutcome of ["consumed", "started"] as const) {
		await t.test(nativeOutcome, async () => {
			const { pi, child } = await started();
			const text = "Keep the file";
			child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
			await settle();
			const gate = pause();
			const native = piSubmit(pi, pi.sends[0].text, "extension", {
				hold: gate.held,
				later: (prompt) => (nativeOutcome === "consumed" ? undefined : prompt),
			});
			await settle();
			try {
				assert.equal(await piSubmit(pi, block(), "interactive"), "started");
				await settle();
				assert.deepEqual(child.refs("committed"), [], "a block naming the press's id in another submission is not the press's start");
			} finally {
				gate.release();
				assert.equal(await native, nativeOutcome);
			}
			await settle();
			neverDelivered([child], [pi], text);
		});
	}
});

/// Scenario: A native press with text S is handed to Pi but has not reached the deck's tagged gate. A separate submission carrying a top-level deck opener naming the press's inbox id starts and settles first, while the press waits in Pi's queue. That opener does not report the press delivered; the press then reaches its gate, and is either consumed by a later handler (never delivered, never submitted again) or starts uncontested and is confirmed by its own start, once (audit A7-1, ruling 8).
test("typed_015 a rival's block naming a native press before its gate is not its start", async (t) => {
	for (const nativeOutcome of ["consumed", "started"] as const) {
		await t.test(nativeOutcome, async () => {
			const { pi, child } = await started();
			const text = "Keep the file";
			child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
			await settle();
			assert.equal(pi.sends.length, 1, "the press is handed to Pi");
			const { hasPendingMessages } = pi.ctx;
			pi.ctx.hasPendingMessages = () => true;
			try {
				assert.equal(await piSubmit(pi, block(), "interactive"), "started");
				await settle();
			} finally {
				pi.ctx.hasPendingMessages = hasPendingMessages;
			}
			assert.deepEqual(child.refs("committed"), [], "a block naming the press's id in another submission is not the press's start");
			assert.deepEqual(child.refs("not_handed"), [], "the press is still on its way to Pi");
			const outcome = await piSubmit(pi, pi.sends[0].text, "extension", {
				later: (prompt) => (nativeOutcome === "consumed" ? undefined : prompt),
			});
			assert.equal(outcome, nativeOutcome);
			await settle();
			if (nativeOutcome === "consumed") {
				neverDelivered([child], [pi], text);
			} else {
				assert.deepEqual(child.refs("committed"), [ref()], "the press's own uncontested start confirms it, once");
				assert.equal(pi.sends.length, 1, "submitted to Pi once");
			}
		});
	}
});

/// Scenario: A process runs the actual v5 extension and receiver, whose record of a press past its gate does not say the press is verbatim, and a native press passes its tagged gate. The current extension reloads in its place; a separate submission carrying a top-level deck opener naming the press's inbox id starts while the old watcher drains, or after the replacement. That opener does not report the carried press delivered, and the press is never submitted again (audit A7-1, ruling 8).
test("typed_015 a rival's block naming a press carried from the v5 receiver is not its start", async (t) => {
	const previous = await archivedExtension("inbox-v5");
	for (const when of ["while the receiver drains", "after the replacement"] as const) {
		await t.test(when, async () => {
			freshProcess();
			const oldPi = instance(previous);
			await oldPi.emit("session_start", { reason: "startup" });
			const oldWatcher = watcher();
			oldWatcher.register();
			await settle();
			const text = "Keep the file";
			oldWatcher.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
			await settle();
			assert.deepEqual(await oldPi.gate(), { action: "transform", text }, "the press passed the v5 gate");
			await oldPi.emit("session_shutdown", { reason: "reload" });
			const next = instance();
			const start = next.emit("session_start", { reason: "reload" });
			await settle();
			assert.equal(oldWatcher.ended, true, "the v5 watcher is draining");
			const rival = async () => {
				await next.emit("agent_start");
				await next.emit("message_start", { message: { role: "user", content: [{ type: "text", text: block() }] } });
			};
			if (when === "while the receiver drains") await rival();
			oldWatcher.exit(0);
			await start;
			const currentWatcher = watcher();
			assert.notEqual(currentWatcher, oldWatcher, "the v5 receiver was replaced");
			currentWatcher.register(8, { resume: [ref()] });
			await settle();
			if (when === "after the replacement") await rival();
			await next.emit("agent_settled");
			await settle();
			neverDelivered([oldWatcher, currentWatcher], [oldPi, next], text);
			assert.equal(next.sends.length, 0, "the successor does not submit the carried press again");
		});
	}
});

/// Scenario: An ordinary (non-verbatim) deck message is handed to Pi, and the user message carrying its block starts, once after the message passed the deck's gate and once while it was still on its way to the gate. Either way that block acknowledges it: the message is reported committed, once, and submitted once (the control for audit A7-1).
test("typed_015 an ordinary deck message is still acknowledged by its own block", async (t) => {
	for (const when of ["past its gate", "before its gate"] as const) {
		await t.test(when, async () => {
			const { pi, child } = await started();
			child.hand(ref());
			await settle();
			assert.equal(pi.sends.length, 1);
			if (when === "past its gate") {
				const passed = await pi.gate();
				assert.equal(passed?.action, "transform", "the gate passes the ordinary message");
			}
			await pi.start(ID);
			await settle();
			assert.deepEqual(child.refs("committed"), [ref()], "its own block acknowledges an ordinary message");
			assert.equal(pi.sends.length, 1, "submitted once");
		});
	}
});

/// Scenario: A process runs the actual v6 extension, and a person's input with text S reaches the deck's input hook (or reaches the reloading session while the old watcher drains) and waits in a later handler. The current extension reloads in its place with no run in between; a native press with text S then passes its gate and waits, and the person's message starts. The press, then consumed or started, is never reported delivered and never submitted again; once that run settles with nothing else in flight, a second press is confirmed delivered (audit A6-3, ruling 8).
test("typed_015 a person's input carried across a v6 reload does not deliver a later press", async (t) => {
	const previous = await archivedExtension("inbox-v6");
	for (const when of ["before the reload", "while the receiver drains"] as const) {
		for (const nativeOutcome of ["consumed", "started"] as const) {
			await t.test(`${when}, ${nativeOutcome}`, async () => {
				freshProcess();
				const oldPi = instance(previous);
				await oldPi.emit("session_start", { reason: "startup" });
				const oldWatcher = watcher();
				oldWatcher.register();
				await settle();
				const text = "Keep the file";
				if (when === "before the reload") {
					await oldPi.emit("input", { text, source: "interactive" });
					assert.deepEqual((globalThis as any)[PROCESS].rivals, [text], "the v6 process remembers the person's input");
				}
				await oldPi.emit("session_shutdown", { reason: "reload" });
				const next = instance();
				const start = next.emit("session_start", { reason: "reload" });
				await settle();
				assert.equal(oldWatcher.ended, true, "the v6 watcher is draining");
				if (when === "while the receiver drains") {
					await next.emit("input", { text, source: "interactive" });
				}
				oldWatcher.exit(0);
				await start;
				const currentWatcher = watcher();
				assert.notEqual(currentWatcher, oldWatcher, "the v6 receiver was replaced");
				currentWatcher.register(8);
				await settle();
				currentWatcher.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
				await settle();
				assert.equal(next.sends.length, 1, "the press is handed to the successor");
				const gate = pause();
				const native = piSubmit(next, next.sends[0].text, "extension", {
					hold: gate.held,
					later: (prompt) => (nativeOutcome === "consumed" ? undefined : prompt),
				});
				await settle();
				// The person's submission, in flight since before the press's gate, starts now.
				await next.emit("before_agent_start", { prompt: text });
				await next.emit("agent_start");
				await next.emit("message_start", { message: { role: "user", content: [{ type: "text", text }] } });
				await next.emit("agent_settled");
				await settle();
				neverDelivered([currentWatcher], [next], text);
				gate.release();
				assert.equal(await native, nativeOutcome);
				await settle();
				unproven(currentWatcher, next);
				// Control: nothing is in flight any more, so the next press's own start is proof again.
				currentWatcher.say({ messages: [{ ...ref(ID2), d: 2, text: "Second press", verbatim: true }] });
				await settle();
				assert.equal(next.sends.length, 2);
				assert.equal(await piSubmit(next, next.sends[1].text, "extension"), "started");
				await settle();
				assert.deepEqual(currentWatcher.refs("committed"), [ref(ID2)], "with nothing else in flight, the press's own start is proof");
			});
		}
	}
});

/// Scenario: Pi sits idle with nothing else submitted, and the deck hands it a native press. The press passes its tagged gate and starts its own turn, and it is reported delivered with nothing left held: the conservative rule leaves an uncontested press confirmed (ruling 8 control).
test("typed_015 an uncontested press in an idle session is still confirmed delivered", async () => {
	const { pi, child } = await started();
	const text = "Keep the file";
	child.say({ messages: [{ ...ref(), d: 1, text, verbatim: true }] });
	await settle();
	assert.equal(await piSubmit(pi, pi.sends[0].text, "extension"), "started");
	await settle();
	assert.deepEqual(child.refs("committed"), [ref()], "its own start, with nothing else in flight, is proof");
	assert.deepEqual(child.sent("possess").at(-1).held, [], "nothing is left held");
	assert.equal(pi.sends.length, 1, "submitted to Pi once");
});

/// Scenario: Pi starts on a deck message, and the deck then hands the same attempt out again and a marked repeat of it, as it does when the commit has not reached it. Pi runs the message once: neither is sent to Pi or asks for an approval, each is reported committed, and nothing is left held.
test("pi_007 an attempt of a message Pi already committed is reported committed, not sent again", async () => {
	const { pi, child } = await started();
	child.hand(ref());
	await settle();
	await pi.gate();
	await pi.start(ID);
	assert.deepEqual(child.refs("committed"), [ref()], "precondition: the first attempt committed");
	child.hand(ref());
	await settle();
	child.hand(ref(ID, 1, 2));
	await settle();
	assert.equal(pi.sends.length, 1, "Pi runs the message once");
	assert.deepEqual(child.refs("may"), [ref()], "no approval is asked for the replay or the repeat");
	assert.deepEqual(child.refs("committed"), [ref(), ref(), ref(ID, 1, 2)], "each is reported committed");
	assert.deepEqual(child.sent("possess").at(-1).held, [], "nothing is left held");
});

/// Scenario: Pi is handed a deck message and it passes the gate; the deck then hands out a marked repeat of it, whose approval is still being asked for when Pi starts on the first attempt. The deck then approves the repeat, as it can before it reads the commit. Pi runs the message once: the repeat is reported committed instead of being sent, nothing is reported not handed, and nothing is left held.
test("pi_007 a repeat waiting on its approval when the original commits is reported committed, not sent", async () => {
	const { pi, child } = await started();
	child.hand(ref());
	await settle();
	await pi.gate();
	child.grant = undefined;
	child.hand(ref(ID, 1, 2));
	await settle();
	assert.deepEqual(child.refs("may"), [ref(), ref(ID, 1, 2)], "precondition: the repeat's approval is outstanding");
	await pi.start(ID);
	assert.deepEqual(child.refs("committed"), [ref()], "precondition: the first attempt committed");
	child.say({ grant: { q: child.sent("may").at(-1).q, ok: true } });
	await settle();
	assert.equal(pi.sends.length, 1, "Pi runs the message once");
	assert.deepEqual(child.refs("committed"), [ref(), ref(ID, 1, 2)], "the repeat is reported committed");
	assert.deepEqual(child.refs("not_handed"), [], "nothing is reported not handed");
	assert.deepEqual(child.sent("possess").at(-1).held, [], "nothing is left held");
});

/// Scenario: An attempt is submitted to Pi but no gate has seen it when the session is replaced by /new. The successor submits the same attempt again behind a fresh approval; the first submission's tag is consumed at either instance's gate, and the attempt passes a gate once.
test("pi_007 a submission no gate saw is submitted again to a /new successor, and passes one gate", async () => {
	const { pi, child } = await started();
	child.hand(ref());
	await settle();
	const first = pi.sends[0].text;
	await pi.emit("session_shutdown", { reason: "new" });
	const next = instance();
	await next.emit("session_start", { reason: "new" });
	await settle();
	assert.equal(pi.sends.length + next.sends.length, 2, "two sendUserMessage calls for one attempt");
	assert.equal(next.sends.length, 1);
	assert.deepEqual(child.refs("may"), [ref(), ref()], "each behind its own approval");
	assert.deepEqual(await pi.emit("input", { text: first, source: "extension" }), { action: "handled" });
	assert.deepEqual(await next.emit("input", { text: first, source: "extension" }), { action: "handled" });
	assert.equal((await next.gate()).action, "transform");
	assert.deepEqual(child.refs("handed"), [ref()], "one hand-over past a gate");
	assert.deepEqual(child.refs("not_handed"), []);
});

/// Scenario: Hand-overs reach the gate after the deck revoked the attempt, after the watcher restarted, after the approval went stale, and twice. Each is consumed rather than passed to the model; the restarted and stale ones are reported not handed, and a revoked one is not reported a second time.
test("pi_008 the gate consumes refused hand-overs and reports not handed after revoking", async (t) => {
	// Revoked before the gate: the receiver answered revoked_ack.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		child.say({ revoke: [ref()] });
		assert.deepEqual(child.refs("revoked_ack"), [ref()]);
		assert.deepEqual(await pi.gate(), { action: "handled" });
		assert.deepEqual(child.refs("not_handed"), [], "the revoke's answer stands alone");
	}
	// The watcher restarted between the call and the gate (a rebind).
	{
		t.mock.timers.enable({ apis: ["setTimeout"] });
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		child.exit(1);
		t.mock.timers.tick(1000);
		const next = watcher();
		next.register(8, { resume: [ref()] });
		await settle();
		assert.deepEqual(await pi.gate(), { action: "handled" });
		assert.deepEqual(next.refs("not_handed"), [ref()]);
		assert.deepEqual(await pi.gate(), { action: "handled" }, "a duplicate input is consumed too");
		assert.deepEqual(next.refs("not_handed"), [ref()], "once");
		t.mock.timers.reset();
	}
	// A stale approval (older than the deck's retirement bound).
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		const now = performance.now();
		const clock = mock.method(performance, "now", () => now + 60_000);
		assert.deepEqual(await pi.gate(), { action: "handled" });
		clock.mock.restore();
		assert.deepEqual(child.refs("not_handed"), [ref()]);
	}
	// Passed once; the same hand-over again is consumed.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		assert.equal((await pi.gate()).action, "transform");
		assert.deepEqual(await pi.gate(), { action: "handled" });
		assert.deepEqual(child.refs("handed"), [ref()]);
		assert.deepEqual(child.refs("not_handed"), []);
	}
});

/// Scenario: A gate whose check throws consumes the hand-over instead of passing the tagged text to the model, and a user message carrying our block that reached Pi around the gate commits the attempt.
test("pi_009 the gate fails closed and our opener without our tag commits", async () => {
	const { pi, child } = await started();
	child.hand(ref());
	await settle();
	const proc = (globalThis as any)[PROCESS];
	const calling = proc.receiver.calling;
	proc.receiver.calling = () => { throw new Error("broken gate"); };
	assert.deepEqual(await pi.gate(), { action: "handled" }, "a throwing gate consumes");
	proc.receiver.calling = calling;
	child.hand(ref(ID2));
	await settle();
	await pi.start(ID2);
	assert.deepEqual(child.refs("committed"), [ref(ID2)], "content that reached Pi around the gate commits");
});

/// Scenario: A hand-over is sent but Pi's gate never sees it. A revoke is answered revoked_ack and the late gate arrival is consumed; with no revoke, once Pi is idle with nothing queued the recheck reports it not handed, and a repeated revoke gets the same answer with no second not handed.
test("pi_010 a sent attempt the gate never saw", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		child.say({ revoke: [ref()] });
		child.say({ revoke: [ref()] });
		assert.deepEqual(child.refs("revoked_ack"), [ref(), ref()]);
		assert.deepEqual(await pi.gate(), { action: "handled" });
		t.mock.timers.tick(INBOX_UNSEEN_RECHECK_MS);
		assert.deepEqual(child.refs("not_handed"), []);
	}
	{
		const { pi, child } = await started();
		pi.ctx.isIdle = () => false;
		child.hand(ref());
		await settle();
		t.mock.timers.tick(INBOX_UNSEEN_RECHECK_MS);
		assert.deepEqual(child.refs("not_handed"), [], "Pi busy: it may still reach the gate");
		pi.ctx.isIdle = () => true;
		t.mock.timers.tick(INBOX_UNSEEN_RECHECK_MS);
		assert.deepEqual(child.refs("not_handed"), [ref()]);
		assert.deepEqual(await pi.gate(), { action: "handled" }, "its late arrival is consumed");
		child.say({ revoke: [ref()] });
		child.say({ revoke: [ref()] });
		assert.deepEqual(child.refs("not_handed"), [ref()], "no second not handed");
	}
});

/// Scenario: Attempts pass the gate and then a revoke, Pi's refusal pattern, an Escape and a settle in preflight arrive. A revoke is answered already_handed; the refusal and the Escape release the attempt lost, never not handed; a settle while it is still in preflight leaves it held.
test("pi_011 after the gate: already handed, lost on positive settle evidence, held in preflight", async () => {
	// Revoke after the gate.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		await pi.gate();
		child.say({ revoke: [ref()] });
		assert.deepEqual(child.refs("already_handed"), [ref()]);
	}
	// Refusal: before_agent_start saw it, a settle while another run is active, then one with none.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		await pi.gate();
		await pi.emit("before_agent_start", { prompt: block() });
		pi.ctx.signal = new AbortController().signal;
		await pi.emit("agent_settled", {});
		assert.deepEqual(child.sent("possess").at(-1).held, [ref()], "still held while the other run is active");
		pi.ctx.signal = undefined;
		pi.ctx.hasPendingMessages = () => true;
		await pi.emit("agent_settled", {});
		assert.deepEqual(child.sent("possess").at(-1).held, [], "released lost");
		assert.deepEqual(child.refs("not_handed"), [], "never not handed");
		child.say({ revoke: [ref()] });
		assert.deepEqual(child.refs("already_handed"), [ref()], "still possibly handed");
	}
	// Escape: a run started after it passed, and Pi settles idle with nothing queued.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		await pi.gate();
		await pi.emit("agent_start", {});
		await pi.emit("agent_settled", {});
		assert.deepEqual(child.sent("possess").at(-1).held, []);
		assert.deepEqual(child.refs("not_handed"), []);
	}
	// A settle while it is in preflight: no run started since it passed.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		await pi.gate();
		await pi.emit("agent_settled", {});
		assert.deepEqual(child.sent("possess").at(-1).held, [ref()]);
	}
});

/// Scenario: A deck message is handed to Pi while a tool runs, passes the gate and waits in Pi's queue behind that run. One Escape takes it out of the queue into the editor and aborts the tool — after the next macrotask, or before it, while Pi's own queueing has run only in microtasks — and the run settles with nothing queued and no start for the message: it is released lost, never not handed. A follow-up still queued at the settle stays held, and so does one whose run ended before Pi could queue it, which goes on to a preflight of its own.
test("pi_011 a busy follow-up Escape takes out of the queue is released lost at the settle", async () => {
	for (const escaped of ["escape", "escape-before-macrotask", "still-queued", "run-ended-first"]) {
		const { pi, child } = await started();
		let queue = 0;
		pi.ctx.hasPendingMessages = () => queue > 0;
		// A run with a tool active, as Pi 0.84.4 reports it.
		pi.ctx.isIdle = () => false;
		pi.ctx.signal = new AbortController().signal;
		await pi.emit("before_agent_start", { prompt: "run the gated tool" });
		await pi.emit("agent_start", {});
		await pi.emit("tool_execution_start", { toolCallId: "t1", toolName: "bash", args: { command: "sleep 600" } });
		child.hand(ref());
		await settle();
		await pi.gate();
		if (escaped === "run-ended-first") {
			// The run settles before Pi looks: the hand-over goes to a preflight.
			pi.ctx.isIdle = () => true;
			pi.ctx.signal = undefined;
		} else {
			queue = 1;
		}
		if (escaped === "escape-before-macrotask") {
			// Pi queued in microtasks; the Escape's terminal input runs
			// before any timer the gate scheduled.
			for (let i = 0; i < 10; i++) await null;
			queue = 0;
		}
		await new Promise((resolve) => setTimeout(resolve, 0));
		if (escaped === "escape") {
			// Escape: the queue goes to the editor, then the tool is aborted.
			queue = 0;
		}
		await pi.emit("tool_execution_end", { toolCallId: "t1", toolName: "bash", isError: true, result: { content: [{ type: "text", text: "Command aborted" }] } });
		pi.ctx.isIdle = () => true;
		pi.ctx.signal = undefined;
		await pi.emit("agent_settled", {});
		if (escaped.startsWith("escape")) {
			assert.deepEqual(child.sent("possess").at(-1).held, [], `${escaped}: released lost`);
			assert.deepEqual(child.refs("not_handed"), [], "never not handed");
			child.say({ revoke: [ref()] });
			assert.deepEqual(child.refs("already_handed"), [ref()], "possibly handed");
		} else {
			assert.deepEqual(child.sent("possess").at(-1).held, [ref()], `${escaped}: still held`);
			assert.deepEqual(child.refs("not_handed"), []);
		}
	}
});

/// Scenario: Two attempts of one message pass the gate, and the first is released lost before the user message carrying the message starts. The start commits both, the released one included; a revoke that races the commit's publication is answered already handed.
test("pi_012 message_start commits every called attempt of the id", async () => {
	const { pi, child } = await started();
	child.hand(ref(ID, 1, 1));
	await settle();
	await pi.gate();
	await pi.emit("agent_start", {});
	await pi.emit("agent_settled", {});
	child.hand(ref(ID, 1, 2));
	await settle();
	await pi.gate();
	await pi.start(ID);
	assert.deepEqual(child.refs("committed"), [ref(ID, 1, 1), ref(ID, 1, 2)]);
	child.say({ revoke: [ref(ID, 1, 2)] });
	assert.deepEqual(child.refs("already_handed"), [ref(ID, 1, 2)]);
});

/// Scenario: Two messages pass the gate, and the user message that starts carries the first, whose trusted body quotes the second's whole block. Only the first commits; the second commits when its own message starts.
test("pi_012 an opener quoted inside another block commits only that block's attempt", async () => {
	const { pi, child } = await started();
	child.hand(ref(ID), ref(ID2));
	await settle();
	await behindRun(pi, () => pi.gate(0));
	await pi.gate(1);
	const quoting = `[dot-agent-deck message ${ID} from the orchestrator]\nForward this to the worker:\n${block(ID2)}\n[end of dot-agent-deck message ${ID}]`;
	await pi.emit("message_start", { message: { role: "user", content: [{ type: "text", text: quoting }] } });
	assert.deepEqual(child.refs("committed"), [ref(ID)], "the quoted opener names no block of its own");
	await pi.start(ID2);
	assert.deepEqual(child.refs("committed"), [ref(ID), ref(ID2)]);
});

/// Scenario: The receiver's possession snapshots number themselves, carry the contiguous watermark, and list a handed attempt until its commit, the gate's pass included; a keepalive brings a fresh snapshot.
test("pi_013 snapshots hold an attempt until its commit", async () => {
	const { pi, child } = await started();
	child.hand(ref());
	await settle();
	await pi.gate();
	const after = child.sent("possess").at(-1);
	assert.deepEqual(after.held, [ref()], "passing the gate does not drop possession");
	assert.equal(after.seen, 1);
	const count = child.sent("possess").length;
	child.say({ keepalive: true });
	assert.equal(child.sent("possess").length, count + 1);
	assert.ok(child.sent("possess").at(-1).seq > after.seq);
	await pi.start(ID);
	assert.deepEqual(child.sent("possess").at(-1).held, []);
});

/// Scenario: A session shuts down and a new one starts in the same Pi process. The watcher's stdin stays open, it is not killed, and the new session does not register a second watcher; it is handed the next message.
test("pi_014 a session replacement keeps the one watcher", async () => {
	const { pi, child } = await started();
	await pi.emit("session_shutdown", { reason: "new" });
	assert.equal(child.ended, false, "session_shutdown leaves the watcher's stdin open");
	assert.deepEqual(child.signals, [], "and does not signal it");
	const next = instance();
	await next.emit("session_start", { reason: "new" });
	assert.equal(spawned.length, 1, "no second registration");
	child.hand(ref());
	await settle();
	assert.equal(next.sends.length, 1);
	assert.equal(pi.sends.length, 0);
});

/// Scenario: The watcher dies with one attempt held and another reported committed while no watcher ran. The respawn answers both resumes retained and the replacement publishes the commit; a commit of a Cancelled attempt is sent again only while the deck lists it correctable, across two respawns.
test("pi_015 respawn: resumes retained, reports republished, correctable re-sent", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { pi, child } = await started();
	child.hand(ref(ID, 1, 1), ref(ID2, 1, 1));
	await settle();
	pi.gate(0);
	await settle();
	child.exit(1);
	await pi.start(ID);
	t.mock.timers.tick(1000);
	const second = watcher();
	second.register(8, { resume: [ref(ID, 1, 1), ref(ID2, 1, 1)] });
	assert.deepEqual(second.sent("resume_answers").flat().map((a: any) => a.answer), ["retained", "retained"]);
	assert.deepEqual(second.refs("committed"), [ref(ID, 1, 1)], "published by the replacement");
	for (const n of [9, 10]) {
		second.exit(1);
		t.mock.timers.tick(30000);
		const next = watcher();
		next.register(n, { correctable: [ref(ID, 1, 1)] });
		assert.deepEqual(next.refs("committed"), [ref(ID, 1, 1)], `re-sent under correctable to watcher ${n}`);
	}
	const last = watcher();
	last.exit(1);
	t.mock.timers.tick(30000);
	watcher().register(11);
	assert.deepEqual(watcher().refs("committed"), [], "not without correctable");
});

/// Scenario: A doorbell line is submitted while the watcher is registered, is recalled, arrives just before the watcher registers, and arrives with no registration at all. Registered, or registering within the wait, it is fetched to this receiver and transformed in place; recalled, it is consumed; unregistered past the wait, it is consumed and the mail stays queued.
test("pi_016 doorbell: fetched to the receiver and transformed in place", async (t) => {
	const line = `dot-agent-deck: message ${ID} waiting, run: dot-agent-deck inbox fetch`;
	{
		const { pi, child } = await started();
		pi.pi.exec = async (_bin: string, argv: string[]) => {
			pi.execs.push(argv);
			const messages = argv[1] === "fetch" ? [{ ...ref(), d: 1, text: block() }] : [];
			return { code: 0, stdout: JSON.stringify({ messages }), stderr: "", killed: false };
		};
		const answer: any = await pi.emit("input", { text: line, source: "interactive" });
		assert.equal(answer.action, "transform");
		assert.ok(answer.text.includes(block()));
		assert.deepEqual(child.refs("handed"), [ref()]);
		assert.equal(pi.sends.length, 0, "transformed in place, not sent again");
		await pi.start(ID);
		assert.deepEqual(child.refs("committed"), [ref()]);
	}
	{
		const { pi } = await started();
		pi.pi.exec = async () => ({ code: 0, stdout: JSON.stringify({ messages: [] }), stderr: "", killed: false });
		assert.deepEqual(await pi.emit("input", { text: line, source: "interactive" }), { action: "handled" });
	}
	{
		// Registration arrives during the wait: then it is fetched.
		freshProcess();
		const pi = instance();
		pi.pi.exec = async (_bin: string, argv: string[]) => {
			pi.execs.push(argv);
			const messages = argv[1] === "fetch" ? [{ ...ref(), d: 1, text: block() }] : [];
			return { code: 0, stdout: JSON.stringify({ messages }), stderr: "", killed: false };
		};
		await pi.emit("session_start", { reason: "startup" });
		const answer = pi.emit("input", { text: line, source: "interactive" });
		await settle();
		watcher().register(5);
		assert.equal(((await answer) as any).action, "transform");
		assert.ok(pi.execs.some((argv) => argv[1] === "fetch" && argv.at(-1) === "5"));
	}
	{
		t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
		freshProcess();
		const pi = instance();
		await pi.emit("session_start", { reason: "startup" });
		const answer = pi.emit("input", { text: line, source: "interactive" });
		for (let waited = 0; waited <= DOORBELL_REGISTER_WAIT_MS; waited += 100) {
			await settle(2);
			t.mock.timers.tick(100);
		}
		assert.deepEqual(await answer, { action: "handled" });
		assert.ok(!pi.execs.some((argv) => argv[1] === "fetch"), "nothing fetched: the mail stays queued");
	}
});

/// Scenario: Doorbell lines naming the deck by an absolute path, by a quoted path with a space and by an older deck's bare name are each submitted to Pi; each is fetched and transformed in place. A line whose command is two words is left for the model.
test("pi_016 doorbell: the command word is the deck's path, or an older deck's bare name", async () => {
	for (const word of ["/opt/deck/dot-agent-deck", "'/Users/me/My Apps/dot-agent-deck'", `C:/"Users/Jo O'Hara/DOT Deck/dot-agent-deck.exe"`, "dot-agent-deck"]) {
		const { pi } = await started();
		pi.pi.exec = async (_bin: string, argv: string[]) => {
			pi.execs.push(argv);
			const messages = argv[1] === "fetch" ? [{ ...ref(), d: 1, text: block() }] : [];
			return { code: 0, stdout: JSON.stringify({ messages }), stderr: "", killed: false };
		};
		const line = `dot-agent-deck: message ${ID} waiting, run: ${word} inbox fetch`;
		const answer: any = await pi.emit("input", { text: line, source: "interactive" });
		assert.equal(answer.action, "transform", word);
		assert.ok(answer.text.includes(block()), word);
	}
	const { pi } = await started();
	pi.pi.exec = async (_bin: string, argv: string[]) => {
		pi.execs.push(argv);
		return { code: 0, stdout: JSON.stringify({ messages: [] }), stderr: "", killed: false };
	};
	const typed = `dot-agent-deck: message ${ID} waiting, run: please run inbox fetch`;
	const answer: any = await pi.emit("input", { text: typed, source: "interactive" });
	assert.notEqual(answer?.action, "transform");
	assert.notDeepEqual(answer, { action: "handled" });
	assert.ok(!pi.execs.some((argv) => argv[1] === "fetch"), "a two-word command is not a doorbell");
});

/// Scenario: A doorbell line names two messages, each of whose fetches takes most of the receiver's approval window (900 ms, at a 100 ms keepalive). The fetches run at once, so the approval is still fresh when they return and the line is transformed into both.
test("pi_016 a doorbell's fetches together stay within its approval", async () => {
	const { pi, child } = await started();
	child.say({ registered: { rx: 7, keepalive_ms: 100 } });
	await settle();
	pi.pi.exec = async (_bin: string, argv: string[]) => {
		pi.execs.push(argv);
		if (argv[1] !== "fetch") return { code: 0, stdout: "", stderr: "", killed: false };
		await new Promise((resolve) => setTimeout(resolve, 600));
		const id = argv[argv.indexOf("--doorbell") + 1];
		return { code: 0, stdout: JSON.stringify({ messages: [{ ...ref(id), d: id === ID ? 1 : 2, text: block(id) }] }), stderr: "", killed: false };
	};
	const doorbell = (id: string) => `dot-agent-deck: message ${id} waiting, run: dot-agent-deck inbox fetch`;
	const answer: any = await pi.emit("input", { text: doorbell(ID) + "\n" + doorbell(ID2), source: "interactive" });
	assert.equal(answer.action, "transform", "the approval went stale across the fetches");
	assert.deepEqual(child.refs("handed"), [ref(ID), ref(ID2)]);
	assert.deepEqual(child.refs("not_handed"), []);
});

/// Scenario: Pi's session shuts down for /new with one attempt past the gate and uncommitted and another sent but unseen. The first is released lost and stays possibly handed; the second goes uncalled to the successor; a commit the outgoing session made while the watcher restarted is still published after the swap.
test("pi_024 a /new swap releases called-uncommitted attempts lost", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { pi, child } = await started();
	child.hand(ref(ID, 1, 1), ref(ID2, 1, 1));
	await settle();
	await behindRun(pi, () => pi.gate(0));
	child.exit(1);
	await pi.start(ID2);
	await pi.emit("session_shutdown", { reason: "new" });
	assert.deepEqual(child.refs("not_handed"), []);
	const next = instance();
	await next.emit("session_start", { reason: "new" });
	t.mock.timers.tick(1000);
	const second = watcher();
	second.register(8, { resume: [ref(ID, 1, 1), ref(ID2, 1, 1)] });
	await settle();
	assert.deepEqual(second.refs("committed"), [ref(ID2, 1, 1)], "the outgoing session's commit is published");
	assert.deepEqual(second.sent("possess").at(-1).held, [], "the called attempt was released lost");
	second.say({ revoke: [ref(ID, 1, 1)] });
	assert.deepEqual(second.refs("already_handed"), [ref(ID, 1, 1)]);
	assert.equal(next.sends.length, 0, "a released attempt is not handed to the successor");
});

/// Scenario: Each of /new, resume, fork and reload is driven through a stand-in Pi with one attempt called and uncommitted and one held uncalled. The first three release the called one lost and hand the held one to the successor; reload releases nothing and a later start in the successor commits it; no restored opener commits; one watcher throughout.
test("pi_030 each session replacement in Pi 0.84.4's order", async () => {
	for (const reason of ["new", "resume", "fork", "reload"]) {
		const { pi, child } = await started();
		pi.ctx.isIdle = () => false;
		child.hand(ref(ID, 1, 1));
		await settle();
		await pi.gate(0);
		child.grant = undefined;
		child.hand(ref(ID2, 1, 1));
		await settle();
		await pi.emit("session_shutdown", { reason });
		await pi.start(ID);
		assert.deepEqual(child.refs("committed"), [], `${reason}: no commit from a shut-down instance`);
		child.grant = true;
		child.say({ grant: { q: child.sent("may").at(-1).q, ok: true } });
		const next = instance();
		await next.emit("session_start", { reason });
		await settle();
		if (reason === "reload") {
			assert.ok(child.sent("possess").at(-1).held.some((r: Ref) => r.id === ID), "reload keeps the called attempt held");
			await next.start(ID);
			assert.deepEqual(child.refs("committed"), [ref(ID, 1, 1)], "the successor's start commits it");
		} else {
			assert.ok(!child.sent("possess").at(-1).held.some((r: Ref) => r.id === ID), `${reason}: released lost`);
			assert.equal(next.sends.length, 1, `${reason}: the held one goes to the successor`);
			assert.ok(next.sends[0].text.includes(block(ID2)));
		}
		assert.equal(spawned.length, 1, `${reason}: the same watcher`);
	}
});

/// Scenario: Pi's watcher is registered and no session is current. A message is taken into the receiver and held, not handed to Pi; the next session is handed it through a fresh approval; with no successor it stays held, and a Cancel is answered revoked_ack.
test("pi_025 no current session: held in pending until a successor", async () => {
	{
		const { pi, child } = await started();
		await pi.emit("session_shutdown", { reason: "new" });
		child.hand(ref());
		await settle();
		assert.deepEqual(child.sent("possess").at(-1).held, [ref()]);
		assert.deepEqual(child.refs("may"), [], "nothing asked while no session is current");
		const next = instance();
		await next.emit("session_start", { reason: "new" });
		await settle();
		assert.deepEqual(child.refs("may"), [ref()]);
		assert.equal(next.sends.length, 1);
	}
	{
		const { pi, child } = await started();
		await pi.emit("session_shutdown", { reason: "quit" });
		child.hand(ref());
		await settle();
		child.say({ revoke: [ref()] });
		assert.deepEqual(child.refs("revoked_ack"), [ref()]);
		assert.equal(pi.sends.length, 0);
	}
});

/// Scenario: A hand-over approved for one session resumes after a successor took over, a session's delayed shutdown arrives after its successor started, and the outgoing session reports Thinking after it was replaced. The approval does not reach the successor's Pi and the attempt goes to it uncalled; the delayed shutdown leaves the successor current; the stale Thinking is not reported while the outgoing Idle is, in order.
test("pi_026 session tokens: a delayed approval, shutdown and report", async () => {
	// The approval arrives after the swap.
	{
		const { pi, child } = await started();
		child.grant = undefined;
		child.hand(ref());
		await settle();
		await pi.emit("session_shutdown", { reason: "new" });
		const next = instance();
		await next.emit("session_start", { reason: "new" });
		child.say({ grant: { q: child.sent("may")[0].q, ok: true } });
		child.grant = true;
		await settle();
		assert.equal(pi.sends.length, 0, "the old session's pi is never called");
		assert.equal(next.sends.length, 1, "the successor gets it after its own approval");
		assert.equal(child.refs("may").length, 2);
	}
	// A delayed shutdown leaves the successor current.
	{
		const { pi, child } = await started();
		const next = instance();
		await next.emit("session_start", { reason: "new" });
		await pi.emit("session_shutdown", { reason: "new" });
		child.hand(ref());
		await settle();
		assert.equal(next.sends.length, 1);
	}
	// A stale report is dropped; the outgoing Idle keeps its place.
	{
		const { pi } = await started();
		const reports: string[][] = [];
		const record = async (_bin: string, argv: string[]) => { reports.push(argv); return { code: 0, stdout: "", stderr: "", killed: false }; };
		pi.pi.exec = record;
		await pi.emit("session_shutdown", { reason: "new" });
		const next = instance();
		next.pi.exec = record;
		await next.emit("session_start", { reason: "new" });
		await pi.emit("agent_start", {});
		const types = reports.filter((a) => a[0] === "agent-event").map((a) => a[a.indexOf("--type") + 1]);
		assert.deepEqual(types, ["finished", "finished"], "the outgoing Idle, then the successor's; no stale running");
	}
});

/// Scenario: A session's shutdown is delayed until its successor has started a turn (Thinking reported) and been handed a follow-up. The outgoing Idle is not reported, so it cannot end the successor's turn, and the follow-up stays held.
test("pi_026 a delayed shutdown after the successor's Thinking reports no Idle", async () => {
	const { pi, child } = await started();
	const types: string[] = [];
	const record = async (_bin: string, argv: string[]) => {
		if (argv[0] === "agent-event") types.push(argv[argv.indexOf("--type") + 1]);
		return { code: 0, stdout: "", stderr: "", killed: false };
	};
	pi.pi.exec = record;
	const next = instance();
	next.pi.exec = record;
	next.ctx.isIdle = () => false;
	await next.emit("session_start", { reason: "new" });
	await next.emit("before_agent_start", { prompt: "keep working" });
	await next.emit("agent_start", {});
	child.hand(ref());
	await settle();
	assert.equal(next.sends.length, 1, "the follow-up is the successor's");
	await pi.emit("session_shutdown", { reason: "new" });
	await settle();
	assert.deepEqual(types, ["finished", "prompt", "running"], "no Idle after the successor's Thinking");
	assert.deepEqual(child.sent("possess").at(-1).held, [ref()], "the follow-up stays held");
});

/// Scenario: A session passes an attempt through the gate and is replaced by /new, its shutdown arriving only after the successor started. The outgoing attempt is still released lost, and the successor's settle reports nothing not handed for it; a sent attempt the gate never saw is submitted again to the successor.
test("pi_026 a delayed /new shutdown still releases the outgoing session's attempts", async () => {
	const { pi, child } = await started();
	child.hand(ref(ID));
	await settle();
	await behindRun(pi, () => pi.gate());
	child.hand(ref(ID2));
	await settle();
	assert.equal(pi.sends.length, 2, "the second is sent and unseen by the gate");
	const next = instance();
	await next.emit("session_start", { reason: "new" });
	await pi.emit("session_shutdown", { reason: "new" });
	await settle();
	assert.deepEqual(child.sent("possess").at(-1).held, [ref(ID2)], "the passed attempt is released lost");
	assert.equal(next.sends.length, 1, "the unseen one goes to the successor");
	assert.ok(next.sends[0].text.includes(block(ID2)));
	await next.gate();
	await next.start(ID2);
	await next.emit("agent_start", {});
	await next.emit("agent_settled", {});
	assert.deepEqual(child.refs("committed"), [ref(ID2)]);
	child.say({ revoke: [ref(ID)] });
	assert.deepEqual(child.refs("already_handed"), [ref(ID)], "possibly handed");
	assert.deepEqual(child.refs("not_handed"), []);
});

/// Scenario: A session passes an attempt through the gate and reloads, its shutdown arriving only after the reload's successor started. The successor owns the attempt: a settle after a run with nothing queued releases it lost.
test("pi_026 a delayed reload shutdown hands what passed to the successor", async () => {
	const { pi, child } = await started();
	child.hand(ref());
	await settle();
	await pi.gate();
	const next = instance();
	await next.emit("session_start", { reason: "reload" });
	await pi.emit("session_shutdown", { reason: "reload" });
	await settle();
	assert.deepEqual(child.sent("possess").at(-1).held, [ref()], "a reload releases nothing");
	await next.emit("agent_start", {});
	await next.emit("agent_settled", {});
	assert.deepEqual(child.sent("possess").at(-1).held, [], "the successor released it lost");
	assert.deepEqual(child.refs("not_handed"), []);
});

/// Scenario: Inputs carrying a hand-over tag this process never issued, a tag from an older version's format and a well-formed tag for an unknown attempt reach the gate. Each is consumed, and nothing is reported to the deck.
test("pi_027 unknown or older tags are consumed silently", async () => {
	const { pi, child } = await started();
	for (const text of [`[dot-agent-deck hand-over zzzz.1]\n${block()}`, `[dot-agent-deck hand-over abc.99]\n${block()}`]) {
		assert.deepEqual(await pi.emit("input", { text, source: "extension" }), { action: "handled" });
	}
	assert.deepEqual(child.lines.filter((l) => !("possess" in l)), []);
});

/// Scenario: A reload evaluates a different version of the extension while the old receiver holds attempts. The old receiver is disposed before its watcher is drained, the drain is awaited (its exit, or forced at the deadline), two initializers share one replacement, compatible state is carried and answered retained, an incompatible one answers unknown and never not handed, and the old receiver's callbacks deliver nothing after disposal.
test("pi_028 a version replacement: dispose, drain, transfer", async (t) => {
	// Version 1 was never released: its state is not carried even in this shape.
	for (const [version, stateVersion, compatible] of [[OTHER_VERSION, undefined, true], [OTHER_VERSION, 0, false], [1, undefined, false]] as const) {
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		await pi.gate();
		const old = (globalThis as any)[PROCESS];
		old.version = version;
		if (stateVersion !== undefined) old.stateVersion = stateVersion;
		const order: string[] = [];
		const drain = old.receiver.drain;
		old.receiver.drain = () => { order.push(old.disposed ? "drain after dispose" : "drain before dispose"); return drain(); };
		await pi.emit("session_shutdown", { reason: "reload" });
		const a = instance();
		const b = instance();
		const starts = [a.emit("session_start", { reason: "reload" }), b.emit("session_start", { reason: "reload" })];
		await settle();
		assert.equal(child.ended, true, "the old watcher's stdin is ended");
		assert.equal(spawned.length, 1, "no successor while the old watcher runs");
		const before = pi.sends.length;
		child.hand(ref(ID2));
		await settle();
		assert.equal(a.sends.length + b.sends.length + pi.sends.length, before, "the disposed receiver delivers nothing");
		child.exit(0);
		await Promise.all(starts);
		assert.deepEqual(order, ["drain after dispose"]);
		assert.equal(spawned.length, 2, "one replacement for two initializers");
		const next = watcher();
		assert.ok(spawned[1].argv.includes("--resumed"));
		next.register(8, { resume: [ref()] });
		const answer = next.sent("resume_answers").flat()[0].answer;
		assert.equal(answer, compatible ? "retained" : "unknown");
		next.say({ revoke: [ref()] });
		assert.deepEqual(next.refs("already_handed"), [ref()], "possibly handed, never not handed");
		assert.deepEqual(next.refs("not_handed"), []);
	}
	// A drain that the watcher does not answer is forced at the deadline.
	{
		t.mock.timers.enable({ apis: ["setTimeout"] });
		const { child } = await started();
		const old = (globalThis as any)[PROCESS];
		old.version = OTHER_VERSION;
		const next = instance();
		const start = next.emit("session_start", { reason: "reload" });
		await settle();
		t.mock.timers.tick(3000);
		assert.deepEqual(child.signals, ["SIGTERM"]);
		t.mock.timers.tick(2000);
		assert.deepEqual(child.signals, ["SIGTERM", "SIGKILL"]);
		await start;
		assert.equal(spawned.length, 2);
	}
});

/// Scenario: A process runs the extension's previous inbox version with three deck messages waiting to be handed to Pi, and a reload brings this version. The bump replaces the receiver, so the replacement's one-at-a-time hand-over applies: the successor is sent the first message only, and the next only once Pi took the first.
test("pi_028 a reload from the previous inbox version hands its queue over one admission at a time", async () => {
	assert.ok(INBOX_VERSION > 2, "the admission hold (pi_036) needs a bump over version 2, or a reload keeps version 2's pump");
	const { pi, child } = await started();
	child.grant = undefined;
	child.hand(ref(ID), ref(ID2), ref("m-k3xzq2ab-dddddddd54b742c9"));
	await settle();
	(globalThis as any)[PROCESS].version = INBOX_VERSION - 1;
	await pi.emit("session_shutdown", { reason: "reload" });
	const next = instance();
	const start = next.emit("session_start", { reason: "reload" });
	await settle();
	assert.equal(child.ended, true, "the previous version is replaced, not kept");
	child.exit(0);
	await start;
	const second = watcher();
	second.register(8, { resume: [ref(ID), ref(ID2)] });
	await settle();
	assert.deepEqual(second.sent("resume_answers").flat().map((r: any) => r.answer), ["retained", "retained"], "its state is carried");
	assert.equal(next.sends.length, 1, "one at a time");
	await behindRun(next, () => next.gate(0));
	assert.equal(next.sends.length, 2, "the next once Pi took the first");
});

const ID3 = "m-k3xzq2ab-cccccccc54b742c9";

/**
 * A reload of a different version: `pi` shuts down for the reload, and its
 * successor's session_start waits while the old receiver drains. `finish`
 * lets the old watcher exit and resolves once the successor is current.
 */
async function replacing(pi: ReturnType<typeof instance>, child: Watcher) {
	(globalThis as any)[PROCESS].version = OTHER_VERSION;
	await pi.emit("session_shutdown", { reason: "reload" });
	const next = instance();
	const start = next.emit("session_start", { reason: "reload" });
	await settle();
	assert.equal(child.ended, true, "the old watcher is draining");
	const finish = async () => {
		child.exit(0);
		await start;
		assert.equal(spawned.length, 2);
		return watcher();
	};
	return { next, finish };
}

/// Scenario: While a version replacement drains the old watcher, that watcher hands out a message and a revoke, and the reload's successor starts on an attempt that passed the gate. Nothing reaches Pi during the drain; afterwards the successor's receiver hands the message to the successor, answers the re-sent revoke revoked_ack, and publishes the commit made during the drain.
test("pi_028 drain: the outgoing receiver keeps reading its watcher until it exits", async () => {
	const { pi, child } = await started();
	child.hand(ref(ID));
	await settle();
	await pi.gate();
	const { next, finish } = await replacing(pi, child);
	child.hand(ref(ID2), ref(ID3));
	child.say({ revoke: [ref(ID3)] });
	await next.start(ID);
	await settle();
	assert.equal(pi.sends.length + next.sends.length, 1, "nothing handed to Pi during the drain");
	const second = await finish();
	second.register(8, { resume: [ref(ID), ref(ID2)] });
	await settle();
	assert.deepEqual(second.sent("resume_answers").flat().map((r: any) => r.answer), ["retained", "retained"]);
	assert.deepEqual(second.refs("committed"), [ref(ID)], "the commit made during the drain is published");
	assert.equal(next.sends.length, 1, "the message taken during the drain goes to the successor");
	assert.ok(next.sends[0].text.includes(block(ID2)));
	second.say({ revoke: [ref(ID3)] });
	assert.deepEqual(second.refs("revoked_ack"), [ref(ID3)], "the revoke the drain took stands");
	assert.deepEqual(second.refs("not_handed"), []);
});

/// Scenario: A version replacement starts while one attempt waits for the deck's approval and a second is queued behind it. Neither is lost: once the replacement's watcher registers, the successor is handed both, in order, each behind a fresh approval.
test("pi_028 a replacement carries a hand-over waiting for approval and the queue behind it", async () => {
	const { pi, child } = await started();
	child.grant = undefined;
	child.hand(ref(ID), ref(ID2));
	await settle();
	assert.deepEqual(child.refs("may"), [ref(ID)], "the second waits behind the first");
	const { next, finish } = await replacing(pi, child);
	const second = await finish();
	second.register(8, { resume: [ref(ID), ref(ID2)] });
	await settle();
	assert.deepEqual(second.sent("resume_answers").flat().map((r: any) => r.answer), ["retained", "retained"]);
	assert.equal(next.sends.length, 1, "the second waits for Pi to decide the first");
	await behindRun(next, () => next.gate(0));
	assert.deepEqual(second.refs("may"), [ref(ID), ref(ID2)]);
	assert.equal(next.sends.length, 2, "both handed to the successor");
	assert.ok(next.sends[0].text.includes(block(ID)) && next.sends[1].text.includes(block(ID2)), "in order");
	assert.deepEqual(child.refs("not_handed").concat(second.refs("not_handed")), []);
});

/// Scenario: A process runs a receiver labelled version 4, the last version before each approval question carried the receiver's possession, with one message waiting for the deck's approval, and a reload brings this version. The test models the older receiver by its version marker (a current receiver relabelled version 4) and does not execute the historical version 4 receiver; that receiver is replaced rather than kept, and the successor asks about the carried message with its possession on the same line, listing that message.
test("pi_028 a reload from version 4 replaces the receiver that asked without its possession", async () => {
	assert.ok(INBOX_VERSION > 4, "a reload keeps version 4's receiver, which asks `may` without its possession (#1940)");
	const { pi, child } = await started();
	child.grant = undefined;
	child.hand(ref(ID));
	await settle();
	(globalThis as any)[PROCESS].version = 4;
	await pi.emit("session_shutdown", { reason: "reload" });
	const next = instance();
	const start = next.emit("session_start", { reason: "reload" });
	await settle();
	assert.equal(child.ended, true, "version 4's receiver is replaced, not kept");
	child.exit(0);
	await start;
	assert.equal(spawned.length, 2);
	const second = watcher();
	second.register(8, { resume: [ref(ID)] });
	await settle();
	assert.deepEqual(second.sent("resume_answers").flat().map((r: any) => r.answer), ["retained"], "its state is carried");
	const asks = second.lines.filter((l) => "may" in l);
	assert.deepEqual(asks.map((l) => ({ id: l.may.id, a: l.may.a, e: l.may.e })), [ref(ID)]);
	assert.deepEqual(asks[0].possess?.held, [ref(ID)], "the successor's question carries what it holds");
	assert.equal(next.sends.length, 1);
});

/// Scenario: An attempt passes the gate, and a reload of a different version replaces the receiver. The reload's successor owns it: a later settle with nothing queued after a run releases it lost, and so does the successor's own /new; either way a revoke is answered already_handed, never not handed.
test("pi_028 a replacement carries the reload's ownership of what passed", async () => {
	for (const end of ["settle", "new"]) {
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		await pi.gate();
		const { next, finish } = await replacing(pi, child);
		const second = await finish();
		second.register(8, { resume: [ref()] });
		await settle();
		assert.deepEqual(second.sent("possess").at(-1).held, [ref()], `${end}: still held after the replacement`);
		if (end === "new") {
			await next.emit("session_shutdown", { reason: "new" });
		} else {
			await next.emit("agent_start", {});
			await next.emit("agent_settled", {});
		}
		assert.deepEqual(second.sent("possess").at(-1).held, [], `${end}: released lost`);
		second.say({ revoke: [ref()] });
		assert.deepEqual(second.refs("already_handed"), [ref()], `${end}: possibly handed`);
		assert.deepEqual(second.refs("not_handed"), []);
	}
});

/// Scenario: A session passes an attempt through the gate and reloads into a version replacement that carries its records, and the outgoing session's shutdown arrives only after the reload's successor started on the new receiver. The successor owns the attempt: a settle after a run with nothing queued releases it lost, and so does the successor's own /new, never not handed.
test("pi_028 a delayed reload shutdown after a compatible replacement hands what passed to the successor", async () => {
	for (const end of ["settle", "new"]) {
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		await pi.gate();
		(globalThis as any)[PROCESS].version = OTHER_VERSION;
		const next = instance();
		const start = next.emit("session_start", { reason: "reload" });
		await settle();
		child.exit(0);
		await start;
		assert.equal(spawned.length, 2);
		const second = watcher();
		second.register(8, { resume: [ref()] });
		await settle();
		await pi.emit("session_shutdown", { reason: "reload" });
		await settle();
		assert.deepEqual(second.sent("possess").at(-1).held, [ref()], `${end}: a reload releases nothing`);
		if (end === "new") {
			await next.emit("session_shutdown", { reason: "new" });
		} else {
			await next.emit("agent_start", {});
			await next.emit("agent_settled", {});
		}
		assert.deepEqual(second.sent("possess").at(-1).held, [], `${end}: the successor released it lost`);
		second.say({ revoke: [ref()] });
		assert.deepEqual(second.refs("already_handed"), [ref()], `${end}: possibly handed`);
		assert.deepEqual(second.refs("not_handed"), []);
	}
});

/// Scenario: A reload replaces the receiver with one of an incompatible state, and its successor reports Thinking before the outgoing session's delayed shutdown arrives, once with the outgoing token count carried and once from a state with no count to carry. The successor's session number is above the outgoing one's, and either way the outgoing shutdown reports no Idle into the successor's turn.
test("pi_028 a delayed shutdown across an incompatible replacement reports no Idle", async () => {
	for (const carried of [true, false]) {
		const { pi, child } = await started();
		const types: string[] = [];
		const record = async (_bin: string, argv: string[]) => {
			if (argv[0] === "agent-event") types.push(argv[argv.indexOf("--type") + 1]);
			return { code: 0, stdout: "", stderr: "", killed: false };
		};
		pi.pi.exec = record;
		const old = (globalThis as any)[PROCESS];
		const outgoing = old.current.token;
		old.version = OTHER_VERSION;
		old.stateVersion = 0;
		if (!carried) delete old.nextToken;
		const next = instance();
		next.pi.exec = record;
		next.ctx.isIdle = () => false;
		const start = next.emit("session_start", { reason: "reload" });
		await settle();
		child.exit(0);
		await start;
		const current = (globalThis as any)[PROCESS].current.token;
		if (carried) assert.ok(current > outgoing, `the successor's token ${current} is above ${outgoing}`);
		await next.emit("before_agent_start", { prompt: "keep working" });
		await next.emit("agent_start", {});
		await pi.emit("session_shutdown", { reason: "reload" });
		await settle();
		assert.deepEqual(types, ["finished", "prompt", "running"], `carried=${carried}: no Idle after the successor's Thinking`);
	}
});

/// Scenario: The watcher dies while no session is current and is respawned; a later session_start finds it healthy and starts no second one; a watcher that says it runs outside a deck pane is not respawned for the rest of the process.
test("pi_029 the watcher's lifetime is the process's, not a session's", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { pi, child } = await started();
	await pi.emit("session_shutdown", { reason: "new" });
	child.exit(1);
	t.mock.timers.tick(1000);
	assert.equal(spawned.length, 2, "respawned with no session current");
	const next = instance();
	await next.emit("session_start", { reason: "new" });
	assert.equal(spawned.length, 2, "a healthy watcher is not started again");
	watcher().exit(3);
	t.mock.timers.tick(60000);
	assert.equal(spawned.length, 2, "not in a deck pane: no respawn");
	const later = instance();
	await later.emit("session_start", { reason: "new" });
	assert.equal(spawned.length, 2);
});

/// Scenario: Hand-overs reach the gate late — after a /new swap, after a revoke and after the watcher restarted — and doorbell fetches return late across the same three. Each is consumed, never transformed; the swap's and the rebind's attempts are reported not handed when still held, and the revoke's answer stands alone.
test("pi_032 the session and authorization fence at both hand-over points", async (t) => {
	// (a) a delayed input across a /new swap.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		const text = pi.sends[0].text;
		await pi.emit("session_shutdown", { reason: "new" });
		const next = instance();
		await next.emit("session_start", { reason: "new" });
		assert.deepEqual(await pi.emit("input", { text, source: "extension" }), { action: "handled" });
		assert.equal(child.refs("handed").length, 0);
	}
	// (b) a delayed input across a revoke.
	{
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		child.say({ revoke: [ref()] });
		assert.deepEqual(await pi.gate(), { action: "handled" });
		assert.deepEqual(child.refs("not_handed"), []);
		assert.deepEqual(child.refs("handed"), []);
	}
	// (c) a delayed input across a rebind.
	{
		t.mock.timers.enable({ apis: ["setTimeout"] });
		const { pi, child } = await started();
		child.hand(ref());
		await settle();
		child.exit(1);
		t.mock.timers.tick(1000);
		watcher().register(8, { resume: [ref()] });
		assert.deepEqual(await pi.gate(), { action: "handled" });
		assert.deepEqual(watcher().refs("not_handed"), [ref()]);
		t.mock.timers.reset();
	}
	const line = `dot-agent-deck: message ${ID} waiting, run: dot-agent-deck inbox fetch`;
	/** A doorbell fetch that returns only when `release` is called. */
	const slowFetch = (pi: ReturnType<typeof instance>) => {
		let release!: () => void;
		const gate = new Promise<void>((resolve) => { release = resolve; });
		pi.pi.exec = async (_bin: string, argv: string[]) => {
			if (argv[1] === "fetch") await gate;
			return { code: 0, stdout: JSON.stringify({ messages: argv[1] === "fetch" ? [{ ...ref(), d: 1, text: block() }] : [] }), stderr: "", killed: false };
		};
		return () => release();
	};
	// (d) a delayed fetch across a /new swap.
	{
		const { pi, child } = await started();
		const release = slowFetch(pi);
		const answer = pi.emit("input", { text: line, source: "interactive" });
		await settle();
		await pi.emit("session_shutdown", { reason: "new" });
		await instance().emit("session_start", { reason: "new" });
		release();
		assert.deepEqual(await answer, { action: "handled" });
		assert.deepEqual(child.refs("not_handed"), [ref()]);
		assert.deepEqual(child.refs("handed"), []);
	}
	// (e) a delayed fetch across a revoke of the fetched attempt.
	{
		const { pi, child } = await started();
		let release!: () => void;
		const held = new Promise<void>((resolve) => { release = resolve; });
		pi.pi.exec = async (_bin: string, argv: string[]) => {
			if (argv[1] !== "fetch") return { code: 0, stdout: "", stderr: "", killed: false };
			await held;
			const out = { code: 0, stdout: JSON.stringify({ messages: [{ ...ref(), d: 1, text: block() }] }), stderr: "", killed: false };
			// The deck revokes it as the fetch returns, before the gate's check.
			queueMicrotask(() => child.say({ revoke: [ref()] }));
			return out;
		};
		const answer = pi.emit("input", { text: line, source: "interactive" });
		await settle();
		release();
		const result: any = await answer;
		assert.deepEqual(result, { action: "handled" });
		assert.deepEqual(child.refs("handed"), []);
		assert.deepEqual(child.refs("not_handed"), [], "the revoke's answer stands alone");
	}
	// (f) a delayed fetch across a rebind.
	{
		t.mock.timers.enable({ apis: ["setTimeout"] });
		const { pi, child } = await started();
		const release = slowFetch(pi);
		const answer = pi.emit("input", { text: line, source: "interactive" });
		await settle();
		child.exit(1);
		t.mock.timers.tick(1000);
		watcher().register(8);
		release();
		assert.deepEqual(await answer, { action: "handled" });
		assert.deepEqual(watcher().refs("handed"), []);
		assert.deepEqual(watcher().refs("not_handed"), [ref()]);
	}
});

/**
 * A hand-over of a busy Pi passes the gate while an earlier report holds the
 * process's report queue, then `during` runs, then the queue is let go.
 */
async function behindAHeldReport(t: any, during: (pi: ReturnType<typeof instance>, child: Watcher) => Promise<void>) {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { pi, child } = await started();
	const types: string[] = [];
	let release!: () => void;
	const held = new Promise<void>((resolve) => { release = resolve; });
	pi.pi.exec = async (_bin: string, argv: string[]) => {
		if (argv[0] === "agent-event") {
			types.push(argv[argv.indexOf("--type") + 1]);
			await held;
		}
		return { code: 0, stdout: "", stderr: "", killed: false };
	};
	child.hand(ref());
	await settle();
	void pi.emit("agent_start", {});
	await settle();
	let answered: any = "waiting";
	const answer = pi.emit("input", { text: pi.sends[0].text, source: "extension", streamingBehavior: "followUp" }).then((a) => { answered = a; });
	await settle();
	assert.equal(answered?.action, "transform", "the transform returns while the report queue is held");
	await during(pi, child);
	release();
	await answer;
	await settle();
	assert.equal(answered.action, "transform");
	assert.deepEqual(types.slice(0, 2), ["running", "prompt"], "the busy hand-over still reports, after the report ahead of it");
	return { pi, child };
}

/// Scenario: A busy hand-over passes the gate while an earlier status report holds the report queue, and the session is replaced by /new before the queue moves. The transform has already gone back to Pi, so the swap releases the attempt lost and a revoke is answered already_handed, never not handed.
test("pi_032 g a swap while a report holds the queue", async (t) => {
	const { child } = await behindAHeldReport(t, async (pi) => {
		void pi.emit("session_shutdown", { reason: "new" });
		void instance().emit("session_start", { reason: "new" });
		await settle();
	});
	assert.deepEqual(child.sent("possess").at(-1).held, [], "released lost");
	child.say({ revoke: [ref()] });
	assert.deepEqual(child.refs("already_handed"), [ref()]);
	assert.deepEqual(child.refs("not_handed"), []);
});

/// Scenario: A busy hand-over passes the gate while an earlier status report holds the report queue, and the deck revokes the attempt before the queue moves. The transform has already gone back to Pi, so the revoke is answered already_handed.
test("pi_032 h a revoke while a report holds the queue", async (t) => {
	const { child } = await behindAHeldReport(t, async (_pi, child) => {
		child.say({ revoke: [ref()] });
	});
	assert.deepEqual(child.refs("already_handed"), [ref()]);
	assert.deepEqual(child.refs("not_handed"), []);
});

/// Scenario: A busy hand-over passes the gate while an earlier status report holds the report queue, and the watcher restarts and registers again before the queue moves. The new watcher is told the attempt was handed and hears it retained, never not handed.
test("pi_032 i a rebind while a report holds the queue", async (t) => {
	await behindAHeldReport(t, async (_pi, child) => {
		child.exit(1);
		t.mock.timers.tick(1000);
		watcher().register(8, { resume: [ref()] });
		await settle();
	});
	assert.deepEqual(watcher().sent("resume_answers").flat().map((r: any) => r.answer), ["retained"]);
	assert.deepEqual(watcher().refs("handed"), [ref()]);
	assert.deepEqual(watcher().refs("not_handed"), []);
});

/// Scenario: A busy hand-over passes the gate while an earlier status report holds the report queue, and its approval ages past its validity before the queue moves. The hand-over was decided under a fresh approval, so the attempt stays handed and its later start commits it.
test("pi_032 j an approval expiring while a report holds the queue", async (t) => {
	const { pi, child } = await behindAHeldReport(t, async () => {
		const now = performance.now();
		t.mock.method(performance, "now", () => now + 60000);
	});
	await pi.start(ID);
	assert.deepEqual(child.refs("committed"), [ref()]);
	assert.deepEqual(child.refs("not_handed"), []);
});

/// Scenario: While a run is active, Pi runs the gate inside sendUserMessage, and a later callback throws synchronously. The inline gate passes the hand-over recorded before the call, and a throwing sendUserMessage is reported not handed without crashing Pi.
test("pi_inbox_020 the gate inside sendUserMessage, and a throwing call", async () => {
	const { pi, child } = await started();
	pi.inline(true);
	await behindRun(pi, async () => {
		child.hand(ref());
		await settle();
	});
	assert.equal((pi.gated[0] as any)?.action, "transform");
	assert.deepEqual(child.refs("handed"), [ref()]);
	pi.inline(false);
	pi.pi.sendUserMessage = () => { throw new Error("This extension ctx is stale"); };
	child.hand(ref(ID2));
	await settle();
	assert.deepEqual(child.refs("not_handed"), [ref(ID2)]);
	assert.doesNotThrow(() => child.stdout.emit("data", Buffer.from("invalid-json\n")));
	const badEvent = Object.defineProperty({}, "message", { get() { throw new Error("stale event"); } });
	await assert.doesNotReject(async () => pi.emit("message_start", badEvent));
});

/// Scenario: Three messages arrive while Pi is busy and commit one by one at turn boundaries. Each is a follow-up in inbox order and each commit is its own.
test("pi_inbox_003 busy messages keep order and commit each on its start", async () => {
	const { pi, child } = await started();
	pi.ctx.isIdle = () => false;
	pi.ctx.hasPendingMessages = () => true;
	const ids = [ID, ID2, "m-k3xzq2ab-cccccccc54b742c9"];
	child.hand(...ids.map((id) => ref(id)));
	await settle(12);
	// Each is handed over once Pi queued the one before it (`pi_036`).
	for (let i = 0; i < 3; i++) {
		assert.equal(pi.sends.length, i + 1);
		await pi.gate(i);
		await settle();
	}
	assert.equal(pi.sends.length, 3);
	pi.sends.forEach((send, i) => {
		assert.ok(send.text.includes(block(ids[i])), "inbox order");
		assert.deepEqual(send.options, { deliverAs: "followUp" });
	});
	for (const id of ids) await pi.start(id);
	assert.deepEqual(child.sent("committed"), ids.map((id) => [ref(id)]));
});

/**
 * Pi 0.84.4's prompt admission on a stand-in (`AgentSession.prompt`,
 * `Agent.prompt`): the `input` hooks run first; then a prompt sent while the
 * session reads a run active joins the follow-up queue, and one sent while it
 * reads none goes through a preflight to start a run. The agent runs one
 * prompt at a time, so one that leaves its preflight while another's run is
 * active is refused, and that refusal settles too, clearing the session's
 * running flag while the other run goes on: a later send then takes the
 * preflight path as well and is refused in turn.
 */
function admission(pi: ReturnType<typeof instance>, turnTicks = 4) {
	const seen = { refused: 0, ran: [] as string[] };
	let running = false; // `AgentSession._isAgentRunActive`, what `isIdle` reads
	let active = false; // `Agent.activeRun`, what `signal` reads
	const queue: string[] = [];
	const ticks = async (n: number) => { for (let i = 0; i < n; i++) await new Promise((resolve) => setImmediate(resolve)); };
	pi.ctx.isIdle = () => !running;
	pi.ctx.hasPendingMessages = () => queue.length > 0;
	const run = async (prompt: string) => {
		pi.ctx.signal = new AbortController().signal;
		await pi.emit("agent_start", {});
		for (let next: string | undefined = prompt; next !== undefined; next = queue.shift()) {
			await pi.emit("message_start", { message: { role: "user", content: [{ type: "text", text: next }] } });
			seen.ran.push(next);
			await ticks(turnTicks);
		}
		pi.ctx.signal = undefined;
	};
	const prompt = async (text: string, source: string) => {
		const answer: any = await pi.handlers.get("input")!({ text, source }, pi.ctx);
		if (answer?.action === "handled") return;
		const expanded = answer?.action === "transform" ? answer.text : text;
		if (running) {
			queue.push(expanded);
			return;
		}
		await ticks(2); // the preflight's auth check
		await pi.emit("before_agent_start", { prompt: expanded });
		running = true;
		try {
			if (active) {
				seen.refused += 1; // "Agent is already processing a prompt"
				return;
			}
			active = true;
			try {
				await run(expanded);
			} finally {
				active = false;
			}
		} finally {
			running = false;
			await pi.emit("agent_settled", {});
		}
	};
	pi.pi.sendUserMessage = (text: string, options: any) => {
		pi.sends.push({ text, options });
		void prompt(text, "extension");
	};
	return { seen, user: (text: string) => prompt(text, "interactive") };
}

/// Scenario: Five deck messages reach Pi together on a stand-in with Pi 0.84.4's admission — one prompt at a time, a refused prompt settling the session's running flag — first while Pi is idle at boot, then behind a user's turn. Each is handed over only once the one before it started or was seen queued, so Pi refuses none, and all five commit in inbox order, each once, with nothing left held or reported not handed.
test("pi_036 a burst is handed to Pi one admission at a time", async () => {
	const ids = [0, 1, 2, 3, 4].map((n) => `m-k3xzq2ab-${String(n).repeat(8)}54b742c9`);
	for (const busy of [false, true]) {
		const { pi, child } = await started();
		const { seen, user } = admission(pi);
		if (busy) {
			void user("a user's turn");
			await settle(3);
		}
		child.hand(...ids.map((id) => ref(id)));
		for (let i = 0; i < 2000 && child.refs("committed").length < ids.length; i++) await settle(1);
		await settle(20);
		const label = busy ? "behind an ending turn" : "at an idle Pi";
		assert.equal(seen.refused, 0, `${label}: Pi refused none`);
		assert.deepEqual(child.refs("committed"), ids.map((id) => ref(id)), `${label}: each commits once, in inbox order`);
		assert.deepEqual(child.sent("possess").at(-1).held, [], `${label}: nothing held`);
		assert.deepEqual(child.refs("not_handed"), [], `${label}: nothing not handed`);
		assert.equal(pi.sends.length, ids.length, `${label}: one hand-over each`);
	}
});

/// Scenario: A deck message passes the gate and Pi never starts on it, and the user's Retry brings a marked repeat of it. The repeat is handed over at once, since a commit of either attempt commits the message; another message handed out next waits until Pi starts on the first, and then goes.
test("pi_036 a repeat is not held back by its own message's earlier attempt", async () => {
	const { pi, child } = await started();
	child.hand(ref(ID));
	await settle();
	await pi.gate();
	child.hand(ref(ID, 1, 2));
	await settle();
	assert.equal(pi.sends.length, 2, "the repeat is handed over at once");
	await pi.gate();
	child.hand(ref(ID2));
	await settle();
	assert.equal(pi.sends.length, 2, "another message waits for Pi to decide the first");
	await pi.start(ID);
	await settle();
	assert.equal(pi.sends.length, 3);
	assert.ok(pi.sends[2].text.includes(block(ID2)), "and goes once it starts");
	assert.deepEqual(child.refs("committed"), [ref(ID), ref(ID, 1, 2)], "one start commits both attempts");
});

/// Scenario: Pi is busy, so a deck message it was handed has not reached its gate, and a second message waits behind it. The user cancels the first: the deck's revoke is answered revoked_ack and the second is handed over at once, with no timer run. The first's late arrival at the gate is consumed, and it is not reported not handed.
test("pi_036 a revoked hand-over Pi never saw holds nothing back", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { pi, child } = await started();
	pi.ctx.isIdle = () => false;
	pi.ctx.hasPendingMessages = () => false;
	child.hand(ref(ID));
	await settle();
	child.hand(ref(ID2));
	await settle();
	assert.equal(pi.sends.length, 1, "precondition: the second waits behind the first");
	child.say({ revoke: [ref(ID)] });
	await settle();
	assert.deepEqual(child.refs("revoked_ack"), [ref(ID)]);
	assert.equal(pi.sends.length, 2, "the second is handed over once the first is revoked");
	assert.ok(pi.sends[1].text.includes(block(ID2)));
	assert.equal((await pi.gate(0))?.action, "handled", "the revoked hand-over's late gate is consumed");
	assert.deepEqual(child.refs("not_handed"), []);
	assert.equal((await pi.gate(1))?.action, "transform");
});

/// Scenario: Pi is busy, so a deck message it was handed has not reached its gate, and a second message waits behind it. The moment the approval the first was sent under is past its validity, the gate would consume it, so it holds nothing back: the second is handed over then, although Pi is still busy, not at the 30-second periodic check.
test("pi_036 a hand-over whose approval expired holds nothing back", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const { pi, child } = await started();
	// Whole milliseconds: from a fractional start, `(now + 5000) - now` can round
	// to just under 5000, and the lapse then re-arms at 0 ms for ever inside the
	// mocked `tick`, until Node runs out of heap.
	let now = Math.ceil(performance.now());
	t.mock.method(performance, "now", () => now);
	pi.ctx.isIdle = () => false;
	pi.ctx.hasPendingMessages = () => false;
	child.hand(ref(ID));
	await settle();
	child.hand(ref(ID2));
	await settle();
	assert.equal(pi.sends.length, 1, "precondition: the second waits behind the first");
	// The registration's 1000 ms keepalive leaves the approval its full 5 s.
	t.mock.timers.tick(4999);
	await settle();
	assert.equal(pi.sends.length, 1, "the second waits while the first's approval stands");
	now += 5000;
	t.mock.timers.tick(1);
	await settle();
	assert.equal(pi.sends.length, 2, "the second is handed over the moment the first can no longer pass the gate");
	assert.ok(pi.sends[1].text.includes(block(ID2)));
	assert.equal((await pi.gate(0))?.action, "handled", "the expired hand-over's late gate is consumed");
	assert.equal((await pi.gate(1))?.action, "transform");
});

/// Scenario: With DOT_AGENT_DECK_INBOX_WATCHER_BACKOFF_MS set, a watcher that exits stays down exactly that long each time.
test("pi_inbox_008 the backoff override fixes every respawn delay", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	process.env.DOT_AGENT_DECK_INBOX_WATCHER_BACKOFF_MS = "250";
	try {
		await started();
		for (let n = 2; n <= 4; n++) {
			watcher().exit(1);
			t.mock.timers.tick(249);
			assert.equal(spawned.length, n - 1);
			t.mock.timers.tick(1);
			assert.equal(spawned.length, n);
		}
	} finally {
		delete process.env.DOT_AGENT_DECK_INBOX_WATCHER_BACKOFF_MS;
	}
});
