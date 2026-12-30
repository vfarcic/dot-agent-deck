import type { ReactNode, Ref } from "react";

import { ExactText, ExactTextNote } from "./ExactText";

/**
 * What the deck's two confirm steps show alike, the one under a page
 * (`PageReview`) and the one in the place of a page with scripts
 * (`AgentPageSend`): what is asked, the exact text, why it cannot be done, and
 * Cancel beside the button that does it. What brings each up and what the
 * keyboard does there differ, and stay with them.
 */
export function SendReview({ asks, text, problem, cancel, onCancel, accept }: {
  asks: string;
  text: string;
  problem?: string;
  cancel?: Ref<HTMLButtonElement>;
  onCancel: () => void;
  /** The button that does it. */
  accept: ReactNode;
}) {
  return (
    <>
      <span className="fleet-page-review-label">{asks}</span>
      <div className="agent-page-question-text fleet-delivery-text"><ExactText text={text} /><ExactTextNote text={text} /></div>
      {problem !== undefined && <p role="alert" className="agent-page-question-problem">{problem}</p>}
      <div className="fleet-page-review-actions">
        <button ref={cancel} type="button" className="button secondary compact" onClick={onCancel}>Cancel</button>
        {accept}
      </div>
    </>
  );
}
