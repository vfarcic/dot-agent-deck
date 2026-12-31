# Mock-ups of the mobile app

These are pictures of a phone app for DOT Deck (`dot-agent-deck`), the deck for AI coding agents. The app does not exist yet: they are here so that the maintainer can decide what to build ([PRD #3113](https://github.com/vfarcic/dot-agent-deck/issues/3113)). All names in them are invented. They use the desktop app's colours, status words, icons and Brief styles.

**The pictures follow the recommended answers of the decision proposal on that issue, which are not approved yet.** Where a picture depends on one, its caption names the decision's number. How the phone reaches the computer is decision 1, and nothing here shows or implies an answer to it.

The pictures follow the order in which a person meets the screens. The [questions about look, layout and wording](#questions-for-the-maintainer) are at the end.

## Pair a phone

This flow follows the decision proposal: a computer you trust shows a code that expires, the phone scans it, and you confirm the phone by name on that computer after comparing a number.

![Two phone screens: the first run, with where to find the code on the computer and a Scan the code button; and the camera pointed at a QR code.](images/01-pair-phone-start.webp)

*First run, and scanning the code.*

![The desktop app's Settings with a dialog titled Pair a phone: a QR code, the text "This code works once and expires in 1:42", and the buttons Cancel and New code.](images/02-pair-desktop-code.webp)

*The code in the desktop app, in a new Settings section called Phones.*

![The TUI with a Phones dialog: the same QR code drawn in text blocks, the same words beside it, and the choices Cancel and New code.](images/03-pair-tui-code.webp)

*The code in the TUI, opened with a new key, `p`.*

![Two phone screens: the number 482 913 to compare with the computer and the time left to confirm; and Paired with workstation, which says that sending is off, with the buttons Tell me when an agent needs me and Not now.](images/04-pair-phone-confirm.webp)

*The phone while you compare the number, and once it is paired. It can read, and sending is off (decision 8).*

![The desktop app asks: Pair "Work phone"? It shows the number 482 913, says that the phone will be able to read and that sending stays off, gives 1:38 to confirm, and has the buttons Cancel and Pair.](images/05-pair-desktop-confirm.webp)

*Confirming the phone in the desktop app, within two minutes.*

![The TUI asks the same question with the same number, words and time left, and the choices Cancel and Pair.](images/06-pair-tui-confirm.webp)

*Confirming the phone in the TUI.*

![A phone screen: This code was already used. It says that someone else may have used it, to press Cancel on the computer, and has a Scan a new code button.](images/07-pair-code-used.webp)

*A code that was already used.*

## The sign that phone access is on

![The desktop app's dashboard with a Phone access on button beside the deck's name.](images/08-access-on-desktop.webp)

*In the desktop app, beside the deck's name.*

![The TUI's dashboard with the words phone access on after the number of agents in the top line.](images/09-access-on-tui.webp)

*In the TUI, in the top line of the dashboard.*

## The agent list

![The agent list in light and dark: a box titled Needs you: 3 on top, then the deck called workstation with its standalone agents, one of them a dispatcher, and the orchestration Refund emails.](images/10-agents.webp)

*The first screen: what needs you on top, then each deck with its agents.*

![The end of the same list: the deck build-box with a blocked agent and one in error, then the deck spare-mini with the text Daemon disconnected and a Reconnect button.](images/11-agents-end-of-list.webp)

*The end of the list, with a deck the phone cannot reach.*

![Two versions of the list: A with the Needs you box on top, B with the filters All and Needs you and no box.](images/12-agents-alternative.webp)

*Question 1: a box on top (A) or a filter (B).*

## An agent's Brief

![The Brief of the agent Contract review in light and dark: figures, a progress bar, a pull request card with two buttons, and a short timeline.](images/13-brief.webp)

*A Brief made of the deck's own components.*

![Two views of a dispatcher's Brief: decisions with buttons to merge, hold or start work; then the work in progress and the pull requests.](images/14-brief-dispatcher.webp)

*A dispatcher's page is its Brief; there is no separate screen for it.*

![Two empty Briefs: "Waiting for the agent's page…", and "This agent has not sent a page yet. Press Refresh to ask it for one."](images/15-brief-empty.webp)

*Before an agent has sent a page.*

## Switch sending on

![Two phone screens with every button greyed out and a bar at the bottom: Sending from this phone to workstation is off. To switch it on, open Phones in the desktop app or the TUI on workstation.](images/16-sending-off-phone.webp)

*While sending is off, the phone reads Briefs and questions and says where to switch sending on (decision 8).*

![The desktop app's Settings, section Phones: two paired phones with when each was paired and last seen, a Sending switch and a Revoke button for each, and Pair a phone.](images/17-phones-desktop.webp)

*The paired phones in the desktop app. Each switch is for one phone on one deck: switching it on enables no other phone, and no other deck.*

![The TUI's Phones dialog with the same two phones, whether Sending is on for each, and the actions Pair a phone, Sending, Revoke and Close.](images/18-phones-tui.webp)

*The paired phones in the TUI.*

The pictures from here on show a phone that may send.

## Send to an agent

![Two phone screens: the Brief with an empty reply box at the bottom; and the same box with two lines typed and the keyboard open.](images/19-reply.webp)

*The reply box, empty and with text.*

![The phone asks who you are over the same Brief: with Face ID on iOS, and with a fingerprint or the PIN on Android.](images/20-confirm-identity.webp)

*Confirming who you are (decision 5). It appears when you send a prompt, press any button on a Brief, ask for a fresh Brief, answer a question or deny a permission, unless you confirmed in the last five minutes. Allowing a permission asks every time.*

![Two phone screens: a green Delivered note with the text that was sent; and a red Nothing was sent note, because the agent sent a newer page first.](images/21-reply-result.webp)

*A reply that was delivered, and a button press refused because the page had changed.*

![A phone screen with the note Nothing was sent, a button to copy your text, and the message This agent has ended or was replaced.](images/22-reply-agent-gone.webp)

*A reply refused because the agent is gone; your text is not lost.*

![Two phone screens: a sheet that shows the exact text a button sends, with Send this text and Cancel; and the page afterwards, with the button marked and a Delivered note.](images/23-press-button.webp)

*A button on a page the agent designed itself shows its exact text first (decision 5).*

## Answer a question

![Two phone screens: a permission prompt that shows the command, with Allow once and Deny; and a question with four options and a Send answer button.](images/24-answer.webp)

*A permission prompt, and a question with options (decision 6).*

![A permission prompt with a command that is cut off, the text "This phone did not get the whole command, so you cannot allow it here", and only a Deny button.](images/25-answer-deny-only.webp)

*Without the whole command or file change, the phone offers Deny only (decision 5).*

![A prompt labelled Proposal: the question and its options as plain text, and "Answer it at the computer. Planner takes this answer only in its own terminal."](images/26-answer-at-computer.webp)

***Proposal**, not decided: a prompt the phone cannot answer (decision 7).*

## Notifications

![An iOS and an Android lock screen with the notification "An agent needs you. Open DOT Deck to see it."](images/27-notification-generic.webp)

*The usual text, without names (decision 4). Neither text shows the question.*

![The same two lock screens with the notification "Checkout flow needs you. On workstation".](images/28-notification-names.webp)

*With the agent's and the deck's names, once you switch them on.*

![Two phone screens: the agent Checkout flow with its question and options at the top; and the phone's Settings with the switches Tell me when an agent needs me, on, and Show names, off.](images/29-notification-opens.webp)

*What a tap on the notification opens, and the switch that adds the names.*

## Revoke a phone

![The desktop app asks: Revoke "Spare phone"? It says that the phone is cut off at once and that instructions an agent already received are not undone, with the buttons Cancel and Revoke.](images/30-revoke-desktop.webp)

*Confirming a revoke in the desktop app. If text is left unsent in an agent's input box, the TUI and the desktop app show a warning, which is not drawn.*

![The TUI asks the same question with the same words, and the choices Cancel and Revoke.](images/31-revoke-tui.webp)

*Confirming a revoke in the TUI.*

![Two phone screens after a revoke: a full screen saying This phone was revoked; and the agent list with that message in place of the revoked deck, above a deck that still works.](images/32-revoked-phone.webp)

*What the phone shows once it is revoked.*

## Questions for the maintainer

These are about the look, the layout and the wording. What a phone may do is asked in the decision proposal, not here. "(drawn)" marks the answer the pictures show.

1. What needs you: **A** a box on top of the list (drawn), or **B** a filter? See [the two versions](images/12-agents-alternative.webp).
2. Should an agent in Error be in "Needs you" too? The proposal sends a notification for Error, but today's desktop app counts only Needs Input and Blocked as "Needs you" (drawn: no).
3. Should a dispatcher carry a DISPATCHER badge in the list (drawn: yes)? The desktop app has a badge for orchestrators only, so it would get this one too.
4. Should each deck be shown under its computer's name (drawn: yes)?
5. While sending is off, should the buttons be **A** greyed out (drawn), or **B** hidden?
6. Is "Sending" the right word for the switch (drawn: yes)?
7. Is "Phone access on" beside the deck's name a clear enough sign (drawn: yes)?
8. Is "Phones" right as its own section in the desktop app's Settings, and as key `p` in the TUI (drawn: yes)?
9. Should the app offer notifications right after pairing (drawn: yes)?

## What the pictures leave out

- Still to be designed with the screens: a pairing that ended after 90 days without use, versions that do not match, a phone with no screen lock, and a computer where phones are unavailable altogether, reading included.
- The text uses the desktop app's font. A real app may use each phone's own.
- What an agent costs is not shown.
- The code in the TUI needs a window of about 96 columns by 28 rows. A smaller window needs another way to pair, which is not drawn.
- The QR code in the pictures is real, but it only says that it is a mock-up.

## Render them again

The pictures are drawn from `mockups.html`, `mockups.css` and `screens.js` in this folder, on top of the desktop app's own stylesheet. Open `mockups.html` in a browser to see them all. To write the images, run this from `desktop/`:

```bash
pnpm install
pnpm exec playwright install chromium
node ../docs/develop/mobile-mockups/render.mjs
```

Add image names, such as `10-agents`, to render only those.
