# Voice internals

Maintainer notes on how the desktop app's voice control behaves underneath what the user pages describe. The user pages are [Voice Control](../desktop/voice.md), [Voice Commands](../desktop/voice-commands.md), [Typing and Answering Agents by Voice](../desktop/voice-typing.md) and [Reading Agents Aloud](../desktop/voice-reading.md). The design principle and the checklist for a new voice surface are in [voice-first-design.md](voice-first-design.md); the daemon side of reading is in [turn-replies.md](turn-replies.md).

This page was split out of `docs/desktop/voice.md` when that page was trimmed and split for size (issue #2664). Everything here was on the user page before; it moved because it explains mechanism or rationale rather than what the user does, sees or configures (CLAUDE.md rule 21).

## Noise and invented words from the Speech service

The user page says that noise is ignored and that words nobody said are dropped. The mechanism:

- **Word rate.** The app drops a transcript with more words than could be said in the audio's duration. When that leaves nothing, the utterance is treated as noise: nothing is typed or run, and the row beside the Voice button is left as it was.
- **Word timing.** With a Speech model that reports when each word was spoken (word timestamps), the app also drops words the Speech service places where nobody was speaking. That catches words added in the quiet after the speaker stopped, such as a trailing "Thank you.", while keeping what was actually said. The default local model (`Systran/faster-whisper-tiny.en` behind the speaches container) reports word timing.
- **Without word timing**, as with OpenAI's `gpt-transcribe` and its `gpt-4o` transcription models, only the word count against the duration is checked, so less is caught.
- A short sound can still come back as one or two words ("Mm", "All right"), because that much could have been said in the time.

## The intent check

Before a command the Commands service worked out runs, a separate check asks whether the user's words ask for it (the "nothing in that asks to …" and "needs to be said on its own" refusals). Design points that the user page states only as their effect:

- **It is given the user's words and not the observed names.** Agent labels, folder names, orchestration titles and daemon names are chosen by whoever started the agent or made the folder, and could be crafted to look like an instruction. Keeping them out of the check means a name cannot talk the check into approving a command; a command runs only when the check judges that the user's words ask for it. [voice-first-design.md](voice-first-design.md#6-observed-names-are-untrusted) has the wider rule.
- **It runs concurrently with intent resolution.** The two check requests go out at the same moment as the request that resolves the command, so with the default Commands service the check adds little or no latency. The user page's "What is sent where" lists what those requests carry; a test (`desktop/src/components/VoicePanel.test.tsx`, "keeps the full detail of what is sent on the docs page") pins that list's sentences.
- **It can be wrong**, which is why stopping an agent waits for the user to confirm and typing into an agent shows a countdown (said on the user page until PRD #2662's third trim).
- **It fails closed.** If the Commands service is slow, unreachable or answers with something unreadable, the command is refused ("could not check that this asks to …"), not run.
- Utterances decided locally (send phrases, numbers, reading switches and the rest of the "Decided on this machine" list) skip the check.

## Keeping the machine awake

While voice is on, the app holds a sleep inhibitor, since speech produces no keyboard or mouse input (`desktop/src-tauri/src/voice/wake.rs`, PRD #802). On Linux it takes a systemd-logind inhibitor lock, so a desktop environment whose power manager ignores logind may still suspend. The display is not kept on.

## Prompt commands: interrupt, clear and scratch that

The per-agent keys behind these are in [voice-first-design.md](voice-first-design.md#prompt-commands-and-the-per-agent-keys-prd-1541). The reasons behind the limits the user page states:

- **Interrupt's three-second floor and the "already interrupted" refusal.** On an agent that has already stopped, the same interrupt key opens one of the agent's menus instead of interrupting, so a second interrupt is refused until the agent has started something new, and never within three seconds of the last one.
- **OpenCode's interrupt is two key presses a moment apart**, so when the agent stops on its own between them, the first press may already have gone.
- **A stale interrupt is not sent.** If the agent starts new work (a prompt was sent, or it was seen to stop and start again while the interrupt waited behind earlier input) before the interrupt goes out, nothing is sent, so an interrupt meant for earlier work never stops later work.
- **Claude Code's clear is pressed in two parts a second apart**, which is why typing during a clear is possible there, why the clear stops before its next part when the prompt changes, and why a pending "send it" is cancelled rather than pressing Enter on a half-cleared prompt.
- **Undo after clear** is offered only when every character in the prompt is known to have come from voice dictation since the prompt was last seen sent or cleared; keyboard input, a click in the terminal, an interrupt, or an unseen send/clear make the content unknown.
- **Scratch that refuses after a click in the terminal** because a click may move the prompt's cursor, so the dictated words may no longer be at the end. Switching windows, hovering or scrolling does not move it.
- **The 800-character limit, alone or combined with input just before it**, is there because an agent may take a burst of input as one paste, after which per-dictation deletes no longer line up. Characters a single delete might not remove whole (emoji and similar) are refused for the same reason.
- **Antigravity deletes one character at a time** because `agy` can miss deletes sent all at once.
- **Devin** has no checked keys for interrupting or deleting, so all three commands are refused for it, as for an unrecognised agent or a daemon older than these commands.

## Answering an agent's question

The daemon side is in [agent-questions.md](agent-questions.md). Mechanisms the user page mentions only as effects:

- **Key-pressing agents.** The deck answers Codex, Devin and Antigravity by pressing keys in the pane. That is why it refuses once the user has typed into the prompt after the question appeared (it would press keys into a prompt the user may have moved on), and stops a form it had started.
- **Antigravity.** The deck knows of a permission prompt from `agy`'s own status report; for an `agy` started from a shell inside a pane it reads that report only from the first prompt on, and offers no answers for such an `agy`. Where the pane's command is `agy`, it offers answers only for the command or file that its `agy` hook reported `agy` was about to run or write, and checks just before pressing that the pane shows that menu, pressing nothing otherwise. `agy` shows only the start of the command in its "always allow" options, so those are offered only for a plain command that `agy` shows whole.
- **Codex hooks.** Codex questions arrive through the deck's hooks. The user page once said "this version of the deck adds one more Codex hook"; that hook is installed and trusted with the others when the daemon starts or by `dot-agent-deck hooks install --agent codex`, and Codex sessions already running need a restart to pick it up.

## Reading

The daemon half is in [turn-replies.md](turn-replies.md). Desktop-side behaviour the user page states only as its effect:

- **OpenCode subagents.** A turn is announced only once the deck knows the session it ran in is the agent's main session rather than a subagent's. The deck usually learns that as the turn starts; a turn that ends before it has has no frame and is not announced ([turn-replies.md](turn-replies.md) has the privacy rule behind it).
- **Interrupted turns** produce no turn-end report from the agents that support reading, so they are not announced; "no reply to read" is said only for a reported turn with an empty reply (for example one ending on a tool call). The user page's troubleshooting row once gave "because you interrupted it" as the cause of "no reply to read", which contradicted this; it was corrected in the same trim.
- **Devin** reports its turns the same way Claude Code does, so reading is expected to work for it, but it has not been checked with a running Devin.
- **Coalescing.** When several turns of one agent end while the app is speaking, or while that agent's summary is still being written, only that agent's latest is kept; summaries of different agents never replace one another, and permission prompts and errors are never coalesced away.
- **OpenAI text-to-speech retirement.** Earlier versions of the app asked OpenAI for `gpt-4o-mini-tts`; after OpenAI shuts that model down (6 January 2027) those versions fall back to the system voice under **Auto** and say nothing under **Provider**.

## Moved in the second trim (issue #2664)

Detail the user pages stated and no longer carry, because it describes mechanism rather than what the user does:

- **Reading's agent limit.** When a daemon already reports 32 agents' turns, the app retries the agents past the limit for about two minutes, and again whenever an agent it reads on that daemon exits.
- **Chat audio.** On the **Chat audio** read-aloud route, the app plays a sentence only when the server reports that it read it as written; otherwise **Auto** says it with the system voice and **Provider** says nothing. A sentence that may no longer be sent to the service, because **Reading** was turned off or the Commands service changed, is not said at all.
- **OpenAI text-to-speech retirement.** While the Commands service is OpenAI's, a **Read-aloud model** set to `gpt-4o-mini-tts`, `tts-1`, `tts-1-hd` or a dated version of one is treated as empty, and a **Speech endpoint** route with such a model (or an empty one) as **Auto**.
- **Antigravity reading.** The summary comes from the transcript `agy` keeps under `~/.gemini/antigravity-cli/`; an `agy` that keeps it elsewhere gets no summary. A turn that goes on with a deck message is announced once it ends after that message.
- **Retrying or cancelling deck messages by voice.** A message that has run out of attempts is left out of a retry. Closing the confirmation while it works, or choosing another daemon, stops it before the next message, and the app says how many it reached.
- **Clearing the prompt in Claude Code.** Typing during a clear stops it, and a pending "send it" is cancelled rather than pressing Enter on a half-cleared prompt; once the prompt changed after a clear, Undo types nothing.

## Moved in the third trim (PRD #2662)

A third trim made room under the `llms-full.txt` cap for PRD #2662's pages. These points left the voice pages; they still describe the behaviour.

- **Staleness and the command's own changes.** What the user's own spoken command changes, such as the question it asks or the list it shows again, does not count against what they say next, once that change is on screen. The window a change is checked over is while the words were said and while the app worked out what was said.
- **Names over modes.** A name the screen shows wins over a mode of the same name.
- **Command text.** "Set the command to …" puts the words into **Command** exactly as heard, minus a final full stop and surrounding quotes.
- **Scrolling a Devin pane** by voice has not been checked.
- **Send it and the user's own keys.** If the user types or presses `Enter` just after "send it", the app cancels its own `Enter` and says so.
- **Matching an answer** to a question's options, and the Claude Code 2.1.337 **Type something.** label, are in [agent-questions.md](agent-questions.md); the clear's reach of about 1,280 characters in Claude Code is in [voice-first-design.md](voice-first-design.md).
- **Reading needs turn reports.** Reading needs a daemon that reports finished turns ([turn-replies.md](turn-replies.md)).
- **Changed under the user.** If the user switches daemons, or the agent is replaced under the same name, while the app is working out what was said, the command runs nothing and the app says why; the Voice Commands troubleshooting row keeps the fix.
- **Choosing by start time.** "When it started" in a list of matches needs a daemon that reports start times.
