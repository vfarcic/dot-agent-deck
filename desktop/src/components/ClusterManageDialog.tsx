/**
 * PRD #2662 M9e — what a person does to a deck in a cluster from this app:
 * **Remove deck**, **Upgrade** (one deck, or every one on this computer's
 * list) and **Change credentials**, the TUI's three (CLAUDE.md rule 22).
 *
 * The question, its warning, the work and how it ended all come from the
 * shared library (`src/cluster_setup/manage.rs`) through
 * {@link ClusterSetupApi}; this shows them. The confirming button works only
 * while the whole warning is on screen, and while a change runs the dialog
 * stays open. Enter confirms, and `a` applies the credentials list, as in the
 * TUI.
 */
import { createContext, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { CircleArrowUp, CircleStop, KeyRound } from "lucide-react";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { CLUSTER_SETUP_WORDS as WORDS, emptySetupForm, type ClusterSetupApi, type CredentialInput, type Managed, type ManageQuestion, type ManageRequest, type Review } from "../lib/clusterSetup";
import { CredentialRows } from "./CredentialRows";

/** What the dialog was opened for; `onDone` hears how a change ended. */
export interface ClusterManageOpening {
  request: ManageRequest;
  onDone?: (done: Managed) => void;
}

/**
 * Opens the dialog over the whole app, so it outlives the control that opened
 * it: an upgrade disconnects the deck whose settings or section that was.
 * `undefined` where this window cannot change a deck in a cluster.
 */
export const ClusterManageOpener = createContext<((opening: ClusterManageOpening) => void) | undefined>(undefined);

type Stage =
  | { at: "choose" }
  | { at: "asking" }
  /* `confirmed` is what runs: the request as it was asked about, whatever is edited since. */
  | { at: "confirm"; question: ManageQuestion; confirmed: ManageRequest }
  | { at: "running"; question: ManageQuestion }
  | { at: "done"; question: ManageQuestion; done: Managed }
  | { at: "failed"; why: string };

/** `asked`, on the decks `question` named: their ids say which entry was asked about, so a changed one is refused. */
function confirmedRequest(asked: ManageRequest, question: ManageQuestion): ManageRequest {
  if (asked.kind === "upgrade") return { kind: "upgrade", selections: question.selections };
  return { ...asked, selection: question.selections[0] ?? asked.selection };
}

/** Whether `target` takes `key` itself: a field, or a button for Enter. */
function takesKey(target: EventTarget, key: string): boolean {
  return target instanceof Element && target.closest(key === "Enter" ? "input, textarea, select, button, a[href]" : "input, textarea, select") !== null;
}

const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function ClusterManageDialog({ api, opening, onClose }: { api: ClusterSetupApi; opening: ClusterManageOpening; onClose: () => void }) {
  const { request } = opening;
  const choosing = request.kind === "credentials";
  const [stage, setStage] = useState<Stage>({ at: choosing ? "choose" : "asking" });
  const [rows, setRows] = useState<CredentialInput[]>(() => (choosing ? request.rows : []));
  const [reviewed, setReviewed] = useState<{ rows: CredentialInput[]; hidden: Review["hidden"] } | undefined>(undefined);
  const [refusal, setRefusal] = useState<string | undefined>(undefined);
  const [lines, setLines] = useState<string[]>([]);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  /* A removal or an upgrade opens on its question; a removal's names the agents once the deck has said how many. */
  useEffect(() => {
    if (request.kind === "credentials") return undefined;
    let current = true;
    const show = (question: ManageQuestion) => {
      if (current) setStage((now) => (now.at === "asking" || now.at === "confirm" ? { at: "confirm", question, confirmed: confirmedRequest(request, question) } : now));
    };
    api.manageQuestion(request, false).then(
      (question) => {
        show(question);
        if (request.kind === "remove") void api.manageQuestion(request, true).then(show, () => undefined);
      },
      (error: unknown) => { if (current) setStage({ at: "failed", why: messageOf(error) }); },
    );
    return () => { current = false; };
  }, [api, request]);

  /* The deck's check of what is typed says which rows to stop showing. */
  useEffect(() => {
    if (!choosing) return undefined;
    let current = true;
    api.review({ ...emptySetupForm(), credentials: rows }).then(
      (answer) => { if (current) setReviewed({ rows, hidden: answer.hidden }); },
      // Not answered: the changed rows stay masked, and Apply asks the deck again.
      () => undefined,
    );
    return () => { current = false; };
  }, [api, choosing, rows]);

  /* Which Apply is waited for: Back and a newer Apply leave an older one's answer unused. */
  const asking = useRef(0);
  const apply = () => {
    if (request.kind !== "credentials" || stage.at !== "choose") return;
    setRefusal(undefined);
    setStage({ at: "asking" });
    asking.current += 1;
    const mine = asking.current;
    const asked: ManageRequest = { ...request, rows: rows.map((row) => ({ ...row })) };
    api.manageQuestion(asked, false).then(
      (question) => {
        if (mounted.current && asking.current === mine) setStage({ at: "confirm", question, confirmed: confirmedRequest(asked, question) });
      },
      (error: unknown) => {
        if (!mounted.current || asking.current !== mine) return;
        setRefusal(messageOf(error));
        setStage({ at: "choose" });
      },
    );
  };

  const run = () => {
    if (stage.at !== "confirm" || !shownWhole) return;
    const { question, confirmed } = stage;
    setLines([]);
    setStage({ at: "running", question });
    api.manage(confirmed, (line) => { if (mounted.current) setLines((now) => [...now, line]); }).then(
      (done) => {
        opening.onDone?.(done);
        if (mounted.current) setStage({ at: "done", question, done });
      },
      (error: unknown) => {
        if (mounted.current) setStage({ at: "done", question, done: { lines: [messageOf(error)], ok: false, forgotten: false } });
      },
    );
  };

  /** Escape, a click outside, and Cancel: nothing while a change runs, and back to the list from its confirmation. */
  const back = () => {
    if (stage.at === "running") return;
    asking.current += 1;
    if (choosing && (stage.at === "confirm" || stage.at === "asking")) setStage({ at: "choose" });
    else onClose();
  };

  /** The TUI's keys, where no field or button takes the key: Enter confirms and closes the result, `a` applies the list. A key held down does nothing more. */
  const press = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Escape") {
      event.stopPropagation();
      back();
      return;
    }
    if (event.repeat || event.metaKey || event.ctrlKey || event.altKey || takesKey(event.target, event.key)) return;
    if (event.key === "a" && stage.at === "choose") apply();
    else if (event.key === "Enter" && stage.at === "confirm") run();
    else if (event.key === "Enter" && (stage.at === "done" || stage.at === "failed")) onClose();
    else return;
    event.preventDefault();
    event.stopPropagation();
  };

  const section = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);
  /* The dialog scrolls only when it is taller than the window: the warning is then not shown whole. */
  const [shownWhole, setShownWhole] = useState(false);
  useLayoutEffect(() => {
    const measure = () => {
      const element = section.current;
      if (element) setShownWhole(element.scrollHeight <= element.clientHeight + 1);
    };
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  });
  useEffect(() => {
    const element = section.current;
    if (element && !element.contains(document.activeElement)) element.focus();
  });
  const log = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (log.current) log.current.scrollTop = log.current.scrollHeight;
  }, [lines, stage]);

  const title = "question" in stage ? stage.question.title : choosing ? WORDS.changeCredentials : request.kind === "remove" ? WORDS.removeDeck : request.selections.length ? WORDS.upgrade : WORDS.upgradeAll;
  const failed = stage.at === "failed" || (stage.at === "done" && !stage.done.ok);
  const confirming = stage.at === "confirm";
  return (
    <div className="dialog-backdrop" role="presentation" onMouseDown={back}>
      <section
        ref={section}
        tabIndex={-1}
        className="confirm-dialog cluster-manage-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="cluster-manage-title"
        data-testid="cluster-manage-dialog"
        data-stage={stage.at}
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={press}
      >
        {confirming && !shownWhole && <p className="settings-error" role="alert" data-testid="cluster-manage-too-small">{WORDS.warningTooSmall}</p>}
        <div className={request.kind === "remove" || failed ? "danger-icon" : "upgrade-icon"}>
          {request.kind === "remove" ? <CircleStop size={20} /> : request.kind === "upgrade" ? <CircleArrowUp size={20} /> : <KeyRound size={20} />}
        </div>
        <h2 id="cluster-manage-title">{title}</h2>
        {stage.at === "asking" && <p role="status">Reading what this changes…</p>}
        {stage.at === "failed" && <p role="alert" data-testid="cluster-manage-result">{stage.why}</p>}
        {stage.at === "choose" && (
          <div className="cluster-manage-credentials">
            <p>{WORDS.credentialsLead}</p>
            <CredentialRows
              rows={rows}
              reviewed={reviewed?.rows}
              hidden={reviewed?.hidden}
              onChange={(next) => { setRefusal(undefined); setRows(next); }}
              refusalOf={(row) => (row === undefined ? refusal : undefined)}
            />
          </div>
        )}
        {confirming && (
          <>
            <p className="cluster-manage-warning" data-testid="cluster-manage-warning"><strong>{stage.question.warning}</strong></p>
            <p className="cluster-manage-detail" data-testid="cluster-manage-detail">{stage.question.detail}</p>
          </>
        )}
        {(stage.at === "running" || stage.at === "done") && (
          <div ref={log} className="cluster-manage-log" data-testid="cluster-manage-log" tabIndex={0} role="log">
            {lines.map((line, index) => <p key={index}>{line}</p>)}
            {stage.at === "done" && (
              <div className={stage.done.ok ? "cluster-manage-result is-ok" : "cluster-manage-result is-failed"} data-testid="cluster-manage-result" role={stage.done.ok ? "status" : "alert"}>
                {stage.done.lines.map((line, index) => <p key={index}>{line}</p>)}
              </div>
            )}
          </div>
        )}
        {stage.at === "running" && <p role="status">{WORDS.running}</p>}
        <div>
          {(stage.at === "choose" || stage.at === "asking" || confirming) && (
            <button type="button" className="button secondary" data-testid="cluster-manage-cancel" onClick={back}>{choosing && stage.at !== "choose" ? "Back" : "Cancel"}</button>
          )}
          {stage.at === "choose" && <button type="button" className="button primary" data-testid="cluster-manage-apply" onClick={apply}>{WORDS.apply}</button>}
          {confirming && <button type="button" className={`button ${request.kind === "remove" ? "danger" : "primary"}`} data-testid="cluster-manage-confirm" disabled={!shownWhole} onClick={run}>{stage.question.confirm}</button>}
          {(stage.at === "done" || stage.at === "failed") && <button type="button" className="button primary" data-testid="cluster-manage-close" onClick={onClose}>Close</button>}
        </div>
      </section>
    </div>
  );
}
