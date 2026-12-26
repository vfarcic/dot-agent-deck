import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { Loader2, ShieldAlert } from "lucide-react";

import { useArmedAnswers } from "../hooks/useArmedAnswers";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { freshPress, unavailableUntil } from "../hooks/useReminderKeys";
import { displayText, DISPLAY_LIMITS } from "../lib/displayText";
import type { Click } from "../lib/pressStarts";
import {
  APPROVED,
  APPROVE_ONLY,
  APPROVES,
  NEW_STATE,
  READ_ON,
  READING_NOTE,
  REVIEW_TITLE,
  REVOKE,
  revoked,
  WAITING_TITLE,
  type AskedRepositoryStart,
  type DeckRepositoryStart,
  type PreparedRepositoryStart,
  type RepositoryStartApi,
  type ReviewedRepository,
  type ReviewFact,
} from "../lib/repositoryStart";

const messageOf = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

/**
 * PRD #2662 M9f — what would start from a repository, before anything does.
 * It has the deck read the repository, saying for how long and with **Cancel**,
 * then shows the commit, whether a person approved it, what changed, and each
 * role's agent, command and credentials. **Start** approves exactly that. The
 * TUI's is `src/ui_repository_form.rs`, in the same words.
 *
 * With `onDeny` it is the review of a start an agent asked for: **Approve**,
 * **Deny**, and **Close**, which leaves it waiting.
 *
 * Nothing is approved before its text was on screen to its end, as in the TUI;
 * a start that is trusted already is one press.
 * As in the project review, no button takes focus, Enter approves nothing, and
 * a click or key already under way when the text appears answers nothing.
 */
