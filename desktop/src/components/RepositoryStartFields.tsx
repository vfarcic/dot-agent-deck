import { useId, useRef, type RefObject } from "react";
import type { RepositoryStart } from "../lib/newAgentDraft";

export const EMPTY_REPOSITORY_START: RepositoryStart = { url: "", branch: "", subdirectory: "", starts: "agent", cpu: "", memory: "", image: "", task: "" };

/** The deck's own CPU, memory and image, as far as it has said. */
export interface DeckSizes {
  cpu?: string;
  memory?: string;
  image?: string;
}

/** Under the fields, as the TUI's form says it. */
export const REVIEW_FIRST = "Review shows what would run, before anything starts.";
/** Review was pressed with no repository, or no command: `NO_REPOSITORY` and `NO_COMMAND` in the TUI's form. */
export const NO_REPOSITORY = "Give the repository to clone, such as https://github.com/acme/widgets.";
export const NO_COMMAND = "Give the command that starts the agent, such as claude.";

type RepositoryField = Exclude<keyof RepositoryStart, "starts" | "task">;

const FIELDS: readonly { id: RepositoryField; testId: string; label: string; placeholder?: string }[] = [
  { id: "url", testId: "new-agent-repository", label: "Repository", placeholder: "https://github.com/acme/widgets" },
  { id: "branch", testId: "new-agent-branch", label: "Branch", placeholder: "the repository's default branch" },
  { id: "subdirectory", testId: "new-agent-subdirectory", label: "Subdirectory", placeholder: "the top of the repository" },
  { id: "cpu", testId: "new-agent-cpu", label: "CPU" },
  { id: "memory", testId: "new-agent-memory", label: "Memory" },
  { id: "image", testId: "new-agent-image", label: "Image" },
];

/** Where a size comes from: typed here, or the deck's; for a team, each agent's. */
function sizeSource(typed: string, deckSize: string | undefined, team: boolean): string {
  if (typed.trim()) return team ? "for each agent" : "set here";
  const own = deckSize === undefined ? "the deck's default" : `${deckSize}, the deck's default`;
  return team ? `each agent: the project file's, or ${own}` : own;
}

/** The same for an image, which is long: whose it is comes first, and a team's review shows each in full. */
function imageSource(typed: string, deckImage: string | undefined, team: boolean): string {
  if (typed.trim() || team || deckImage === undefined) return sizeSource(typed, undefined, team);
  return `the deck's default: ${deckImage}`;
}

/** What a start of `start` sends: the typed values, trimmed, with the empty ones left out. */
export function repositoryRequest(start: RepositoryStart): { repository: { url: string; branch?: string; subdirectory?: string }; size?: { cpu?: string; memory?: string; image?: string } } {
  const given = <K extends RepositoryField>(...keys: K[]) => Object.fromEntries(keys.flatMap((key) => (start[key].trim() ? [[key, start[key].trim()]] : []))) as Partial<Record<K, string>>;
  const size = given("cpu", "memory", "image");
  return {
    repository: { url: start.url.trim(), ...given("branch", "subdirectory") },
    ...(Object.keys(size).length > 0 ? { size } : {}),
  };
}

/**
 * PRD #2662 M9a — the fields of New agent on a deck in a cluster, in place of
 * the directory browser and the Mode row. The TUI's form
 * (`src/ui_repository_form.rs`) asks the same things in the same words.
 */
export function RepositoryStartFields({ value, sizes, disabled, firstRef, onChange, onDone }: {
  value: RepositoryStart;
  sizes: DeckSizes;
  disabled: boolean;
  /** The Repository field, for the dialog to focus. */
  firstRef: RefObject<HTMLInputElement | null>;
  onChange: (next: RepositoryStart) => void;
  /** Enter on the last field: the TUI's Enter moves on, and starts only from Command. */
  onDone: () => void;
}) {
  const formId = useId();
  const inputs = useRef<(HTMLInputElement | null)[]>([]);
  const choice = (
    <fieldset key="start" className="new-agent-field new-agent-start-what" disabled={disabled}>
      <legend>Start</legend>
      {([["agent", "new-agent-one", "One agent"], ["team", "new-agent-team", "A team from the repository"], ["dispatcher", "new-agent-dispatcher", "A dispatcher, which starts work you ask it to"]] as const).map(([starts, testId, label]) => (
        <label key={label}><input type="radio" name={`${formId}-start`} data-testid={testId} checked={value.starts === starts} onChange={() => onChange({ ...value, starts })} /> {label}</label>
      ))}
    </fieldset>
  );
  const fields = FIELDS.map(({ id, testId, label, placeholder }, index) => {
    const team = value.starts === "team";
    const from = id === "cpu" || id === "memory" ? sizeSource(value[id], sizes[id], team) : id === "image" ? imageSource(value.image, sizes.image, team) : undefined;
    // An image is long: until one is typed, its field says where it comes from.
    const inField = id === "image" && value.image.trim() === "" ? from : undefined;
    const source = inField === undefined ? from : undefined;
    return (
      <div key={id} className={`new-agent-field${id === "cpu" || id === "memory" ? " is-size" : ""}`}>
        <label htmlFor={`${formId}-${id}`}>{label}</label>
        <input
          id={`${formId}-${id}`}
          ref={(node) => {
            inputs.current[index] = node;
            if (index === 0) firstRef.current = node;
          }}
          data-testid={testId}
          value={value[id]}
          disabled={disabled}
          placeholder={inField ?? placeholder}
          aria-describedby={source === undefined ? undefined : `${formId}-${id}-source`}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          onChange={(event) => onChange({ ...value, [id]: event.target.value })}
          onKeyDown={(event) => {
            if (event.key !== "Enter") return;
            event.preventDefault();
            const next = inputs.current[index + 1];
            if (next) next.focus();
            else onDone();
          }}
        />
        {source !== undefined && <small id={`${formId}-${id}-source`} className="new-agent-hint" data-testid={`${testId}-source`}>{source}</small>}
      </div>
    );
  });
  return <>{fields.slice(0, 3)}{choice}{fields.slice(3)}</>;
}
