import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { Loader2, ShieldAlert } from "lucide-react";

import { useArmedAnswers } from "../hooks/useArmedAnswers";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { freshPress, unavailableUntil } from "../hooks/useReminderKeys";
import { displayText, DISPLAY_LIMITS } from "../lib/displayText";
import type { Click } from "../lib/pressStarts";
import {
  ADVANCED,
  APPROVED,
  APPROVE_ONLY,
  APPROVES,
  BASE_BRANCH,
  BRANCHES_NOTE,
  LOOK_AGAIN,
  NEW_STATE,
  OPENING,
  READ_ON,
  READING_NOTE,
  REVIEW_TITLE,
  REVOKE,
  revoked,
  WAITING_TITLE,
  WORKER_BRANCHES,
  type DeckRepositoryStart,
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
 * a click or key already under way when the text appears answers nothing. The
 * keys are the TUI's: `s` or `a`, `d`, `r`, and `b` for **Advanced**.
 */
export function RepositoryReviewDialog({ deckName, url, team, closes, read: readIt, start: startIt, revoke: revokeIt, nameBranches, onBack, onDeny }: {
  deckName: string;
  /** What is read; absent for a start that waits, which the deck keeps as it was asked for. */
  url?: string;
  /** The team it opens on, when it still has it; otherwise the project file's default. */
  team?: string;
  /** What Start also closes, said above what it approves. */
  closes?: string;
  read: () => Promise<ReviewedRepository>;
  /** Start or approve what is shown; what it answers is reviewed again. */
  start: (commit: string, start: DeckRepositoryStart, approves: boolean) => Promise<ReviewedRepository | undefined>;
  revoke: (url: string) => Promise<void>;
  /** Absent where a start is only approved. */
  nameBranches?: RepositoryStartApi["nameBranches"];
  /** One step back; with why, when the repository could not be read. */
  onBack: (refusal?: string) => void;
  onDeny?: () => Promise<void>;
}) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);
  const [found, setFound] = useState<ReviewedRepository>();
  const [unread, setUnread] = useState<string>();
  const [at, setAt] = useState(0);
  /* How often the deck said to look again: each is read anew. */
  const [again, setAgain] = useState(0);
  const [busy, setBusy] = useState<string>();
  const [said, setSaid] = useState<{ text: string; failed: boolean }>();
  const [seconds, setSeconds] = useState(0);
  /* What is typed under Advanced while it is open. */
  const [naming, setNaming] = useState<{ base: string; role: string }>();
  const mounted = useRef(true);
  const waiting = onDeny !== undefined;
  const latest = useRef({ readIt, onBack, waiting, team });
  latest.current = { readIt, onBack, waiting, team };

  /* One reading for the dialog's life: what is asked does not change under it. */
  useEffect(() => {
    mounted.current = true;
    let current = true;
    latest.current.readIt().then(
      (answer) => {
        if (!current) return;
        if (answer.starts.length === 0) throw new Error("The repository has nothing of that to start.");
        const same = answer.starts.findIndex(({ start }) => start.orchestration !== undefined && start.orchestration === latest.current.team);
        setAt(same >= 0 ? same : Math.max(0, answer.starts.findIndex(({ start }) => start.default === true)));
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
  }, []);

  const reading = found === undefined && unread === undefined;
  useEffect(() => {
    if (!reading) return;
    const timer = window.setInterval(() => setSeconds((passed) => passed + 1), 1000);
    return () => window.clearInterval(timer);
  }, [reading]);

  const shown = found?.starts[at];
  const token = shown ? `${again} ${at} ${shown.review.mark}` : "";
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
    if (!found || !shown || !read) return;
    run(waiting ? "Approving…" : "Starting…", async () => {
      const now = await startIt(found.commit, shown.start, shown.review.mark !== "trusted");
      if (!mounted.current || now === undefined) return;
      setAt(Math.max(0, now.starts.findIndex(({ start }) => start.orchestration === shown.start.orchestration)));
      setFound(now);
      setAgain((times) => times + 1);
      setSaid({ text: LOOK_AGAIN, failed: true });
    });
  };
  const revoke = () => {
    if (!found || !shown?.review.can_revoke) return;
    run("Revoking…", async () => {
      await revokeIt(found.url);
      if (!mounted.current) return;
      setFound({ ...found, starts: found.starts.map((one) => ({ start: { ...one.start, revision: one.start.revision + 1 }, review: { ...one.review, mark: "new", state: NEW_STATE, changes: [], can_revoke: false } })) });
      setSaid({ text: revoked(found.url), failed: false });
    });
  };

  const canName = nameBranches !== undefined && shown?.start.branches !== undefined;
  const advanced = () => {
    if (!canName || !shown.start.branches) return;
    setSaid(undefined);
    setNaming(shown.start.branches);
  };
  const closeNaming = () => {
    setNaming(undefined);
    setSaid(undefined);
    ref.current?.focus();
  };
  const applyNames = () => {
    if (!found || !shown || !naming || !nameBranches || busy !== undefined) return;
    run("Checking…", async () => {
      const named = await nameBranches(found, shown.start, naming.base, naming.role);
      if (!mounted.current) return;
      setFound({ ...found, starts: found.starts.map((one, index) => index === at ? named : one) });
      setAgain((times) => times + 1);
      closeNaming();
    });
  };

  const deny = () => { if (onDeny) run("Denying…", onDeny); };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (shown && !keysReady) ignore();
    const act = onDeny ? { a: start, d: deny, r: revoke }[event.key] : { s: start, r: revoke, b: canName ? advanced : undefined }[event.key];
    /* In the list of teams a letter chooses a team. */
    if (act && shown && !naming && !event.ctrlKey && !event.metaKey && !event.altKey && !(event.target instanceof HTMLSelectElement)) {
      event.stopPropagation();
      event.preventDefault();
      if (keysReady && !event.repeat && busy === undefined) act();
      return;
    }
    if (event.key !== "Enter" && event.key !== "Escape") return;
    if (naming && event.key === "Enter" && !(event.target instanceof HTMLInputElement)) return;
    event.stopPropagation();
    event.preventDefault();
    if (event.repeat || busy !== undefined) return;
    /* As in the TUI: Enter goes to the next field, and in the last one uses them. */
    const next = event.key === "Enter" && (event.target as HTMLElement).dataset.branch === "base"
      ? ref.current?.querySelector<HTMLInputElement>('input[data-branch="role"]')
      : undefined;
    if (next) next.focus();
    else if (naming) (event.key === "Enter" ? applyNames : closeNaming)();
    else if (event.key === "Escape") onBack();
  };

  const fact = ({ label, value }: ReviewFact, index: number) => (
    <div className="trust-field" key={`${index}-${label}`}><span className="trust-label">{label}:</span> <span className="trust-value">{value}</span></div>
  );
  const label = (key: string, text: string) => <><kbd aria-hidden="true">{key}</kbd> {text}</>;

  return <div className="dialog-backdrop" role="presentation" onMouseDown={(event) => {
    event.stopPropagation();
    /* A press beside the dialog leaves the keyboard in it. */
    if (event.target === event.currentTarget) event.preventDefault();
  }}>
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
      <h2 id="repository-review-title">{naming ? ADVANCED : waiting ? WAITING_TITLE : REVIEW_TITLE}</h2>
      {reading && <div className="trust-body" role="status" data-testid="repository-reading">
        <p className="trust-intro"><Loader2 className="spin" size={12} aria-hidden="true" /> {url === undefined ? OPENING : `Reading ${displayText(url, DISPLAY_LIMITS.message)}… ${seconds}s`}</p>
        {url !== undefined && <p className="trust-intro">{READING_NOTE}</p>}
      </div>}
      {unread !== undefined && <div className="trust-body">
        <p className="trust-intro" role="alert" data-testid="repository-unread">{displayText(unread, DISPLAY_LIMITS.message)}</p>
        <p className="trust-intro">It keeps waiting.</p>
      </div>}
      {naming && <div className="trust-body branch-names" data-testid="repository-branches">
        <p className="trust-intro">{BRANCHES_NOTE}</p>
        {([["base", BASE_BRANCH], ["role", WORKER_BRANCHES]] as const).map(([key, text]) => (
          <label className="new-agent-field" key={key}><span>{text}</span><input data-branch={key} autoFocus={key === "base"} spellCheck={false} autoCapitalize="off" autoComplete="off" value={naming[key]} onChange={(event) => setNaming({ ...naming, [key]: event.target.value })} /></label>
        ))}
      </div>}
      {found && shown && !naming && <div ref={body} className="trust-body" tabIndex={0} data-testid="repository-review-body" onScroll={noteRead}>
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
        {closes !== undefined && <p className="trust-intro" data-testid="repository-review-closes">{closes}</p>}
        <p className="trust-intro" data-testid="repository-review-approves">{waiting ? APPROVE_ONLY : shown.review.mark === "trusted" ? APPROVED : APPROVES}</p>
      </div>}
      {shown && !naming && !read && <p className="trust-notice" data-testid="repository-review-read-on">{READ_ON}</p>}
      {said && <p className={said.failed ? "trust-error" : "trust-notice"} role={said.failed ? "alert" : "status"} data-testid="repository-review-said">{displayText(said.text, DISPLAY_LIMITS.message)}</p>}
      {naming && <div>
        <button type="button" className="button secondary" disabled={busy !== undefined} onClick={closeNaming}>Back</button>
        <button type="button" className="button primary" disabled={busy !== undefined} onClick={applyNames}>{busy ?? "Use"}</button>
      </div>}
      {!naming && <div>
        {shown?.review.can_revoke && <button type="button" className="button secondary" disabled={busy !== undefined} {...unavailableUntil(keysReady)} aria-keyshortcuts="r" onClick={answer(revoke)}>{label("r", "Revoke trust")}</button>}
        {canName && <button type="button" className="button secondary" disabled={busy !== undefined} {...unavailableUntil(keysReady)} aria-keyshortcuts="b" onClick={answer(advanced)}>{label("b", ADVANCED)}</button>}
        <button type="button" className="button secondary" disabled={busy !== undefined} onClick={() => onBack()}>{waiting ? "Close" : reading ? "Cancel" : "Back"}</button>
        {shown && onDeny && <button type="button" className="button secondary" disabled={busy !== undefined} {...unavailableUntil(keysReady)} aria-keyshortcuts="d" onClick={answer(deny)}>{label("d", "Deny")}</button>}
        {shown && <button type="button" className="button danger" disabled={busy !== undefined} title={read ? undefined : READ_ON} {...unavailableUntil(keysReady && read)} aria-keyshortcuts={waiting ? "a" : "s"} onClick={answer(start)}>{busy ?? (waiting ? label("a", "Approve") : label("s", "Start"))}</button>}
      </div>}
    </section>
  </div>;
}
