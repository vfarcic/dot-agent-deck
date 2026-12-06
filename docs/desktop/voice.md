# Voice Control

The DOT Deck (`dot-agent-deck`) desktop app can be driven by voice: open screens and agents, switch daemons, fill in and submit the New agent dialog, stop agents (after you confirm on screen), dictate into an agent, answer the question an agent is waiting on, and hear a short spoken summary of each turn an agent finishes. Press **Voice off** at the bottom of the window to start listening. Voice control is a desktop-app feature: the TUI has no voice control.

Voice needs two services, set in **Settings → Voice**: **Speech** turns your audio into text, and **Commands** turns that text into one of the app's commands. Read [What is sent where](#what-is-sent-where) before turning it on. Voice commands are English, and speech is transcribed as English unless you choose another language or **Auto-detect** in [Settings → Voice](#settings--voice), for dictating prompts in another language.

The other voice pages:

- [Voice Commands](voice-commands.md): naming agents, choosing by number, picking from several matches, and the commands for each screen and dialog (filters, scrolling, pull requests, config generation, deck messages, project-command approval, a daemon's host figures, the counters, interrupted work).
- [Typing and Answering Agents by Voice](voice-typing.md): dictating prompts, typing mode, interrupting an agent, clearing its prompt, "scratch that", and answering an agent's questions.
- [Reading Agents Aloud](voice-reading.md): hearing each finished turn, permission prompt and error.

## Turn on voice control

With the default settings, speech runs in a container on your machine and commands go to OpenAI, so you need Docker and an OpenAI API key.

1. **Start the local speech service.** It listens on port 18000 by default:

   ```bash
   docker run -d -p 18000:8000 ghcr.io/speaches-ai/speaches:0.9.0-rc.3-cpu
   ```

   The first thing you say downloads its speech model, so the first answer takes longer.
2. **Store the Commands key.** Open **Settings → Voice**. Under **Commands** (default **OpenAI-compatible API**), paste your OpenAI API key into **Commands key for api.openai.com** and press **Save**. The panel then reads "A key is stored in your OS keychain."
3. **Turn voice on.** Press **Voice off** at the bottom of the window. It changes to **Voice on**, and the app listens continuously until you turn it off. Your operating system may ask the first time whether the app may use the microphone; allow it.
4. **Check it worked:** say "what can I say?". A list of every command opens, split into **On this screen** and **On another screen**. Close it with **Close**.

To turn voice off, press the button again or say "voice off". The microphone is released when voice is off. Voice is off whenever the app starts.

To avoid the Docker step, choose **OpenAI — needs an OpenAI API key** under **Speech** and store a Speech key; your audio then goes to OpenAI. To avoid an OpenAI key for Commands, choose **Anthropic API** and store an Anthropic key, or point **Endpoint** at an OpenAI-compatible server on this machine, which needs no key.

## Using it

What the app did with each thing you said appears in the row beside the Voice button and stays until the next one:

- **While it works out what you meant**, the row shows the words it heard, for example *Heard “open settings”*; the answer then replaces them, and when the answer quotes your words itself (*Heard: “…” — no matching action.*) they are shown only once. The app keeps listening meanwhile, so you can go on talking.
- **You can pause in the middle of a command.** When what you have said so far does not make a whole command, such as "set the command to be", the app waits about two seconds for the rest before saying it found nothing, and joins what you say next onto it. A complete command runs without that wait.
- **Undo.** When a command can be reversed, an **Undo** button is shown beside it for ten seconds.
- **Larger text.** While voice is on, the row's text is larger, so you can read it from where you sit, and a long message wraps onto more lines instead of being cut off.
- **The computer stays awake.** While voice is on, the app keeps the computer from going to sleep from inactivity, because speaking produces no keyboard or mouse input. The display can still turn off. On Linux this goes through systemd-logind; a desktop environment whose power manager ignores logind may still suspend.

**Noise is usually ignored.** Sounds that are not speech, such as typing, a breath, a cough, a knock on the desk, a notification sound or other noise in the room, usually run and type nothing, and the row stays as it was. Speech from somewhere else is still speech: another person talking, or a television or video playing near the microphone, is heard as if you had said it. The Speech service sometimes answers a sound with words nobody said, such as a whole sentence for a cough; the app drops words that could not have come from the sound, and words such as "Thank you." added in the quiet after you stopped. A short sound can still come back as one or two words, such as "Mm" or "All right". More of this is caught with a Speech model that reports when each word was spoken, such as the default model on this machine, than with OpenAI's `gpt-transcribe` (the default when Speech is OpenAI) or its `gpt-4o` transcription models.

What you can do by voice, by screen:

| Where | You can |
| --- | --- |
| Anywhere, including an agent's pane | Close what is open over the screen (a pane, Settings, a dialog, a confirmation, an upgrade dialog, an agent's output Reader, a daemon's Host figures); list the commands ("what can I say?"); turn [reading](voice-reading.md) on and off; silence the app's speech ("quiet"); turn voice off; [clear the dashboard's filter](voice-commands.md#filtering-the-dashboard) |
| Dashboard | See the list below the table. |
| New agent dialog | Choose the daemon; open a directory, go up, use the directory shown; [filter the directories](voice-commands.md#filtering-directories) or clear the filter; choose a Mode chip or the agent to run; set the Name; [set the Command](voice-commands.md#setting-the-command); start; discard |
| An agent's pane | See the list below the table. |
| A pull request page | [Scroll it, open it in your system browser, or close it](voice-commands.md#pull-requests) |
| Review project commands | [Approve the commands shown and start the orchestration, or cancel](voice-commands.md#approving-project-commands) |
| The star reminder | [Star the repository, be reminded later, or stop being asked](voice-commands.md#the-star-reminder) |
| The Antigravity notice | [Open the issues page, or stop the notice](voice-commands.md#the-antigravity-notice) |

On the **Dashboard** you can:

- open Settings, or New agent;
- [add a deck on another machine](daemons.md#add-a-deck-on-another-machine), such as "add a deck", which does what the Dashboard's **Add a deck** button does, or "add a deck using codex", which starts that installed agent without the picker;
- switch which daemon the app shows, such as "switch daemon to build", or show them all with "select all daemons";
- open an agent's pane by asking for it and naming it the way you think of it ("open tester", "show me the tester"), or its card ("show the coder's card") ([Naming an agent](voice-commands.md#naming-an-agent));
- show only the agents that need you, in the Table or the Cards view ("only the ones that need me"; [Needs you only](voice-commands.md#filtering-the-dashboard));
- open a daemon's [Card actions](agent-cards-catalog.md#the-card-actions-editor) ("open card actions on build box"; with one daemon, "open card actions" is enough; with several, it opens the daemon your selected cards are on when they are all on one, and otherwise the app asks which daemon);
- [open a daemon's Host figures](voice-commands.md#checking-a-daemons-machine), [open the counters](voice-commands.md#checking-the-counters), [scroll](voice-commands.md#scrolling-the-dashboard) and [filter](voice-commands.md#filtering-the-dashboard) the dashboard;
- [open an agent's pull request](voice-commands.md#pull-requests), [ask an agent to generate the project's config](voice-commands.md#generating-a-config), or [send an agent its saved task](voice-commands.md#interrupted-work) after a restart started it over;
- stop an agent or close an orchestration: the app shows the same confirmation as the buttons, and nothing stops until you confirm by hand.

In **an agent's pane** you can:

- switch between its [Card tab](agent-cards.md#the-card-tab) and its terminal ("show the card"; "close the card", "show the terminal" or "back to the terminal");
- move to the next or previous agent, or the next one that needs you, or open another agent's pane on its Card tab ("show the coder's card", [Agent Cards → By voice](agent-cards.md#by-voice));
- with typing off, open the [Card actions](agent-cards-catalog.md#the-card-actions-editor) editor of the agent's daemon ("open card actions") and use its commands, as the Card tab's **Edit** does;
- [type into the agent's prompt and submit it](voice-typing.md#typing-into-an-agent), turn [typing mode](voice-typing.md#typing-mode) on and off, and in typing mode [interrupt the agent, clear its prompt, or scratch what you last dictated](voice-typing.md#interrupt-clear-and-scratch-that);
- [answer the question the agent is waiting on](voice-typing.md#answering-an-agents-question);
- with typing off, [scroll back through what the agent wrote](voice-commands.md#scrolling-an-agents-pane), [open its pull request or another agent's](voice-commands.md#pull-requests), or [ask it to generate the project's config](voice-commands.md#generating-a-config);
- with typing off, say "stop" or "close this agent" on its own to ask to close the open agent (confirm by hand).

**"Close"** on its own closes what is in front:

- With a confirmation or an upgrade dialog open, it closes that dialog the way **Cancel** or `Esc` does and leaves everything behind it as it was. While an upgrade is running, the dialog stays open and the app says why; when the dialog is asking whether to restart and stop running agents, "close" answers **Keep current daemon**, so nothing is stopped.
- With an agent's output **Reader** open, it closes the Reader, unless a confirmation or Settings is open over it, which closes first.
- In an agent's pane with typing off, **"close this agent"**, **"close the agent"** or **"close agent"** instead asks to end that agent, opening its **Close agent** confirmation. **"Back to dashboard"** closes the pane without ending the agent.

**Daemon names.** Say a daemon's name the way you would say it. The app picks the daemon you meant from the ones the **Daemon** selector lists, even when the transcription spells it differently: "Select mini PC, demon" reaches a daemon named `minipc`, and "Switch to InMotionDeck" one named `inmotion`. The same goes for directories, Mode chips and orchestrations. With **Send on-screen names** set to **Off**, a command that needs a daemon, directory, mode, agent or orchestration is refused, and the app says why; say its number ([Choosing by number](voice-commands.md#choosing-by-number)) or click it instead.

While voice is on, the agents, daemons, directories and modes on screen are numbered, and saying a number chooses one; long lists in the New agent dialog and on the Daemons screen are shown a page at a time; and when what you said matches more than one thing, the app lists the matches for you to choose from. [Voice Commands](voice-commands.md) covers all three.

## How voice understands you

Say what you want the way you would say it to a person. The app goes by what your sentence means, not by particular words, so "destroy the tester" and "get rid of the tester agent" ask to stop the tester just as "stop the tester" does (and, as with every stop, open the confirmation you answer by hand), "throw away this draft" discards the New agent form, and "narrate future agent updates aloud" turns [reading](voice-reading.md) on. Most phrases the voice pages give are examples, not a list to learn. Where only the listed words work, the section says so: in [typing mode](voice-typing.md#typing-mode), for instance, only the phrases it lists act as commands, because everything else you say is typed.

**Before a command runs, the app checks that your words ask for it.** If the app judges that they do not, nothing happens, and the row says what the app would have done, often with a way of saying it that works: *Heard: “…” — nothing in that asks to stop an agent, so nothing was done; try “stop tester”.* Say it again in plainer words.

**Some actions need to be asked for on their own.** These run only when the app judges that your whole sentence is that one request:

- sending the agent's prompt, and discarding the New agent form;
- starting or stopping typing mode, interrupting the agent, clearing its prompt, and scratching what you last dictated;
- turning reading on or off, and silencing the app's speech;
- while the New agent dialog is open, closing what is on top or going back to the Daemons screen, which would leave the form.

A sentence that also says something else, such as "send it, the meeting is at noon", is refused: *Heard: “…” — asking to send the agent's prompt needs to be said on its own, like “send it”, so nothing was done.* Say the request by itself. In typing mode, its own phrases work as [Typing mode](voice-typing.md#typing-mode) describes, including "send it" as a separate last sentence. Typing into an agent is the other way round: start by asking to type, and the rest of the sentence is what is typed.

**The check looks only at your words.** Agent labels, folder names, orchestration titles and daemon names are chosen by whoever started those agents or made those folders, and could be written to look like an instruction, so the check that decides whether your words ask for a command is not given those names. Like any judgement of what a sentence means, it can be wrong, so check what happened after you speak. That is also why stopping an agent or closing an orchestration still waits for you to confirm by hand, and why typing into an agent shows a countdown you can stop.

**The check adds little or no wait** with the default Commands service. What the app works out on this machine ([What is sent where](#what-is-sent-where)), such as "send it", a number, or "reading on", runs without it. If the Commands service is slow to answer or cannot be reached, the command is refused rather than run: *Heard: “…” — could not check that this asks to stop an agent (…), so nothing was done.* Say it again once the service answers.

## Several commands in one sentence

You can ask for up to three things in one sentence, one after another, joined by words such as "and", "then", "and then", "after that" or "next": "open the overview and then the tester", "show the dashboard, then open the reviewer", or, in the New agent form, "make it a dispatcher, use codex and name it triage bot". The app runs them in the order you said them and reports them together: *Opening the agent dashboard, then opening tester.*

- **Each part is checked on its own words before anything runs**, the way a command said by itself is ([How voice understands you](#how-voice-understands-you)), on the screen the parts before it would leave you on. If any part could not run there, nothing runs, and the row says which part and why: *Heard: “…” — step 2 (“open the reviewer”) could not run: …; nothing was done.* "open the tester and open the reviewer" is refused this way, because opening the tester leaves you in its pane, where you cannot open another agent.
- **If a part cannot run when its turn comes, the chain stops there**, for example because the screen is not the one that part was checked on. The row says which part stopped and which ran before it, so you know what to undo by hand: *Step 2 (“the tester”) was refused: you moved to another screen. Step 1 (“open the overview”) ran.*
- **A part that matches several things pauses the sentence on a numbered choice.** "open the overview and then the tester", with two agents called tester, opens the dashboard and then asks *Which agent?* ([When a command matches several things](voice-commands.md#when-a-command-matches-several-things)). Choosing one opens it and goes on with the rest of the sentence, each part checked again first. Cancelling, letting the choice run out or saying something that is not an answer drops the rest: *Choice closed. Step 1 (“open the overview”) ran; the rest of that sentence was not done.* A sentence pauses like this at most once; a second part that matches several things is refused before anything runs.
- **Undo reverses the whole sentence or is not offered.** When every part moved the view, such as opening the overview and then an agent, one **Undo** puts back the screen you started from. When any part did something else, such as opening Settings, choosing in the New agent form or switching daemons, no Undo is offered.

What can go where:

- **Before another part**: opening the dashboard, the Daemons screen or an agent; switching daemons; and, in the New agent form, choosing the Mode, choosing the agent to run and setting the Name. After switching daemons, a later part cannot name an agent or an orchestration, because that daemon's agents are not shown yet: say it as a separate command.
- **Only last**: anything else that can be said this way, such as closing what is on top, opening Settings, opening New agent, opening a directory, or stopping an agent or closing an orchestration (which still opens the confirmation you answer by hand). Moving the view is also last-only while the New agent dialog is open.
- **Not combined with other commands**: starting a new agent, sending the agent's prompt, discarding the New agent form, typing into an agent, turning typing mode on or off, and the other requests that must be said on their own ([How voice understands you](#how-voice-understands-you)). A sentence that starts by asking to type is one request to type: in "type run the tests and then commit", the "and then commit" is part of what is typed.

**Words that weigh one thing against another make it one command.** A sentence with "or", "not", "instead", "rather than", "except", "but" or "without" in it is not split into parts: "open settings, not the overview" is refused with *say one command at a time*. Naming two values where only one can be chosen, such as "select docs and dot-agent-deck directories" or "make it a dispatcher and a reviewer", is one choice rather than two commands: the app asks which one, as a numbered choice, when both are on screen, and refuses the sentence when one of them is not.

## Settings → Voice

| Row | What it sets | Default |
| --- | --- | --- |
| **Speech** | Where speech is turned into text. **On this machine — speech container, no key** uses a local container and sends no key; its endpoint must be on this machine. **OpenAI — needs an OpenAI API key** sends your audio to OpenAI. | On this machine |
| **Commands** | Where the text is turned into a command. **OpenAI-compatible API — needs that provider's API key**, or **Anthropic API — needs an Anthropic API key**. | OpenAI-compatible API |
| **Endpoint**, **Model** | The URL and model of each service. Choosing a service fills in its usual values (table below); change them to use another provider or a local server. An endpoint must be `https`, or `http` to this machine (`localhost`, `127.x.x.x`, `::1`). | See below |
| **Language** | The language you speak, which the Speech service is told. Commands, typing mode's "type off" and "send it" included, are English, so choose another language to dictate prompts in it, knowing that commands may then be misheard; the panel says so. **Auto-detect** lets the Speech service work out the language each time you speak, and a short command can then be heard as another language. A model whose name ends in `.en`, such as the default `Systran/faster-whisper-tiny.en`, understands English only, whatever this row says (the panel says so); choose a multilingual model such as `Systran/faster-whisper-small` for another language. Changing the Speech service keeps the language. | English |
| **Max tokens** | The longest answer the Commands model may give, 64 to 32768. A model that reasons spends part of this on its reasoning; raise it if answers come back cut off. | 4096 |
| **Send on-screen names** | **On** sends the names on screen with each command, so commands such as "open the tester" find the agent, daemon or folder you name. **Off** keeps those names on this computer, and commands that need one are refused ([What is sent where](#what-is-sent-where)). | On |
| **Reading** | Whether the app reads your agents' turns aloud ([Reading Agents Aloud](voice-reading.md)). Saying "reading on" or "reading off" also switches it. | Off |
| **Speech source** | Where reading's voice comes from: **Auto**, **Provider** or **System** ([Where the voice comes from](voice-reading.md#where-the-voice-comes-from)). | Auto |
| **Read-aloud route**, **Read-aloud model**, **Read-aloud voice** | How the Commands service is asked for reading's voice, and which model and voice speak ([Where the voice comes from](voice-reading.md#where-the-voice-comes-from)). Shown when Commands is an OpenAI-compatible API. An empty model or voice uses the default the field shows. | Auto, empty, empty |
| **Speech key for** / **Commands key for** *host* | The API key for a service that needs one: paste it and press **Save**, then **Replace** or **Forget** it later. Shown for the OpenAI speech service, and for a Commands endpoint that is not on this machine. | None |

The values each choice fills in:

| Choice | Endpoint | Model |
| --- | --- | --- |
| Speech, on this machine | `http://127.0.0.1:18000/v1/audio/transcriptions` | `Systran/faster-whisper-tiny.en` |
| Speech, OpenAI | `https://api.openai.com/v1/audio/transcriptions` | `gpt-transcribe` |
| Commands, OpenAI-compatible API | `https://api.openai.com/v1/chat/completions` | `gpt-6-luna` |
| Commands, Anthropic API | `https://api.anthropic.com/v1/messages` | `claude-haiku-4-5` |

Keys are stored in your operating system's credential store (the macOS Keychain, or the Secret Service on Linux), not in the settings file: one key for **Speech** and one for **Commands**. The panel says whether a key is stored, or that the credential store could not be reached.

### The `[voice]` settings

The panel's values are stored in the `[voice]` table of the [settings file](settings.md#the-settings-file):

| Key | Values |
| --- | --- |
| `[voice.transcription]` | `backend` (`"local"` or `"remote"`), `endpoint`, `model`, `language` (`"auto"`, or a two-letter language code such as `"en"`, `"de"` or `"sr"`; one the panel does not offer means English) |
| `[voice.intent]` | `backend` (`"openai_compatible"` or `"anthropic"`), `endpoint`, `model`, `max_tokens` |
| `labels` | `"shared"` or `"withheld"`: **Send on-screen names** On or Off |
| `reading` | `"off"` or `"on"` |
| `reading_notice` | `"pending"` or `"shown"`: whether the app has said where replies go, the first time reading was turned on |
| `speech` | `"auto"`, `"provider"` or `"system"` |
| `[voice.read_aloud]` | `route` (`"auto"`, `"chat_audio"` or `"audio_speech"`), `model` and `voice`, the last two left out for the default |

- An endpoint or model left out takes the chosen backend's value from "The values each choice fills in" under [Settings → Voice](#settings--voice).
- A `"local"` speech backend with an endpoint off this machine is refused, and the app then treats the whole file as unreadable.
- **Retired OpenAI models.** OpenAI retires `gpt-5-mini` on 11 December 2026, so a Commands model of `gpt-5-mini` at `https://api.openai.com/v1/chat/completions`, which earlier versions filled in, uses `gpt-6-luna` instead, and the panel shows `gpt-6-luna`. OpenAI retires `whisper-1` on 26 February 2027, so a Speech model of `whisper-1` at `https://api.openai.com/v1/audio/transcriptions` uses `gpt-transcribe` instead, and the panel shows `gpt-transcribe`. At any other endpoint, such as a speech server on this machine, either model is used as written.
- OpenAI's `gpt-4o-transcribe` and `gpt-4o-mini-transcribe` retire on 26 February 2027 too and are used as written, so if your Speech model is one of them, change it to `gpt-transcribe` before then.

## What is sent where

- **To the Speech service:** your audio, the model name and the [language](#settings--voice) (English unless you chose another; nothing with **Auto-detect**). With the default local container, it stays on this machine. The OpenAI speech option also sends your Speech key.
- **To the Commands service, for each utterance it decides:** the words it heard, the app's fixed instructions and answer format, the model name and token limit, and the app's list of commands (each command's id, description, parameter names and kinds, whether it can run on the current screen, and the hint shown when it cannot). When the endpoint is not on this machine, the request also carries your Commands API key.
- **To the Commands service, with each utterance it decides:** two more requests, sent at the same time, to [check that your words ask for the command](#how-voice-understands-you). Each carries the words it heard, the app's fixed instructions and answer format, the model name and token limit, the app's own description of each of its commands, which screen you are on and whether the New agent dialog is closed, open, showing a folder list or showing its form, with your Commands API key when the endpoint is not on this machine. They carry no on-screen names, whether **Send on-screen names** is on or off; your words can still contain any name you said.
- **To the Commands service, while the pane on screen has a [question waiting](voice-typing.md#answering-an-agents-question):** what you said, when it was not decided on this machine (below) and typing mode is off, and the question itself — each question's text and heading, each option's words, description and what an "always" option covers, the tool the question is about with its detail (for example the command the agent wants to run), and the answer you have given so far. This is sent whether **Send on-screen names** is on or off, because the question cannot be answered without it.
- **Decided on this machine, sending nothing:**
  - while a question is waiting, an utterance that names an option by its number, its words or a part of them, that fits several options or names a number no option has, the words for an option that asks for your own words, or "cancel" or "confirm" while the answer's countdown or confirmation is showing;
  - an utterance that starts with the word "type", "write", "say" or "dictate" followed by words to type;
  - one that is, in its entirety, "end", "send", "send it", "submit", "enter" or "press enter" (case, punctuation and a word such as "okay" or "please" before or after it ignored); in an agent's pane with no question waiting, one that is in its entirety one of the other send phrases, such as "go ahead" or "finished";
  - while the New agent dialog is open, one that is in its entirety a way of closing it, such as "close", "cancel" or "close new agent";
  - in an agent's pane with typing mode off, one that is in its entirety an [interrupt, clear or scratch phrase](voice-typing.md#interrupt-clear-and-scratch-that) other than a bare "stop", which is answered by asking you to say "typing on" first;
  - while a [numbered list](voice-commands.md#when-a-command-matches-several-things) is open, a number, a listed name or a way of cancelling it;
  - while the lists on screen show [numbers](voice-commands.md#choosing-by-number), a number on its own or after the list's name, such as "three" or "select directory 13";
  - "type on" and "type off" themselves; the [reading](voice-reading.md) switches, such as "reading on" and "reading off"; while reading is on or the app is speaking, "quiet" and the other ways of silencing it;
  - anything said while the app is speaking, which is dropped unless it is "stop" or "quiet";
  - While [typing mode](#typing-mode) is on, nothing you say is sent to the Commands service at all: it is typed into the agent, matched to the options of a question the agent is waiting on, or, for the few phrases that still work (interrupt, clear the prompt and scratch that among them), handled on this machine. So with typing mode on, a question is answered only by an option's number or words, not by "go ahead" or "sure".
  - Everything else goes to the Commands service, including "go ahead" said outside an agent's pane (with the New agent dialog open, it starts the agent) or while a question is waiting there. Silence sends nothing.
- **With Send on-screen names on**, each request that works out the command also sends the names on screen:
  - each agent on the selected daemon with its name, role, CLI name, status and running tool, its mode, its agent type, the name of its directory (with the directory above it when two agents' directories share a name), its orchestration's title, and the order the agents started in, and the name of the daemon those agents are on;
  - with **All daemons** selected, the same for the agents on each other daemon the dashboard shows, under that daemon's name;
  - each daemon's name, and for a remote daemon with no name its ssh user, host and any non-default port instead;
  - while the New agent dialog shows a directory, up to 200 directory names from it and whether it has a parent; the dialog's Mode chips (including the project's orchestration names) and agent entries;
  - each orchestration's title and roles.

  The app adds no full filesystem path, id, prompt text or tool argument of its own, but a name is whatever it was set to, and can itself be a path. When you name an agent by what it was last asked to do, the app compares your words with that agent's prompt on this machine; the prompt itself is not sent. Your words are sent as heard either way, and can themselves contain a name, a path or anything else you said.
- **With Reading on** ([Reading Agents Aloud](voice-reading.md)), each turn any agent on the daemon you are viewing finishes sends to the Commands service that agent's final reply for the turn (at most 4,000 characters: a longer reply is sent as its beginning and its end) and the app's fixed instructions, with the Commands key when the endpoint is not on this machine. The agent's name is not sent: the app adds it to the sentence itself. A turn with no reply sends nothing. Permission prompts, errors and usage limits are spoken without asking the model. No reply is sent while **Reading** is off.
- **To the speech service, when the voice comes from the Commands service** ([Where the voice comes from](voice-reading.md#where-the-voice-comes-from)): every sentence the app speaks, including summaries, permission prompts with up to 120 characters of what the agent wants to do, and error announcements, with the Commands key; a sentence about another agent than the one whose pane is open includes that agent's name. With the computer's voice, those sentences stay on this computer. Nothing is sent to be spoken while **Reading** is off.
- **With Send on-screen names off**, none of those names is sent, and commands that need an agent, daemon, directory, mode, agent type or orchestration are refused, with the reason; choose by number or click instead. Your words are still sent as heard. Reading sends no names to the Commands service, and the provider's speech service still hears the names in the sentences it speaks.

The panel says this in one sentence beside the **Commands** setting, and what reading sends in one sentence under **Reading**; this list is the full detail.

## When it does not work

What went wrong is shown beside the Voice button. Problems specific to one area are on its page: [Voice Commands](voice-commands.md#when-a-voice-command-does-not-work) (names, numbers, pages), [Typing and Answering Agents by Voice](voice-typing.md#when-typing-or-answering-does-not-work) (typing mode, interrupt, clear, scratch, answers) and [Reading Agents Aloud](voice-reading.md#when-reading-does-not-work).

| What you see | Cause | What to do |
| --- | --- | --- |
| "nothing is listening at http://127.0.0.1:18000 — start the speech service with `docker run …`" | The local speech container is not running, or listens on another port. | Run the `docker run` command it shows, then press **Voice** again. |
| "no key is stored for *host* — add one in Settings → Voice" | The service needs a key and none is stored. | Store one in **Settings → Voice**. |
| The credential store could not be reached | No keychain or Secret Service is available (for example a Linux session with no Secret Service provider), or it is locked. | Unlock it, or install and start a Secret Service provider such as GNOME Keyring; or use services on this machine, which need no key. |
| "no microphone was found on this machine", or "the microphone would not open (…)" | No input device, or the app may not use it. | Connect a microphone and check it is the system's input device; on macOS, allow the app under System Settings → Privacy & Security → Microphone. Then press **Voice** again. |
| A command is refused as not available here | It works on another screen. | Say "what can I say?" to see where each command works. |
| "nothing in that asks to …, so nothing was done" | The app did not judge that your words ask for the action it was about to run. | Say what you want more plainly, or use the phrasing the row suggests. |
| "asking to … needs to be said on its own, like “…”, so nothing was done" | The app runs that action only when it judges that your whole sentence asks for it alone. | Say the request by itself, such as "send it" or "discard". |
| "could not check that this asks to … (…), so nothing was done" | The Commands service was slow to answer, could not be reached, or gave an answer the app could not read. Nothing ran. | Check the Commands settings and your connection, then say it again. |
| Commands that name agents or directories never work | **Send on-screen names** is **Off**. | Set it to **On**, or say the number or click instead. |
| Commands are misheard, or come back in another language, since you changed **Language** | Commands are English, and the Speech service now expects another language, or works it out each time with **Auto-detect**. | Set **Language** back to **English** in **Settings → Voice** while you give commands. |
| Speech in another language comes back in English, or as nonsense | The Speech model understands English only: its name ends in `.en`, as the default local model's does. | Choose a multilingual model in **Settings → Voice**, such as `Systran/faster-whisper-small`. |
| A command you paused in the middle of was answered in two halves | You paused for longer than the app waits for the rest, which is a few seconds. | Say the whole command again, with a shorter pause. |
| You dictated quickly and nothing was typed, with nothing shown | The app could not match that many words to how long you spoke, and dropped them as if they were noise. | Say it again at a steadier pace, and report it with the Speech model you use. |
| You said something and nothing happened, with nothing shown | The app took it for noise rather than speech, usually because it was very short or quiet. | Say it again a little louder or closer to the microphone. |
| Answers are cut off or not understood with a reasoning model | **Max tokens** is too low for its reasoning. | Raise **Max tokens**. |
| Everything you say is ignored with "only “stop” or “quiet” works while the app is speaking" | The app was speaking when you spoke. | Say "stop" or "quiet", then the command. |

## Sections that moved to other voice pages

These headings moved to [Voice Commands](voice-commands.md), [Typing and Answering Agents by Voice](voice-typing.md) or [Reading Agents Aloud](voice-reading.md); each keeps a pointer here so older links still land.

### Naming an agent

Moved: see [Naming an agent](voice-commands.md#naming-an-agent).

### Filtering the dashboard

Moved: see [Filtering the dashboard](voice-commands.md#filtering-the-dashboard).

### Setting the command

Moved: see [Setting the command](voice-commands.md#setting-the-command).

### Scrolling the dashboard

Moved: see [Scrolling the dashboard](voice-commands.md#scrolling-the-dashboard).

### Scrolling an agent's pane

Moved: see [Scrolling an agent's pane](voice-commands.md#scrolling-an-agents-pane).

### Pull requests

Moved: see [Pull requests](voice-commands.md#pull-requests).

### Generating a config

Moved: see [Generating a config](voice-commands.md#generating-a-config).

### Retrying or cancelling a deck message

Moved: see [Retrying or cancelling a deck message](voice-commands.md#retrying-or-cancelling-a-deck-message).

### Approving project commands

Moved: see [Approving project commands](voice-commands.md#approving-project-commands).

### The star reminder

Moved: see [The star reminder](voice-commands.md#the-star-reminder).

### Checking a daemon's machine

Moved: see [Checking a daemon's machine](voice-commands.md#checking-a-daemons-machine).

### Checking the counters

Moved: see [Checking the counters](voice-commands.md#checking-the-counters).

### Interrupted work

Moved: see [Interrupted work](voice-commands.md#interrupted-work).

### Typing mode

Moved: see [Typing mode](voice-typing.md#typing-mode).

### Interrupt, clear and scratch that

Moved: see [Interrupt, clear and scratch that](voice-typing.md#interrupt-clear-and-scratch-that).

### Answering an agent's question

Moved: see [Answering an agent's question](voice-typing.md#answering-an-agents-question).

### Which questions each agent can answer by voice

Moved: see [Which questions each agent can answer by voice](voice-typing.md#which-questions-each-agent-can-answer-by-voice).

### Reading

Moved: see [Reading Agents Aloud](voice-reading.md).

### Where the voice comes from

Moved: see [Where the voice comes from](voice-reading.md#where-the-voice-comes-from).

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

### What is read where

Moved to [Reading Agents Aloud](voice-reading.md#what-is-read-where).

### How agents are named

Moved to [Reading Agents Aloud](voice-reading.md#how-agents-are-named).

### Turn it on

Moved to [Turn reading on](voice-reading.md#turn-reading-on) in Reading Agents Aloud.

### Stop the speech, or reading

Moved to [Reading Agents Aloud](voice-reading.md#stop-the-speech-or-reading).

### Which agents can be read

Moved to [Reading Agents Aloud](voice-reading.md#which-agents-can-be-read).
