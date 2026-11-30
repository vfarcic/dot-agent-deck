import { useEffect, useRef, useState } from "react";
import { useOverlaySheet } from "../hooks/useInertBackground";
import { AlertTriangle, Bot, Check, FolderCheck, FolderGit2, RefreshCw, X } from "lucide-react";
import type { DaemonProjectsState } from "../hooks/useDaemonProjects";
import { SelectDeckNote } from "./SelectDeckNote";
import { ORCHESTRATION_TITLE_TAKEN, RUN_NAME_UNUSABLE, SAME_DIRECTORY_ORCHESTRATION, directoryLabel, isUsableRunName, orchestrationRunTitle, suggestOrchestrationName } from "../lib/newAgent";
import type { DaemonResolvedProject, RuntimeMode, OrchestrationLaunchConfig } from "../types";

/**
 * PRD #819 M6: the project PICKER, and nothing else.
 *
 * It used to be a project LIBRARY — add, rename, edit a directory, write notes,
 * name an orchestration, remove — all persisted to `localStorage` and all of it
 * client-held project state that a remote daemon could not honour. What
 * replaced it is a picker over the projects the daemon reports, plus a field
 * for a path the daemon has nothing live in. Nothing here is saved: choosing a
 * project is a step in assembling one launch.
 */
interface ProjectsPanelProps {
  open: boolean;
  state: DaemonProjectsState;
  onClose: () => void;
  onConfigureOrchestration: () => void;
  /**
   * **All Decks** is selected (#1083). Projects come from ONE deck, so the
   * sheet says "Select a deck" instead of listing the local deck's — which is
   * what "the selected deck" resolves to underneath All Decks.
   */
  allDecks?: boolean;
}

