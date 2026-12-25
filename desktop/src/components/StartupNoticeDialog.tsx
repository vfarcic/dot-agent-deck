import type { ReactNode } from "react";
import { ChevronDown, Megaphone } from "lucide-react";

import { OVERLAY_LAYER, useInertBackground, useOverlayStackEmpty } from "../hooks/useInertBackground";
import { useMoreBelow } from "../hooks/useMoreBelow";
import { useReminderKeys } from "../hooks/useReminderKeys";
import { useStartupTurn } from "../hooks/useStartupTurn";
import type { Click } from "../lib/pressStarts";
import { STARTUP_NOTICE_DISMISS, STARTUP_NOTICE_HIDE, STARTUP_NOTICE_TITLE, type NoticeBlock, type NoticeInline, type NoticeRun } from "../lib/startupNotice";

/** How long its keys wait after it is drawn: it opens by itself, like the star reminder. */
export const STARTUP_NOTICE_KEYS_ARM_MS = 400;

/** PRD #2974 — whether the notice is up: once it is due and `ready`, no overlay is open, and it is its turn, the first of the startup prompts. */
export function StartupNoticeGate({ blocks, ready, onClose, onOpenLink }: { blocks: NoticeBlock[] | null; ready: boolean; onClose: (hide: boolean) => void; onOpenLink: (href: string) => void }) {
  const nothingOpen = useOverlayStackEmpty();
  const open = useStartupTurn("notice", { due: blocks !== null, mayOpen: ready && nothingOpen });
  return blocks !== null && open ? <StartupNoticeDialog blocks={blocks} onClose={onClose} onOpenLink={onOpenLink} /> : null;
}

/** `Esc` dismisses and `d` hides for good, as in the TUI. */
const KEYS: Record<string, boolean> = { Escape: false, d: true };

function styled(run: NoticeRun, key: number): ReactNode {
  let node: ReactNode = run.text;
  if (run.code) node = <code>{node}</code>;
  if (run.strike) node = <s>{node}</s>;
  if (run.emphasis) node = <em>{node}</em>;
  if (run.strong) node = <strong>{node}</strong>;
  return <span key={key}>{node}</span>;
}

/**
 * PRD #2974 — the startup notice. **Dismiss** (`Esc`) closes it until the next
 * start; **Don't show again** (`d`) hides it for good, in the TUI too. Only
 * the text scrolls, so the buttons stay in view. A link opens in the browser
 * and leaves the notice up.
 */
export function StartupNoticeDialog({ blocks, onClose, onOpenLink }: { blocks: NoticeBlock[]; onClose: (hide: boolean) => void; onOpenLink: (href: string) => void }) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);
  const keys = useReminderKeys(ref, KEYS, STARTUP_NOTICE_KEYS_ARM_MS, onClose);
  const text = useMoreBelow(blocks);
  const pressed = (event: Click, act: () => void) => {
    if (keys.pressed(event)) act();
  };

  const inline = (part: NoticeInline, key: number): ReactNode => {
    if (part.type === "break") return <br key={key} />;
    if (part.type === "text") return styled(part, key);
    /* A button, so no click can navigate the app's own window. */
    return <button key={key} type="button" role="link" title={part.href} className="startup-notice-link" onClick={(event) => pressed(event, () => onOpenLink(part.href))}>{part.content.map(styled)}</button>;
  };
  const block = (part: NoticeBlock, key: number): ReactNode => {
    switch (part.type) {
      case "heading": {
        /* The dialog's title is the h2 above them. */
        const Heading = `h${Math.min(part.level + 2, 6)}` as "h3" | "h4" | "h5" | "h6";
        return <Heading key={key}>{part.content.map(inline)}</Heading>;
      }
      case "paragraph": return <p key={key}>{part.content.map(inline)}</p>;
      case "list": {
        const items = part.items.map((item, index) => <li key={index}>{item.map(block)}</li>);
        return part.start === null ? <ul key={key}>{items}</ul> : <ol key={key} start={part.start}>{items}</ol>;
      }
      case "quote": return <blockquote key={key}>{part.blocks.map(block)}</blockquote>;
      case "code": return <pre key={key}><code>{part.text}</code></pre>;
      case "rule": return <hr key={key} />;
    }
  };

  return <div className="dialog-backdrop" role="presentation">
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog star-dialog whats-new-dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="startup-notice-title"
      data-testid="startup-notice-dialog"
      data-keys-ready={keys.ready}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="star-icon"><Megaphone size={20} /></div>
      <h2 id="startup-notice-title">{STARTUP_NOTICE_TITLE}</h2>
      <div className="whats-new-list">
        <div ref={text.ref} className="startup-notice-text" data-testid="startup-notice-text" onScroll={text.measure} {...(text.overflows ? { tabIndex: 0, role: "region", "aria-label": STARTUP_NOTICE_TITLE } : {})}>
          {blocks.map(block)}
        </div>
        {/* For the eye only: a screen reader reads the whole text anyway. */}
        {text.moreBelow && <div className="whats-new-more" aria-hidden="true"><span><ChevronDown size={13} /> More below</span></div>}
      </div>
      <div className="whats-new-actions">
        <button type="button" className="button secondary" {...keys.button} onClick={(event) => pressed(event, () => onClose(true))}><kbd>d</kbd> {STARTUP_NOTICE_HIDE}</button>
        <button type="button" className="button primary" {...keys.button} onClick={(event) => pressed(event, () => onClose(false))}><kbd>Esc</kbd> {STARTUP_NOTICE_DISMISS}</button>
      </div>
    </section>
  </div>;
}
