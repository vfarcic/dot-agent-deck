import { useEffect, useState, type KeyboardEvent } from "react";
import { ShieldAlert } from "lucide-react";

import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { freshPress, unavailableUntil } from "../hooks/useReminderKeys";
import {
  APPROVAL_IN_FLIGHT_NOTE,
  APPROVE,
  APPROVE_AND_START,
  APPROVING,
  ASKED_BY_LABEL,
  CANCEL,
  CLEAR_FALSE,
  CLEAR_LABEL,
  CLEAR_TRUE,
  DECK_LABEL,
  DENY,
  REQUEST_INTRO,
  REQUEST_KEYS_ARM_MS,
  reviewToken,
  START_FALSE,
  START_LABEL,
  START_TRUE,
  TRUST_INTRO,
  TRUST_INTRO_APPROVE_ONLY,
  TRUST_TITLE,
  trustStateWords,
  type ShownReview,
} from "../lib/projectTrust";

/**
 * PRD #1885 — `Review project commands`: what starting an orchestration would
 * run, shown before anything runs. The TUI's prompt (`src/trust_prompt.rs`), in
 * the same words: the project, the orchestration and whether it was approved
 * before, then each role's name (marked `changed` or `new`), command, agent,
 * description and prompt, its `start` and `clear` flags (both part of what is
 * approved), then any role the approval had that the
 * orchestration no longer has.
 *
 * **Config text is untrusted.** Every string arrives escaped by the bridge, and
 * every one is rendered as a React text node — never as HTML or Markdown — so a
 * tag, a link or a control character in a project's config is shown as typed.
 *
 * **Enter never approves.** No button takes focus when it opens (the card
 * does), and Enter anywhere inside it is swallowed, as the TUI's prompt ignores
 * it: approving is a click on Approve and start, or Space on that button. Esc
 * cancels, through the overlay stack.
 *
 * **A review the deck asked for** (issue #2330, `review.request`) leads with
 * the TUI's sentence saying why it is open and what asked, and its buttons are
 * **Deny** and **Approve**: approving starts nothing here, and Deny — like
 * `Esc` — declines the request. It opens on its own, so
 * `Esc`, Approve and Deny do nothing until {@link REQUEST_KEYS_ARM_MS} has
 * passed with no key and no click since it was drawn, and again after its text
 * changes, and a held key's repeats never answer it: a key or a click meant for whatever was open before cannot
 * approve or decline it unread (the star reminder's guard).
 *
 * **A review a click opened waits too** (`review.waits`): one the New Agent
 * dialog's Start opened with a pointer, and one re-shown because its text
 * changed. The second click of the double click that drew it cannot approve
 * it, whatever the webview counts that click as. One the keyboard opened
 * answers at once, as in the TUI.
 *
 * **A click counted as the second of a double click does not approve**, in a
 * review the user opened too: the first may have been what drew this text
 * (`freshPress`).
 *
 * **A review after a save** (issue #824, `review.approveOnly`) is the one the
 * role-commands editor offers for the commands it just wrote: its approve
 * button is **Approve**, because approving starts nothing.
 */