export function ProjectsPanel({ open, state, onClose, onConfigureOrchestration, allDecks = false }: ProjectsPanelProps) {
  const [pasted, setPasted] = useState("");
  const sheet = useOverlaySheet<HTMLElement>(open, onClose);
  if (!open) return null;
  const { projects, primary, listing, listingError, selected, resolving, resolveError, vanished } = state;
  const submitPasted = async () => {
    const path = pasted.trim();
    if (!path) return;
    if (await state.select(path)) setPasted("");
  };
  // One sentence for the two states that are NOT faults, said in the words that
  // are true of each. The daemon having nothing live is the first-run state,
  // and it is the only one — there is no second, remembered list behind it.
  const emptyNotice = vanished
    ? "That project is no longer one this daemon knows — nothing is running there any more. Pick another, or paste its path again below."
    : listing === "empty"
      ? "This daemon has nothing live and its own directory is not a project, so it knows of none to offer. Paste a project's absolute path below; the daemon resolves it on its own machine."
      : undefined;

  return (
    <div className={sheet.raised ? "sheet-backdrop is-raised" : "sheet-backdrop"} role="presentation" onMouseDown={onClose}>
      <section ref={sheet.ref} tabIndex={-1} className="config-sheet projects-sheet" role="dialog" aria-modal="true" aria-labelledby="projects-title" data-testid="projects-panel" onMouseDown={(event) => event.stopPropagation()}>
        <header className="sheet-header">
          <div><span className="eyebrow">PROJECT SELECTION</span><h2 id="projects-title">Projects</h2><p>Choose the project this orchestration runs in. The daemon answers with what it knows.</p></div>
          <button className="icon-button" aria-label="Close projects" onClick={onClose}><X size={18} /></button>
        </header>
        {allDecks ? (
          <SelectDeckNote testId="projects-select-deck" className="sheet-select-deck" title="Select a daemon to see its projects">
            <p>Projects come from one daemon — the machine an activation will run on — and All daemons is every daemon at once.</p>
            <p className="overview-note-hint">Close this sheet and choose a daemon in the Daemon selector.</p>
          </SelectDeckNote>
        ) : <>
        <div className="local-only-notice project-notice"><FolderCheck size={15} /><span><strong>From the daemon</strong> — these are the projects the connected daemon can see on its own machine, and nothing is remembered between activations.</span></div>

        <div className="projects-layout">
          <aside className="project-library">
            <button className="add-project" onClick={() => void state.refresh()} data-testid="refresh-projects"><RefreshCw size={14} /> Refresh</button>
            <nav aria-label="Daemon projects">
              {projects.map((item) => (
                /*
                 * `path` is the IDENTITY — the key, the selection argument and
                 * the comparison against `primary` — and `displayPath` /
                 * `displayName` are the halves that get rendered. Keeping the
                 * two apart is PRD #819's audit fix: escaping the value the
                 * launch later submits made the app and the daemon name
                 * different directories, and the app never found out.
                 */
                <button key={item.path} className={item.path === selected?.path ? "is-selected" : ""} onClick={() => void state.select(item.path)} disabled={resolving}>
                  <span className={item.path === primary ? "project-icon is-active" : "project-icon"}><FolderGit2 size={15} /></span>
                  <span><strong>{item.displayName}</strong><small>{item.displayPath}</small></span>
                  {item.path === primary && <em>ACTIVE</em>}
                </button>
              ))}
            </nav>
            {listing === "loading" && <div className="project-library-empty"><FolderGit2 size={22} /><span>Asking the daemon…</span></div>}
            {listing === "unavailable" && <div className="project-library-empty" data-testid="projects-unavailable"><AlertTriangle size={22} /><span>{listingError ?? "The daemon did not answer."}</span></div>}
            {!projects.length && listing !== "loading" && listing !== "unavailable" && <div className="project-library-empty" data-testid="projects-empty"><FolderGit2 size={22} /><span>No projects reported.</span></div>}
          </aside>

          <form className="project-form" onSubmit={(event) => { event.preventDefault(); void submitPasted(); }}>
            <div className="form-heading">
              <div><span>SELECTED PROJECT</span><h3>{selected?.displayName ?? "No project chosen"}</h3></div>
              {selected ? <span className="active-project-badge"><Check size={11} /> Ready to activate</span> : null}
            </div>
            <div className="project-fields">
              {emptyNotice && <small className="project-field-note" data-testid="projects-nothing-known">{emptyNotice}</small>}
              <label><span>Resolve a project by path</span><input aria-label="Project directory" value={pasted} onChange={(event) => setPasted(event.target.value)} placeholder="/Users/you/dev/project" spellCheck={false} /><small>The daemon resolves this on its own filesystem, which may not be this one.</small></label>
              <button type="submit" className="button secondary" disabled={!pasted.trim() || resolving} data-testid="resolve-project">{resolving ? "Resolving…" : "Resolve"}</button>
              {resolveError && <small className="project-field-error" data-testid="project-resolve-error"><AlertTriangle size={12} /> {resolveError}</small>}
              {selected && (
                <div className="project-fields" data-testid="selected-project">
                  <label><span>Daemon path</span><input aria-label="Resolved project path" value={selected.displayPath} readOnly spellCheck={false} /><small>The daemon&apos;s own spelling. Activation uses it exactly as the daemon reported it.</small></label>
                  <span>Orchestrations in this project: {selected.orchestrations.length ? selected.orchestrations.map((orchestration) => orchestration.displayName).join(", ") : "none configured"}</span>
                </div>
              )}
            </div>
            <div className="project-readiness">
              <FolderCheck size={16} />
              <span><strong>{selected ? "Project resolved" : "No project chosen"}</strong>{selected ? "Open Orchestrations to pick one of its orchestrations and activate it." : "Pick one above, or resolve a path, before configuring an orchestration."}</span>
            </div>
            <footer className="sheet-footer project-footer">
              <span />
              <div>
                <button type="button" className="button secondary" onClick={() => state.clearSelection()} disabled={!selected}>Clear selection</button>
                <button type="button" className="button primary" onClick={onConfigureOrchestration} disabled={!selected}><FolderCheck size={14} /> Configure orchestration</button>
              </div>
            </footer>
          </form>
        </div>
        </>}
      </section>
    </div>
  );
}

