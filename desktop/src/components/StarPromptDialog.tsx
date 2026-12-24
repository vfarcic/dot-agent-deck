import { Star } from "lucide-react";

import { OVERLAY_LAYER, useInertBackground, useOverlayStackEmpty } from "../hooks/useInertBackground";
import { useReminderKeys } from "../hooks/useReminderKeys";
import { useStartupTurn } from "../hooks/useStartupTurn";
import type { Click } from "../lib/pressStarts";
import {
  DONT_ASK_AGAIN,
  LATER,
  STAR,
  STAR_BODY_FIRST,
  STAR_BODY_SECOND,
  STAR_KEYS_ARM_MS,
  STAR_REPO_DISPLAY,
  STAR_TITLE,
  type StarChoice,
} from "../lib/starPrompt";

/**
 * PRD #2174 — whether the reminder is up: once it is `due` and `ready` (the
 * shell's list of what it waits behind) and no overlay is open at all, read
 * from the overlay stack so whatever the user is in — an agent's pane, the
 * palette, a review — is never covered (Qodo, PR #2321), and it is its turn
 * among the prompts that open by themselves ({@link useStartupTurn}). Once up
 * it stays up until answered. A component of its own so that only it, not the whole shell, re-renders as overlays come and go.
 */
export function StarPromptGate({ due, ready, onChoose }: { due: boolean; ready: boolean; onChoose: (choice: StarChoice) => void }) {
  const nothingOpen = useOverlayStackEmpty();
  const open = useStartupTurn("star", { due, mayOpen: ready && nothingOpen });
  return open ? <StarPromptDialog onChoose={onChoose} /> : null;
}

/** The key that makes each choice, the TUI prompt's. */
const KEYS: Record<string, StarChoice> = { s: "star", l: "later", Escape: "later", d: "dismiss" };

/**
 * PRD #2174 — the star-repo reminder: the TUI's star prompt, in its words and
 * with its keys. `s` (Star) opens the repository page and stops the reminder,
 * `l` or `Esc` (Later) asks again after another ten launches, and `d` (Don't
 * ask again) stops it.
 *
 * On the overlay stack, so the rest of the window is fenced while it is open,
 * and focus goes back to where it was when it closes. `Esc` is Later. It owns
 * the keyboard ({@link useReminderKeys}), as the Antigravity notice does.
 */
export function StarPromptDialog({ onChoose }: { onChoose: (choice: StarChoice) => void }) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);

  /* The keys choose only once it has been on screen for `STAR_KEYS_ARM_MS`
     with no key and no click: it opens on its own, so typing under way
     elsewhere must not answer it (Qodo, PR #2321). A held key's repeats never
     choose. Focus is moved inside by the overlay stack, which first notes where
     it was so that closing gives it back (PRD #211). */
  const keys = useReminderKeys(ref, KEYS, STAR_KEYS_ARM_MS, onChoose);

  /** A button's choice; a click before the dialog is armed, or carried over from the one before it, chooses nothing. */
  const here = (choice: StarChoice, event: Click) => () => {
    if (keys.pressed(event)) onChoose(choice);
    return undefined;
  };

  return <div className="dialog-backdrop" role="presentation">
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog star-dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="star-title"
      aria-describedby="star-body"
      data-testid="star-prompt-dialog"
      data-keys-ready={keys.ready}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="star-icon"><Star size={20} /></div>
      <h2 id="star-title">{STAR_TITLE}</h2>
      <p id="star-body">{STAR_BODY_FIRST}<br />{STAR_BODY_SECOND}</p>
      <p className="star-repo">{STAR_REPO_DISPLAY}</p>
      <div>
        <button className="button secondary" {...keys.button} onClick={(event) => here("dismiss", event)()}><kbd>d</kbd> {DONT_ASK_AGAIN}</button>
        <button className="button secondary" {...keys.button} onClick={(event) => here("later", event)()}><kbd>l</kbd> {LATER}</button>
        <button className="button primary" {...keys.button} onClick={(event) => here("star", event)()}><kbd>s</kbd> {STAR}</button>
      </div>
    </section>
  </div>;
}