export function RepositoryReviewDialog({ api, deckId, deckName, asked, onBack, onApproved, onDeny }: {
  api: RepositoryStartApi;
  deckId: string;
  deckName: string;
  asked: AskedRepositoryStart;
  /** One step back; with why, when the repository could not be read. */
  onBack: (refusal?: string) => void;
  onApproved: (prepared: PreparedRepositoryStart, start: DeckRepositoryStart) => void;
  onDeny?: () => Promise<void>;
}) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);
  const [found, setFound] = useState<ReviewedRepository>();
  const [unread, setUnread] = useState<string>();
  const [at, setAt] = useState(0);
  const [busy, setBusy] = useState<string>();
  const [said, setSaid] = useState<{ text: string; failed: boolean }>();
  const [seconds, setSeconds] = useState(0);
  const mounted = useRef(true);
  const waiting = onDeny !== undefined;
  const latest = useRef({ api, asked, onBack, waiting });
  latest.current = { api, asked, onBack, waiting };

  /* One reading for the dialog's life: what is asked does not change under it. */
  useEffect(() => {
    mounted.current = true;
    let current = true;
    latest.current.api.resolve(deckId, latest.current.asked).then(
      (answer) => {
        if (!current) return;
        if (answer.starts.length === 0) throw new Error("The repository has nothing of that to start.");
        setAt(Math.max(0, answer.starts.findIndex(({ start }) => start.default === true)));
        setFound(answer);
      },
    ).catch((cause: unknown) => {
      if (!current) return;
      if (latest.current.waiting) setUnread(messageOf(cause));
      else latest.current.onBack(messageOf(cause));
    });
    return () => {
      current = false;
      mounted.current = false;
    };
  }, [deckId]);

  const reading = found === undefined && unread === undefined;
  useEffect(() => {
    if (!reading) return;
    const timer = window.setInterval(() => setSeconds((passed) => passed + 1), 1000);
    return () => window.clearInterval(timer);
  }, [reading]);

  const shown = found?.starts[at];
  const token = shown ? `${at}\u0000${shown.review.mark}` : "";
  const { keysReady, ignore, beganArmed } = useArmedAnswers(token, shown !== undefined);
  /* The text that was on screen to its end. */
  const [readFor, setReadFor] = useState<string>();
  const body = useRef<HTMLDivElement>(null);
  const noteRead = useCallback(() => {
    const text = body.current;
    if (text && text.scrollTop + text.clientHeight >= text.scrollHeight - 2) setReadFor(token);
  }, [token]);
  useLayoutEffect(() => {
    if (body.current) body.current.scrollTop = 0;
    noteRead();
    window.addEventListener("resize", noteRead);
    return () => window.removeEventListener("resize", noteRead);
  }, [noteRead]);
  const read = readFor === token || shown?.review.mark === "trusted";
  const answer = (act: () => void) => (event: Click) => {
    const meant = beganArmed(event);
    if (!keysReady) ignore();
    else if (meant && freshPress(keysReady, event) && busy === undefined) act();
  };
  const run = (doing: string, work: () => Promise<void>) => {
    setBusy(doing);
    setSaid(undefined);
    void work().catch((cause: unknown) => {
      if (mounted.current) setSaid({ text: messageOf(cause), failed: true });
    }).finally(() => {
      if (mounted.current) setBusy(undefined);
    });
  };

  const start = () => {
    if (!found || !shown) return;
    run(waiting ? "Approving…" : "Starting…", async () => {
      const prepared = await api.approve(deckId, asked, found.commit, shown.start);
      if (mounted.current) onApproved(prepared, shown.start);
    });
  };
  const revoke = () => {
    if (!found) return;
    run("Revoking…", async () => {
      await api.revoke(deckId, found.url);
      if (!mounted.current) return;
      setFound({ ...found, starts: found.starts.map((one) => ({ ...one, review: { ...one.review, mark: "new", state: NEW_STATE, changes: [], can_revoke: false } })) });
      setSaid({ text: revoked(found.url), failed: false });
    });
  };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (shown && !keysReady) ignore();
    if (event.key !== "Enter" && event.key !== "Escape") return;
    event.stopPropagation();
    event.preventDefault();
    if (event.key === "Escape" && !event.repeat && busy === undefined) onBack();
  };

  const fact = ({ label, value }: ReviewFact, index: number) => (
    <div className="trust-field" key={`${index}-${label}`}><span className="trust-label">{label}:</span> <span className="trust-value">{value}</span></div>
  );
  const url = displayText(asked.repository.url, DISPLAY_LIMITS.message);

  return <div className="dialog-backdrop" role="presentation" onMouseDown={(event) => event.stopPropagation()}>
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog trust-dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="repository-review-title"
      data-testid="repository-review"
      data-keys-ready={shown !== undefined && keysReady}
      onKeyDown={onKeyDown}
    >
      <div className="danger-icon"><ShieldAlert size={20} /></div>
      <h2 id="repository-review-title">{waiting ? WAITING_TITLE : REVIEW_TITLE}</h2>
      {reading && <div className="trust-body" role="status" data-testid="repository-reading">
        <p className="trust-intro"><Loader2 className="spin" size={12} aria-hidden="true" /> Reading {url}… {seconds}s</p>
        <p className="trust-intro">{READING_NOTE}</p>
      </div>}
      {unread !== undefined && <div className="trust-body">
        <p className="trust-intro" role="alert" data-testid="repository-unread">{displayText(unread, DISPLAY_LIMITS.message)}</p>
        <p className="trust-intro">It keeps waiting.</p>
      </div>}
      {found && shown && <div ref={body} className="trust-body" tabIndex={0} data-testid="repository-review-body" onScroll={noteRead}>
        <div className="trust-field"><span className="trust-label">Daemon:</span> <span className="trust-value">{deckName}</span></div>
        {shown.review.team !== undefined && <div className="trust-field">
          <span className="trust-label">Team:</span>{" "}
          {found.starts.length === 1
            ? <strong className="trust-value">{shown.review.team}</strong>
            : <select aria-label="Team" data-testid="repository-review-team" value={at} disabled={busy !== undefined} onChange={(event) => { setAt(Number(event.target.value)); setSaid(undefined); }}>
              {found.starts.map(({ review }, index) => <option key={index} value={index}>{review.team}</option>)}
            </select>}
        </div>}
        {shown.review.facts.map(fact)}
        <p className="trust-intro"><strong className={shown.review.mark === "trusted" ? "trust-value" : "trust-mark"} data-testid="repository-review-state">{shown.review.state}</strong></p>
        {shown.review.changes.length > 0 && <ul className="repository-changes" data-testid="repository-review-changes">{shown.review.changes.map((change, index) => <li key={index}>{change}</li>)}</ul>}
        {shown.review.can_revoke && <p className="trust-intro">{REVOKE}</p>}
        {shown.review.roles.map((role, index) => (
          <div className="trust-role" key={index} data-testid="repository-review-role">
            <strong className="trust-value">{role.title}</strong>
            {role.facts.map(fact)}
          </div>
        ))}
        <p className="trust-intro" data-testid="repository-review-approves">{waiting ? APPROVE_ONLY : shown.review.mark === "trusted" ? APPROVED : APPROVES}</p>
      </div>}
      {shown && !read && <p className="trust-notice" data-testid="repository-review-read-on">{READ_ON}</p>}
      {said && <p className={said.failed ? "trust-error" : "trust-notice"} role={said.failed ? "alert" : "status"} data-testid="repository-review-said">{displayText(said.text, DISPLAY_LIMITS.message)}</p>}
      <div>
        {shown?.review.can_revoke && <button type="button" className="button secondary" disabled={busy !== undefined} {...unavailableUntil(keysReady)} onClick={answer(revoke)}>Revoke trust</button>}
        <button type="button" className="button secondary" disabled={busy !== undefined} onClick={() => onBack()}>{waiting ? "Close" : reading ? "Cancel" : "Back"}</button>
        {shown && onDeny && <button type="button" className="button secondary" disabled={busy !== undefined} {...unavailableUntil(keysReady)} onClick={answer(() => run("Denying…", onDeny))}>Deny</button>}
        {shown && <button type="button" className="button danger" disabled={busy !== undefined} title={read ? undefined : READ_ON} {...unavailableUntil(keysReady && read)} onClick={answer(() => { if (read) start(); })}>{busy ?? (waiting ? "Approve" : "Start")}</button>}
      </div>
    </section>
  </div>;
}
