# Voice Control

The DOT Deck (`dot-agent-deck`) desktop app can be driven by voice: open screens and agents, switch daemons, fill in the New agent dialog, stop agents (after you confirm on screen), dictate into an agent, answer its questions, and hear a short summary of each turn it finishes. Press **Voice off** at the bottom of the window to start listening. Voice control is desktop-only: the TUI has none.

Voice uses two services, set in **Settings → Voice**: **Speech** turns your audio into text, and **Commands** turns that text into one of the app's commands. Read [What is sent where](#what-is-sent-where) before turning it on. The other voice pages are [Voice Commands](voice-commands.md) (naming and choosing things, and each screen's commands), [Typing and Answering Agents by Voice](voice-typing.md) and [Reading Agents Aloud](voice-reading.md).

## Turn on voice control

With the default settings, speech runs in a container on your machine and commands go to OpenAI, so you need Docker and an OpenAI API key.

1. **Start the local speech service.** It listens on port 18000 by default:

   ```bash
   docker run -d -p 18000:8000 ghcr.io/speaches-ai/speaches:0.9.0-rc.3-cpu
   ```

   The first thing you say downloads its speech model, so the first answer takes longer.
2. **Store the Commands key.** Open **Settings → Voice**. Under **Commands** (default **OpenAI-compatible API**), paste your OpenAI API key into **Commands key for api.openai.com** and press **Save**. The panel then reads "A key is stored in your OS keychain."
3. **Turn voice on.** Press **Voice off**. It changes to **Voice on**, and the app listens until you turn it off. Allow microphone access if your operating system asks.
4. **Check it worked:** say "what can I say?". A list of every command opens, split into **On this screen** and **On another screen**. Close it with **Close**.

To turn voice off, press the button again or say "voice off"; the microphone is released. Voice is off whenever the app starts.

Without Docker, choose **OpenAI — needs an OpenAI API key** under **Speech** and store a Speech key; your audio then goes to OpenAI. Without an OpenAI key for Commands, choose **Anthropic API** and store an Anthropic key, or point **Endpoint** at an OpenAI-compatible server on this machine, which needs no key.

## Using it

The row beside the Voice button shows what the app did with each thing you said, until the next one. While the app works out what you meant, it shows the words it heard (*Heard “open settings”*), and it keeps listening meanwhile.

- **Pauses.** When what you have said so far is not a whole command, such as "set the command to be", the app waits about two seconds for the rest and joins it on.
- **Undo.** A command that can be reversed shows an **Undo** button for ten seconds.
- **The computer stays awake** while voice is on; the display can still turn off. On Linux, a power manager that ignores systemd-logind may still suspend.
- **Noise is usually ignored.** Typing, a cough or a notification sound usually does nothing. Speech from somewhere else, such as another person or a video near the microphone, is heard as if you had said it, and a short sound can come back as a word or two, such as "Mm".

What you can do by voice:

