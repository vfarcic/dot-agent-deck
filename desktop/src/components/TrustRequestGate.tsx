import { ShieldAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";

import { APPROVAL_PEER_PROPS, useOverlayStackEmpty } from "../hooks/useInertBackground";
import { approvalsWaitingLabel, REVIEW_WAITING } from "../lib/projectTrust";
import { useStartupClear, useStartupTurn } from "../hooks/useStartupTurn";
import { useTrustRequests, type TrustRequestNotice, type TrustRequestRuntime } from "../lib/trustRequests";
import type { DeckFleet } from "../types";
import { deckChanged, denied, settled, waitingRepositoryStarts, type WaitingRepositoryStart } from "../lib/repositoryStart";
import { displayText, DISPLAY_LIMITS } from "../lib/displayText";
import { ProjectTrustDialog } from "./ProjectTrustDialog";
import { RepositoryReviewDialog } from "./RepositoryReviewDialog";

/**
 * Issue #2330 — the review a deck asked for, shown over whichever screen is
 * up: one request at a time, from any deck the app observes, once `ready`
 * (the shell's list of what it waits behind, the star reminder's), no
 * overlay is open at all, read from the overlay stack so whatever the user is
 * in is never covered, and it is its turn among the prompts that open by
 * themselves ({@link useStartupTurn}). Once up it stays up until answered.
 *
 * Issue #2511 — a review held back that way is not silent. While a request is
 * waiting and something holds its review back (an agent's pane, any dialog or
 * sheet, the connection banner), a bar under whatever is open says how many
 * approvals are waiting, and clicking it opens the review over what is open. Without that, the review opens by itself
 * once nothing is open, as before. The marker is a peer of the open overlay
 * ({@link APPROVAL_PEER_PROPS}) rather than background, so it stays clickable
 * beside the agent's pane.
 *
 * PRD #2662 M9f — **a start from a repository** on a deck in a cluster is
 * counted by the same marker, and never opens by itself: a person asks for it,
 * with the marker or, with nothing open, with `p`, as on the TUI's dashboard.
 *
 * Its own component, like `StarPromptGate`, so that only it re-renders as
 * overlays come and go.
 */
export function TrustRequestGate({ runtime, fleet, ready, onNotice }: { runtime: TrustRequestRuntime; fleet: DeckFleet; ready: boolean; onNotice: (notice: TrustRequestNotice | undefined) => void }) {
  const nothingOpen = useOverlayStackEmpty();
  const clear = useStartupClear("trust");
  const free = ready && nothingOpen && clear;
  /* The user asked for the review over whatever is open: set by the marker,
     cleared once the review is drawn or nothing is left to show. */
  const [summoned, setSummoned] = useState(false);
  const asked = summoned;
  const { review, approve, deny, waiting, opening } = useTrustRequests(runtime, fleet, free, onNotice, asked);
  /* The review that is up, by its number: drawn once it was its turn (or the
     user asked for it), and kept drawn while its own dialog is what is open. */
  const [up, setUp] = useState<number>();
  const open = useStartupTurn("trust", { due: review !== undefined, mayOpen: ready && nothingOpen, forced: asked || (review !== undefined && up === review.id) });
  if (review && open && up !== review.id) setUp(review.id);
  const drawn = review !== undefined && up === review.id;
  /* Requests not shown yet, and a review read but held back undrawn. */
  const held = waiting + (review && !drawn ? 1 : 0);
  if (summoned && (drawn || (held === 0 && !opening))) setSummoned(false);
  /* One attempt per ask (Qodo, PR #2525): an attempt that ends without a
     review (the deck did not answer, or answered it approved) clears the ask,
     so the marker comes back and a later retry does not open over what the
     user is in without being asked again. */
  const wasOpening = useRef(false);
  useEffect(() => {
    if (wasOpening.current && !opening && !review) setSummoned(false);
    wasOpening.current = opening;
  }, [opening, review]);
  /* Not while a review is up: it is what is open, and says so itself. */
  const marker = held > 0 && !free && !asked && !drawn;
  const summon = useCallback((): string | undefined => { setSummoned(true); return undefined; }, []);
  const approveShown = useCallback((token: string) => { void approve(token); }, [approve]);
  const api = runtime.repositoryStart;
  const starts = api && runtime.denyTrustRequest ? waitingRepositoryStarts(fleet) : [];
  const [start, setStart] = useState<WaitingRepositoryStart>();
  const [answering, setAnswering] = useState(false);
  const named = (of: WaitingRepositoryStart) => displayText(of.request.orchestration, DISPLAY_LIMITS.name);
  const first = start === undefined && nothingOpen ? starts[0] : undefined;
  useEffect(() => {
    if (first === undefined) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "p" || event.repeat || event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.target instanceof Element && event.target.closest(".xterm, input, textarea, select, [contenteditable='true']")) return;
      event.preventDefault();
      setStart(first);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [first]);
  /* Only what its own deck lists says that it no longer waits: a deck that is
     not connected lists nothing, and an answer meanwhile fails with why. */
  const asking = start && !answering ? fleet.find(({ connection }) => connection.deckId === start.deckId) : undefined;
  const why = start === undefined || answering || starts.some(({ key }) => key === start.key)
    ? undefined
    : asking === undefined ? deckChanged : asking.connection.status === "connected" ? settled : undefined;
  useEffect(() => {
    if (!why || !start) return;
    setStart(undefined);
    onNotice({ message: why(named(start)) });
  }, [onNotice, start, why]);
  if (start && api) {
    const close = (message?: string) => {
      setStart(undefined);
      if (message !== undefined) onNotice({ message });
    };
    return (
      <RepositoryReviewDialog
        key={start.key}
        deckName={start.deckName}
        read={() => api.waiting(start.deckId, start.request)}
        start={async (_commit, { revision }) => {
          setAnswering(true);
          try {
            const now = await api.waiting(start.deckId, start.request, revision);
            if (now.starts[0]?.review.mark !== "trusted") return now;
            /* An approval says nothing, and clears an earlier notice. */
            close();
            onNotice(undefined);
          } finally {
            setAnswering(false);
          }
        }}
        revoke={(url) => api.revoke(start.deckId, url)}
        onBack={() => close()}
        onDeny={async () => {
          setAnswering(true);
          try {
            await runtime.denyTrustRequest?.(start.deckId, start.request.id, start.request.digest);
            close(denied(named(start)));
          } finally {
            setAnswering(false);
          }
        }}
      />
    );
  }
  if (marker || (starts.length > 0 && !drawn)) {
    const label = approvalsWaitingLabel((marker ? held : 0) + starts.length);
    return (
      <div className="trust-waiting-marker" data-testid="trust-waiting-marker" {...APPROVAL_PEER_PROPS}>
        <button className="button primary compact" aria-keyshortcuts={first && "p"} title={`${label}: open the review`} onClick={() => { if (marker) summon(); else setStart(starts[0]); }}>
          <ShieldAlert size={14} aria-hidden="true" /> {label} <span className="trust-waiting-action">· {REVIEW_WAITING}{first && <> <kbd aria-hidden="true">p</kbd></>}</span>
        </button>
      </div>
    );
  }
  if (!review || !drawn) return null;
  return <ProjectTrustDialog key={review.id} review={review} onApprove={approveShown} onCancel={deny} />;
}
