# Typing and Answering Agents by Voice

With voice control on in the DOT Deck (`dot-agent-deck`) desktop app, you can dictate prompts into an agent, send them, interrupt the agent, clear its prompt or take back what you just dictated, and answer the question an agent is waiting on. Open the agent's pane and say "type run the tests", or say "type on" to dictate everything until you say "type off"; the TUI has no voice control.

Turning voice on and its settings are on [Voice Control](voice.md); naming and choosing agents is on [Voice Commands](voice-commands.md).

## Typing into an agent

Open the agent's [pane](dashboard.md#the-agent-pane) and start by asking to type; the rest of the sentence is the text: "type run the tests" ("write", "say", "dictate" and "tell it to …" work too). The words typed are the ones the Speech service heard.

- **Countdown.** A five-second countdown then sends the prompt. Speaking stops it; another "type …" adds to the prompt and restarts it.
- **Send** by saying "send", "send it", "submit", "enter", "press enter", "go ahead", "end", "finished" or "the prompt is finished" on its own, or press `Enter`. Inside a longer sentence ("go ahead and close it"), none of them sends.
- **A waiting question blocks typing**: nothing is typed or sent until it is [answered](#answering-an-agents-question).
- **Say the text straight after the request.** When the words asking to type are a complete sentence followed by another one, as in "capture my speech as text from now on; the meeting begins at noon", nothing is typed. Say "tell it to run the tests" or "type the meeting begins at noon" instead, or say "type on" for [typing mode](#typing-mode).

Nothing is typed, and the app says why, if a confirmation is open, the pane shows another tab, or the pane changed while the app worked out what you said. If you leave the pane, switch daemons, or a confirmation opens before the send, the words stay in the prompt, unsent.

## Typing mode

To dictate a longer prompt, open the agent's pane and say "type on" on its own (or "typing on", "start typing", "dictation on", "start dictation", "keep typing", "talking on", "start talking", "speaking on", "start speaking", "dictate on", "writing on", "start writing"). From then on, everything you say is typed into that agent's prompt, word for word.

- **Typing to** *agent* shows at the top of the window and beside the Voice button, with a **Stop typing** button.
- **Nothing is sent until you say "send it"** (or another send phrase) on its own, or press `Enter`. Typing mode stays on for the next prompt.
- **"Send it" as a last sentence** also works with "send", "submit" or "press enter": "What's the weather over there? Send it." types the question and sends it. Other send phrases send only on their own, so "Fix the tests. Go ahead." is typed in full.
- If you type or press `Enter` yourself just after "send it", the app cancels its own `Enter` and says so.
- After four seconds of silence with unsent words, “send it” is highlighted as a reminder.
- **Only these phrases act as commands**, said on their own: "type off" (or "typing off", "stop typing", "dictation off", "stop dictation", "done typing", "talking off", "stop talking", "speaking off", "stop speaking", "dictate off", "writing off", "stop writing"), the send phrases, "voice off" (or "turn voice off", "stop listening", "stop voice control", "mute", "mic off"), [interrupt, clear and scratch that](#interrupt-clear-and-scratch-that), and reading's switches and "quiet" ([Stop the speech, or reading](voice-reading.md#stop-the-speech-or-reading)). Everything else, "close this agent" included, is typed.
- Speaking for 30 seconds without a pause still types what you said, and the app says it reached the limit.

Typing mode ends, **sending nothing**, when you say "type off" (voice stays on) or "voice off", press **Stop typing** or the Voice button, close the pane, switch it to another tab, open another screen or agent, switch daemons, or a confirmation opens. It also ends if the agent exits or is replaced. What you dictated stays in the prompt. To type to another agent, open its pane and say "type on" again.

If "type off" is misheard and typed, it is not sent: say "scratch that", then "type off" again. To type the single word "on" or "off", say "type the word on".

## Interrupt, clear and scratch that

In typing mode, say one of these on its own:

| Say | What happens |
| --- | --- |
| "interrupt" (or "interrupt it", "interrupt that", "stop", "stop it", "stop that") | The agent stops what it is working on and keeps running, ready for your next prompt. No confirmation. |
| "clear the prompt" (or "clear prompt", "clear it", "clear all", "clear everything", "delete everything") | The unsent prompt is deleted. Nothing is sent. |
| "scratch that" (or "scratch it", "scratch the last part", "scratch the last sentence", "scratch the last prompt", "delete that", "undo that") | The words of your last dictation are deleted; the rest of the prompt stays. Say it again to remove the one before. |

The row says what happened, such as *Removed “run the tests” from Desktop implementation's prompt.* Inside a longer sentence, these phrases are typed.

**They work only in typing mode.** With typing off, they run nothing and the app says to say "typing on" first. In a pane with typing off, a bare "stop" or "stop the agent" opens the **Close agent** confirmation instead. While the app is speaking or reading is on, "stop" first silences it ([Stop the speech, or reading](voice-reading.md#stop-the-speech-or-reading)).

- **Interrupt** is sent only while the agent shows **Thinking**, **Working** or **Compacting**. Another interrupt is refused until the agent has started something new, and within three seconds of the last. An agent interrupted before writing anything may put your prompt back in its input box.
- **Clear** offers **Undo** for ten seconds when the whole prompt was dictated by voice; Undo types the words back without sending. A clear reaches about 16 lines (in Claude Code about 1,280 characters of plain English); for longer, or prompts you typed yourself, the row says some may remain.
- **Scratch that** removes only words the app typed, most recent first. It refuses once you have typed or clicked in the agent's terminal, the prompt was sent or cleared, or the dictation is over 800 characters or contains characters such as emoji; edit the prompt yourself or say "clear the prompt". In Antigravity it takes a few seconds for a long dictation.
- **One at a time**: a second command for the same agent waits for the first (*already has a voice command pending*).

**Which agents support them:** Claude Code, Codex, OpenCode, Pi and Antigravity support all three. Devin, agents the app does not recognise (such as one started with a custom command), and agents under a daemon older than these commands do not; update that daemon to use them there.

## Answering an agent's question

When an agent stops to ask you something (a permission prompt, a menu of options, or a form of several questions), its row shows **needs input** ([Session statuses](../session-management.md#session-statuses)). Open its [pane](dashboard.md#the-agent-pane) with the terminal showing and answer as you would to a person:

- **By number**, the one the agent shows beside the option: "2", "two", "option two", "the second one", "the last one". Where no numbers are shown, as in OpenCode's permission prompt, count from the left. In Claude Code's command prompt, say "no" by name, because a **Yes, and switch to auto mode** option may come before it.
- **By its words:** "No", "Allow once", or a part only that option has, such as "proceed" for Codex's "Yes, proceed". Filler such as "um" or "please" is ignored.
- **By what you mean** (typing mode off): "go ahead" allows once, "don't" denies, "always allow" chooses the "always" option after you confirm it.
- **A form:** answer one question at a time in order, or several at once ("red for colour and large for size"); for several answers to one question, "one and three". The row names the next question and its options.
- **Your own words:** choose an option such as Claude Code's "Type something else", then say the answer.

When what you say begins several options, the whole label wins ("yes" is **Yes**), then the one that allows once; otherwise the row lists the candidates and nothing is chosen.

### The answer's countdown

Once every question has an answer, the row shows a five-second countdown naming the option it will send, such as *“Yes” (allow once) — touch notes.txt — sending in 5 s. Say “cancel” to stop.* Read it: it shows exactly what will be sent. Speaking stops it; say "cancel" or press **Cancel** to call it off. Afterwards the row says *Allowed: …*, *Denied: …* or *Answered: …*.

### Always allow

An "always" option opens **Always allow?**, which names what it will always allow. Say "confirm" or "always allow" again, or press **Confirm**, to start the countdown; "yes" does not confirm it. Say "cancel" or "no" to send nothing.

### Hearing the question with reading on

With [reading](voice-reading.md) on, a permission prompt is said as it arrives, with the numbers you can answer with: "The coder is asking for permission: Bash: cargo publish. Say 1 for Yes, or say No." While the app speaks, only "stop" and "quiet" are heard, so answer when it is quiet. If a row shows **needs input** and you heard nothing, open its pane.

### Other things you say while a question waits

Other commands work as usual, except anything that would type or press keys in that pane: "type …", send phrases, interrupt, clear and scratch that press nothing, and the row lists the options instead. In typing mode, saying an option answers it; anything else is not typed until the question is answered. You can answer only the agent whose pane is on screen with its terminal showing.

### When the answer is not sent

Nothing is sent, and the row says why, when the question was answered or changed first, you left the pane or a confirmation opened during the countdown, your words match no option or several, the option or agent must be answered by keyboard, the daemon is older than the app (upgrade it), or another answer to that agent is still being sent. For Codex, Devin and Antigravity, which the deck answers by pressing keys, it also refuses once you started answering by keyboard. If the row says the answer *may have been sent*, check the pane before answering again.

### Which questions each agent can answer by voice

| Agent | By voice | By keyboard only |
| --- | --- | --- |
| Claude Code 2.1.136 or newer | Permission prompts: **Yes**, the "always" option, **No**. Multiple-choice questions and forms, including several answers and **Type something else** (**Type something.** on Claude Code 2.1.337 or older, which the deck still lists as Type something else). Plan approval on 2.1.x. | Plan approval on a newer minor or major; **Yes, and switch to auto mode**; **Chat about this**, which only Claude Code 2.1.337 or older draws and the deck does not list; **Tell Claude what to change**; over 16 options or over eight questions; forms from MCP servers; the folder-trust question. |
| Codex | On 0.160.x: command approvals (**Yes, proceed**, "don't ask again", **No**) and Plan-mode questions and forms, one answer each. | Newer minor or major; **None of the above**; over nine options or over eight questions; the folder-trust question. |
| OpenCode | Permission prompts (**Allow once**, **Allow always**, **Reject**), question menus and forms, including several answers and **Type your own answer**. On OpenCode 2, forms in `opencode`. | Over 16 options or over eight questions. On OpenCode 2: forms in `opencode mini`, and forms with conditional, hidden or prefilled fields. |
| Pi | Dialogs other Pi extensions show: a list, a yes-or-no, a text box. | Over 16 choices; other dialogs such as an editor. |
| Devin | Permission prompts: **Allow once** and deny (untested). | Other permission options. |
| Antigravity | On 1.5.x, where the pane's command is `agy`: running a command (**Yes, run command**, both "always allow" options, **No, cancel**) and writing a file (**Yes, allow creation**, **No, deny creation**). | Prompts of an `agy` started from a shell in a pane; newer minor or major; "always allow" for commands with quotes or symbols such as `&&`, `|`, `$`; "yes" for multi-line or very long commands; **Amend**; other tools; start-up screens. |

- **Claude Code older than 2.1.136**: answer in the pane. After upgrading Claude Code, run `dot-agent-deck hooks install` (or restart the daemon), then restart Claude Code.
- **Codex** questions need the deck's hooks installed and trusted ([Codex events not showing](../troubleshooting-agents.md#codex-events-not-showing)); run `dot-agent-deck hooks install --agent codex` or restart the daemon, then restart running Codex sessions.
- **Antigravity** was checked with `agy` 1.5.9 and **Pi** with Pi 0.87.1; a later release may need answering in the pane.
- **Newer agent versions**: on a later minor or major than listed, these questions are answered by keyboard until a deck update verifies them. When the deck cannot tell the version, check the pane before the countdown ends.

## When typing or answering does not work

Setup and recognition problems are in [Voice Control → When it does not work](voice.md#when-it-does-not-work).

| What you see | What to do |
| --- | --- |
| "yes" to a waiting question finds no matching action | Check [which questions each agent can answer](#which-questions-each-agent-can-answer-by-voice) and the agent's hooks; answer in the pane. |
| "has to be answered by keyboard" | Answer in the pane. |
| The answer "may have been sent" | Check the pane; answer there only if the agent is still asking. |
| "type off" was typed into the prompt | Say "scratch that", then "type off" again. |
| Interrupt, clear or scratch says to say “typing on” first | Say "typing on", then the command. |
| "*Agent* is not working on anything" after "interrupt" | If it is busy, interrupt it from the keyboard. |
| "was just interrupted" or "was already interrupted" | Wait, or send it a prompt first; use the keyboard if it is still working. |
| "already has a voice command pending" | Wait for it to finish, then say it again. |
| "*Agent* has no voice key to …" | Use the keyboard, or update the daemon. |
| "Nothing to scratch" or "Cannot scratch that" | Edit the prompt by hand, or say "clear the prompt". |
| Words you did not say were typed | Nothing was sent: delete them, and turn typing mode off while others talk near the microphone. |