| Where | You can |
| --- | --- |
| Anywhere | Close what is open on top; list the commands ("what can I say?"); turn [reading](voice-reading.md) on or off; silence the app's speech ("quiet"); turn voice off; [clear the dashboard's filter](voice-commands.md#filtering-the-dashboard) |
| Dashboard | Open Settings or New agent; [add a deck on another machine](daemons.md#add-a-deck-on-another-machine) ("add a deck", or "add a deck using codex" to start that installed agent without the picker); switch daemon ("switch daemon to build", "select all daemons"); open an agent's pane or card ([Naming an agent](voice-commands.md#naming-an-agent)); show only the agents that need you ("only the ones that need me"); open a daemon's [Card actions](agent-cards-catalog.md#the-card-actions-editor) ("open card actions on build box"); open [Host figures](voice-commands.md#checking-a-daemons-machine) or [the counters](voice-commands.md#checking-the-counters); [scroll](voice-commands.md#scrolling-the-dashboard) and [filter](voice-commands.md#filtering-the-dashboard); open an agent's [pull request](voice-commands.md#pull-requests); [generate a config](voice-commands.md#generating-a-config); [send a saved task](voice-commands.md#interrupted-work); stop an agent or close an orchestration (you confirm by hand) |
| New agent dialog | Choose the daemon; open a directory, go up, use the one shown; [filter directories](voice-commands.md#filtering-directories); choose a Mode chip or the agent to run; set the Name; [set the Command](voice-commands.md#setting-the-command); start; discard |
| An agent's pane | Switch between its [Card tab](agent-cards.md#the-card-tab) and terminal ("show the card", "back to the terminal"); move to the next or previous agent, or the next that needs you; [type into its prompt](voice-typing.md#typing-into-an-agent) and [typing mode](voice-typing.md#typing-mode); [interrupt, clear or scratch that](voice-typing.md#interrupt-clear-and-scratch-that); [answer its question](voice-typing.md#answering-an-agents-question). With typing off: open Card actions, [scroll](voice-commands.md#scrolling-an-agents-pane), open [a pull request](voice-commands.md#pull-requests), [generate a config](voice-commands.md#generating-a-config), or say "stop" or "close this agent" to ask to close it (you confirm by hand) |
| Daemons screen | [Retry or cancel a deck message](voice-commands.md#retrying-or-cancelling-a-deck-message); turn pages |
| Pull request page | [Scroll, open in the browser, close](voice-commands.md#pull-requests) |
| Review project commands | [Approve and start, or cancel](voice-commands.md#approving-project-commands) |
| Star reminder, Antigravity notice | [Answer the star reminder](voice-commands.md#the-star-reminder) or [the Antigravity notice](voice-commands.md#the-antigravity-notice) |

**"Close"** on its own closes what is in front: a confirmation or upgrade dialog as **Cancel** does (an upgrade dialog asking to restart answers **Keep current daemon**), then an agent's output **Reader**. In an agent's pane with typing off, "close this agent" asks to end the agent instead; "back to dashboard" closes the pane and leaves the agent running.

**Names.** Say a daemon, directory, Mode chip or orchestration the way you would say it; the app matches it to what is listed even when the transcription spells it differently ("mini PC" reaches `minipc`). While voice is on, lists on screen are also numbered, so you can [choose by number](voice-commands.md#choosing-by-number).

## How voice understands you

Say what you want the way you would say it to a person. The app goes by meaning, not particular words: "get rid of the tester agent" asks to stop the tester, and "narrate future agent updates aloud" turns [reading](voice-reading.md) on. Phrases on the voice pages are examples, except where a section says only the listed words work, as in [typing mode](voice-typing.md#typing-mode).

**Before a command runs, the app checks that your words ask for it.** If not, nothing happens and the row says what it would have done, often with a phrasing that works: *Heard: “…” — nothing in that asks to stop an agent, so nothing was done; try “stop tester”.* The check can be wrong, so look at what happened; that is also why stopping an agent waits for you to confirm and typing into an agent shows a countdown. If the Commands service is slow or unreachable, the command is refused: *could not check that this asks to …, so nothing was done.*

**Some actions must be asked for on their own:** sending the agent's prompt, discarding the New agent form, starting or stopping typing mode, interrupting, clearing the prompt, "scratch that", turning reading on or off, silencing the app, and, in the New agent dialog, closing it or going back to the Daemons screen. "send it, the meeting is at noon" is refused with *needs to be said on its own*. Typing is the other way round: start by asking to type, and the rest of the sentence is typed.

## Several commands in one sentence

You can ask for up to three things in one sentence, joined by "and", "then", "after that" or "next": "open the overview and then the tester", or in the New agent form "make it a dispatcher, use codex and name it triage bot". They run in order and are reported together.

- **Each part is checked first**, on the screen the earlier parts would leave you on. If any part could not run, nothing runs and the row says which part and why. "open the tester and open the reviewer" is refused, because the tester's pane cannot open another agent.
- **If a part cannot run when its turn comes**, the chain stops there, and the row says which parts ran.
- **A part that matches several things** pauses on a [numbered choice](voice-commands.md#when-a-command-matches-several-things); choosing goes on with the rest. Only one part per sentence may pause.
- **Undo** reverses the whole sentence when every part only moved the view; otherwise no Undo is offered.
- **Order.** Opening the dashboard, Daemons screen or an agent, switching daemons, and choosing the Mode, agent or Name can come before another part; after switching daemons, name agents in a separate command. Anything else (opening Settings or New agent, a directory, stopping an agent) must come last. Starting an agent, sending, discarding, typing and the other on-their-own actions cannot be combined: in "type run the tests and then commit", everything after "type" is typed.
- **Words that weigh options** ("or", "not", "instead", "rather than", "except", "but", "without") make one command: "open settings, not the overview" is refused. Two values where only one can be chosen, such as "make it a dispatcher and a reviewer", become a numbered choice when both are on screen.

## Settings → Voice

| Row | What it sets | Default |
| --- | --- | --- |
| **Speech** | **On this machine — speech container, no key** (endpoint must be on this machine), or **OpenAI — needs an OpenAI API key**, which sends your audio to OpenAI. | On this machine |
| **Commands** | **OpenAI-compatible API — needs that provider's API key**, or **Anthropic API — needs an Anthropic API key**. | OpenAI-compatible API |
| **Endpoint**, **Model** | Each service's URL and model. Choosing a service fills them in (table below). An endpoint must be `https`, or `http` to this machine (`localhost`, `127.x.x.x`, `::1`). | See below |
| **Language** | The language you speak. Commands are English, so another language is for dictating prompts, and commands may then be misheard. **Auto-detect** lets the Speech service guess each time. A model ending in `.en`, such as the default `Systran/faster-whisper-tiny.en`, understands only English; choose a multilingual one such as `Systran/faster-whisper-small`, or OpenAI's `gpt-transcribe`. | English |
| **Max tokens** | The longest answer the Commands model may give, 64 to 32768. Raise it if a reasoning model's answers come back cut off. | 4096 |
| **Send on-screen names** | **On** sends the names on screen so "open the tester" finds the agent, daemon or folder you name. **Off** keeps them on this computer, and commands that need one are refused. | On |
| **Reading**, **Speech source**, **Read-aloud route**, **Read-aloud model**, **Read-aloud voice** | [Reading Agents Aloud](voice-reading.md#turn-reading-on) and [Where the voice comes from](voice-reading.md#where-the-voice-comes-from). | Off, Auto, Auto, empty, empty |
| **Speech key for** / **Commands key for** *host* | A service's API key: paste it and press **Save**, later **Replace** or **Forget**. Shown for OpenAI speech and for a Commands endpoint not on this machine. | None |

| Choice | Endpoint | Model |
| --- | --- | --- |
| Speech, on this machine | `http://127.0.0.1:18000/v1/audio/transcriptions` | `Systran/faster-whisper-tiny.en` |
| Speech, OpenAI | `https://api.openai.com/v1/audio/transcriptions` | `gpt-transcribe` |
| Commands, OpenAI-compatible API | `https://api.openai.com/v1/chat/completions` | `gpt-6-luna` |
| Commands, Anthropic API | `https://api.anthropic.com/v1/messages` | `claude-haiku-4-5` |

Keys are kept in your operating system's credential store (the macOS Keychain, or the Secret Service on Linux), not in the settings file.

### The `[voice]` settings

The panel's values are stored in the `[voice]` table of the [settings file](settings.md#the-settings-file):

| Key | Values |
| --- | --- |
| `[voice.transcription]` | `backend` (`"local"` or `"remote"`), `endpoint`, `model`, `language` (`"auto"` or a two-letter code such as `"en"`, `"de"`, `"sr"`) |
| `[voice.intent]` | `backend` (`"openai_compatible"` or `"anthropic"`), `endpoint`, `model`, `max_tokens` |
| `labels` | `"shared"` or `"withheld"` (**Send on-screen names** On or Off) |
| `reading` | `"off"` or `"on"` |
| `reading_notice` | `"pending"` or `"shown"` |
| `speech` | `"auto"`, `"provider"` or `"system"` |
| `[voice.read_aloud]` | `route` (`"auto"`, `"chat_audio"` or `"audio_speech"`), `model`, `voice` |

An endpoint or model left out takes the backend's default. A `"local"` speech backend with an endpoint off this machine makes the whole file unreadable. At OpenAI's endpoints, a Commands model of `gpt-5-mini` is used as `gpt-6-luna`, and a Speech model of `whisper-1` as `gpt-transcribe`. OpenAI retires `gpt-4o-transcribe` and `gpt-4o-mini-transcribe` on 26 February 2027: change either to `gpt-transcribe` before then.

## What is sent where

- **To the Speech service:** your audio, the model name and the [language](#settings--voice) (nothing with **Auto-detect**). With the default container, it stays on this machine; OpenAI speech also gets your Speech key.
- **To the Commands service, for each utterance it decides:** the words it heard, the app's fixed instructions and answer format, the model name and token limit, and the app's list of commands (each command's id, description, parameter names and kinds, whether it can run on the current screen, and the hint shown when it cannot). When the endpoint is not on this machine, the request also carries your Commands API key. Two more requests at the same time [check that your words ask for the command](#how-voice-understands-you); they carry the same kinds of fields, the commands' descriptions and which screen and dialog state you are in, but no on-screen names.
- **While the pane on screen has a [question waiting](voice-typing.md#answering-an-agents-question):** what you said (when not decided on this machine and typing mode is off) and the question: its text, each option's words and description, the tool it is about with its detail, and your answer so far, whatever **Send on-screen names** is set to.
- **Decided on this machine, sending nothing:**
  - while a question waits, an option's number or words, or "cancel" or "confirm" for its countdown;
  - an utterance starting with "type", "write", "say" or "dictate";
  - "send", "send it", "submit", "enter" or "press enter" said on its own, and in an agent's pane the other send phrases, such as "go ahead";
  - closing the New agent dialog, and in a pane with typing off an [interrupt, clear or scratch phrase](voice-typing.md#interrupt-clear-and-scratch-that) other than a bare "stop";
  - while a [numbered list](voice-commands.md#when-a-command-matches-several-things) is open, a number, a listed name or a way of cancelling it; a [number](voice-commands.md#choosing-by-number) shown on screen;
  - "type on" and "type off" themselves; the [reading](voice-reading.md) switches and "quiet"; anything said while the app is speaking;
  - While [typing mode](#typing-mode) is on, nothing you say is sent to the Commands service at all, so a question is answered only by an option's number or words.
  - Everything else goes to the Commands service. Silence sends nothing.
- **With Send on-screen names on**, the names on screen are sent too: for each agent on the daemons shown, its name, role, CLI name, status, running tool, mode, agent type, the name of its directory (with the directory above it when two agents' directories share a name), orchestration title and start order; each daemon's name, or for a remote daemon with no name its ssh user, host and any non-default port instead; in the New agent dialog, up to 200 directory names, the Mode chips and agent entries; and each orchestration's title and roles. The app adds no full filesystem path, id, prompt text or tool argument of its own, but a name is whatever it was set to, and can itself be a path. Your words are sent as heard either way.
- **With Send on-screen names off**, no names are sent, and commands that need an agent, daemon, directory, mode, agent type or orchestration are refused; choose by number or click instead.
- **With Reading on:** for each finished turn, that agent's final reply for the turn (at most 4,000 characters) and the app's fixed instructions go to the Commands service, without the agent's name. Permission prompts, errors and usage limits are spoken without asking the model.
- **When reading's voice comes from the Commands service:** every sentence the app speaks, including summaries, permission prompts with up to 120 characters of what the agent wants to do, and error announcements, with the Commands key. With the computer's voice, those sentences stay on this computer.

## When it does not work

What went wrong is shown beside the Voice button. Area-specific problems are on [Voice Commands](voice-commands.md#when-a-voice-command-does-not-work), [Typing and Answering Agents by Voice](voice-typing.md#when-typing-or-answering-does-not-work) and [Reading Agents Aloud](voice-reading.md#when-reading-does-not-work).

| What you see | What to do |
| --- | --- |
| "nothing is listening at http://127.0.0.1:18000 …" | Start the speech container with the `docker run` command shown, then press **Voice** again. |
| "no key is stored for *host* …" | Store a key in **Settings → Voice**. |
| The credential store could not be reached | Unlock the keychain, or start a Secret Service provider such as GNOME Keyring; or use services on this machine, which need no key. |
| "no microphone was found …" or "the microphone would not open (…)" | Connect a microphone; on macOS allow the app under System Settings → Privacy & Security → Microphone. Then press **Voice** again. |
| A command is refused as not available here | Say "what can I say?" to see where it works. |
| "nothing in that asks to …" or "needs to be said on its own" | Say it more plainly, or by itself. |
| "could not check that this asks to …" | Check the Commands settings and your connection, then say it again. |
| Commands that name agents or directories never work | Set **Send on-screen names** to **On**, or say the number. |
| Commands misheard since you changed **Language** | Set **Language** back to **English** while you give commands. |
| Another language comes back as English or nonsense | Choose a multilingual Speech model, such as `Systran/faster-whisper-small` or OpenAI's `gpt-transcribe`. |
| A paused command was answered in two halves | Say it again with a shorter pause. |
| Nothing happened and nothing is shown | It was taken for noise: say it again louder or at a steadier pace. |
| Answers are cut off with a reasoning model | Raise **Max tokens**. |
| "only “stop” or “quiet” works while the app is speaking" | Say "stop" or "quiet", then the command. |

## Sections that moved to other voice pages

### Naming an agent

Moved to [Voice Commands](voice-commands.md#naming-an-agent).

### Filtering the dashboard

Moved to [Voice Commands](voice-commands.md#filtering-the-dashboard).

### Setting the command

Moved to [Voice Commands](voice-commands.md#setting-the-command).

### Scrolling the dashboard

Moved to [Voice Commands](voice-commands.md#scrolling-the-dashboard).

### Scrolling an agent's pane

Moved to [Voice Commands](voice-commands.md#scrolling-an-agents-pane).

### Pull requests

Moved to [Voice Commands](voice-commands.md#pull-requests).

### Generating a config

Moved to [Voice Commands](voice-commands.md#generating-a-config).

### Retrying or cancelling a deck message

Moved to [Voice Commands](voice-commands.md#retrying-or-cancelling-a-deck-message).

### Approving project commands

Moved to [Voice Commands](voice-commands.md#approving-project-commands).

### The star reminder

Moved to [Voice Commands](voice-commands.md#the-star-reminder).

### Checking a daemon's machine

Moved to [Voice Commands](voice-commands.md#checking-a-daemons-machine).

### Checking the counters

Moved to [Voice Commands](voice-commands.md#checking-the-counters).

### Interrupted work

Moved to [Voice Commands](voice-commands.md#interrupted-work).

### Filtering directories

Moved to [Voice Commands](voice-commands.md#filtering-directories).

### Choosing by number

Moved to [Voice Commands](voice-commands.md#choosing-by-number).

### The Antigravity notice

Moved to [Voice Commands](voice-commands.md#the-antigravity-notice).

### Long lists are shown in pages

Moved to [Voice Commands](voice-commands.md#long-lists-are-shown-in-pages).

### When a command matches several things

Moved to [Voice Commands](voice-commands.md#when-a-command-matches-several-things).

### Typing mode

Moved to [Typing and Answering Agents by Voice](voice-typing.md#typing-mode).

### Interrupt, clear and scratch that

Moved to [Typing and Answering Agents by Voice](voice-typing.md#interrupt-clear-and-scratch-that).

### Answering an agent's question

Moved to [Typing and Answering Agents by Voice](voice-typing.md#answering-an-agents-question).

### Which questions each agent can answer by voice

Moved to [Typing and Answering Agents by Voice](voice-typing.md#which-questions-each-agent-can-answer-by-voice).

### Reading

Moved to [Reading Agents Aloud](voice-reading.md).

### Where the voice comes from

Moved to [Reading Agents Aloud](voice-reading.md#where-the-voice-comes-from).

### What is read where

Moved to [Reading Agents Aloud](voice-reading.md#what-is-read-where).

### How agents are named

Moved to [Reading Agents Aloud](voice-reading.md#how-agents-are-named).

### Turn it on

Moved to [Reading Agents Aloud](voice-reading.md#turn-reading-on).

### Stop the speech, or reading

Moved to [Reading Agents Aloud](voice-reading.md#stop-the-speech-or-reading).

### Which agents can be read

Moved to [Reading Agents Aloud](voice-reading.md#which-agents-can-be-read).
