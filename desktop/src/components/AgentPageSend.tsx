import { useEffect, useRef, useState, type ReactNode } from "react";

import { agentPageTextProblem, type AgentPageRequest, type AgentPageSendCallback } from "../lib/agentPage";
import type { FleetPageTarget } from "../lib/fleetPage";
import { ExactText, ExactTextNote } from "./ExactText";

/*
 * PRD #3038 — the app's own questions about what a page with scripts asks for.
 * They are drawn in the app's document while the page's native view is hidden,
 * so the page can neither draw over them nor press them: a press here is the
 * user's, whatever the page did to bring the question up.
 */

/** How long a question is on the screen before it can be answered yes: a press already under way when it came was meant for something else. */
const READ_FOR = 500;

/**
 * One question: what the page asks, in full, with Cancel and the button that
 * does it. That button never takes the keyboard, and does it once.
 */
function AgentPageQuestion({ label, asks, shown, problem, action, onAccept, onCancel }: {
  label: string;
  asks: string;
  shown: ReactNode;
  /** Why it cannot be done at all. */
  problem?: string;
  action: string;
  /** Does it. Resolves to why it was not done. */
  onAccept: () => Promise<string | undefined>;
  onCancel: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const [readable, setReadable] = useState(false);
  const [refused, setRefused] = useState<string>();
  const accepted = useRef(false);
  const cancel = useRef(onCancel);
  cancel.current = onCancel;
  useEffect(() => {
    const timer = setTimeout(() => setReadable(true), READ_FOR);
    return () => clearTimeout(timer);
  }, []);
  useEffect(() => {
    /* The page had the keyboard, and its view is hidden now. A user typing elsewhere in the app keeps it. */
    if (document.activeElement === null || document.activeElement === document.body) panel.current?.focus({ preventScroll: true });
    const keys = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !(event.target instanceof Node)) return;
      if (event.target !== document.body && !panel.current?.contains(event.target)) return;
      /* A dialog of the app's is open over this one, and the key is that one's. */
      if (panel.current?.closest("[inert]")) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      cancel.current();
    };
    /* Ahead of the app's own Escape, which would close the pane the page is in. */
    window.addEventListener("keydown", keys, true);
    return () => window.removeEventListener("keydown", keys, true);
  }, []);
  const accept = () => {
    if (!readable || problem !== undefined || accepted.current) return;
    accepted.current = true;
    onAccept().catch((error: unknown) => `This failed: ${error instanceof Error ? error.message : String(error)}`).then(setRefused);
  };
  const why = problem ?? refused;
  return (
    <div ref={panel} role="dialog" aria-label={label} tabIndex={-1} className="agent-page-question fleet-page-review">
      <span className="fleet-page-review-label">{asks}</span>
      <div className="agent-page-question-text fleet-delivery-text">{shown}</div>
      {why !== undefined && <p role="alert" className="agent-page-question-problem">{why}</p>}
      <div className="fleet-page-review-actions">
        <button type="button" className="button secondary compact" onClick={onCancel}>Cancel</button>
        <button type="button" className="button primary compact" aria-disabled={!readable} disabled={problem !== undefined} onClick={accept}>{action}</button>
      </div>
    </div>
  );
}

/** Asks the user whether a text a page wants sent is to be sent. */
export function AgentPageSend({ request, onSend, onCancel }: { request: AgentPageRequest; onSend: AgentPageSendCallback; onCancel(): void }) {
  return (
    <AgentPageQuestion
      label="Send what the page asks to send"
      asks="The page asks to send this text:"
      shown={<><ExactText text={request.text} /><ExactTextNote text={request.text} /></>}
      problem={agentPageTextProblem(request.text)}
      action="Send"
      onAccept={async () => {
        const result = await onSend(request);
        return result.ok ? undefined : result.reason;
      }}
      onCancel={onCancel}
    />
  );
}

/** What the page asks to open, in words. */
function opens(target?: FleetPageTarget): string {
  if (target === undefined) return "The page asks to open this address in your browser:";
  if (target.kind === "agent") return "The page asks to open the pane of this agent:";
  return `The page asks to open this ${target.kind === "pr" ? "pull request" : "issue"}:`;
}

/** Asks the user whether an address a page wants opened is to be opened. `target` is set where that is a place in the app. */
export function AgentPageOpen({ address, target, problem, onOpen, onCancel }: { address: string; target?: FleetPageTarget; problem?: string; onOpen(): Promise<string | undefined>; onCancel(): void }) {
  return (
    <AgentPageQuestion
      label="Open what the page asks to open"
      asks={opens(target)}
      shown={<><ExactText text={address} /><ExactTextNote text={address} /></>}
      problem={problem}
      action="Open"
      onAccept={onOpen}
      onCancel={onCancel}
    />
  );
}
