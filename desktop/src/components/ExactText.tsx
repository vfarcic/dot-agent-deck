import { exactTextSegments, hasMarkers, MARKER_CLOSE, MARKER_OPEN, markerTitle } from "../lib/exactText";
import type { IssueLabelView } from "../lib/checkedReferences";
import { DISPLAY_LIMITS, displayText, displayTitle } from "../lib/displayText";

/** What the markers in a shown prompt mean, said under it when it has any. */
const MARKER_NOTE = `${MARKER_OPEN}…${MARKER_CLOSE} marks a character you cannot see; it is sent as is.`;

/**
 * The exact text a prompt action sends, as it is sent: line breaks kept, and
 * every invisible or reordering character shown as a marker, `⟦…⟧`, styled
 * apart from the text (a boxed code) rather than dropped or applied (audit
 * F3, A3; review R3). Rendered as text, never as markup.
 */
export function ExactText({ text }: { text: string }) {
  return (
    <>
      {exactTextSegments(text).map((segment, index) => (segment.escaped
        ? <span key={index} className="exact-text-escape" title={markerTitle(segment.raw)}>{segment.shown}</span>
        : <span key={index}>{segment.shown}</span>))}
    </>
  );
}

/** {@link MARKER_NOTE}, when `text` shows any marker. */
export function ExactTextNote({ text }: { text: string }) {
  return hasMarkers(text) ? <small className="exact-text-note" data-testid="exact-text-note">{MARKER_NOTE}</small> : null;
}

/**
 * Issue #2418 (D13) — one issue label as a chip: its name, and a dot in the
 * repository's colour, or a neutral dot when the label has no colour the app
 * can draw. The name keeps the theme's text colour, so it reads the same in
 * light and dark. Display only: a label is not a control.
 */
export function IssueLabelChip({ label, testId }: { label: IssueLabelView; testId: string }) {
  return (
    <span className="reference-label" data-testid={testId} data-label-color={label.color} title={displayTitle(label.name)}>
      <i className="reference-label-dot" aria-hidden="true" style={label.color ? { backgroundColor: `#${label.color}` } : undefined} />
      {displayText(label.name, DISPLAY_LIMITS.name)}
    </span>
  );
}
