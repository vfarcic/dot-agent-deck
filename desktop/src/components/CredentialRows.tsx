/**
 * PRD #2662 — the credentials list of a deck in a cluster, edited in place:
 * Set it up by hand's, and Change credentials' ({@link ClusterManageDialog}).
 * Each row names what a credential is for and its Kubernetes Secret, never a
 * value, and a row the deck's own check takes for a credential stops being
 * shown.
 */
import { Plus, Trash2 } from "lucide-react";
import { CLUSTER_SETUP_WORDS as WORDS, fieldWords, type CredentialInput, type Review } from "../lib/clusterSetup";

/**
 * How a field shows `value`: as text once the review answered for it and
 * found no credential, blank when it found one, and masked until then.
 */
export function shownAs(value: string, reviewedValue: string | undefined, hiddenByReview: boolean): "text" | "hidden" | "masked" {
  if (value === "") return "text";
  if (reviewedValue !== value) return "masked";
  return hiddenByReview ? "hidden" : "text";
}

export function CredentialRows({ rows, reviewed, hidden, onChange, refusalOf }: {
  rows: readonly CredentialInput[];
  /** The rows the latest review answered for, and what it hides of them. */
  reviewed?: readonly CredentialInput[];
  hidden?: Review["hidden"];
  onChange: (rows: CredentialInput[]) => void;
  /** Why row `row` is refused, or the list as a whole without one. */
  refusalOf: (row?: number) => string | undefined;
}) {
  const refused = refusalOf();
  return (
    <div className="cluster-setup-credentials" role="group" aria-label={fieldWords("credentials").label} data-testid="cluster-setup-credentials">
      <span className="settings-row-label">{fieldWords("credentials").label}</span>
      {rows.length === 0 && <p className="settings-hint">{fieldWords("credentials").placeholder}</p>}
      {rows.map((row, index) => {
        const before = reviewed?.[index];
        const purposeShown = shownAs(row.purpose, before?.purpose, hidden?.purposes.includes(index) === true);
        const secretShown = shownAs(row.secret, before?.secret, hidden?.secrets.includes(index) === true);
        const refusal = refusalOf(index);
        const update = (next: Partial<CredentialInput>) => onChange(rows.map((current, i) => (i === index ? { ...current, ...next } : current)));
        return (
          <div className="cluster-setup-credential" key={index} data-testid={`cluster-setup-credential-${index}`}>
            <input
              className="settings-input"
              aria-label={`What credential ${index + 1} is for`}
              list="cluster-setup-purposes"
              type={purposeShown === "masked" ? "password" : "text"}
              value={purposeShown === "hidden" ? "" : row.purpose}
              placeholder={purposeShown === "hidden" ? WORDS.notShownCredential : WORDS.credentialPurposes.join(", ")}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => update({ purpose: event.target.value })}
            />
            <input
              className="settings-input"
              aria-label={`Secret of credential ${index + 1}`}
              type={secretShown === "masked" ? "password" : "text"}
              value={secretShown === "hidden" ? "" : row.secret}
              placeholder={secretShown === "hidden" ? WORDS.notShownCredential : "namespace/name/key"}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => update({ secret: event.target.value })}
            />
            <button type="button" className="icon-button" aria-label={`Remove credential ${index + 1}`} onClick={() => onChange(rows.filter((_, i) => i !== index))}>
              <Trash2 size={13} />
            </button>
            {refusal && <p className="settings-error" role="alert">{refusal}</p>}
          </div>
        );
      })}
      {refused && <p className="settings-error" role="alert">{refused}</p>}
      <datalist id="cluster-setup-purposes">{WORDS.credentialPurposes.map((purpose) => <option key={purpose} value={purpose} />)}</datalist>
      <button type="button" className="button secondary compact" data-testid="cluster-setup-add-credential" onClick={() => onChange([...rows, { purpose: WORDS.credentialPurposes[0], secret: "" }])}>
        <Plus size={13} /> Add a credential
      </button>
    </div>
  );
}
