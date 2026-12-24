import { useCallback, useEffect, useRef, useState } from "react";
import { ChevronDown, MessageSquare, Sparkles } from "lucide-react";

import { OVERLAY_LAYER, useInertBackground, useOverlayStackEmpty } from "../hooks/useInertBackground";
import { useReminderKeys } from "../hooks/useReminderKeys";
import { useStartupTurn } from "../hooks/useStartupTurn";
import type { Click } from "../lib/pressStarts";
import { hasEntries, nothingNew, WHATS_NEW_ASK_LABEL, WHATS_NEW_TITLE, type WhatsNewEntry, type WhatsNewNotes } from "../lib/whatsNew";

/**
 * How long the dialog's `Esc` waits after it is drawn before it dismisses: it
 * opens on its own at startup, so a key the user was already typing must not
 * close it unread. The star reminder's wait, for the same reason.
 */
export const WHATS_NEW_KEYS_ARM_MS = 400;

/**
 * PRD #2905 — whether the startup list is up: once it is due and `ready` (the
 * shell's list of what it waits behind), no overlay is open at all, read from
 * the overlay stack, as the star reminder's gate does, and it is its turn
 * among the prompts that open by themselves ({@link useStartupTurn}). Once up
 * it stays up until dismissed, and those prompts wait for that.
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
  const open = useStartupTurn("whatsNew", { due: notes !== null, mayOpen: ready && nothingOpen, forced: asked });
  return notes !== null && open ? <WhatsNewDialog notes={notes} onDismiss={onDismiss} onAsk={onAsk} /> : null;
}

/**
 * Whether a scroller holds more than it shows, and whether some of that is
 * still below: read when it mounts, scrolls or changes size, and whenever
 * `content` changes.
 */
function useMoreBelow(content: unknown): { ref: React.RefObject<HTMLDivElement | null>; overflows: boolean; moreBelow: boolean; measure: () => void } {
  const ref = useRef<HTMLDivElement>(null);
  const [overflows, setOverflows] = useState(false);
  const [moreBelow, setMoreBelow] = useState(false);
  const measure = useCallback(() => {
    const node = ref.current;
    if (!node) return;
    /* A pixel's slack: scrollTop is fractional on a scaled display. */
    setOverflows(node.scrollHeight - node.clientHeight > 1);
    setMoreBelow(node.scrollHeight - node.clientHeight - node.scrollTop > 1);
  }, []);
  useEffect(() => {
    measure();
    const node = ref.current;
    if (!node || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [content, measure]);
  return { ref, overflows, moreBelow, measure };
}

/** `Esc` dismisses, once the keys arm. */
const KEYS: Record<string, "dismiss"> = { Escape: "dismiss" };

/**
 * PRD #2905 — the What's new dialog: each release since the version last
 * seen, newest first, its removals first, in a section of their own, then its
 * new and changed items in theirs, a removal naming what to use instead when
 * there is something. **Dismiss** (or `Esc`) closes it, and the list does not come
 * back until the next upgrade. Beside it, one **Ask your agent** for the whole
 * list (not offered when the list is empty): it closes the list the way
 * Dismiss does and opens the New agent form, showing only Command, to
 * start an agent that explains every item in it (`onAsk`, the shell's).
 *
 * Only the releases scroll, so the title and the buttons stay in view. While
 * some of the list is still below, its foot fades under "More below"; while
 * it overflows at all it is a tab stop, so the keyboard can scroll it.
 *
 * On the overlay stack, like the star reminder: the rest of the window is
 * fenced while it is open, focus goes back to where it was when it closes,
 * and the other startup dialogs wait behind it.
 */
export function WhatsNewDialog({ notes, onDismiss, onAsk }: { notes: WhatsNewNotes; onDismiss: () => void; onAsk?: () => void }) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);
  const keys = useReminderKeys(ref, KEYS, WHATS_NEW_KEYS_ARM_MS, onDismiss);
  const list = useMoreBelow(notes);

  /** A click before the dialog is armed, or carried over from the one before it, does nothing. */
  const pressed = (event: Click, act: () => void) => {
    if (keys.pressed(event)) act();
  };

  const item = (entry: WhatsNewEntry, index: number) => (
    <li key={index} className="whats-new-item">
      <span>{entry.text}</span>
      {entry.instead !== null && <span className="whats-new-instead">Instead: {entry.instead}</span>}
      <span className="whats-new-docs">Docs: <code>dot-agent-deck docs {entry.page}</code></span>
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
      <div className="whats-new-list">
      <div ref={list.ref} className="whats-new-releases" data-testid="whats-new-releases" onScroll={list.measure} {...(list.overflows ? { tabIndex: 0, role: "region", "aria-label": "What changed" } : {})}>
        {notes.releases.length === 0
          ? <p className="whats-new-nothing">{nothingNew(notes)}</p>
          : notes.releases.map((release) => {
            const changes = release.entries.filter((entry) => entry.kind !== "removed");
            const removals = release.entries.filter((entry) => entry.kind === "removed");
            // The order and the headings are the crate's too: `ReleaseNotes::sections`, which a desktop-crate test reads this file against.
            return <section key={release.version} className="whats-new-release" data-testid="whats-new-release">
              <h3>v{release.version}</h3>
              {removals.length > 0 && <div data-testid="whats-new-removals">
                <h4>Removed</h4>
                <ul>{removals.map(item)}</ul>
              </div>}
              {changes.length > 0 && <div data-testid="whats-new-changes">
                <h4>New and changed</h4>
                <ul>{changes.map(item)}</ul>
              </div>}
            </section>;
          })}
      </div>
      {/* For the eye only: a screen reader reads the whole list anyway. */}
      {list.moreBelow && <div className="whats-new-more" data-testid="whats-new-more" aria-hidden="true"><span><ChevronDown size={13} /> More below</span></div>}
      </div>
      <div className="whats-new-actions">
        {onAsk && hasEntries(notes) && (
          <button type="button" className="button secondary" {...keys.button} onClick={(event) => pressed(event, onAsk)}>
            <MessageSquare size={14} aria-hidden="true" /> {WHATS_NEW_ASK_LABEL}
          </button>
        )}
        {/* The TUI's word too: `dot_agent_deck::whats_new::DISMISS_LABEL`, its twin, which a desktop-crate test reads this file against. */}
        <button type="button" className="button primary" {...keys.button} onClick={(event) => pressed(event, onDismiss)}>Dismiss</button>
      </div>
    </section>
  </div>;
}
