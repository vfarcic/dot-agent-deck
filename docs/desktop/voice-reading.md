# Reading Agents Aloud

Reading lets you hear what your agents did without looking at them: while it is on, the DOT Deck (`dot-agent-deck`) desktop app speaks a one-or-two-sentence summary of each turn an agent finishes, and announces permission prompts, errors and usage limits as they happen. Turn it on with **Reading** in **Settings → Voice**, or by saying "reading on" with voice on. Reading is part of the desktop app's voice control; the TUI has none.

## Reading

While reading is on, the app speaks a summary of each turn any agent on the daemon you are viewing finishes, for example "Tester: all 42 tests pass, nothing changed." It also speaks, as soon as they happen:

- a permission prompt: "The coder is asking for permission: Bash: cargo publish." (how to answer it by voice: [Hearing the question with reading on](voice-typing.md#hearing-the-question-with-reading-on));
- an error that stops an agent: "The coder stopped with an error.";
- a usage limit: "The coder hit a usage limit and stopped."

With **All daemons** selected, it reads the agents of every daemon shown. It reads on every screen, so you can follow a whole orchestration from the dashboard, and narrows to one agent while that agent's pane is open ([What is read where](#what-is-read-where)). The app does not read an agent's terminal or its full reply aloud, and the agents themselves are not changed in any way.

## What is read where

- **On the dashboard**, and on any screen with no agent pane open, every agent on the daemon you are viewing is read.
- **In an agent's pane**, whether you opened it on the deck or over the dashboard, only that agent is read: its turn summaries, permission prompts, errors and usage limits. Nothing about any other agent is said, not even a permission prompt or an error; their cards show **Needs Input**, **Error** or **Blocked** when you go back to the dashboard. Whatever the app still had to say about other agents when you opened the pane is dropped, even mid-sentence.
- **Back on the dashboard**, every agent is read again from that moment. What the other agents did while the pane was open is not read out afterwards.

## How agents are named

Inside an agent's pane, a sentence about that agent is said without a name: "All 42 tests pass.", "Asking for permission: Bash: cargo publish."

Everywhere else, each sentence starts with the agent's name: "Tester: all 42 tests pass." An agent that is part of an orchestration is named by the orchestration's title, the heading its group has on the dashboard, followed by the agent's name: "Prd-1401 coder: all 42 tests pass." That title is the **Name** the orchestration was started with, or the orchestration's own name when it was started without one. Give each orchestration you run a distinct name, otherwise two of them name their agents the same way.

## Turn reading on

Reading has one switch, **Reading** in **Settings → Voice**, and it is off until you turn it on. With reading on, the agents' replies leave your machine to be summarised ([Voice Control → What is sent where](voice.md#what-is-sent-where)). Turn it on either way:

- set **Reading** to **On** in **Settings → Voice**; or
- with voice on, say "reading on" (or "start reading", "reading mode on", "read to me") on its own, on any screen.

The app says "Reading on.", and **Reading aloud** is shown at the top edge of the window on every screen for as long as reading is on. The first time you turn it on, the app also says and shows where each turn's reply goes, for example "Each finished turn's reply is sent to api.openai.com to be summarised.", or, when your Commands service runs on this machine, that replies stay on this machine.

What is read from then on:

- **Only what happens after you turn it on.** An agent that starts while reading is on is read from then on, and one that exits stops being read after its last summary.
- **Reading follows the daemon you view.** When you switch daemons, the agents of the daemon you now view are read instead, and whatever the app still had to say about the daemon you left is dropped, even mid-sentence. Opening or closing an agent's pane, Settings or another screen does not stop reading.
- **The summary** is written by the model you set under **Commands**, from the agent's final reply for the turn. If the model does not answer within about ten seconds, or its answer cannot be used, the app says a plain sentence instead, such as "Tester: turn finished."
- **A turn with no reply**, for example one that ends on a tool call without a final message, is still announced: "Coder: no reply to read.", or "No reply to read." with that agent's pane open. A turn you interrupt is not announced.
- **No backlog.** When several turns of one agent end while the app is still speaking, or while that agent's summary is still being written, you hear only its latest. One agent's summary never replaces another agent's, and a permission prompt or error is not dropped that way.

## Stop the speech, or reading

- Say "quiet" (or "be quiet", "silence", "hush", "shush") to cut off what the app is saying and drop anything waiting to be said. Reading stays on, and the next turn is read as usual. A bare "stop" (or "stop it", "stop that") does the same while the app is speaking, and while reading is on outside typing mode; in typing mode, when the app is not speaking, "stop" [interrupts the agent](voice-typing.md#interrupt-clear-and-scratch-that).
- **While the app is speaking, only "stop" and "quiet" are heard.** Everything else you say is ignored, and the row beside the Voice button says only “stop” or “quiet” works while the app is speaking. This keeps the microphone from acting on the app's own voice. To give another command, say "stop" first, then the command. "Voice off" waits the same way, or press the Voice button.
- To turn reading off, say "reading off" (or "stop reading", "reading mode off", "done reading") on any screen, or set **Reading** to **Off** in **Settings → Voice**. Either way, what the app is saying is cut off, nothing more is sent, and the app says "Reading off."

Turning voice off turns the microphone off and leaves reading on: the app keeps reading your agents until you turn **Reading** off.

The reading switches work in typing mode too, so a bare "reading on" or "reading off" said in typing mode switches reading rather than being typed. While reading is on or the app is speaking, the same goes for the "quiet" phrases.

## Where the voice comes from

**Speech source** in **Settings → Voice** chooses the voice:

| Choice | Voice |
| --- | --- |
| **Auto** (default) | The Commands service's text-to-speech when it has one, otherwise this computer's voice. An **OpenAI-compatible API** has one; the **Anthropic API** does not. If the service's speech fails, the computer's voice says the sentence instead. A sentence the service may no longer be sent, because **Reading** was turned off or the Commands service changed in Settings, is not said at all. |
| **Provider** | Only the Commands service's text-to-speech. With the Anthropic API, nothing can speak, and the app says to choose Auto or System. |
| **System** | Only this computer's voice. Nothing is sent to be spoken. |

The service's voice uses the Commands server and key. **Read-aloud route**, **Read-aloud model** and **Read-aloud voice** in **Settings → Voice** (shown when Commands is an OpenAI-compatible API) choose how that server is asked:

| Read-aloud route | What the server is asked | Model when the field is empty |
| --- | --- | --- |
| **Auto** (default) | **Chat audio** at OpenAI (`api.openai.com`), **Speech endpoint** at any other server. | The route's, below |
| **Chat audio** | The Commands endpoint itself, sent the sentence with a request for a spoken reply. The model must be able to answer a chat request with audio, as OpenAI's `gpt-audio-1.5` can. | `gpt-audio-1.5` |
| **Speech endpoint** | The text-to-speech endpoint next to the Commands endpoint, which the server must offer: for a Commands endpoint of `http://localhost:8080/v1/chat/completions`, that is `http://localhost:8080/v1/audio/speech`. Many speech servers that run on your own computer offer it. | `gpt-4o-mini-tts` |

- An empty **Read-aloud voice** asks for the `alloy` voice. Any model and voice the server offers on the route can be used; the empty field shows what it uses. Choose **Chat audio** or **Speech endpoint** yourself for a server that offers both.
- With a Commands endpoint that does not end in `/chat/completions`, there is neither route, and **Auto** uses this computer's voice.
- On **Chat audio**, the app plays a sentence only when the server reports that it read it as written; otherwise **Auto** says it with this computer's voice, and **Provider** does not say it. At OpenAI, `gpt-audio-1.5` takes a few seconds to start a sentence, longer for a long one, and OpenAI charges its audio at a higher rate than `gpt-4o-mini-tts`'s.
- **OpenAI's text-to-speech models retire on 6 January 2027** (`gpt-4o-mini-tts`, `tts-1` and `tts-1-hd`). While the Commands service is OpenAI's, a **Read-aloud model** set to one of them, or to a dated version of one, is treated as empty, and a **Speech endpoint** route with such a model, or an empty one, as **Auto**; the panel then shows the default. To use OpenAI's text-to-speech endpoint until that date, choose **Speech endpoint** with a model that is not one of these. At any other server they are used as written. From that date, an older version of the app reads with this computer's voice under **Auto** and says nothing under **Provider**: update the app to keep OpenAI's voice.

**On Linux, the computer's voice is not always available.** It works when the system's WebKitGTK was built with speech synthesis and a speech engine is installed. Without one, the app says it could not speak because this system has no speech voice, or says nothing at all. Use an OpenAI-compatible Commands service with **Speech source** set to **Auto** or **Provider** instead.

## Which agents can be read

Reading reads every agent on the daemon you are viewing, or only the agent whose pane is open.

| Agent | Turn summaries |
| --- | --- |
| Claude Code, Codex, Pi | Yes. |
| OpenCode | Yes, for the agent's own turns, not its subagents'. A turn that ends before the deck has told the two apart, which it usually does as the turn starts, is not announced. |
| Antigravity | Yes: the reply `agy` ended its turn with, read from the transcript `agy` keeps under `~/.gemini/antigravity-cli/` in your home directory (an `agy` that keeps it anywhere else gets no summary). A turn that goes on with a deck message is announced once it ends after that message. |
| Devin | Expected to work, but not checked. |

Permission prompts, errors and usage limits are announced when the agent reports them, which is when its row on the dashboard shows **needs input**, **failed** or **blocked**; [Session management](../session-management.md) says which agents report which. Pi asks no permission questions of its own; a dialog another Pi extension shows is announced as "Asking for permission.", and can be [answered by voice](voice-typing.md#answering-an-agents-question).

**At most 32 agents.** A daemon lets at most 32 agents be read at once, counting every open window of the app that reads it. On a daemon with more agents than that, the agents past the limit are not read, and the app says once for that daemon: "Reading is not available: this deck is already reporting as many agents' turns as it can." It tries those agents again for about two minutes, and again whenever an agent it reads on that daemon exits.

**Older daemons.** Reading needs a daemon that reports finished turns. Under an older one, the app says once for that daemon: "Reading is not available: this deck's daemon is too old to report finished turns. Update dot-agent-deck on that machine." That machine is the one the daemon runs on. The agents of the other daemons you view are still read. A Pi agent whose deck is older than reading keeps its status and card as before; only its turns cannot be read.

## Reading settings

These rows of **Settings → Voice** belong to reading; the full table is in [Voice Control → Settings → Voice](voice.md#settings--voice).

| Row | What it sets | Default | Settings file |
| --- | --- | --- | --- |
| **Reading** | Whether the app reads your agents' turns aloud. Saying "reading on" or "reading off" also switches it. | Off | `[voice]` `reading` (`"off"` or `"on"`) |
| **Speech source** | Where reading's voice comes from: **Auto**, **Provider** or **System**. | Auto | `[voice]` `speech` (`"auto"`, `"provider"` or `"system"`) |
| **Read-aloud route**, **Read-aloud model**, **Read-aloud voice** | How the Commands service is asked for reading's voice, and which model and voice speak. An empty model or voice uses the default the field shows. | Auto, empty, empty | `[voice.read_aloud]` `route` (`"auto"`, `"chat_audio"` or `"audio_speech"`), `model`, `voice` |

## When reading does not work

What went wrong is shown beside the Voice button, or said aloud.

| What you see | Cause | What to do |
| --- | --- | --- |
| "Reading is already on." after "reading on", or "Reading is not on." after "reading off" | **Reading** was already in the state you asked for. | Nothing to do. |
| "Reading is not available: this deck's daemon is too old to report finished turns. Update dot-agent-deck on that machine." | The daemon you are viewing predates reading. It is said once for that daemon. | Update dot-agent-deck on the machine the daemon runs on. |
| "Reading is not available: the deck did not answer" | The daemon could not be reached. | Check the daemon is running ([Daemons](daemons.md)), then turn **Reading** off and on again. |
| "Reading is not available: this deck is already reporting as many agents' turns as it can." | The daemon you are viewing already reports the turns of as many agents as it allows (32), counting every app window reading it. The agents already being read go on. | Close another app window that reads the same daemon, or stop agents you no longer need, then turn **Reading** off and on again. |
| "Reading could not start for *agent*." | The app could not ask that agent's daemon for its turns. The other agents are still read. | Turn **Reading** off and on again. |
| The app keeps reading after you turned voice off | Voice off turns the microphone off; **Reading** is a separate switch. | Say "reading off" before turning voice off, or set **Reading** to **Off** in **Settings → Voice**. |
| Everything you say is ignored with "only “stop” or “quiet” works while the app is speaking" | The app was speaking when you spoke. | Say "stop" or "quiet", then the command. |
| "Could not speak: this system has no speech voice" | The computer's voice is not available, which happens on Linux without a speech engine. | Set **Speech source** to **Auto** or **Provider** with an OpenAI-compatible Commands service. |
| "Could not speak: the Commands connection has no text-to-speech…" | **Speech source** is **Provider** with the Anthropic API. | Set **Speech source** to **Auto** or **System**. |
| "*Agent*: no reply to read." (or "No reply to read." with its pane open) | The turn ended without a written reply, for example on a tool call. | Nothing to do; the next turn with a reply is summarised. |
