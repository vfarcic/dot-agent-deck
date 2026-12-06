# Typing and Answering Agents by Voice

With voice control on in the DOT Deck (`dot-agent-deck`) desktop app, you can dictate prompts into an agent, send them, interrupt the agent, clear its prompt or take back what you just dictated, and answer the question an agent is waiting on. Open the agent's pane and say "type run the tests", or say "type on" to dictate everything until you say "type off"; the TUI has no voice control.

Turning voice on, the settings and what is sent where are on [Voice Control](voice.md); naming and choosing agents is on [Voice Commands](voice-commands.md).

## Typing into an agent

Open the agent's [pane](dashboard.md#the-agent-pane) and start by asking to type; the rest of the sentence is the text. "Type", "write", "say" or "dictate" at the start, as in "type run the tests", are recognised straight away. Other openings ("tell it to …") work too: the app types only when it judges that your sentence starts by asking to type, and the words it types are taken from what the Speech service heard, so they are your own.

- **Countdown.** After typing, a five-second countdown runs on screen and then the prompt is sent. Speaking again stops the countdown; another "type …" adds its words to the prompt and starts the countdown again, and otherwise the prompt waits for you to send it.
- **Send** by saying "send", "send it", "submit", "submit it", "enter", "press enter", "go ahead", "end", "that is the end", "finished" or "the prompt is finished" as the whole utterance, which sends at once, or press `Enter` yourself. Other words that ask only to send it, such as "transmit the current prompt", work too after the app checks them ([How voice understands you](voice.md#how-voice-understands-you)). Said inside a longer sentence, such as "go ahead and close it", none of them sends anything.
- **A waiting question blocks typing.** While the agent is waiting on a question, nothing is typed into its prompt and nothing presses `Enter` ([Answering an agent's question](#answering-an-agents-question)).
- To dictate a longer prompt without starting every sentence with "type", use [typing mode](#typing-mode).

Nothing is typed or sent, and the app says why, if a confirmation is open, if the pane is showing another tab instead of the agent's terminal, or if the pane on screen is no longer the one you were looking at when you spoke, for example because you opened another agent while the app was still working out what you said. Once the words are typed, the send is called off, and the app says so, if before it happens you close the pane, open another screen or agent, switch daemons, a confirmation opens, or the agent in the pane is replaced by a new one: the words stay in the agent's prompt, unsent. Telling a replacement apart needs a daemon that reports when each agent started.

## Typing mode

To dictate a longer prompt, open the agent's pane and say "type on" (or "typing on", "start typing", "dictation on", "start dictation", "keep typing", "talking on", "start talking", "speaking on", "start speaking", "dictate on", "writing on", "start writing"). Say it on its own: "I was talking on the phone" does not start typing mode. From then on, everything you say is typed into that agent's prompt, word for word, until you stop.

While typing mode is on:

- **Typing to** *agent* is shown at the top edge of the window, beside **Reading aloud** when [reading](voice-reading.md) is on, and beside the Voice button, with a reminder of what to say to stop and to send, and a **Stop typing** button.
- **Nothing is sent until you say "send it"** (or "send", "submit", "submit it", "enter", "press enter", "go ahead", "end", "that is the end", "finished", "the prompt is finished") on its own, or press `Enter` yourself. After a send, typing mode stays on for the next prompt.
- **"Send it" as a last sentence.** You can end what you say with "send it", "send", "submit" or "press enter" as a separate last sentence, for example "What's the weather over there? Send it." Everything before it is typed and then sent; the last sentence is not typed. The other send phrases send only when said on their own, so "Fix the tests. Go ahead." is typed in full and not sent.
- After "send it", the app waits a moment for your words to finish arriving before it presses `Enter`. If you type into the prompt or press `Enter` yourself during that moment, the app does not press `Enter` and the row says it cancelled the send because the prompt was changed. Clicking in the pane or switching to another window does not count as typing.
- If you stop talking for four seconds with words typed but not sent, “send it” to send is highlighted as a reminder. It sends nothing itself; the highlight goes away when you speak again, send, or stop typing.
- **Only a handful of phrases still act as commands**, and only when said on their own (or, for the four send phrases above, as a separate last sentence): "type off" (or "typing off", "stop typing", "dictation off", "stop dictation", "done typing", "talking off", "stop talking", "speaking off", "stop speaking", "dictate off", "writing off", "stop writing"), the send phrases, "voice off" (or "turn off the voice", "turn voice off", "stop listening", "stop voice control", "stop voice", "mute", "mic off"), the [interrupt, clear and scratch](#interrupt-clear-and-scratch-that) phrases, and reading's switches and "quiet" phrases ([Reading Agents Aloud](voice-reading.md#stop-the-speech-or-reading)). Said inside a longer sentence, such as "tell the reviewer to send it when the tests pass" or "stop the build when the tests fail", they are typed like anything else. Other commands, such as opening a screen, do not work until you stop typing; "close this agent" is typed as prompt text.
- If you speak for 30 seconds without a pause, what you said is still typed, and the app tells you it reached the limit.
- While the agent is waiting on a question, saying one of its options answers it, and nothing you say is typed until the question has been answered ([Answering an agent's question](#answering-an-agents-question)).

Typing mode ends, and **nothing is sent** when it does, if you:

- say "type off" (or another way to stop listed above), which leaves voice on, or say "voice off", which also turns voice off. "Stop talking" ends typing mode and leaves voice on; to turn the microphone off, say "voice off" or "stop listening";
- press **Stop typing** (you can also reach it with `Tab`), which leaves voice on, or press the Voice button, which turns voice off;
- close the pane (for example with `Escape`), switch the pane to another tab such as **Diff** or **Checks**, open another screen, open another agent, or switch daemons;
- or a confirmation opens, for example to stop an agent.

It also ends if the agent stops accepting input, for example because it exited, or is replaced by a new agent in the same pane. Something you said just before typing mode ended is not typed or sent, but words already handed to the agent can still appear in the prompt afterwards, unsent. Whatever you dictated stays in the agent's prompt, where you can edit or send it yourself; a replacement agent starts with an empty prompt. The app says why typing mode ended. Typing mode does not move to another agent on its own: open that agent's pane and say "type on" again. If the agent on screen cannot take input, "type on" is refused with the reason.

If the app mishears "type off", the words are typed into the prompt instead. They are not sent: say "scratch that" to remove them, then say "type off" again or press **Stop typing**. A bare "type on" or "type off" switches typing mode, unless it exactly names an option you can answer by voice, of a question the agent is asking ([Answering an agent's question](#answering-an-agents-question)); to type the single word "on" or "off", say "type the word on".

## Interrupt, clear and scratch that

In typing mode you can also act on the agent's prompt, by saying one of these on its own:

| Say | What happens |
| --- | --- |
| "interrupt" (or "interrupt it", "interrupt that", "stop", "stop it", "stop that") | The agent stops what it is working on. It keeps running, with its session, and takes your next prompt as usual. No confirmation is asked. |
| "clear the prompt" (or "clear prompt", "clear it", "clear all", "clear everything", "delete everything") | Everything in the agent's unsent prompt is deleted. Nothing is sent. |
| "scratch that" (or "scratch it", "scratch the last part", "scratch the last sentence", "scratch the last prompt", "delete that", "undo that") | The words typed for the last thing you said are deleted, and the rest of the prompt stays. Say it again to remove what you said before that. |

The row beside the Voice button says what happened, for example *Interrupted Desktop implementation.* or *Removed “run the tests” from Desktop implementation's prompt.* Said inside a longer sentence, such as "we should work on the scratch feature", these phrases are typed like anything else.

**They work only in typing mode.** With typing mode off, these phrases run nothing, and the app tells you to say "typing on" first. In the agent's pane with typing off, a bare **"stop"**, **"stop it"**, **"stop that"**, **"stop this agent"** or **"stop the agent"** opens the **Close agent** confirmation instead of interrupting: confirming ends its session and returns you to the Dashboard, cancelling leaves it running. To interrupt instead, say "typing on", then "stop". While the app is speaking, or reading is on, "stop" first silences the app ([Reading Agents Aloud](voice-reading.md#stop-the-speech-or-reading)).

**Interrupt:**

- It is sent only while the agent is shown as **Thinking**, **Working** or **Compacting**; otherwise nothing is sent and the app says the agent is not working on anything.
- If the agent stops on its own before the interrupt goes out, no further keys are sent and the row says so; for OpenCode the first of its two key presses may already have been sent.
- If the agent starts something new before the interrupt goes out (you sent it a prompt, or it stopped and started working again), nothing is sent; say "interrupt" again to stop the new work too.
- After an interrupt, another one is refused until the agent has started something new (you sent it a prompt, by voice or with **Enter**, or it was seen to stop and start working again), and within three seconds of the last one.
- An agent interrupted before it has written anything may put the prompt back in its input box, where you can edit or send it again.

**Clear the prompt:**

- **Undo** is offered for ten seconds when everything in the prompt was dictated by voice since the app saw it sent or cleared. Undo types those words back, one dictation at a time, without sending them; "scratch that" afterwards removes the last of them. If you typed into the prompt yourself, clicked in the agent's terminal or interrupted the agent, or the app has not yet seen this prompt sent or cleared, no Undo is offered and the row says the clear cannot be undone and that some of the prompt may remain.
- A clear reaches a prompt of up to about 16 lines; in Claude Code, up to about 1,280 characters of plain English text, and fewer with accented letters or characters such as Chinese or Japanese. For a longer dictated prompt the row says some of it may remain and no Undo is offered; a longer prompt you typed yourself may need clearing from the keyboard.
- If you type into the prompt while it is being cleared (possible in Claude Code), the clear stops so your new words are not deleted, and the row says it stopped because the prompt was changed; a "send it" said meanwhile is cancelled rather than pressing **Enter** on a half-cleared prompt.
- Once the prompt has changed after the clear (you typed, sent something or clicked in the agent's terminal), Undo types nothing and the row says the prompt was changed after it was cleared; if you start typing while Undo is putting the words back, it stops there. Pressing **Stop typing** leaves Undo in place; saying anything, "typing off" included, replaces the row and its Undo.

**Scratch that:**

- It removes only words the app typed into this prompt, most recent first, and only while they are certainly still at the end of it.
- It removes nothing, and says why, once you have typed into the prompt on the keyboard or clicked in the agent's terminal (switching windows, moving the mouse over the pane or scrolling does not count), or the prompt was sent or cleared, or the agent was interrupted or replaced, including when that happens after you said "scratch that" but before the words were removed.
- It refuses a dictation longer than 800 characters, one with characters a single delete might not remove whole, such as emoji, and one that arrived so soon after other input (earlier dictations or your own typing) that together it came to over 800 characters. Edit the prompt yourself in those cases, or say "clear the prompt".
- In Antigravity the words are removed one character at a time, so a long dictation takes a few seconds; if you type into the prompt or stop typing mode meanwhile, it stops, the row says it stopped partway, and what is left is yours to edit.

**One at a time.** While one of these is still waiting or running for an agent, another is refused with *… already has a voice command pending — wait for it to finish, then say it again.* Stopping typing mode ("typing off", **Stop typing** or turning voice off) calls off a command that has not started and sends no further keys for one part-way; keys already sent stay sent. An interrupt, clear or scratch called off before any key was sent leaves the prompt unchanged, so "scratch that" still removes what you last dictated (saying it again removes words a called-off scratch left) and a later clear can still be undone.

As with every command in a pane, nothing is pressed, and the app says why, if a confirmation is open, the pane on screen changed, the agent in it was replaced while the app was working out what you said, or the agent is waiting on a [question](#answering-an-agents-question).

**Which agents support them.** Claude Code, Codex, OpenCode, Pi and Antigravity support all three. **Devin supports none of them:** each is refused with, for example, *Devin has no voice key to interrupt its turn.* The same refusal names an agent the app does not recognise, such as one started with a custom command, and any agent running under a daemon older than these commands; update that daemon to use them there.

## Answering an agent's question

When an agent stops to ask you something (a permission prompt such as "Allow this command?", a menu of options, or a form of several questions), its row on the dashboard shows **needs input**, and "show only agents waiting for input" lists it ([Session statuses](../session-management.md#session-statuses)). Open that agent's [pane](dashboard.md#the-agent-pane), with its terminal showing, and answer by voice, saying what you would say to a person:

- **By its number:** the number the agent shows beside the option, said any way you like: "2", "two", "second", "option two", "number two", "the second one", or "the last one". Where the agent shows no numbers, as in OpenCode's permission prompt, count the options from the left. If the agent may or may not show an option, say the options after it by name. Claude Code's command prompt is one: it may show **Yes, and switch to auto mode** before **No**, so say "no" rather than a number; "1" for **Yes** still works.
- **By its words:** the option's label, such as "No" or "Allow once", or a part of it that only that option has, such as "proceed" for Codex's "Yes, proceed" or "always" for OpenCode's "Allow always". Case, punctuation and words such as "um", "please" or "do it" around the answer do not matter, so "um, yes please" is "Yes". On a menu or a form, a small slip of the speech service, such as one letter off in a longer word, is still understood; on a permission prompt it is not, so a misheard "alloy" is not matched to "Allow once".
- **By what you mean:** "go ahead" or "allow it" allows a permission prompt once; "don't" denies it; "always allow" chooses the agent's "always" option, after you confirm it ([Always allow](#always-allow)). This works only with typing mode off.
- **A form of several questions:** answer one at a time, by number or by words, in the order the agent asks them: a number or part of a label goes to the first question you have not answered yet. After each answer the row names the next question with its options numbered, for example *So far — Colour: Green. Still to answer: Size (1 “Small”, 2 “Large”).* You can also answer in any order, or several in one sentence, such as "red for colour and large for size". On a question that takes several answers, name them together: "one and three", or "small and large". Answering a question again replaces your earlier answer.
- **An option that asks for your own words**, such as Claude Code's "Type something.": choose it, and the row asks you to *Say the words for “Type something.”*; what you say next is taken as your answer, word for word. The exception is a way of switching typing mode said on its own, such as "type on" or "talking off", which switches typing mode instead.

**When options start alike.** The whole label wins: on Claude Code's prompt with **Yes**, **Yes, and switch to auto mode** and **No**, "yes" is **Yes**. When what you say is how several options begin and just one of them allows once, that one is chosen: on Codex's prompt, "yes" is **Yes, proceed**, not **Yes, and don't ask again …**, and the countdown names it. Otherwise nothing is chosen, and the row lists the options it could be, with their numbers where you can say them, for example *“yes and” could be 2 “Yes, and always allow access to … from this project” or “Yes, and switch to auto mode” — say more of its words. Nothing was chosen.*

### The answer's countdown

Once every question has an answer, the row shows it with a five-second countdown that names the option it will send, as the agent labels it, for example *“Yes” (allow once) — touch notes.txt — sending in 5 s. Say “cancel” to stop.* Always read it: the app picks the option it thinks your words chose, and can pick wrongly; what the countdown shows is exactly what will be sent.

- **Speaking stops it**, before the app works out what you said: *stopped because you spoke. Say the answer again to send it.* Nothing is sent until you give a complete answer again, which starts a new countdown. Speech that starts in the very last moment may come too late.
- **Cancel**: say "cancel" or press **Cancel**. When the countdown ends, the row shows *sending…* until the deck has answered the agent, and **Cancel** still works until then.
- **Result**: *Allowed: touch notes.txt*, *Denied: touch notes.txt*, or *Answered: Colour → Red; Sizes → Small, Large*. A cancel after the answer reached the agent says *Too late to cancel — Allowed: touch notes.txt*.

### Always allow

Choosing an "always" option opens a confirmation, **Always allow?**, that says what it will always allow, for example *This will always allow access to /work/proj for the rest of this session. Confirm?* Press **Confirm**, or say "confirm" or "always allow" again, and the countdown starts. "Yes", "sure" or "OK" does not confirm it: the confirmation stays open and the row says *Say “confirm” to always allow, or “cancel”.* Press **Cancel**, close the confirmation, or say "cancel" or "no", and nothing is sent. The deck grants exactly what the confirmation names; when it cannot say what an agent's "always" option would grant, or the grant is too long to show in full, that option has to be chosen in the pane.

### Hearing the question with reading on

With [reading](voice-reading.md) on, the app says a permission prompt as soon as it arrives, with the numbers you can answer with, for example "The coder is asking for permission: Bash: cargo publish. Say 1 for Yes, or say No." ("Asking for permission: …" when that agent's pane is open). Options that have to be answered in the pane are left out, which is why a number can be skipped, and an option whose number depends on what the agent shows is said by name only. For a form, you hear the first question's options.

- Answer once the app has finished speaking: while it speaks, only "stop" and "quiet" are heard, so say the answer again when it is quiet, or say "stop" first. Speaking still stops an answer's countdown, and "cancel" still calls off an answer that is being sent.
- You normally hear each prompt once, but the app may now and then say one twice or not at all, so when a row shows **needs input** and you have not heard why, open its pane.
- Once you have answered a prompt by voice, the app does not say it any more; the agent's other news and other agents' speech are still said, and its next turn is read as usual.

### Other things you say while a question waits

Anything that is not about the question, such as "open settings", is handled as an ordinary command, except anything that would type or press keys in that pane, because a key can choose an option there (`Enter` chooses the highlighted option, and a typed number or letter can choose one too):

- "Type run the tests" types nothing, and the row says what you can say instead, for example *Nothing was typed — … is waiting on a question. Answer it by saying an option or its number — 1 “Yes”, 3 “No” — or use the keyboard.*
- A send phrase the app does not take as an answer, such as "send it" or "enter", presses nothing, and neither does the countdown of something you typed before the question arrived: *Nothing was pressed — … is waiting on a question.* followed by the same advice. "Interrupt", "clear the prompt" and "scratch that" press nothing either.
- **In typing mode**, saying an option, its number or part of its words answers the question with the same countdown; anything else is not typed, and the row lists the options. Typing mode stays on, and once the question is answered, what you say is typed again. "Type on", "talking on" and the other typing-mode switches said on their own still switch it, unless an option you can answer by voice is labelled with exactly those words.
- You can answer only the agent whose pane is on screen with its terminal showing, not from the dashboard and not while the pane shows another tab such as its diff, so that you see what you approve. Answering with the keyboard in the pane works as usual. When you cannot answer by voice from where you are, the row says what to do instead.

### When the answer is not sent

Nothing is sent, and the row says why, when:

- the question was answered, for example with the keyboard, or changed before the answer went: *That question was answered or changed before I could send it — nothing was sent.*
- while the countdown runs, you close the pane, open another agent or screen, switch the pane to another tab, switch daemons, turn voice off, a confirmation opens, the agent in the pane is replaced, or the pane stops taking input (for example because its deck stops answering). If this happens once the answer is being sent, the app cancels it if it still can, and the row says whether the cancel was in time;
- what you said does not match an option: *I couldn't match that to the options: 1 “Yes”, 3 “No”.*
- what you said fits several options: *“…” could be 1 “…” or 2 “…” — say its number or more of its words. Nothing was chosen.*
- the question has no option with that number: *There is no option 4, so nothing was chosen. The options are …*
- the number may belong to a different option depending on what the agent shows: *On screen “No” may be 3 or 4 — say “No”. Nothing was chosen.*
- the app could not tie the option it heard to your words: *Heard: “…” — I couldn't tell which option that chooses, so nothing was chosen.* Say it again, for example with the option's number;
- on an agent the deck answers by pressing keys (Codex, Devin, Antigravity), you already started answering in the pane with the keyboard: *… 's prompt was typed into after it asked, so the deck won't type the answer there — finish it by keyboard.* If the deck had started a form when you typed, it stops and leaves the rest to you;
- on Antigravity, the pane does not show the permission menu the question is about, for example because `agy` has moved on or something is drawn over it: *Couldn't send the answer: the agent's screen does not show this menu, so nothing was sent; answer it in the terminal.*
- the option cannot be answered by voice: *“Chat about this” has to be answered by keyboard.*
- the agent's questions cannot be answered by voice at all: *… 's questions have to be answered by keyboard.*
- the daemon is older than the app: *This daemon cannot answer questions by voice — upgrade the daemon to use it. Nothing was sent.*
- another answer to the same agent is still being sent, for example from a second window: *Another answer to … is still being sent — nothing was sent.* Wait for it, then look at the pane before answering again.

Two outcomes are not "nothing was sent":

- the answer reached OpenCode but OpenCode did not take it: *Couldn't send the answer: the agent did not take it (…) and is asking again.* Answer again, by voice or in the pane.
- the answer may have reached the agent, but the deck could not confirm it in time: *The answer may have been sent, but … did not confirm it — check … before answering again.* Look at the pane first, so that you do not answer twice.

### Which questions each agent can answer by voice

| Agent | By voice | By keyboard only |
| --- | --- | --- |
| Claude Code 2.1.136 or newer | Permission prompts: **Yes**, the "always" option, **No**. Multiple-choice questions and forms, including questions with several answers and **Type something.** Plan approval on 2.1.x: **Yes, auto-accept edits** and **Yes, manually approve edits**. | Plan approval on a newer minor or major; **Yes, and switch to auto mode**; **Chat about this**; a question with more than 16 options, or a form of more than eight questions (the whole form is then keyboard-only); plan approval's **Tell Claude what to change**; forms from MCP servers; the folder-trust question when Claude Code starts. |
| Codex | On 0.160.x, command approvals: **Yes, proceed**, the "don't ask again" option, **No**. Multiple-choice questions and forms in Plan mode, one answer per question. | Approvals and forms on a newer minor or major; **None of the above**; a question with more than nine options, or a form of more than eight questions (the whole form is then keyboard-only); the folder-trust question when Codex starts. |
| OpenCode | Permission prompts: **Allow once**, **Allow always**, **Reject**. Question menus and forms, including questions with several answers and **Type your own answer**. On OpenCode 2, forms in its full interface (`opencode`). | A question with more than 16 options, or a form of more than eight questions (the whole form is then keyboard-only). On OpenCode 2: every form in `opencode mini`, and a form with a question that appears only after another is answered, a hidden field or a field OpenCode fills in from elsewhere. |
| Pi | Pi asks no questions of its own. The dialogs other Pi extensions show: a choice from a list, a yes-or-no confirmation, and a box to type into. | A list of more than 16 choices. Other extension dialogs, such as an editor or a custom screen. |
| Devin | Permission prompts: **Allow once** and deny. **Untested**: built from Devin's documentation and not yet tried with a running Devin. | Every other permission option. |
| Antigravity | On 1.5.x, prompts to run a command: **Yes, run command**, the two "always allow" options for commands that start with the one shown (for this conversation, or saved to `agy`'s `settings.json`), and **No, cancel**. Prompts to write a file: **Yes, allow creation** and **No, deny creation**. | See the Antigravity notes below the table. |

Antigravity prompts answered by keyboard only:

- every prompt of an `agy` you started from a shell inside a pane (the card shows the prompt; answer it in the pane);
- prompts on a newer minor or major, or while the deck cannot tell which `agy` version runs in the pane;
- the "always allow" options for a command with quotes, several parts or symbols such as `&&`, `|` or `$`;
- every "yes" option for a command that runs over several lines, contains control characters or is too long to show whole, where only **No, cancel** can be chosen by voice;
- **Amend** and editing the command; permission prompts for other tools; its start-up screens, sign-in and folder-trust question.

Notes per agent:

- **Claude Code older than 2.1.136:** the deck does not know its questions. Its row still shows **needs input**; answer in the pane. After upgrading Claude Code, run `dot-agent-deck hooks install` (or restart the daemon), then restart Claude Code.
- **Codex:** its questions reach the deck through the deck's hooks, which have to be installed and trusted ([Codex events not showing](../troubleshooting-agents.md#codex-events-not-showing)). They are installed and trusted when the daemon starts or when you run `dot-agent-deck hooks install --agent codex`. Restart Codex sessions that were already running after upgrading the deck.
- **Antigravity:** where the pane's command is `agy`, the deck offers answers only for the command or file `agy` reported it was about to run or write, and checks that the pane shows that menu before pressing an answer's key. For an `agy` started from a shell inside a pane, the deck learns of prompts only from its first prompt on ([Antigravity CLI](../agent-hooks.md#antigravity-cli)) and offers no answers. Any other prompt shows **needs input** with `agy`'s words, such as `Trust this folder?`; answer it in the pane. Answering was checked with `agy` 1.5.9.
- **Pi:** answering rests on behaviour Pi does not document, checked with Pi 0.87.1. A later Pi release may stop it working; its dialogs then have to be answered in the pane.
- **Newer agent versions:** Codex command approvals and Plan-mode forms are voice-answerable on 0.160.x, Claude Code plan approval from 2.1.136 through 2.1.x, Devin permission answers on 3000.11.x (untested), and Antigravity's on 1.5.x. On a later minor or major version, these questions are answered by keyboard until a deck update verifies them again. Claude Code permission prompts and multiple-choice forms, and OpenCode's replies, stay voice-answerable on newer versions. When the deck cannot identify the agent's version, it still offers the answers it knows, so check the pane before the countdown ends; for Antigravity it goes by the version `agy` shows when it starts, and when it cannot tell, every Antigravity prompt is answered by keyboard.
- **Claude Code's command prompts and auto mode:** in its default and accept-edits modes, Claude Code may or may not show **Yes, and switch to auto mode** before **No**, so say "no" by name. A number for **No** chooses nothing, and the row tells you to say it by name; the options the app reads out or lists name **No** without a number.

## When typing or answering does not work

What went wrong is shown beside the Voice button. Problems with setup, keys and being understood are in [Voice Control → When it does not work](voice.md#when-it-does-not-work).

| What you see | Cause | What to do |
| --- | --- | --- |
| "yes" to an agent waiting on a question finds no matching action | The deck does not know that question: the agent or its version is not covered, or its hooks are missing. | Check [which questions each agent can answer](#which-questions-each-agent-can-answer-by-voice), and answer in the pane. |
| An answer to a question is refused with "has to be answered by keyboard" | That option, or that agent's questions, cannot be answered by voice. | Answer in the pane. |
| An answer says it "may have been sent" | The deck could not confirm in time that the agent got it. | Check the pane; answer there only if the agent is still asking. |
| "type off" was typed into the prompt instead of stopping typing mode | The app misheard it. | Nothing was sent: say "scratch that" to remove the words, then "type off" again. |
| "Interrupt", "clear the prompt" or "scratch that" runs nothing and says to say “typing on” first | Typing mode is off, and these work only in typing mode. | Say "typing on", then the command again. |
| "*Agent* is not working on anything" after "interrupt" | The agent is not shown as **Thinking**, **Working** or **Compacting**. | If the agent is in fact busy, interrupt it from the keyboard in its pane. |
| "*Agent* was just interrupted — wait a moment before interrupting it again" | You said "interrupt" again within three seconds of the last one. | Wait for the agent to stop, then say it again if it is still working. |
| "*Agent* was already interrupted and has not started a new turn since" | The agent was interrupted and has not been sent anything since, so it may already have stopped even if it still shows as **Thinking**, **Working** or **Compacting**. | Send it a prompt first, or interrupt it from the keyboard in its pane if it really is still working. |
| "Stopped interrupting *Agent* — … is not working on anything anymore" | The agent stopped on its own before the interrupt went out. For OpenCode, the first of its two key presses may already have been sent. | Nothing to do. |
| "Stopped interrupting *Agent* — … started something new before the interrupt could be sent" | The agent began new work while the interrupt was waiting, so nothing was sent. | Say "interrupt" again if you want to stop the new work. |
| "*Agent* already has a voice command pending" | An interrupt, clear, scratch or Undo for that agent has not finished yet. | Wait for it to finish, then say the command again. |
| "*Agent* has no voice key to …" | The agent is Devin, an agent the app does not recognise, or one under a daemon older than these commands. | Use the keyboard in the pane, or update the daemon. |
| "Nothing to scratch — …" or "Cannot scratch that — …" | The prompt changed since the last dictation (the reason is given), or the dictation is too long, has characters that cannot be removed safely, or arrived too soon after other input to be told apart. | Edit the prompt by hand, or say "clear the prompt". |
| Words you did not say were typed into the prompt in typing mode | Speech from somewhere else, such as another person or a video playing, was heard as yours, or a short sound came back as a word or two. | Nothing was sent: delete the words. Turn typing mode off while others are talking near the microphone. If it happened in a quiet room, report the text you saw and the Speech model you use. |