interface OrchestrationPanelProps {
  open: boolean;
  mode: RuntimeMode;
  /**
   * The resolved project this launch runs in, or `undefined` for none chosen.
   *
   * PRD #819 M6 replaced a free-typed `defaultCwd` string with this. The
   * ordering is `daemon → project → orchestration` and it does not commute: the
   * orchestration list comes out of the project's own config, so there is nothing to
   * offer until a project is picked. And the path is no longer typeable here at
   * all — the launch must send the daemon's canonical spelling, because
   * canonicalising a symlinked path changes its basename and an empty
   * orchestration name is derived from that basename (PRD #220).
   */
  project?: DaemonResolvedProject;
  onChooseProject: () => void;
  onClose: () => void;
  onLaunch: (config: OrchestrationLaunchConfig) => void;
  platformIssue?: string;
  /**
   * Why this daemon cannot activate an orchestration at all (PRD #741 M8), or `undefined`
   * when it can.
   *
   * A sibling of `platformIssue` rather than the same field, because the two are
   * different facts with different remedies: a platform issue is about the
   * daemon's OS and stays true however the daemon is upgraded, and this is about
   * the verbs this daemon ADVERTISES — it goes away when the deck over there is
   * upgraded. Both block the launch and both are shown, so a user who has one is
   * not told about it and then left to discover the other.
   *
   * This is the mechanism issue #801 asks for and the one PRD #741 M8 demotes
   * the build stamp in favour of: gate on the capability you are about to use,
   * and degrade with a named reason.
   */
  capabilityIssue?: string;
  /**
   * **All Decks** is selected (#1083). A workflow launches on ONE deck, so the
   * launch form is replaced by "Select a deck" and Launch stays disabled rather
   * than targeting the local deck, which is what "the selected deck" resolves
   * to underneath All Decks.
   */
  allDecks?: boolean;
  /**
   * The titles of the orchestrations live on the selected deck
   * (`liveOrchestrationTitles`) — the universe the Run name is suggested
   * against and checked for a collision in (issue #1044), the TUI's
   * `live_orchestration_cwds_and_titles`.
   */
  liveTitles?: readonly string[];
  /** The directories those orchestrations run in, for the same-directory warning. */
  liveDirectories?: readonly string[];
  /**
   * The selected deck's id. A different deck is a different set of live
   * titles, so an untouched suggestion is recomputed when it changes.
   */
  deckId?: string;
}

