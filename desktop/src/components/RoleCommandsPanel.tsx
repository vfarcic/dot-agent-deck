import { useEffect, useRef, useState } from "react";
import { AlertTriangle, FileCode2, RefreshCw, RotateCcw, Save, ShieldCheck, X } from "lucide-react";

import { useOverlaySheet } from "../hooks/useInertBackground";
import type { ProjectTrust, ProjectTrustTarget, ProjectTrustView } from "../lib/projectTrust";
import {
  EDIT_IN_FILE,
  LIVE_ORCHESTRATION_WARNING,
  NOTHING_TO_SAVE,
  NO_AGENT_DECLARED,
  RELOAD,
  RETRY,
  REVIEW_AND_APPROVE,
  SAVED_NOTICE,
  SAVED_UNREAD_NOTICE,
  WRITES_PROJECT_FILE,
  changedRoles,
  declaredAgent,
  draftOf,
  draftsOf,
  editableCommand,
  forgetLegacyProfiles,
  initialDrafts,
  isSavedUnread,
  legacyEdits,
  planLegacyProfiles,
  readLegacyProfiles,
  refusalSentence,
  reloadFailedSentence,
  unwrittenDrafts,
  withDraft,
  type LegacyProfileCommand,
  type RoleAgentChoice,
  type RoleCommandEdit,
  type RoleCommandsTarget,
} from "../lib/roleCommands";
import type { DaemonResolvedProject, NewAgentOptions } from "../types";
import { SelectDeckNote } from "./SelectDeckNote";

/**
 * The deck calls the editor makes. A runtime without the second and third
 * keeps it read-only; one without `newAgentOptions` offers no other agent
 * than each role declares.
 */
export interface RoleCommandsRuntime {
  projectTrustState?: (target: ProjectTrustTarget) => Promise<ProjectTrust>;
  projectRoleCommandsSupport?: (deckId: string) => Promise<string | undefined>;
  setProjectRoleCommands?: (target: RoleCommandsTarget, expectedRevision: string, roles: RoleCommandEdit[]) => Promise<ProjectTrust>;
  /** The deck's agents, which the New agent form offers too: the Agent selector's choices. */
  newAgentOptions?: (deckId: string) => Promise<NewAgentOptions>;
}

interface RoleCommandsPanelProps {
  open: boolean;
  onClose: () => void;
  runtime: RoleCommandsRuntime;
  /** The selected deck's wire id: every read and write names it. */
  deckId?: string;
  /** **All Decks** is selected: a project lives on one deck, so the sheet asks for one. */
  allDecks?: boolean;
  /** The project chosen in the Projects sheet, whose orchestrations are offered. */
  project?: DaemonResolvedProject;
  onChooseProject: () => void;
  /** The directories orchestrations live on this deck run in, for the warning. */
  liveDirectories?: readonly string[];
  /** Offer the review of the saved text, through the app's trust review. */
  onReapprove: (target: RoleCommandsTarget) => void;
  /** A save was written: the project's config revision moved. */
  onSaved?: (target: RoleCommandsTarget) => void;
}

const READ_ONLY_RUNTIME = "This app cannot write project config here, so the commands are read-only.";

/** What the sheet holds for one orchestration, as the deck last answered. */
type Loaded =
  | { kind: "loading" }
  | { kind: "view"; view: ProjectTrustView }
  | { kind: "unavailable"; reason: string };

/** What the last save said: a notice, or a refusal and whether Reload is offered. */
type Outcome =
  | { kind: "saved"; target: RoleCommandsTarget; unread?: boolean }
  | { kind: "nothing" }
  | { kind: "refused"; sentence: string; reload: boolean };

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/** The agents a deck's New agent options name, as the Agent selector offers them. */
function agentChoices(options: NewAgentOptions): RoleAgentChoice[] {
  const agents = options.kind === "deck" ? options.agents : options.desktopAgents;
  return agents.map((agent) => ({ id: agent.id, displayName: agent.displayName }));
}

/** The user's changes as drafts: commands and agents, by raw role name. */
function keptOf(edits: readonly RoleCommandEdit[]): { commands: Record<string, string>; agents: Record<string, string> } {
  return {
    commands: Object.fromEntries(edits.map((edit) => [edit.name, edit.command])),
    agents: Object.fromEntries(edits.flatMap((edit) => (edit.agent ? [[edit.name, edit.agent]] : []))),
  };
}

