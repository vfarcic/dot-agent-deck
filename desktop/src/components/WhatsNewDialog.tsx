import { useState } from "react";
import { MessageSquare, Sparkles } from "lucide-react";

import { OVERLAY_LAYER, useInertBackground, useOverlayStackEmpty } from "../hooks/useInertBackground";
import { useReminderKeys } from "../hooks/useReminderKeys";
import { hasEntries, nothingNew, WHATS_NEW_ASK_LABEL, WHATS_NEW_TITLE, type WhatsNewEntry, type WhatsNewNotes } from "../lib/whatsNew";

/**
 * How long the dialog's `Esc` waits after it is drawn before it dismisses: it
 * opens on its own at startup, so a key the user was already typing must not
 * close it unread. The star reminder's wait, for the same reason.
 */
export const WHATS_NEW_KEYS_ARM_MS = 400;

/**
 * PRD #2905 — whether the startup list is up: once it is due and `ready` (the
 * shell's list of what it waits behind: the Antigravity notice among them)
 * and no overlay is open at all, read from the overlay stack, as the star
 * reminder's gate does. Once up it stays up until dismissed, since it is then
 * on the stack itself, and whatever waits behind it waits for that.
 *
 * A list the user `asked` for (Settings → What's new) is shown at once. It is
 * the same gate, and so the same dialog, as the startup list: the shell hands
 * it one list at a time (`useWhatsNew`'s `notes`), so the two can never be
 * on screen together.
 *
 * Unlike the star reminder it does not wait for a connected deck: the list
 * needs no daemon, and a connection banner is a row on the dashboard rather
 * than an overlay, so the dialog draws over it like over the rest of the
 * dashboard. Right after an upgrade the previous release's daemon is often
 * still running, and that banner can stay up all session.
 */
export function WhatsNewGate({ notes, asked = false, ready, onDismiss, onAsk }: { notes: WhatsNewNotes | null; asked?: boolean; ready: boolean; onDismiss: () => void; onAsk?: () => void }) {
  const nothingOpen = useOverlayStackEmpty();
  const [up, setUp] = useState(false);
  const mayOpen = notes !== null && (asked || (ready && nothingOpen));
  if (mayOpen && !up) setUp(true);
  if (notes === null && up) setUp(false);
  return notes !== null && (up || mayOpen) ? <WhatsNewDialog notes={notes} onDismiss={onDismiss} onAsk={onAsk} /> : null;
}

/** `Esc` dismisses, once the keys arm. */
const KEYS: Record<string, "dismiss"> = { Escape: "dismiss" };

/**
 * PRD #2905 — the What's new dialog: each release since the version last
 * seen, newest first, its new and changed items first and its removals in a
 * section of their own, a removal naming what to use instead when there is
 * something. **Dismiss** (or `Esc`) closes it, and the list does not come
 * back until the next upgrade. Beside it, one **Ask your agent** for the whole
 * list (not offered when the list is empty): it closes the list the way
 * Dismiss does and opens the New agent form, without a Mode, to start an
 * agent that explains every item in it (`onAsk`, the shell's).
 *
 * On the overlay stack, like the star reminder: the rest of the window is
 * fenced while it is open, focus goes back to where it was when it closes,
 * and the other startup dialogs wait behind it.
 */
export function WhatsNewDialog({ notes, onDismiss, onAsk }: { notes: WhatsNewNotes; onDismiss: () => void; onAsk?: () => void }) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);
  const keys = useReminderKeys(ref, KEYS, WHATS_NEW_KEYS_ARM_MS, onDismiss);

  /** A click a key made before the keys arm does nothing; a pointer's always acts. */
  const pressed = (event: { detail: number }, act: () => void) => {
    if (keys.pressed(event)) act();
  };

  const item = (entry: WhatsNewEntry, index: number) => (
    <li key={index} className="whats-new-item">
      <div className="whats-new-item-text">
        <span>{entry.text}</span>
        {entry.instead !== null && <span className="whats-new-instead">Instead: {entry.instead}</span>}
        <span className="whats-new-docs">Docs: <code>dot-agent-deck docs {entry.page}</code></span>
      </div>
    </li>
  );

  return <div className="dialog-backdrop" role="presentation">
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog star-dialog whats-new-dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="whats-new-title"
      data-testid="whats-new-dialog"
      data-keys-ready={keys.ready}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="star-icon"><Sparkles size={20} /></div>
      <h2 id="whats-new-title">{WHATS_NEW_TITLE}</h2>
      {notes.since !== null && notes.releases.length > 0 && <p className="whats-new-since">Since v{notes.since}</p>}
      <div className="whats-new-releases">
        {notes.releases.length === 0
          ? <p className="whats-new-nothing">{nothingNew(notes)}</p>
          : notes.releases.map((release) => {
            const changes = release.entries.filter((entry) => entry.kind !== "removed");
            const removals = release.entries.filter((entry) => entry.kind === "removed");
            return <section key={release.version} className="whats-new-release" data-testid="whats-new-release">
              <h3>v{release.version}</h3>
              {changes.length > 0 && <div data-testid="whats-new-changes">
                <h4>New and changed</h4>
                <ul>{changes.map(item)}</ul>
              </div>}
              {removals.length > 0 && <div data-testid="whats-new-removals">
                <h4>Removed</h4>
                <ul>{removals.map(item)}</ul>
              </div>}
            </section>;
          })}
      </div>
      <div className="whats-new-actions">
        {onAsk && hasEntries(notes) && (
          <button type="button" className="button secondary" onClick={(event) => pressed(event, onAsk)}>
            <MessageSquare size={14} aria-hidden="true" /> {WHATS_NEW_ASK_LABEL}
          </button>
        )}
        {/* The TUI's word too: `dot_agent_deck::whats_new::DISMISS_LABEL`, its twin, which a desktop-crate test reads this file against. */}
        <button type="button" className="button primary" onClick={(event) => pressed(event, onDismiss)}>Dismiss</button>
      </div>
    </section>
  </div>;
}