export function ProjectTrustDialog({ review, onApprove, onCancel }: { review: ShownReview; onApprove: (token: string) => void; onCancel: () => string | void }) {
  const { view } = review;
  const asked = review.request;
  /* The review this render shows: an approval from here approves it and
     nothing else (`useProjectTrustReview`'s `approve` compares). */
  const token = reviewToken(review);
  /* On the overlay stack, so the rest of the window is fenced and `Escape` is Cancel. */
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);

  /* A review the deck opened on its own, or that a click opened or a text
     change re-drew (`review.waits`), takes no answer until its text has been
     on screen a moment with no key and no click (`data-keys-ready`), so typing
     or clicking already under way elsewhere cannot answer it. One the keyboard opened answers at once. */
  const waits = asked !== undefined || review.waits === true;
  const [armedFor, setArmedFor] = useState<string>();
  const keysReady = !waits || armedFor === token;
  /* The keys and clicks ignored so far: each starts the wait again, as in the TUI. */
  const [ignored, setIgnored] = useState(0);
  const ignore = () => setIgnored((count) => count + 1);
  useEffect(() => {
    if (!waits) return;
    const timer = window.setTimeout(() => setArmedFor(token), REQUEST_KEYS_ARM_MS);
    return () => window.clearTimeout(timer);
  }, [ignored, token, waits]);

  /* The button is disabled while an approval is under way. */
  const approveHere = (event: { detail: number }) => {
    if (!keysReady) ignore();
    if (freshPress(keysReady, event)) onApprove(token);
  };
  /* Deny is remembered by the deck until it restarts, so it waits as Approve does; Cancel changes nothing, but waits with it, as in the TUI. */
  const cancelHere = (event: { detail: number }) => {
    if (!keysReady) ignore();
    if (!waits || freshPress(keysReady, event)) onCancel();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (!keysReady) ignore();
    if (event.key === "Enter") {
      event.preventDefault();
      event.stopPropagation();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (!keysReady || event.repeat) return;
      onCancel();
    }
  };

  const multiLine = (label: string, lines: string[] | undefined, testId: string) => (
    <div className="trust-field">
      <span className="trust-label">{label}:</span>
      {lines === undefined
        ? <span className="trust-value"> (none)</span>
        : <pre className="trust-text" data-testid={testId}>{lines.join("\n")}</pre>}
    </div>
  );

  return <div className="dialog-backdrop" role="presentation">
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog trust-dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="trust-title"
      data-testid="project-trust-dialog"
      data-request={asked === undefined ? undefined : "true"}
      data-keys-ready={keysReady}
      onMouseDown={(event) => event.stopPropagation()}
      onKeyDown={onKeyDown}
    >
      <div className="danger-icon"><ShieldAlert size={20} /></div>
      <h2 id="trust-title">{TRUST_TITLE}</h2>
      <div className="trust-body" tabIndex={0} data-testid="project-trust-body">
        {asked !== undefined && <>
          <p className="trust-intro" data-testid="project-trust-request-intro">{REQUEST_INTRO}</p>
          <div className="trust-field"><span className="trust-label">{ASKED_BY_LABEL}:</span> <span className="trust-value" data-testid="project-trust-asked-by">{asked.askedBy}</span></div>
        </>}
        {review.deckName !== undefined && <div className="trust-field"><span className="trust-label">{DECK_LABEL}:</span> <span className="trust-value" data-testid="project-trust-deck">{review.deckName}</span></div>}
        <div className="trust-field"><span className="trust-label">Project:</span> <span className="trust-value" data-testid="project-trust-project">{view.project}</span></div>
        {view.configDir && <div className="trust-field"><span className="trust-label">Config in:</span> <span className="trust-value">{view.configDir}</span></div>}
        <div className="trust-field"><span className="trust-label">Orchestration:</span> <span className="trust-value" data-testid="project-trust-orchestration">{view.orchestration}</span></div>
        <div className="trust-field"><span className="trust-label">State:</span> <strong className="trust-mark" data-testid="project-trust-state">{trustStateWords(view)}</strong></div>
        <p className="trust-intro" data-testid="project-trust-intro">{review.approveOnly ? TRUST_INTRO_APPROVE_ONLY : TRUST_INTRO}</p>
        {view.roles.map((role, index) => (
          <div className="trust-role" key={`${index}-${role.name}`} data-testid="project-trust-role">
            <div className="trust-field"><span className="trust-label">Role:</span> <strong className="trust-value">{role.name}</strong>{role.change && <strong className="trust-mark" data-testid="project-trust-role-change"> {role.change}</strong>}</div>
            <div className="trust-field"><span className="trust-label">command:</span> <code className="trust-value" data-testid="project-trust-command">{role.command}</code></div>
            {role.agent !== undefined && <div className="trust-field"><span className="trust-label">agent:</span> <span className="trust-value">{role.agent}</span></div>}
            <div className="trust-field"><span className="trust-label">{START_LABEL}:</span> <span className="trust-value" data-testid="project-trust-start">{role.start ? START_TRUE : START_FALSE}</span></div>
            <div className="trust-field"><span className="trust-label">{CLEAR_LABEL}:</span> <span className="trust-value" data-testid="project-trust-clear">{role.clear ? CLEAR_TRUE : CLEAR_FALSE}</span></div>
            {multiLine("description", role.description, "project-trust-description")}
            {multiLine("prompt", role.prompt, "project-trust-prompt")}
          </div>
        ))}
        {view.removedRoles.length > 0 && <div className="trust-field" data-testid="project-trust-removed"><span className="trust-label">Removed since you approved it:</span> <span className="trust-value">{view.removedRoles.join(", ")}</span></div>}
      </div>
      {review.busy && asked === undefined && <p className="trust-notice" role="status" data-testid="project-trust-in-flight">{APPROVAL_IN_FLIGHT_NOTE}</p>}
      {review.notice && <p className="trust-notice" role="status" data-testid="project-trust-notice">{review.notice}</p>}
      {review.error && <p className="trust-error" role="alert" data-testid="project-trust-error">{review.error}</p>}
      <div>
        <button className="button secondary" disabled={asked !== undefined && review.busy} {...unavailableUntil(keysReady)} onClick={cancelHere}>{asked === undefined ? CANCEL : DENY}</button>
        <button className="button danger" disabled={review.busy} {...unavailableUntil(keysReady)} onClick={approveHere}>{review.busy ? APPROVING : asked === undefined && !review.approveOnly ? APPROVE_AND_START : APPROVE}</button>
      </div>
    </section>
  </div>;
}
