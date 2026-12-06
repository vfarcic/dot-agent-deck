# Reading Agents Aloud

Reading lets you hear what your agents did without looking at them: while it is on, the DOT Deck (`dot-agent-deck`) desktop app speaks a one-or-two-sentence summary of each turn an agent finishes, and announces permission prompts, errors and usage limits as they happen. Turn it on with **Reading** in **Settings → Voice**, or by saying "reading on" with voice on. Reading is part of the desktop app's voice control; the TUI has none.

## Reading

While reading is on, the app speaks a summary of each turn any agent on the daemon you are viewing finishes, such as "Tester: all 42 tests pass, nothing changed." It also says, as they happen, a permission prompt ("The coder is asking for permission: Bash: cargo publish."; to answer it, see [Hearing the question with reading on](voice-typing.md#hearing-the-question-with-reading-on)), an error that stops an agent, and a usage limit. With **All daemons** selected, it reads every daemon shown. It does not read an agent's terminal or its full reply aloud.

## What is read where

- **On the dashboard**, and any screen with no agent pane open, every agent on the daemon you are viewing is read.
- **In an agent's pane**, only that agent is read. Anything about other agents is dropped, even mid-sentence; their cards show **Needs Input**, **Error** or **Blocked** when you go back.
- **Back on the dashboard**, every agent is read again from that moment.

## How agents are named

Inside an agent's pane, sentences about it have no name: "All 42 tests pass." Elsewhere they start with the agent's name, and an orchestration's agent is named by the orchestration's title (its **Name**, or the orchestration's own name) and its role: "Login-fix coder: all 42 tests pass." Give each running orchestration a distinct name.

## Turn reading on

Set **Reading** to **On** in **Settings → Voice**, or, with voice on, say "reading on" (or "start reading", "reading mode on", "read to me") on its own. It is off until you turn it on. With reading on, the agents' replies leave your machine to be summarised ([What is sent where](voice.md#what-is-sent-where)); the first time, the app says where they go.

The app says "Reading on.", and **Reading aloud** shows at the top of the window.

- **Only what happens after you turn it on** is read.
- **Reading follows the daemon you view**; switching daemons drops what was still to be said about the old one.
- **The summary** is written by your **Commands** model from the agent's final reply. If it does not answer within about ten seconds, the app says a plain sentence, such as "Tester: turn finished."
- **A turn with no reply**, such as one ending on a tool call, is announced as "Coder: no reply to read." A turn you interrupt is not announced.
- **No backlog**: when several turns of one agent end while the app is speaking, you hear only the latest.

## Stop the speech, or reading

- Say "quiet" (or "be quiet", "silence", "hush", "shush") to cut off what the app is saying. Reading stays on. A bare "stop" (or "stop it", "stop that") does the same while the app is speaking, and while reading is on outside typing mode; in typing mode, when the app is not speaking, "stop" [interrupts the agent](voice-typing.md#interrupt-clear-and-scratch-that).
- **While the app is speaking, only "stop" and "quiet" are heard**; say "stop" first, then your command.
- To turn reading off, say "reading off" (or "stop reading", "reading mode off", "done reading"), or set **Reading** to **Off**. The app says "Reading off."

Voice off turns the microphone off but leaves reading on. The reading switches and "quiet" also work in typing mode.

## Where the voice comes from

**Speech source** in **Settings → Voice** chooses the voice:

| Choice | Voice |
| --- | --- |
| **Auto** (default) | The Commands service's text-to-speech when it has one (an **OpenAI-compatible API** does, the **Anthropic API** does not), otherwise this computer's voice, which also stands in when the service's speech fails. |
| **Provider** | Only the Commands service's text-to-speech. With the Anthropic API, nothing speaks. |
| **System** | Only this computer's voice. Nothing is sent to be spoken. |

With an OpenAI-compatible Commands service, **Read-aloud route**, **Read-aloud model** and **Read-aloud voice** choose how its server is asked (the voice defaults to `alloy`):

| Read-aloud route | What the server is asked | Default model |
| --- | --- | --- |
| **Auto** (default) | **Chat audio** at `api.openai.com`, **Speech endpoint** elsewhere. | The route's |
| **Chat audio** | The Commands endpoint, for a spoken reply. The model must answer with audio. | `gpt-audio-1.5` |
| **Speech endpoint** | The text-to-speech endpoint beside the Commands endpoint (`…/v1/audio/speech` for `…/v1/chat/completions`), which many local speech servers offer. | `gpt-4o-mini-tts` |

- A Commands endpoint that does not end in `/chat/completions` has neither route, so **Auto** uses this computer's voice.
- At OpenAI, `gpt-audio-1.5` takes a few seconds to start a sentence and costs more than `gpt-4o-mini-tts`.
- **OpenAI retires `gpt-4o-mini-tts`, `tts-1` and `tts-1-hd` on 6 January 2027.** With OpenAI as the Commands service, a **Read-aloud model** set to one of them is treated as empty. Update the app to keep OpenAI's voice after that date.
- **On Linux**, the computer's voice needs WebKitGTK built with speech synthesis and a speech engine installed. Without one, use an OpenAI-compatible Commands service with **Auto** or **Provider**.

## Which agents can be read

| Agent | Turn summaries |
| --- | --- |
| Claude Code, Codex, Pi | Yes. |
| OpenCode | Yes, for the agent's own turns, not its subagents'. |
| Antigravity | Yes, from the transcript `agy` keeps under `~/.gemini/antigravity-cli/`. |
| Devin | Expected to work, but not checked. |

Permission prompts, errors and usage limits are announced when the agent reports them, which is when its row shows **needs input**, **failed** or **blocked** ([Session management](../session-management.md)).

**At most 32 agents.** A daemon lets at most 32 agents be read at once, counting every app window that reads it. Agents past the limit are not read, and the app says so once for that daemon.

**Older daemons.** Reading needs a daemon that reports finished turns; under an older one the app says to update `dot-agent-deck` on that machine. Other daemons are still read.

## When reading does not work

| What you see | What to do |
| --- | --- |
| "Reading is not available: this deck's daemon is too old …" | Update `dot-agent-deck` on the machine the daemon runs on. |
| "Reading is not available: the deck did not answer" | Check the daemon is running ([Daemons](daemons.md)), then turn **Reading** off and on. |
| "Reading is not available: this deck is already reporting as many agents' turns as it can." | The daemon reads its limit of 32 agents. Close another app window reading it or stop agents, then turn **Reading** off and on. |
| "Reading could not start for *agent*." | Turn **Reading** off and on. |
| The app keeps reading after voice off | Say "reading off", or set **Reading** to **Off**. |
| "Could not speak: this system has no speech voice" | Set **Speech source** to **Auto** or **Provider** with an OpenAI-compatible Commands service. |
| "Could not speak: the Commands connection has no text-to-speech…" | With the Anthropic API, set **Speech source** to **Auto** or **System**. |
