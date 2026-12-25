import { FlaskConical } from "lucide-react";

import { OVERLAY_LAYER, useInertBackground, useNoOverlayAbove } from "../hooks/useInertBackground";
import { useReminderKeys } from "../hooks/useReminderKeys";
import { useStartupTurn } from "../hooks/useStartupTurn";
import type { Click } from "../lib/pressStarts";
import {
  DONT_SHOW_AGAIN,
  NOTICE_BODY,
  NOTICE_ISSUES_DISPLAY,
  NOTICE_KEYS_ARM_MS,
  NOTICE_LATER,
  NOTICE_TITLE,
  OPEN_ISSUES,
  type NoticeChoice,
} from "../lib/antigravityNotice";

/**
 * PRD #211 — whether the notice is up: once it is `due` and `ready` (the
 * shell's list of what it waits behind) and nothing is drawn above an agent's
 * pane. Unlike the star reminder, it may come up over the pane: it follows a
 * start the user just made, and the new agent's pane is where they are. It
 * waits behind anything over that pane — the New agent dialog still closing, a
 * confirmation — and for its turn among the prompts that open by themselves
 * ({@link useStartupTurn}). Once up it stays up until answered.
 */
export function AntigravityNoticeGate({ due, ready, onChoose }: { due: boolean; ready: boolean; onChoose: (choice: NoticeChoice) => void }) {
  const nothingAbovePane = useNoOverlayAbove(OVERLAY_LAYER.pane);
  const open = useStartupTurn("antigravity", { due, mayOpen: ready && nothingAbovePane });
  return open ? <AntigravityNoticeDialog onChoose={onChoose} /> : null;
}

/** The key that makes each choice, the TUI notice's. */
const KEYS: Record<string, NoticeChoice> = { o: "open", l: "later", Escape: "later", d: "dismiss" };

/**
 * PRD #211 — the Antigravity experimental notice: the TUI's notice, in its
 * words and with its keys. `o` (Open issues) opens the repository's new-issue
 * page, `l` or `Esc` (Later) closes it until the next interval, and `d`
 * (Don't show again) stops it.
 *
 * On the overlay stack, so the agent's pane behind it is fenced while it is
 * open, and focus goes back to where it was when the notice closes. It owns
 * the keyboard ({@link useReminderKeys}): keys reach neither the agent nor
 * the window shortcuts that act behind it (`?`, the digits, `Ctrl+K`), the
 * one that dismisses it included. `Esc` is Later.
 */
export function AntigravityNoticeDialog({ onChoose }: { onChoose: (choice: NoticeChoice) => void }) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);

  /* The keys choose only once it has been on screen for `NOTICE_KEYS_ARM_MS`
     with no key and no click: it opens on its own right after a start, so
     typing on its way to the new agent must not answer it. A held key's repeats
     never choose. Focus is moved inside by the overlay stack, which first notes
     where it was so that closing gives it back. */
  const keys = useReminderKeys(ref, KEYS, NOTICE_KEYS_ARM_MS, onChoose);

  /** A button's choice; a click before the dialog is armed, or carried over from the one before it, chooses nothing. */
  const here = (choice: NoticeChoice, event: Click) => () => {
    if (keys.pressed(event)) onChoose(choice);
    return undefined;
  };

  return <div className="dialog-backdrop" role="presentation">
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog star-dialog antigravity-notice-dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="antigravity-notice-title"
      aria-describedby="antigravity-notice-body"
      data-testid="antigravity-notice-dialog"
      data-keys-ready={keys.ready}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="star-icon"><FlaskConical size={20} /></div>
      <h2 id="antigravity-notice-title">{NOTICE_TITLE}</h2>
      <p id="antigravity-notice-body">{NOTICE_BODY}</p>
      <p className="star-repo">{NOTICE_ISSUES_DISPLAY}</p>
      <div>
        <button className="button secondary" {...keys.button} onClick={(event) => here("dismiss", event)()}><kbd>d</kbd> {DONT_SHOW_AGAIN}</button>
        <button className="button secondary" {...keys.button} onClick={(event) => here("later", event)()}><kbd>l</kbd> {NOTICE_LATER}</button>
        <button className="button primary" {...keys.button} onClick={(event) => here("open", event)()}><kbd>o</kbd> {OPEN_ISSUES}</button>
      </div>
    </section>
  </div>;
}
