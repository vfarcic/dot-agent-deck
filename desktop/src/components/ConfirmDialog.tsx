import { useCallback, useEffect, useRef, useState } from "react";
import { CircleStop } from "lucide-react";

import { insideVoicePeer, OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { sanitizeText } from "../lib/displayText";
import type { WorktreeCloseReport } from "../lib/worktreeClose";
import { KeptWorktreeText } from "./KeptWorktreeText";

/** What a close button passes its action: whether the "Keep the worktree" box was ticked (issue #2436). */
export interface ConfirmChoice {
  keepWorktree: boolean;
}

/**
 * PRD #1790 review R10 — what an act the daemon refused shows in place of the
 * question, as the TUI's Stop dialog does: a title, the refusal, one line per
 * thing that holds it up, and how to proceed anyway. The dialog then offers
 * only OK, and nothing was done.
 */
export interface ConfirmRefusal {
  title: string;
  summary: string;
  lines: readonly string[];
  hint: string;
}

/**
 * A confirmation's act. Most ignore the choice; a close that can keep its
 * worktree reads it. One that resolves to a {@link ConfirmRefusal} keeps the
 * dialog open to show it, and one that resolves to {@link ConfirmAgain} asks
 * that question in its place; any other outcome closes the dialog.
 */
export type ConfirmAction = (choice: ConfirmChoice) => Promise<void | ConfirmRefusal | ConfirmAgain>;

/** PRD #2662 M5b — an act that was not done, and the question to ask about it (a close that would lose work: Stop anyway). */
export interface ConfirmAgain {
  again: ConfirmState;
}

/**
 * One irreversible-enough act, described in the terms the user needs to decide.
 * Every consumer of this dialog states the RISK in `body` rather than restating
 * the button — Start daemon, Activate orchestration, stop-agent and Connect anyway all
 * do, and a body that only repeats the label is the sign a confirmation is
 * ceremony rather than a decision.
 */
export interface ConfirmState {
  title: string;
  body: string;
  label: string;
  busyLabel: string;
  action: ConfirmAction;
  worktreePreview?: () => Promise<WorktreeCloseReport>;
  /**
   * Issue #1958, drawn as a checkbox since issue #2436: the close can keep the
   * dispatched worktree. The dialog shows "Keep the worktree" under the
   * worktree preview only when `worktreePreview` names a worktree to keep,
   * which it does only for a deck that can keep one, so an older deck never
   * offers it. Every close button then runs its action with the box's answer.
   */
  keepWorktree?: boolean;
  /**
   * Issue #2436: a second close beside `label`'s — an orchestration role's
   * dialog offers closing the whole orchestration — drawn after it, so the
   * dialog has three buttons at most. `primary` marks it as the choice the
   * dialog leads with (filled); otherwise `label`'s close is.
   */
  alternative?: { label: string; action: ConfirmAction; primary?: boolean };
  /**
   * PRD #2119: a question that changes nothing irreversible — Generate config
   * asks an agent to write a file the user can review — is drawn without the
   * stop icon and the danger colour, so it does not read as a stop. Absent on
   * every destructive confirmation, which keep their look and words.
   */
  neutral?: boolean;
  /** The dismissing button's word; "Cancel" when absent. */
  cancelLabel?: string;
  /**
   * PRD #2662 M5b — what a close loses, one line per agent after the name of
   * the agent it is about (Qodo, PR #2732), as the TUI's close dialog lists
   * them. Drawn after `body`, which may then be empty.
   */
  losses?: readonly { who?: string; lost: string }[];
}

/**
 * Lives here rather than in `App.tsx` because the deck is no longer the only
 * screen that asks for a confirmation: the overview offers Connect anyway on an
 * incompatible daemon (issue #801) and renders *instead of* the deck, so it
 * cannot reach into it. Behaviour is unchanged — same markup, same
 * `alertdialog` role, same busy latch.
 */
export function ConfirmDialog({ state: opened, onClose }: { state: ConfirmState; onClose: () => void }) {
  /* The question an act of `opened` came back with; a newer confirmation shows its own. */
  const [followUp, setFollowUp] = useState<{ opened: ConfirmState; state: ConfirmState }>();
  const state = followUp?.opened === opened ? followUp.state : opened;
  const [busy, setBusy] = useState<"confirm" | "alternative">();
  const [preview, setPreview] = useState<{ state: ConfirmState; report: WorktreeCloseReport | null }>();
  /* The box's answer, for the confirmation it was given on: a newer one starts unticked. */
  const [keepChecked, setKeepChecked] = useState<{ state: ConfirmState; checked: boolean }>();
  /* The refusal an act of this confirmation came back with; a newer confirmation shows its own question. */
  const [refused, setRefused] = useState<{ state: ConfirmState; refusal: ConfirmRefusal }>();
  const refusal = refused?.state === state ? refused.refusal : undefined;
  const report = preview?.state === state ? preview.report : null;
  const kept = report?.kept ?? null;
  const keepPath = state.keepWorktree ? report?.keepWorktree ?? null : null;
  const keepWorktree = keepPath !== null && keepChecked?.state === state && keepChecked.checked;
  const checking = Boolean(state.worktreePreview && preview?.state !== state);
  useEffect(() => {
    if (!state.worktreePreview) return;
    let active = true;
    // Best-effort like the TUI: the backend bounds the request, and an error
    // leaves the original confirmation available rather than blocking a close.
    void state.worktreePreview().catch(() => null).then((report) => {
      if (active) setPreview({ state, report });
    });
    return () => { active = false; };
  }, [state]);
  /* On the overlay stack (issue #1709), so the rest of the window is fenced
     and voice's "close" is Cancel — rather than closing whatever this is drawn
     over and leaving the question on screen. Except where the voice surface
     hosts it (`insideVoicePeer`): known once the backdrop is in the document,
     so the first commit is off the stack and the next one joins it. */
  const [inVoicePeer, setInVoicePeer] = useState<boolean>();
  const placed = useCallback((node: HTMLDivElement | null) => { if (node) setInVoicePeer(insideVoicePeer(node)); }, []);
  const ref = useInertBackground<HTMLElement>(inVoicePeer === false, OVERLAY_LAYER.dialog, onClose);
  /* The confirmation on screen now, or `undefined` once this dialog is gone.
     An action settles after Cancel, a click outside or voice's "close" may
     already have dismissed its confirmation, and a newer one may be up by
     then: its completion closes only the confirmation it ran for (Qodo, PR #1804). */
  const shown = useRef<ConfirmState | undefined>(state);
  shown.current = state;
  useEffect(() => {
    shown.current = state;
    return () => { shown.current = undefined; };
  }, [state]);
  const run = (which: "confirm" | "alternative", action: ConfirmAction) => {
    setBusy(which);
    const asked = state;
    void action({ keepWorktree }).then(
      (outcome) => {
        if (shown.current !== asked) return;
        if (outcome && "again" in outcome) {
          setFollowUp({ opened, state: outcome.again });
          setBusy(undefined);
        } else if (outcome) {
          setRefused({ state: asked, refusal: outcome });
          setBusy(undefined);
        } else onClose();
      },
      (cause: unknown) => {
        if (shown.current === asked) onClose();
        throw cause;
      },
    );
  };
  const confirm = () => run("confirm", state.action);
  const alternative = state.alternative;
  /* Issue #2436: with two closes, the one the dialog leads with is filled and the other outlined. */
  const leads = (which: "confirm" | "alternative") => alternative !== undefined && (which === "alternative") === Boolean(alternative.primary);
  const tone = state.neutral ? "primary" : "danger";
  if (refusal) return <div ref={placed} className="dialog-backdrop" role="presentation" onMouseDown={onClose}><section ref={ref} tabIndex={-1} className="confirm-dialog confirm-refusal" role="alertdialog" aria-modal="true" aria-labelledby="confirm-title" data-testid="confirm-refusal" onMouseDown={(event) => event.stopPropagation()}><div className="danger-icon"><CircleStop size={20} /></div><h2 id="confirm-title">{refusal.title}</h2><p className="confirm-refusal-summary">{refusal.summary}</p>{refusal.lines.length > 0 && <ul className="confirm-refusal-lines">{refusal.lines.map((line, index) => <li key={`${index}:${line}`}>{line}</li>)}</ul>}<p className="confirm-refusal-hint">{refusal.hint}</p><div><button className="button primary" onClick={onClose}>OK</button></div></section></div>;
  return <div ref={placed} className="dialog-backdrop" role="presentation" onMouseDown={onClose}><section ref={ref} tabIndex={-1} className={`confirm-dialog confirm-question${kept ? " has-worktree-preview" : ""}`} role="alertdialog" aria-modal="true" aria-labelledby="confirm-title" onMouseDown={(event) => event.stopPropagation()}>{!state.neutral && <div className="danger-icon"><CircleStop size={20} /></div>}<h2 id="confirm-title">{state.title}</h2>{state.body && <p>{state.body}</p>}{state.losses && state.losses.length > 0 && <ul className="confirm-refusal-lines confirm-loss-lines" data-testid="confirm-losses">{state.losses.map((loss, index) => <li key={`${index}:${loss.who ?? ""}`}>{loss.who !== undefined && <><strong>{loss.who}:</strong> </>}{loss.lost}</li>)}</ul>}{kept && <p className="worktree-close-preview"><KeptWorktreeText kept={kept} /></p>}{keepPath && <label className="keep-worktree-option" title={`Keeps ${sanitizeText(keepPath)}`}><input type="checkbox" checked={keepWorktree} disabled={Boolean(busy)} onChange={(event) => setKeepChecked({ state, checked: event.target.checked })} /> Keep the worktree</label>}<div><button className="button secondary" onClick={onClose}>{state.cancelLabel ?? "Cancel"}</button><button className={`button ${tone}${leads("confirm") ? " leads" : ""}`} disabled={Boolean(busy) || checking} onClick={confirm}>{busy === "confirm" ? state.busyLabel : checking ? "Checking worktree…" : state.label}</button>{alternative && <button className={`button ${tone}${leads("alternative") ? " leads" : ""}`} disabled={Boolean(busy) || checking} onClick={() => run("alternative", alternative.action)}>{busy === "alternative" ? state.busyLabel : alternative.label}</button>}</div></section></div>;
}
