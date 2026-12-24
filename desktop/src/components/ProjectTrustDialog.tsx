import { useEffect, useRef, useState, type KeyboardEvent } from "react";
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
  CHANGES_LABEL,
  CLEAR_FALSE,
  CLEAR_LABEL,
  CLEAR_TRUE,
  DECK_LABEL,
  DENY,
  ORDER_LABEL,
  REMOVED_SINCE_APPROVAL,
  REQUEST_INTRO,
  REQUEST_KEYS_ARM_MS,
  reviewToken,
  SHOW_CHANGES,
  SHOW_FULL_TEXT,
  START_FALSE,
  START_LABEL,
  START_TRUE,
  TOGGLE_TEXT_KEY,
  TRUST_INTRO,
  TRUST_INTRO_APPROVE_ONLY,
  TRUST_TITLE,
  trustStateWords,
  UNCHANGED_LABEL,
  UNCHANGED_ROLES_LABEL,
  type ProjectTrustRole,
  type ShownReview,
  type TrustDiffRow,
  type TrustFieldDiff,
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
 * approve or decline it unread (the star reminder's guard). A press that
 * began before that and is let go after it is refused too
 * ({@link usePressStart}): a button answers on the release.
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
 *
 * **A review of changed text** (issue #2936, `view.change`) opens on what
 * changed: a one-line summary, the fields of each changed role that differ as
 * removed and added lines, each new or removed role in full, and the names of
 * what is left out. **Full text** (or `f`, the TUI's key) shows every role's
 * full text, which is what an approval covers either way.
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

  /* Bound to the text it was pressed for: text that changed while it was shown
     opens on its own changes. */
  const [fullTextOf, setFullTextOf] = useState<string>();
  const change = view.change;
  const changesOnly = change !== undefined && fullTextOf !== token;
  const body = useRef<HTMLDivElement>(null);
  const toggleText = () => {
    setFullTextOf(changesOnly ? token : undefined);
    if (body.current) body.current.scrollTop = 0;
  };

  const beganArmed = usePressStart(keysReady ? token : undefined);

  /* The button waits as the others do. It answers nothing, so a second click only switches back. */
  const toggleHere = (event: { detail: number }) => {
    const meant = beganArmed(event);
    if (!keysReady) ignore();
    else if (meant) toggleText();
  };

  /* The button is disabled while an approval is under way. */
  const approveHere = (event: { detail: number }) => {
    const meant = beganArmed(event);
    if (!keysReady) ignore();
    if (meant && freshPress(keysReady, event)) onApprove(token);
  };
  /* Deny is remembered by the deck until it restarts, so it waits as Approve does; Cancel changes nothing, but waits with it, as in the TUI. */
  const cancelHere = (event: { detail: number }) => {
    const meant = beganArmed(event);
    if (!keysReady) ignore();
    if (!waits || (meant && freshPress(keysReady, event))) onCancel();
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
    } else if (event.key === TOGGLE_TEXT_KEY && !event.ctrlKey && !event.metaKey && !event.altKey && change !== undefined) {
      event.preventDefault();
      event.stopPropagation();
      if (!keysReady || event.repeat) return;
      toggleText();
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

  const roleHead = (name: string, mark: string | undefined) => (
    <div className="trust-field"><span className="trust-label">Role:</span> <strong className="trust-value">{name}</strong>{mark && <strong className="trust-mark" data-testid="project-trust-role-change"> {mark}</strong>}</div>
  );

  const roleText = (role: ProjectTrustRole) => <>
    <div className="trust-field"><span className="trust-label">command:</span> <code className="trust-value" data-testid="project-trust-command">{role.command}</code></div>
    {role.agent !== undefined && <div className="trust-field"><span className="trust-label">agent:</span> <span className="trust-value">{role.agent}</span></div>}
    <div className="trust-field"><span className="trust-label">{START_LABEL}:</span> <span className="trust-value" data-testid="project-trust-start">{role.start ? START_TRUE : START_FALSE}</span></div>
    <div className="trust-field"><span className="trust-label">{CLEAR_LABEL}:</span> <span className="trust-value" data-testid="project-trust-clear">{role.clear ? CLEAR_TRUE : CLEAR_FALSE}</span></div>
    {multiLine("description", role.description, "project-trust-description")}
    {multiLine("prompt", role.prompt, "project-trust-prompt")}
  </>;

  const removedRoles = change?.removed.map((role, index) => (
    <div className="trust-role" key={`removed-${index}`} data-testid="project-trust-removed">
      <div className="trust-field"><span className="trust-label">{REMOVED_SINCE_APPROVAL}:</span> <strong className="trust-value">{role.name}</strong></div>
      {roleText(role)}
    </div>
  ));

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
      <div ref={body} className="trust-body" tabIndex={0} data-testid="project-trust-body">
        {asked !== undefined && <>
          <p className="trust-intro" data-testid="project-trust-request-intro">{REQUEST_INTRO}</p>
          <div className="trust-field"><span className="trust-label">{ASKED_BY_LABEL}:</span> <span className="trust-value" data-testid="project-trust-asked-by">{asked.askedBy}</span></div>
        </>}
        {review.deckName !== undefined && <div className="trust-field"><span className="trust-label">{DECK_LABEL}:</span> <span className="trust-value" data-testid="project-trust-deck">{review.deckName}</span></div>}
        <div className="trust-field"><span className="trust-label">Project:</span> <span className="trust-value" data-testid="project-trust-project">{view.project}</span></div>
        {view.configDir && <div className="trust-field"><span className="trust-label">Config in:</span> <span className="trust-value">{view.configDir}</span></div>}
        <div className="trust-field"><span className="trust-label">Orchestration:</span> <span className="trust-value" data-testid="project-trust-orchestration">{view.orchestration}</span></div>
        <div className="trust-field"><span className="trust-label">State:</span> <strong className="trust-mark" data-testid="project-trust-state">{trustStateWords(view)}</strong></div>
        {change && <div className="trust-field"><span className="trust-label">{CHANGES_LABEL}:</span> <strong className={change.runs ? "trust-mark" : "trust-value"} data-testid="project-trust-summary">{change.summary}</strong></div>}
        <p className="trust-intro" data-testid="project-trust-intro">{review.approveOnly ? TRUST_INTRO_APPROVE_ONLY : TRUST_INTRO}</p>
        {changesOnly ? <>
          {change.roles.map((role) => {
            const current = view.roles[role.index];
            return <div className="trust-role" key={role.index} data-testid="project-trust-role">
              {roleHead(role.name, role.change)}
              {role.change === "new" ? current && roleText(current) : role.fields.map((field) => <FieldChange key={field.label} field={field} />)}
              {role.same.length > 0 && <div className="trust-field" data-testid="project-trust-same"><span className="trust-label">{UNCHANGED_LABEL}:</span> <span className="trust-value">{role.same.join(", ")}</span></div>}
            </div>;
          })}
          {removedRoles}
          {change.order && <div className="trust-role" data-testid="project-trust-order">
            <div className="trust-field"><span className="trust-label">{ORDER_LABEL}:</span></div>
            <DiffRows rows={[
              { kind: "removed", parts: [{ text: change.order.before, changed: false }] },
              { kind: "added", parts: [{ text: change.order.after, changed: false }] },
            ]} />
          </div>}
          {change.unchanged.length > 0 && <div className="trust-role trust-field" data-testid="project-trust-unchanged"><span className="trust-label">{UNCHANGED_ROLES_LABEL}:</span> <span className="trust-value">{change.unchanged.join(", ")}</span></div>}
        </> : <>
          {view.roles.map((role, index) => (
            <div className="trust-role" key={`${index}-${role.name}`} data-testid="project-trust-role">
              {roleHead(role.name, role.change)}
              {roleText(role)}
            </div>
          ))}
          {/* A deck too old to send the approved text names the removed roles alone. */}
          {removedRoles ?? (view.removedRoles.length > 0 && <div className="trust-field" data-testid="project-trust-removed"><span className="trust-label">{REMOVED_SINCE_APPROVAL}:</span> <span className="trust-value">{view.removedRoles.join(", ")}</span></div>)}
        </>}
      </div>
      {review.busy && asked === undefined && <p className="trust-notice" role="status" data-testid="project-trust-in-flight">{APPROVAL_IN_FLIGHT_NOTE}</p>}
      {review.notice && <p className="trust-notice" role="status" data-testid="project-trust-notice">{review.notice}</p>}
      {review.error && <p className="trust-error" role="alert" data-testid="project-trust-error">{review.error}</p>}
      <div>
        {change && <button className="button secondary" aria-keyshortcuts={TOGGLE_TEXT_KEY} title={`${changesOnly ? SHOW_FULL_TEXT : SHOW_CHANGES} (${TOGGLE_TEXT_KEY})`} {...unavailableUntil(keysReady)} onClick={toggleHere}>{changesOnly ? SHOW_FULL_TEXT : SHOW_CHANGES}</button>}
        <button className="button secondary" disabled={asked !== undefined && review.busy} {...unavailableUntil(keysReady)} onClick={cancelHere}>{asked === undefined ? CANCEL : DENY}</button>
        <button className="button danger" disabled={review.busy} {...unavailableUntil(keysReady)} onClick={approveHere}>{review.busy ? APPROVING : asked === undefined && !review.approveOnly ? APPROVE_AND_START : APPROVE}</button>
      </div>
    </section>
  </div>;
}

/**
 * Whether the press behind a button's `click` began while the review took
 * answers for the text it shows now. A button clicks when `Space` or the
 * pointer is let go, so a press held while the review armed would otherwise
 * answer it unread. `answering` is the token of the review that takes an
 * answer now, `undefined` while none does.
 *
 * Each press is remembered by what `answering` was when it began. A click with
 * no press behind it, as assistive technology makes, counts as begun now. A
 * repeated `Space` whose first press was never seen began before the dialog.
 */
function usePressStart(answering: string | undefined): (click: { detail: number }) => boolean {
  const now = useRef(answering);
  now.current = answering;
  const presses = useRef<{ key?: { began?: string }; pointer?: { began?: string } }>({});

  useEffect(() => {
    let released: number | undefined;
    const activates = (event: globalThis.KeyboardEvent) => event.key === " " || event.key === "Enter";
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (!activates(event)) return;
      window.clearTimeout(released);
      if (!event.repeat) presses.current.key = { began: now.current };
      else presses.current.key ??= {};
    };
    /* The click `Space` makes follows its release in the same task. */
    const onKeyUp = (event: globalThis.KeyboardEvent) => {
      if (!activates(event)) return;
      window.clearTimeout(released);
      released = window.setTimeout(() => { presses.current.key = undefined; }, 0);
    };
    /* Kept past the release: a touch's click can come in a later task. */
    const onPointerDown = () => { presses.current.pointer = { began: now.current }; };
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      window.clearTimeout(released);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("pointerdown", onPointerDown, true);
    };
  }, []);

  return (click) => {
    /* A key's click has no click count; a pointer's has. */
    const by = click.detail === 0 ? "key" : "pointer";
    const press = presses.current[by];
    presses.current[by] = undefined;
    return press === undefined || (press.began !== undefined && press.began === now.current);
  };
}

/** What marks each row, so colour is never the only sign. The TUI's markers. */
const ROW_MARKERS: Record<TrustDiffRow["kind"], string> = { context: " ", removed: "-", added: "+", skipped: "…" };

/** The rows of one comparison, each led by its marker. */
function DiffRows({ rows }: { rows: TrustDiffRow[] }) {
  return <div className="trust-diff">
    {rows.map((row, index) => (
      <div key={index} className={`trust-diff-row ${row.kind}`} data-testid="project-trust-diff-row" data-kind={row.kind}>
        <span className="trust-diff-marker">{ROW_MARKERS[row.kind]}</span>
        <span className="trust-diff-text">{row.parts.map((part, at) => part.changed ? <strong key={at}>{part.text}</strong> : <span key={at}>{part.text}</span>)}</span>
      </div>
    ))}
  </div>;
}

/** One changed field: its label, what to know about it, and its rows. */
function FieldChange({ field }: { field: TrustFieldDiff }) {
  return <div className="trust-field" data-testid="project-trust-field-change" data-field={field.label}>
    <span className={field.runs ? "trust-mark" : "trust-label"}>{field.label}{field.notes.length > 0 && ` (${field.notes.join("; ")})`}:</span>
    <DiffRows rows={field.rows} />
  </div>;
}