/**
 * Issue #824 — the Agent profiles sheet, now an editor of one orchestration's
 * role commands, kept in the project's `.dot-agent-deck.toml` rather than on
 * this device.
 *
 * It reads the roles through the deck's review of the project's commands, so
 * it shows the commands exactly as an activation would run them, and saves the
 * ones the user changed through the deck, which keeps the file's comments and
 * refuses when the file changed since it was read. A save changes the
 * commands, so they need approving again before they run: the sheet offers
 * that review once the save is written.
 *
 * While the agent profiles an earlier version kept on this device still
 * exist, a banner lists the ones this orchestration can use beside its current
 * commands, with **Write to this orchestration** and **Forget saved commands**.
 *
 * It edits each role's raw text (`edit`), never the escaped display string,
 * and a role whose command it cannot show as written is read-only here. Each
 * role's Agent selector offers the deck's agents; a role's `agent` is sent
 * only when the user chose another one. Every
 * read and save belongs to the session that started it — one open sheet on
 * one target (deck, project, orchestration) — and an answer that arrives
 * after the sheet closed or moved to another target changes nothing.
 */
export function RoleCommandsPanel({ open, onClose, runtime, deckId, allDecks = false, project, onChooseProject, liveDirectories = [], onReapprove, onSaved }: RoleCommandsPanelProps) {
  const orchestrations = project?.orchestrations ?? [];
  const [name, setName] = useState("");
  const [loaded, setLoaded] = useState<Loaded>({ kind: "loading" });
  const [support, setSupport] = useState<string | undefined>();
  const [drafts, setDrafts] = useState<Record<string, string>>({}); // voice-registry-exempt: the command fields' text, typed into the form
  const [agentDrafts, setAgentDrafts] = useState<Record<string, string>>({}); // voice-registry-exempt: the Agent selectors' choices, picked in the form
  const [agents, setAgents] = useState<RoleAgentChoice[]>([]);
  const [saving, setSaving] = useState(false);
  /* A Reload under way: the last text and the user's changes stay shown. */
  const [reloading, setReloading] = useState(false);
  /* Why the last Reload failed, with the last text still shown. */
  const [reloadError, setReloadError] = useState<string>();
  const [outcome, setOutcome] = useState<Outcome>();
  const [legacy, setLegacy] = useState<LegacyProfileCommand[] | undefined>(() => readLegacyProfiles());
  /* The read this sheet is waiting for: an answer to an older one is dropped. */
  const reads = useRef(0);
  /*
   * The session every read and save belongs to: one open sheet on one target.
   * Closing the sheet or choosing another target starts a new one, and an
   * answer for an older session — a save included, its `finally` too — is
   * dropped.
   */
  const session = useRef(0);
  const sheet = useOverlaySheet<HTMLElement>(open, onClose);

  useEffect(() => {
    if (orchestrations.some((orchestration) => orchestration.name === name)) return;
    setName(orchestrations.find((orchestration) => orchestration.default)?.name ?? orchestrations[0]?.name ?? "");
  }, [name, orchestrations]);

  const target: RoleCommandsTarget | undefined = deckId !== undefined && project && name ? { deckId, path: project.path, orchestration: name } : undefined;
  const targetKey = target ? `${target.deckId}\u0000${target.path}\u0000${target.orchestration}` : "";
  /* The target and runtime as this render names them, read by a load that
     resumes later. The runtime object is new on every render, so it is read
     here rather than depended on: only a new target or session reloads. */
  const targetRef = useRef(target);
  targetRef.current = target;
  const runtimeRef = useRef(runtime);
  runtimeRef.current = runtime;

  /**
   * Read the orchestration's roles again; `kept` are the commands and agents
   * the user changed, laid over what is read. A Reload (`again`) keeps the
   * text it has while it reads, and keeps it, with the user's changes, when
   * the read fails, offering Retry (issue #824, Greptile).
   */
  const load = async (kept: ReturnType<typeof keptOf>, again = false) => {
    const target = targetRef.current;
    if (!target) return;
    const runtime = runtimeRef.current;
    const mine = session.current;
    const read = ++reads.current;
    if (again) setReloading(true);
    else setLoaded({ kind: "loading" });
    setReloadError(undefined);
    const supported = runtime.projectRoleCommandsSupport && runtime.setProjectRoleCommands
      ? runtime.projectRoleCommandsSupport(target.deckId).catch((cause: unknown) => messageOf(cause))
      : Promise.resolve(READ_ONLY_RUNTIME);
    const offered = runtime.newAgentOptions
      ? runtime.newAgentOptions(target.deckId).then(agentChoices, () => undefined)
      : Promise.resolve(undefined);
    let answer: Loaded;
    try {
      if (!runtime.projectTrustState) throw new Error(READ_ONLY_RUNTIME);
      const trust = await runtime.projectTrustState(target);
      answer = trust.kind === "unsupported" ? { kind: "unavailable", reason: trust.reason } : { kind: "view", view: (({ kind: _kind, ...view }) => view)(trust) };
    } catch (cause) {
      answer = { kind: "unavailable", reason: `The daemon could not show this orchestration's commands (${messageOf(cause)}).` };
    }
    const [reason, choices] = await Promise.all([supported, offered]);
    if (read !== reads.current || mine !== session.current) return;
    setReloading(false);
    if (choices) setAgents(choices);
    if (again && answer.kind === "unavailable") {
      // The sheet still holds the text it read before and the user's changes.
      setReloadError(reloadFailedSentence(answer.reason));
      return;
    }
    setSupport(reason);
    setLoaded(answer);
    if (answer.kind === "view") {
      setDrafts(initialDrafts(answer.view, kept.commands));
      setAgentDrafts(draftsOf(kept.agents));
    }
  };
  const loadRef = useRef(load);
  loadRef.current = load;
  /** The user's changes to roles `written` does not name, as {@link load} keeps them. */
  function unwrittenKept(written: readonly RoleCommandEdit[]): ReturnType<typeof keptOf> {
    const current = loaded.kind === "view" ? changedRoles(loaded.view, drafts, agentDrafts) : [];
    const kept = keptOf(current);
    return { commands: unwrittenDrafts(kept.commands, written), agents: unwrittenDrafts(kept.agents, written) };
  }

  useEffect(() => {
    // A new session: whatever the last one was waiting for no longer lands.
    session.current += 1;
    reads.current += 1;
    setSaving(false);
    setReloading(false);
    setReloadError(undefined);
    setOutcome(undefined);
    if (!open || !targetKey) return;
    setDrafts({});
    setAgentDrafts({});
    void loadRef.current({ commands: {}, agents: {} });
  }, [open, targetKey]);

  if (!open) return null;

  const view = loaded.kind === "view" ? loaded.view : undefined;
  const writable = view !== undefined && support === undefined && !saving && !reloading;
  const edits = view ? changedRoles(view, drafts, agentDrafts) : [];
  const live = project !== undefined && liveDirectories.includes(project.path);
  const plan = view && legacy ? planLegacyProfiles(legacy, view, agents) : undefined;

  const write = async (roles: RoleCommandEdit[]) => {
    if (!target || !view || !runtime.setProjectRoleCommands) return false;
    if (!roles.length) {
      setOutcome({ kind: "nothing" });
      return false;
    }
    const revision = view.configRevision;
    if (revision === undefined) {
      setOutcome({ kind: "refused", sentence: "Nothing was saved: this daemon did not say which version of the file it read. Reload, then save again.", reload: true });
      return false;
    }
    /* The session this save belongs to: its answer lands only while the
       sheet is still open on the same target. */
    const mine = session.current;
    setSaving(true);
    setOutcome(undefined);
    try {
      const answer = await runtime.setProjectRoleCommands(target, revision, roles);
      if (mine !== session.current) return false;
      if (answer.kind === "unsupported") {
        setSupport(answer.reason);
        return false;
      }
      const { kind: _kind, ...next } = answer;
      // The save's answer is the newest read of this target: an older read
      // still under way must not replace it.
      reads.current += 1;
      setReloading(false);
      setReloadError(undefined);
      setLoaded({ kind: "view", view: next });
      // Changes to roles this write did not name stay in the form (a
      // migration write names only the saved profiles' roles).
      const kept = unwrittenKept(roles);
      setDrafts(initialDrafts(next, kept.commands));
      setAgentDrafts(draftsOf(kept.agents));
      setOutcome(next.state === "approved" ? { kind: "nothing" } : { kind: "saved", target });
      onSaved?.(target);
      return true;
    } catch (cause) {
      if (mine !== session.current) return false;
      const message = messageOf(cause);
      if (isSavedUnread(message)) {
        // Written, but the daemon could not read the new text back: say it
        // was saved, and read the file again for the new text.
        setOutcome({ kind: "saved", target, unread: true });
        onSaved?.(target);
        void load(unwrittenKept(roles), true);
        return true;
      }
      const said = refusalSentence(message, target.orchestration);
      setOutcome({ kind: "refused", sentence: said.sentence, reload: said.reload });
      return false;
    } finally {
      if (mine === session.current) setSaving(false);
    }
  };

  const save = () => { void write(edits); };
  /* Reload keeps what the user changed, so a stale save can be made again on the new text. */
  const reload = () => { setOutcome(undefined); void load(keptOf(edits), true); };
  /* Retry after a failed Reload: the save's notice, if any, stays. */
  const retry = () => { void load(keptOf(edits), true); };
  const reset = () => { if (view) { setDrafts(initialDrafts(view)); setAgentDrafts({}); } };
  const writeLegacy = () => { if (plan) void write(legacyEdits(plan)); };
  const forgetLegacy = () => { forgetLegacyProfiles(); setLegacy(readLegacyProfiles()); };
  const reapprove = () => { if (outcome?.kind === "saved") onReapprove(outcome.target); };

  return (
    <div className={sheet.raised ? "sheet-backdrop is-raised" : "sheet-backdrop"} role="presentation" onMouseDown={onClose}>
      <section ref={sheet.ref} tabIndex={-1} className="config-sheet profiles-sheet role-commands-sheet" role="dialog" aria-modal="true" aria-labelledby="profiles-title" data-testid="agent-profiles-panel" onMouseDown={(event) => event.stopPropagation()}>
        <header className="sheet-header">
          <div>
            <span className="eyebrow">ROLE COMMANDS</span>
            <h2 id="profiles-title">Agent profiles</h2>
            <p>The command each role of an orchestration runs, as the project&apos;s .dot-agent-deck.toml sets it.</p>
          </div>
          <button className="icon-button" aria-label="Close agent profiles" onClick={onClose}><X size={18} /></button>
        </header>

        {allDecks ? (
          <SelectDeckNote testId="role-commands-select-deck" className="sheet-select-deck" title="Select a daemon to edit its projects' commands">
            <p>A project&apos;s commands are kept in its .dot-agent-deck.toml on one daemon&apos;s machine, and All daemons is every daemon at once.</p>
            <p className="overview-note-hint">Close this sheet and choose a daemon in the Daemon selector.</p>
          </SelectDeckNote>
        ) : !project ? (
          <div className="configuration-empty" data-testid="role-commands-needs-project">
            <AlertTriangle size={15} /> No project chosen. <button type="button" className="link-button" onClick={onChooseProject}>Choose one</button> — its orchestrations are listed here.
          </div>
        ) : (
          <form className="profile-form role-commands-form" onSubmit={(event) => { event.preventDefault(); save(); }}>
            <div className="form-heading">
              <div><span>PROJECT</span><h3>{project.displayName}</h3><small>{project.displayPath}</small></div>
              <label><span>Orchestration</span><select aria-label="Orchestration" value={name} onChange={(event) => setName(event.target.value)} disabled={!orchestrations.length || saving}>{orchestrations.length ? orchestrations.map((candidate) => <option key={candidate.name} value={candidate.name}>{candidate.displayName}{candidate.default ? " (default)" : ""}</option>) : <option value="">No orchestration available</option>}</select></label>
            </div>

            <div className="local-only-notice" data-testid="role-commands-writes-file"><FileCode2 size={15} /><span>{WRITES_PROJECT_FILE}</span></div>
            {live && <div className="local-only-notice" role="note" data-testid="role-commands-live-warning"><AlertTriangle size={15} /><span>{LIVE_ORCHESTRATION_WARNING}</span></div>}
            {support !== undefined && <div className="local-only-notice" data-testid="role-commands-read-only"><AlertTriangle size={15} /><span>{support}</span></div>}

            {plan && (
              <div className="role-commands-migration" data-testid="role-commands-migration">
                <strong>Commands saved on this device by an earlier version</strong>
                <p>They were kept on this device and are no longer used. Write the ones this orchestration has into the project&apos;s .dot-agent-deck.toml, or forget them.</p>
                {plan.matching.length > 0 ? (
                  <ul>
                    {plan.matching.map((row) => (
                      <li key={row.role} data-testid="role-commands-migration-row">
                        <strong>{row.roleShown}</strong>
                        <span>Saved: <code>{row.storedShown || "(empty)"}</code></span>
                        <span>In the file: <code>{row.currentShown}</code></span>
                        {!row.issue && <span data-testid="role-commands-migration-agent">{row.agentNote}</span>}
                        {row.issue && <small className="command-error"><AlertTriangle size={11} /> {row.issue} It will not be written.</small>}
                      </li>
                    ))}
                  </ul>
                ) : <p data-testid="role-commands-migration-none">None of them is a role of this orchestration.</p>}
                {plan.unused.length > 0 && <p data-testid="role-commands-migration-unused">Not used here: {plan.unused.join(", ")}.</p>}
                <div className="role-commands-migration-actions">
                  <button type="button" className="button secondary" onClick={forgetLegacy} data-testid="role-commands-forget">Forget saved commands</button>
                  <button type="button" className="button primary" onClick={writeLegacy} disabled={!writable || legacyEdits(plan).length === 0} data-testid="role-commands-write-saved">Write to this orchestration</button>
                </div>
              </div>
            )}

            {loaded.kind === "loading" && <div className="configuration-empty" data-testid="role-commands-loading">Asking the daemon…</div>}
            {loaded.kind === "unavailable" && <div className="configuration-empty" role="alert" data-testid="role-commands-unavailable"><AlertTriangle size={15} /> {loaded.reason}</div>}
            {view && (
              <div className="form-grid role-commands-list">
                {view.roles.map((role, index) => {
                  /* `role.name` and `role.command` are the escaped twins shown;
                     `role.edit` holds the raw text the editor edits and sends. */
                  const key = role.edit?.name;
                  const command = editableCommand(role);
                  const editable = key !== undefined && command !== undefined;
                  const declared = declaredAgent(role);
                  const chosen = editable ? draftOf(agentDrafts, key) ?? declared : declared;
                  return (
                    <div className="form-wide role-commands-role" key={key ?? `${index}\u0000${role.name}`} data-testid="role-commands-role">
                      <label>
                        <span>{role.name}{role.start ? <em className="start-role">START</em> : null}</span>
                        <textarea aria-label={`Command for ${role.name}`} rows={2} value={editable ? draftOf(drafts, key) ?? command : role.command} spellCheck={false} readOnly={!writable || !editable} onChange={(event) => { if (editable) setDrafts((current) => withDraft(current, key, event.target.value)); }} />
                        {!editable && <small data-testid="role-commands-edit-in-file">{EDIT_IN_FILE}</small>}
                      </label>
                      <label className="role-commands-agent">
                        <span>Agent</span>
                        <select aria-label={`Agent for ${role.name}`} value={chosen} disabled={!writable || !editable} onChange={(event) => { if (editable) setAgentDrafts((current) => withDraft(current, key, event.target.value)); }}>
                          {declared === "" && <option value="">{NO_AGENT_DECLARED}</option>}
                          {declared !== "" && !agents.some((agent) => agent.id === declared) && <option value={declared}>{declared}</option>}
                          {agents.map((agent) => <option key={agent.id} value={agent.id}>{agent.displayName} ({agent.id})</option>)}
                        </select>
                      </label>
                    </div>
                  );
                })}
              </div>
            )}

            {reloadError !== undefined && (
              <div className="role-commands-outcome command-error" role="alert" data-testid="role-commands-reload-failed">
                <AlertTriangle size={15} /><span>{reloadError}</span>
                <button type="button" className="button secondary" onClick={retry} data-testid="role-commands-retry"><RefreshCw size={14} /> {RETRY}</button>
              </div>
            )}
            {outcome?.kind === "saved" && (
              <div className="role-commands-outcome" role="status" data-testid="role-commands-saved">
                <ShieldCheck size={15} /><span>{outcome.unread ? SAVED_UNREAD_NOTICE : SAVED_NOTICE}</span>
                <button type="button" className="button secondary" onClick={reapprove} data-testid="role-commands-reapprove">{REVIEW_AND_APPROVE}</button>
              </div>
            )}
            {outcome?.kind === "nothing" && <div className="role-commands-outcome" role="status" data-testid="role-commands-nothing">{NOTHING_TO_SAVE}</div>}
            {outcome?.kind === "refused" && (
              <div className="role-commands-outcome command-error" role="alert" data-testid="role-commands-refused">
                <AlertTriangle size={15} /><span>{outcome.sentence}</span>
                {outcome.reload && <button type="button" className="button secondary" onClick={reload} data-testid="role-commands-reload"><RefreshCw size={14} /> {RELOAD}</button>}
              </div>
            )}

            <footer className="sheet-footer">
              <button type="button" className="button secondary" onClick={reset} disabled={!edits.length || saving}><RotateCcw size={14} /> Undo changes</button>
              <div>
                <span>{edits.length ? `${edits.length} changed` : "No changes"}</span>
                <button type="submit" className="button primary" disabled={!writable || !edits.length} data-testid="role-commands-save"><Save size={14} /> {saving ? "Saving…" : "Save to project"}</button>
              </div>
            </footer>
          </form>
        )}
      </section>
    </div>
  );
}