export function OrchestrationPanel({ open, mode, project, onChooseProject, onClose, onLaunch, platformIssue, capabilityIssue, allDecks = false, liveTitles = [], liveDirectories = [], deckId }: OrchestrationPanelProps) {
  const orchestrations = project?.orchestrations ?? [];
  const [name, setName] = useState("");
  /*
   * Issue #1044 — the run's name, the TUI `Ctrl+n` dialog's Name field. It is
   * SUGGESTED (`<basename>-orchestrator-N`, the lowest N no live orchestration
   * on this deck holds) when the sheet opens and whenever the orchestration changes,
   * but only while the user has not typed in it: a generated default may
   * replace a generated default, never a human edit (the TUI's
   * `resuggest_name_for_selection`). Emptying it is a choice, not a request for
   * a new suggestion — the run then takes the orchestration's name.
   *
   * The sheet stays MOUNTED while closed, so "opens" has to be detected: each
   * closed-to-open transition clears the edit, as the TUI builds a fresh form
   * on every `Ctrl+n`. Without that a name typed for one launch outlived it and
   * came back as a collision with the run it had just named (PR #1333 review).
   * A suggestion drawn for one deck is likewise recomputed on another.
   */
  const [runName, setRunName] = useState("");
  const runNameTouched = useRef(false);
  const wasOpen = useRef(false);
  const cwdBasename = directoryLabel(project?.path ?? "");
  const hasSelectedOrchestration = orchestrations.some((orchestration) => orchestration.name === name);
  useEffect(() => {
    const opening = open && !wasOpen.current;
    wasOpen.current = open;
    if (!open) return;
    if (opening) runNameTouched.current = false;
    if (runNameTouched.current) return;
    const suggestion = hasSelectedOrchestration && cwdBasename ? suggestOrchestrationName(cwdBasename, liveTitles) : "";
    // A basename the crate would refuse as a title (a control byte in the
    // directory name, an over-long one) is not offered: an empty Name, which
    // takes the orchestration's name, launches where that suggestion could not.
    setRunName(isUsableRunName(suggestion) ? suggestion : "");
    // `liveTitles` is read, not watched: the TUI suggests from ONE snapshot
    // taken when the dialog opens, and a name that re-numbered itself under the
    // user's eyes as the fleet ticked would be worse than one that is briefly
    // stale — the collision check below reads the live list either way.
  }, [open, name, hasSelectedOrchestration, cwdBasename, deckId]);
  // Pre-select the project's default orchestration, or its only one. A
  // selection that no longer names an orchestration this project offers is
  // dropped rather than sent — the config can have changed under it.
  useEffect(() => {
    if (orchestrations.some((orchestration) => orchestration.name === name)) return;
    setName(orchestrations.find((orchestration) => orchestration.default)?.name ?? orchestrations[0]?.name ?? "");
  }, [name, orchestrations]);
  const sheet = useOverlaySheet<HTMLElement>(open, onClose);
  if (!open) return null;
  // Two values, deliberately: `cwd` is the daemon's canonical spelling and is
  // what the launch submits; `cwdDisplay` is the escaped twin and is all that
  // is rendered (PRD #819 audit fix).
  const cwd = project?.path ?? "";
  const cwdDisplay = project?.displayPath ?? "";
  const orchestration = orchestrations.find((candidate) => candidate.name === name);
  const startRoleNames = new Set((orchestration?.roles ?? []).filter((role) => role.start).map((role) => role.name));
  /*
   * Issue #824: the roles are the ORCHESTRATION's own, in its config's order,
   * straight off the daemon's projection, and each runs the command the
   * project's `.dot-agent-deck.toml` gives it. There used to be desktop agent
   * profiles here, matched to the roles by name, enabled and reordered on this
   * device; the order changed nothing at launch and the commands were ones no
   * review had shown, so both are gone.
   */
  const roles = orchestration?.roles ?? [];
  /*
   * An orchestration that marks no role as its start role cannot be launched
   * from this app at all: the deck has no orchestrator to start and refuses. Say so here, where the user can see which
   * orchestration it is, rather than letting it arrive as a bridge error after the
   * confirmation dialog. The start role is the orchestration's to declare
   * (`ProjectRole.start`), so it is read off the projection, never guessed.
   */
  const startRoleIssue = orchestration && !startRoleNames.size
    ? `${orchestration.displayName} marks no role as its start role, so there is no orchestrator to activate. Mark one of its roles \`start = true\` in the project's .dot-agent-deck.toml.`
    : undefined;
  const launchable = Boolean(orchestration) && roles.length > 0 && !startRoleIssue;
  /*
   * Issue #1044 — the TUI's two Name rules, against the selected deck's live
   * orchestrations. The title a launch would actually take (the Name, or the
   * orchestration's own name when it is empty — `orchestrationRunTitle`) colliding
   * with a live one REFUSES the launch, as `name_collision` refuses the TUI's
   * submit; a directory that already runs an orchestration only WARNS. Both
   * read the app's own view of the deck, so a deck that has not reported reads
   * as nothing live — the hint degrades to "no warning", never to a block.
   * Advisory in the sense that matters: the deck itself does not refuse a
   * duplicate title (#555), so this is the client's check, as it is the TUI's.
   */
  const runTitle = orchestration ? orchestrationRunTitle(runName, orchestration.name) : undefined;
  const titleTaken = runTitle !== undefined && liveTitles.includes(runTitle);
  const sameDirectory = Boolean(orchestration) && cwd !== "" && liveDirectories.includes(cwd);
  // Refused here, where it is typed, rather than by the crate after the
  // confirmation dialog (PR #1333 review). Empty is not unusable: it is "no title".
  const runNameUnusable = runName !== "" && !isUsableRunName(runName);
  // There is no task field (issue #1310): the orchestration starts as-is and the
  // user types the task into the orchestrator's pane, the ordinary TUI habit.
  const canLaunch = mode === "live" && !allDecks && !platformIssue && !capabilityIssue && Boolean(project) && name.trim().length > 0 && cwd.startsWith("/") && !titleTaken && !runNameUnusable && launchable;
  return (
    <div className={sheet.raised ? "sheet-backdrop is-raised" : "sheet-backdrop"} role="presentation" onMouseDown={onClose}>
      <section ref={sheet.ref} tabIndex={-1} className="config-sheet orchestration-sheet" role="dialog" aria-modal="true" aria-labelledby="orchestration-editor-title" data-testid="orchestration-editor" onMouseDown={(event) => event.stopPropagation()}>
        <header className="sheet-header">
          <div><span className="eyebrow">LOOP CONFIGURATION</span><h2 id="orchestration-editor-title">Orchestrations</h2><p>Activate one of the project&apos;s orchestrations. Its roles start in the order its config lists them.</p></div>
          <button className="icon-button" aria-label="Close orchestration editor" onClick={onClose}><X size={18} /></button>
        </header>
        <div className="local-only-notice" data-testid="orchestration-from-config"><FolderCheck size={15} /><span><strong>From the project</strong> — the roles, their order and their commands come from the project&apos;s .dot-agent-deck.toml. Change a role&apos;s command in Agent profiles.</span></div>
        {mode === "live" && allDecks && (
          <SelectDeckNote testId="orchestration-select-deck" className="sheet-select-deck" title="Select a daemon to activate an orchestration">
            <p>An orchestration activates on one daemon, and All daemons is every daemon at once — so there is no daemon here to activate it on.</p>
            <p className="overview-note-hint">Close this sheet and choose a daemon in the Daemon selector.</p>
          </SelectDeckNote>
        )}
        {mode === "live" && !allDecks && (
          <div className="orchestration-launch-form">
            {/*
              A SELECT, not a text field: the orchestrations on offer are the ones
              this project defines, and the daemon is the only party that can
              say what those are.
            */}
            <label><span>Orchestration name</span><select aria-label="Orchestration name" value={name} onChange={(event) => setName(event.target.value)} disabled={!orchestrations.length}>{orchestrations.length ? orchestrations.map((candidate) => <option key={candidate.name} value={candidate.name}>{candidate.displayName}{candidate.default ? " (default)" : ""}</option>) : <option value="">No orchestration available</option>}</select></label>
            {/*
              READ-ONLY, and the whole point. This used to be a free-text
              directory that went straight into the activation; it is now the
              daemon's canonical spelling of the chosen project, and the only
              way to change it is to choose a different project.
            */}
            <label><span>Project directory (from the daemon)</span><input aria-label="Absolute project directory" value={cwdDisplay} readOnly placeholder="Choose a project first" spellCheck={false} data-testid="orchestration-project-path" /></label>
            {/*
              Issue #1044 — the run's name, which labels its tab and card. An
              empty one is allowed and falls back to the orchestration's name, which
              the placeholder says.
            */}
            <label><span>Run name</span><input aria-label="Run name" value={runName} onChange={(event) => { runNameTouched.current = true; setRunName(event.target.value); }} placeholder={orchestration?.displayName ?? ""} spellCheck={false} data-testid="orchestration-run-name" /></label>
            {runNameUnusable && <small role="alert" data-testid="orchestration-run-name-unusable"><AlertTriangle size={12} /> {RUN_NAME_UNUSABLE}</small>}
            {titleTaken && <small role="alert" data-testid="orchestration-title-taken"><AlertTriangle size={12} /> {ORCHESTRATION_TITLE_TAKEN}</small>}
            {!titleTaken && sameDirectory && <small data-testid="orchestration-same-directory"><AlertTriangle size={12} /> {SAME_DIRECTORY_ORCHESTRATION}</small>}
            {!project && <small data-testid="orchestration-needs-project"><AlertTriangle size={12} /> No project chosen. <button type="button" className="link-button" onClick={onChooseProject}>Choose one</button> — the daemon offers the projects it can see, and orchestrations come from the project.</small>}
            {project && !orchestrations.length && <small data-testid="orchestration-no-orchestrations"><AlertTriangle size={12} /> The daemon resolved this project but it defines no orchestration with roles.</small>}
            <small data-testid="orchestration-no-task">The orchestrator starts, reads its role and waits: type the task into its pane.</small>
            {platformIssue && <small data-testid="orchestration-platform-issue"><AlertTriangle size={12} /> {platformIssue}</small>}
            {/* PRD #741 M8: the daemon does not advertise the verbs an activation needs. */}
            {capabilityIssue && <small data-testid="orchestration-capability-issue"><AlertTriangle size={12} /> {capabilityIssue}</small>}
            {startRoleIssue && <small data-testid="orchestration-no-start-role"><AlertTriangle size={12} /> {startRoleIssue}</small>}
          </div>
        )}
        <div className="orchestration-editor-list" data-testid="orchestration-roles">
          {roles.map((role, index) => (
            <div className="orchestration-editor-row" key={role.name}>
              <span className="orchestration-order">{String(index + 1).padStart(2, "0")}</span>
              <div><strong>{role.displayName}{role.start ? <em className="start-role">START</em> : null}</strong></div>
            </div>
          ))}
          {orchestration && !roles.length && <div className="configuration-empty">{orchestration.displayName} defines no roles.</div>}
        </div>
        <footer className="sheet-footer orchestration-footer">
          <span>{roles.length} {roles.length === 1 ? "role" : "roles"}</span>
          {mode === "live" ? <button className="button primary" data-testid="activate-orchestration" disabled={!canLaunch} onClick={() => onLaunch({ name, cwd, displayName: orchestration?.displayName ?? name, displayPath: cwdDisplay, ...(runName !== "" ? { displayTitle: runName } : {}), roleCount: roles.length, rows: 32, cols: 120, configRevision: project?.configRevision })}><Bot size={14} /> Activate orchestration</button> : <button className="button primary" onClick={onClose}><Check size={14} /> Use preview</button>}
        </footer>
      </section>
    </div>
  );
}
