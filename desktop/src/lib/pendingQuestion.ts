/**
 * The question an agent is waiting on, as the desktop crate projects it from
 * the daemon's snapshot (`DesktopPendingQuestion`). The tile's question badge
 * and the question notification read it.
 */

/** One option of a pending question, as the desktop crate projects it. Every text field is the agent's own, already scrubbed. */
type PendingQuestionOptionDto = {
  /** 1-based, the number the agent shows beside it. */
  index: number;
  label: string;
  description?: string;
  /** `allow_once`, `allow_always`, `deny`, `choice`, `free_text` or `unknown`. */
  role: string;
  /** Whether the deck can send this option. */
  answerable: boolean;
  /** For `allow_always`: what "always" covers. */
  scope?: string;
  /** PR #1698: set when the number the agent draws beside this option is not certain — every number it may be — because the agent may leave out an option before it. Such an option is named by its label, never by a number. */
  screenNumbers?: number[];
};

/** One question of a pending question. */
type PendingQuestionItemDto = {
  prompt: string;
  header?: string;
  multiSelect: boolean;
  options: PendingQuestionOptionDto[];
};

/** `SessionSnapshot.pending_question`, as the desktop crate projects it (`DesktopPendingQuestion`). */
export type PendingQuestionDto = {
  /** The daemon's id for the question. */
  id: string;
  kind: string;
  channel: string;
  questions: PendingQuestionItemDto[];
  tool?: { name: string; detail?: string };
  /** Whether the deck can answer this question at all. */
  answerable: boolean;
  /** The daemon's revision of this question (audit A4): which registration of it an answer is bound to. */
  revision?: number;
  /**
   * PRD #1666 part 3 (Q35, OQ6): the daemon accepted an answer to this question
   * and holds it until it can write it. Its outcome is a settlement, never this
   * flag clearing.
   */
  answerQueued?: boolean;
  /**
   * Issue #2075: when the agent raised the question, in milliseconds since the
   * Unix epoch, as its producer stamped it. The tile's `QUESTION <age>` badge
   * and the one notification after N minutes count from it. Absent when the
   * daemon reported no time.
   */
  raisedAtMs?: number;
};
