import { useMemo, useState, type ReactNode } from "react";
import { BellRing, Check, CircleHelp, Clock, Eye, FlaskConical, GitMerge, Package, Pause, Pin, Play, RefreshCw, Send, SquareTerminal, TriangleAlert, X, type LucideIcon } from "lucide-react";
import { GitMergeIcon, IssueClosedIcon, IssueOpenedIcon, QuestionIcon, type Icon } from "@primer/octicons-react";

import { cardStatusClass, cardStatusLabel } from "../lib/agentCards";
import { issueLabels, referenceView } from "../lib/agentCardsTree";
import { DISPLAY_LIMITS, displayText, displayTitle, domIdentity } from "../lib/displayText";
import { VOICE_ACTIONS } from "../lib/voiceActions";
import type { AgentCardCheckedRef, FleetDelivery, FleetDispatcher, FleetViews } from "../types";
import { IssueLabelChip } from "./AgentCard";
import { PullRequestBadge } from "./PullRequestBadge";

/*
 * PRD #2557 — the dashboard's Fleet view: per dispatcher, the line the deck
 * writes (who composed the view, when, whether it was asked and has not
 * answered) and the view the dispatcher composed, drawn with the app's own
 * components. The view is the dispatcher's A2UI messages exactly as it sent
 * them; this file only DRAWS them. It draws the catalog's components and
 * nothing else (an unknown type, or a child id that names nothing, draws
 * nothing), every string as text (never markup), and the deck's own facts
 * wherever a DeckRef or AgentRef names a pull request, issue, CI or agent.
 * Below the views the deck lists the agents that belong to no dispatcher,
 * with the Table view's rows, which the overview draws.
 */

/** The components a view may use: the catalog `dot-agent-deck fleet catalog` prints. */
export const FLEET_VIEW_COMPONENTS = [
  "Text", "Column", "Row", "List", "Card", "Divider", "Icon", "Stat", "Chip", "Progress", "Chart", "Board", "Lane", "Timeline",
  "DeckRef", "AgentRef", "ChoicePicker", "TextField", "PromptButton",
] as const;
const KNOWN = new Set<string>(FLEET_VIEW_COMPONENTS);

/** What a press of a view's control or Refresh does, bound by the overview to the deck it is on. */
export interface FleetDeckControls {
  /** Ask the dispatcher for a fresh view (Refresh). Answers why not, or `undefined`. */
  refresh: (dispatcherPaneId: string) => string | undefined;
  /**
   * Send a pressed control's exact text to its dispatcher, with what the user
   * chose or typed at each of its placeholders' paths (`values`): the deck
   * fills the button's text with them and sends only when that is `text`.
   * Answers why not, or `undefined`.
   */
  press: (dispatcher: FleetDispatcher, sourceComponentId: string, text: string, values: FleetControlValues) => Promise<string | undefined>;
}

/** What a control sends besides its text: the value at each placeholder's path. */
export type FleetControlValues = Record<string, string | string[]>;

/** The text of a PromptButton a view shows, as its dispatcher and component id name it: what voice presses by. */
export interface FleetControlOnScreen {
  dispatcher: FleetDispatcher;
  sourceComponentId: string;
  /** The finished text, placeholders filled; `undefined` while one is empty (the button is disabled). */
  text: string | undefined;
  /** The values that text was filled with, by path. */
  values: FleetControlValues;
}

/** A ChoicePicker a view shows: what voice picks options in. */
export interface FleetPickerOnScreen {
  dispatcher: FleetDispatcher;
  componentId: string;
  path: string;
  options: string[];
  multiple: boolean;
}

type Component = Record<string, unknown> & { id: string; component: string };

const ICONS: Record<string, LucideIcon> = {
  bell: BellRing, alert: TriangleAlert, check: Check, clock: Clock, merge: GitMerge, pause: Pause, question: CircleHelp,
  terminal: SquareTerminal, flask: FlaskConical, package: Package, eye: Eye, pin: Pin, play: Play, x: X,
};
const ISSUE_ICON: Record<string, Icon> = { open: IssueOpenedIcon, closed: IssueClosedIcon, merged: GitMergeIcon };
const TONES = new Set(["default", "muted", "info", "attention", "danger", "ok"]);
const VERDICT_WORDS: Record<string, { text: string; tone: string }> = {
  merged: { text: "merged", tone: "ok" },
  closed: { text: "closed", tone: "muted" },
  draft: { text: "draft", tone: "muted" },
  conflicts: { text: "conflicts with main", tone: "danger" },
  ci_failing: { text: "CI failing", tone: "danger" },
  changes_requested: { text: "changes requested", tone: "danger" },
  ci_running: { text: "CI running", tone: "info" },
  needs_person: { text: "needs a person", tone: "attention" },
  needs_review: { text: "needs review", tone: "attention" },
  ready_to_merge: { text: "ready to merge", tone: "ok" },
};
const MAIN_CI_WORDS: Record<string, { text: string; tone: string }> = {
  passing: { text: "passing", tone: "ok" },
  failing: { text: "failing", tone: "danger" },
  running: { text: "running", tone: "info" },
  none: { text: "no checks", tone: "muted" },
};
const DELIVERY_WORDS: Record<string, string> = {
  queued: "queued in the dispatcher's inbox",
  delivered: "delivered",
  uncertain: "delivery uncertain",
  not_delivered: "not delivered",
};

const str = (value: unknown): string => (typeof value === "string" ? value : typeof value === "number" || typeof value === "boolean" ? String(value) : "");
const ids = (value: unknown): string[] => (Array.isArray(value) ? value.filter((child): child is string => typeof child === "string") : []);
const tone = (value: unknown): string => `tone-${TONES.has(str(value)) ? str(value) : "default"}`;
const oneOf = (value: unknown, allowed: readonly string[], fallback: string): string => (allowed.includes(str(value)) ? str(value) : fallback);
/** A bounded run of the dispatcher's text. */
const words = (value: unknown, limit: number = DISPLAY_LIMITS.message): string => displayText(str(value), limit);

/** `HH:MM` on this machine's clock, 24-hour; empty for a time that cannot be read. */
export function fleetClock(iso: string | null | undefined): string {
  if (!iso) return "";
  const at = new Date(iso);
  return Number.isNaN(at.getTime()) ? "" : at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
}

/** "a, b and c", as a PromptButton fills a list into its text. */
function joined(value: unknown): string {
  const list = Array.isArray(value) ? value.map(str).filter((entry) => entry !== "") : str(value) === "" ? [] : [str(value)];
  return list.length <= 1 ? (list[0] ?? "") : `${list.slice(0, -1).join(", ")} and ${list[list.length - 1]}`;
}

/** A PromptButton's text with its `{/path}` placeholders filled, or `undefined` while one it needs is empty. */
export function fleetPromptText(template: string, values: ReadonlyMap<string, unknown>): string | undefined {
  let missing = false;
  const text = template.replace(/\{(\/[^}]*)\}/g, (_, path: string) => {
    const filled = joined(values.get(path));
    if (filled === "") missing = true;
    return filled;
  });
  return missing ? undefined : text;
}

/** The value at each of a PromptButton's placeholder paths, as the deck checks the text against them. */
export function fleetPromptValues(template: string, values: ReadonlyMap<string, unknown>): FleetControlValues {
  const out: FleetControlValues = {};
  for (const [, path] of template.matchAll(/\{(\/[^}]*)\}/g)) {
    const value = values.get(path);
    if (Array.isArray(value)) out[path] = value.map(str).filter((entry) => entry !== "");
    else if (str(value) !== "") out[path] = str(value);
  }
  return out;
}

/** The text a still-incomplete PromptButton shows: its placeholders as an ellipsis. */
function pendingText(template: string, values: ReadonlyMap<string, unknown>): string {
  return template.replace(/\{(\/[^}]*)\}/g, (_, path: string) => joined(values.get(path)) || "…");
}

/**
 * The parsed view: its components by id, its data model's starting values,
 * and the one parent each component is drawn under.
 */
interface ParsedView {
  byId: Map<string, Component>;
  data: Map<string, unknown>;
  /**
   * The parent each component is drawn under: its first parent on a walk from
   * `root`. A view is a tree and the deck refuses one that is not, but the
   * drawing does not rely on that: a component a second parent also names is
   * drawn only under the first, so shared children cannot multiply into more
   * drawn components than the view holds.
   */
  parentOf: Map<string, string>;
}

/** Read a dispatcher's messages; a message or component this build does not know adds nothing. */
export function parseFleetView(messages: readonly unknown[] | undefined): ParsedView {
  const byId = new Map<string, Component>();
  const data = new Map<string, unknown>();
  for (const message of messages ?? []) {
    if (typeof message !== "object" || message === null) continue;
    const record = message as Record<string, unknown>;
    const update = record.updateComponents as { components?: unknown } | undefined;
    if (update && Array.isArray(update.components)) {
      for (const component of update.components) {
        if (typeof component !== "object" || component === null) continue;
        const node = component as Record<string, unknown>;
        if (typeof node.id === "string" && typeof node.component === "string" && KNOWN.has(node.component)) byId.set(node.id, node as Component);
      }
    }
    const model = record.updateDataModel as { path?: unknown; value?: unknown } | undefined;
    if (model && typeof model.path === "string") data.set(model.path, model.value);
  }
  const parentOf = new Map<string, string>();
  const queue = byId.has("root") ? ["root"] : [];
  for (let at = 0; at < queue.length; at++) {
    const id = queue[at];
    for (const child of ids(byId.get(id)?.children)) {
      if (child === "root" || parentOf.has(child) || !byId.has(child)) continue;
      parentOf.set(child, id);
      queue.push(child);
    }
  }
  return { byId, data, parentOf };
}

/** The children `node` draws: those whose one drawn parent it is. */
function drawnChildren(view: ParsedView, node: Component): string[] {
  return ids(node.children).filter((child) => view.parentOf.get(child) === node.id);
}

/** Every PromptButton a parsed view draws, reachable from its root, in the order it draws them. */
function promptButtons(view: ParsedView): Component[] {
  const found: Component[] = [];
  const seen = new Set<string>();
  const walk = (id: string) => {
    const node = view.byId.get(id);
    if (!node || seen.has(id)) return;
    seen.add(id);
    if (node.component === "PromptButton") found.push(node);
    for (const child of drawnChildren(view, node)) walk(child);
  };
  walk("root");
  return found;
}

/** Every ChoicePicker a parsed view draws, in the order it draws them. */
function choicePickers(view: ParsedView): Component[] {
  const found: Component[] = [];
  const walk = (id: string) => {
    const node = view.byId.get(id);
    if (!node) return;
    if (node.component === "ChoicePicker") found.push(node);
    for (const child of drawnChildren(view, node)) walk(child);
  };
  walk("root");
  return found;
}

/**
 * The controls the Fleet view shows across `dispatchers`, with the text each
 * would send given what the user picked (`values`, by dispatcher pane and
 * path). Voice's "press" matches its words against these.
 */
export function fleetControlsOnScreen(dispatchers: readonly FleetDispatcher[], values: (dispatcherPaneId: string) => ReadonlyMap<string, unknown> | undefined): FleetControlOnScreen[] {
  return dispatchers.flatMap((dispatcher) => {
    const view = parseFleetView(dispatcher.view?.messages);
    const picked = new Map(view.data);
    for (const [path, value] of values(dispatcher.dispatcherPaneId) ?? []) picked.set(path, value);
    return promptButtons(view).map((button) => ({ dispatcher, sourceComponentId: button.id, text: fleetPromptText(str(button.text), picked), values: fleetPromptValues(str(button.text), picked) }));
  });
}

/** The ChoicePickers the Fleet view shows across `dispatchers`. Voice's "pick" matches its words against their options. */
export function fleetPickersOnScreen(dispatchers: readonly FleetDispatcher[]): FleetPickerOnScreen[] {
  return dispatchers.flatMap((dispatcher) => choicePickers(parseFleetView(dispatcher.view?.messages)).map((node) => ({
    dispatcher,
    componentId: node.id,
    path: str(node.path),
    options: ids(node.options),
    multiple: node.multiple === true,
  })));
}

/** Words as voice compares them: case, punctuation and spacing aside. */
function comparableWords(text: string): string {
  return text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

/** What a spoken pick resolves to: the picker, and the options named in it. */
export type FleetPick = { picker: FleetPickerOnScreen; options: string[] } | { refused: string };

/**
 * Resolve the words of a spoken pick ("merge", "alpha and beta") against the
 * pickers on screen. Each named option must be offered by ONE picker, the same
 * for all of them; the words as a whole are tried first, so an option whose
 * own text has "and" in it is still picked whole. Refused, with what to say,
 * when no picker offers them, more than one does, or a single-choice picker
 * is given several.
 */
export function resolveFleetPick(pickers: readonly FleetPickerOnScreen[], spoken: string): FleetPick {
  const shown = displayText(spoken, DISPLAY_LIMITS.name);
  const whole = comparableWords(spoken);
  if (whole === "") return { refused: "Say which option to pick, such as “pick merge”." };
  const matchIn = (picker: FleetPickerOnScreen, words: string): string | undefined => {
    const exact = picker.options.filter((option) => comparableWords(option) === words);
    if (exact.length === 1) return exact[0];
    const partial = picker.options.filter((option) => comparableWords(option).includes(words));
    return exact.length === 0 && partial.length === 1 ? partial[0] : undefined;
  };
  const parts = whole.split(/\s*(?:\band\b|,)\s*/).map((part) => part.trim()).filter((part) => part !== "");
  const tries = [[whole], ...(parts.length > 1 ? [parts] : [])];
  for (const named of tries) {
    const found = pickers.flatMap((picker) => {
      const options = named.map((words) => matchIn(picker, words));
      return options.every((option): option is string => option !== undefined) ? [{ picker, options: [...new Set(options)] }] : [];
    });
    if (found.length > 1) return { refused: `${found.length} choices on the Fleet view offer “${shown}”, so nothing was picked. Pick it with the mouse or keyboard.` };
    const [match] = found;
    if (!match) continue;
    if (!match.picker.multiple && match.options.length > 1) return { refused: `That choice takes one option, so nothing was picked. Say one of ${match.options.join(" or ")}.` };
    return match;
  }
  return { refused: `No choice on the Fleet view offers “${shown}”, so nothing was picked.` };
}

/** Text as the catalog allows it: backticked spans as code, nothing else as markup. */
function Prose({ text }: { text: string }) {
  const parts = text.split("`");
  return <>{parts.map((part, at) => (at % 2 === 1 && at < parts.length - 1 ? <code key={at}>{part}</code> : <span key={at}>{at % 2 === 1 ? `\`${part}` : part}</span>))}</>;
}

/** A checked fact as the deck's cards read it, so a fact draws with the cards' own badges. */
function asCardRef(id: string, fact: Record<string, unknown>): AgentCardCheckedRef {
  const result = (typeof fact.result === "object" && fact.result !== null ? fact.result : {}) as Record<string, unknown>;
  return {
    field: id,
    kind: str(fact.kind),
    claim: str(fact.claim) || (typeof fact.number === "number" ? `#${fact.number}` : id),
    ...(typeof fact.repo === "string" ? { repo: fact.repo } : {}),
    ...(typeof fact.number === "number" ? { number: fact.number } : {}),
    ...(typeof fact.url === "string" ? { url: fact.url } : {}),
    result: { ...result, ...(typeof result.checkedAt === "string" ? { checked_at: result.checkedAt } : {}) },
  } as unknown as AgentCardCheckedRef;
}

/** The deck's own fact for a pull request or issue a DeckRef names, with its verdict. */
function ReferenceFact({ id, node, fact }: { id: string; node: Component; fact: Record<string, unknown> | undefined }) {
  const kind = str(node.kind) === "issue" ? "issue" : "pull_request";
  const number = typeof node.number === "number" ? node.number : undefined;
  const detail = oneOf(node.detail, ["badge", "status", "full"], "full");
  if (!fact) return <span className="fleet-ref-text">{number !== undefined ? `#${number}` : ""} · checking…</span>;
  const ref = asCardRef(id, fact);
  const view = referenceView(ref);
  const result = ref.result as Record<string, unknown>;
  let badge: ReactNode;
  if ((view.status === "checked" || view.status === "stale") && "pullRequest" in view) {
    badge = <PullRequestBadge pullRequest={view.pullRequest} />;
  } else if ((view.status === "checked" || view.status === "stale") && "number" in view) {
    const StateIcon = ISSUE_ICON[view.state] ?? QuestionIcon;
    badge = <span className={`pr-badge issue-badge issue-state-${domIdentity(view.state)}`} role="img" aria-label={`Issue #${view.number}: ${view.state}`}><StateIcon className="pr-badge-state" size={11} aria-hidden="true" /><span className="pr-badge-number">#{view.number}</span></span>;
  } else {
    return <span className="fleet-ref-text" title={displayTitle(view.title)}>{"text" in view ? displayText(view.text, DISPLAY_LIMITS.name) : ""}</span>;
  }
  const verdict = kind === "pull_request" ? VERDICT_WORDS[str(result.verdict)] : { text: str(result.state), tone: str(result.state) === "open" ? "info" : "muted" };
  const labels = detail === "badge" ? [] : issueLabels(ref);
  const review = str(result.review).replace(/_/g, " ");
  return (
    <>
      {badge}
      {detail !== "badge" && verdict && verdict.text !== "" && <span className={`fleet-chip ${tone(verdict.tone)}`}>{verdict.text}</span>}
      {detail === "full" && kind === "pull_request" && review !== "" && <small className="fleet-ref-words">{review}</small>}
      {labels.map((label, at) => <IssueLabelChip key={`${label.name}-${at}`} label={label} testId="fleet-view-ref-label" />)}
      {view.status === "stale" && <small className="fleet-ref-words">may be out of date</small>}
    </>
  );
}

/** The deck's own fact for `main`'s CI. */
function MainCiFact({ fact }: { fact: Record<string, unknown> | undefined }) {
  const result = (fact?.result ?? {}) as Record<string, unknown>;
  const repo = str(fact?.repo);
  if (str(result.status) !== "checked") {
    const why = str(result.status) === "unavailable" ? str(result.reason).replace(/_/g, " ") || "not checked" : "checking…";
    return <span className="fleet-ref-text">main CI{repo ? ` (${displayText(repo, DISPLAY_LIMITS.name)})` : ""} · {why}</span>;
  }
  const state = MAIN_CI_WORDS[str(result.state)] ?? { text: str(result.state) || "unknown", tone: "muted" };
  return (
    <>
      <span className="fleet-ref-text">{displayText(str(result.branch) || "main", DISPLAY_LIMITS.name)} CI</span>
      <span className={`fleet-chip ${tone(state.tone)}`}>{state.text}</span>
      {result.stale === true && <small className="fleet-ref-words">may be out of date</small>}
    </>
  );
}

interface DrawContext {
  dispatcher: FleetDispatcher;
  view: ParsedView;
  values: ReadonlyMap<string, unknown>;
  setValue: (path: string, value: unknown) => void;
  controls: FleetDeckControls;
  pressed: Readonly<Record<string, string>>;
  onPressed: (sourceComponentId: string, refusal: string | undefined) => void;
}

/** The latest delivery of the text a control sent. */
function latestDelivery(deliveries: readonly FleetDelivery[], sourceComponentId: string): FleetDelivery | undefined {
  return [...deliveries].reverse().find((delivery) => delivery.sourceComponentId === sourceComponentId);
}

function DeliveryLine({ delivery }: { delivery: FleetDelivery }) {
  const state = DELIVERY_WORDS[delivery.state] ?? delivery.state.replace(/_/g, " ");
  return (
    <div className={`fleet-delivery is-${domIdentity(delivery.state)}`} role="status" data-testid={`fleet-view-delivery-${delivery.sourceComponentId}`} title={delivery.detail ? displayTitle(delivery.detail) : undefined}>
      <span className="fleet-delivery-state">Sent {fleetClock(delivery.sentAt)} · {state}:</span>
      <span className="fleet-delivery-text">{delivery.text}</span>
    </div>
  );
}

function PromptButton({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const template = str(node.text);
  const text = fleetPromptText(template, ctx.values);
  const delivery = latestDelivery(ctx.dispatcher.deliveries, node.id);
  const refusal = ctx.pressed[node.id];
  const press = async () => {
    const why = await ctx.controls.press(ctx.dispatcher, node.id, text ?? "", fleetPromptValues(template, ctx.values));
    ctx.onPressed(node.id, why);
    return why;
  };
  return (
    <div className="fleet-prompt">
      <button
        type="button"
        className={`button ${node.primary === true ? "primary" : "secondary"} compact fleet-prompt-button`}
        disabled={text === undefined}
        /* The name a browser computes from the text, whitespace collapsed; the button itself shows the text exactly, line breaks included. */
        aria-label={(text ?? pendingText(template, ctx.values)).replace(/\s+/g, " ").trim()}
        title={text === undefined ? "Choose or type what this needs first; the button then shows exactly the text it sends." : `Sends exactly this text to ${words(node.agent, DISPLAY_LIMITS.name) || "the dispatcher"}`}
        onClick={() => VOICE_ACTIONS.pressFleetControl.run({ pressFleetControl: press }, { text })}
      >{text ?? pendingText(template, ctx.values)}</button>
      {refusal !== undefined && <div className="fleet-delivery is-not_delivered" role="alert">{refusal}</div>}
      {delivery && <DeliveryLine delivery={delivery} />}
    </div>
  );
}

function ChoicePicker({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const path = str(node.path);
  const options = ids(node.options);
  const multiple = node.multiple === true;
  const display = oneOf(node.display, ["checkboxes", "chips", "dropdown"], multiple ? "checkboxes" : "dropdown");
  const current = ctx.values.get(path);
  const chosen = new Set(Array.isArray(current) ? current.map(str) : str(current) === "" ? [] : [str(current)]);
  const label = node.label === undefined ? undefined : words(node.label, DISPLAY_LIMITS.name);
  const pick = (option: string) => {
    if (!multiple) return chosen.has(option) ? "" : option;
    const next = new Set(chosen);
    if (next.has(option)) next.delete(option);
    else next.add(option);
    return options.filter((candidate) => next.has(candidate));
  };
  if (display === "dropdown" && !multiple) {
    return (
      <label className="fleet-field">
        {label !== undefined && <span className="fleet-input-label">{label}</span>}
        <select className="fleet-select" value={[...chosen][0] ?? ""} onChange={(event) => VOICE_ACTIONS.pickFleetChoice.run({ pickFleetChoice: () => ctx.setValue(path, event.target.value) }, { text: event.target.value })}>
          <option value="" disabled>Choose…</option>
          {options.map((option) => <option key={option} value={option}>{words(option, DISPLAY_LIMITS.name)}</option>)}
        </select>
      </label>
    );
  }
  if (display === "chips") {
    return (
      <div className="fleet-picker is-chips" role="group" aria-label={label}>
        {label !== undefined && <span className="fleet-input-label" aria-hidden="true">{label}</span>}
        {options.map((option) => (
          <button key={option} type="button" className={`fleet-choice-chip${chosen.has(option) ? " is-chosen" : ""}`} aria-pressed={chosen.has(option)} onClick={() => VOICE_ACTIONS.pickFleetChoice.run({ pickFleetChoice: () => ctx.setValue(path, pick(option)) }, { text: option })}>
            {chosen.has(option) && <Check size={11} aria-hidden="true" />}<span>{words(option, DISPLAY_LIMITS.name)}</span>
          </button>
        ))}
      </div>
    );
  }
  return (
    <fieldset className="fleet-picker is-checkboxes">
      {label !== undefined && <legend className="fleet-input-label">{label}</legend>}
      {options.map((option) => (
        <label key={option} className="fleet-check">
          <input type={multiple ? "checkbox" : "radio"} name={`${ctx.dispatcher.dispatcherPaneId}:${path}`} checked={chosen.has(option)} onChange={() => VOICE_ACTIONS.pickFleetChoice.run({ pickFleetChoice: () => ctx.setValue(path, pick(option)) }, { text: option })} />
          <span>{words(option, DISPLAY_LIMITS.name)}</span>
        </label>
      ))}
    </fieldset>
  );
}

function TextField({ node, ctx }: { node: Component; ctx: DrawContext }) {
  const path = str(node.path);
  const value = str(ctx.values.get(path));
  const placeholder = node.placeholder === undefined ? undefined : words(node.placeholder, DISPLAY_LIMITS.name);
  return (
    <label className="fleet-field">
      {node.label !== undefined && <span className="fleet-input-label">{words(node.label, DISPLAY_LIMITS.name)}</span>}
      {node.multiline === true
        ? <textarea className="fleet-text" rows={3} placeholder={placeholder} value={value} onChange={(event) => ctx.setValue(path, event.target.value)} />
        : <input className="fleet-text" placeholder={placeholder} value={value} onChange={(event) => ctx.setValue(path, event.target.value)} />}
    </label>
  );
}

function Node({ id, ctx, seen }: { id: string; ctx: DrawContext; seen: ReadonlySet<string> }): ReactNode {
  const node = ctx.view.byId.get(id);
  if (!node || seen.has(id)) return null;
  const path = new Set(seen).add(id);
  const children = (list: string[]) => list.map((child) => <Node key={child} id={child} ctx={ctx} seen={path} />);
  /* Only the children this node is the drawn parent of (`ParsedView.parentOf`). */
  const kids = drawnChildren(ctx.view, node);
  const gap = `gap-${oneOf(node.gap, ["s", "m", "l"], "m")}`;
  const facts = ctx.dispatcher.checkedRefs as Record<string, Record<string, unknown> | undefined>;
  switch (node.component) {
    case "Text": {
      const variant = oneOf(node.variant, ["h1", "h2", "h3", "body", "caption", "quote"], "body");
      const Tag = variant === "h1" || variant === "h2" || variant === "h3" ? variant : variant === "quote" ? "blockquote" : "p";
      return <Tag className={`fleet-text-run v-${variant} ${tone(node.tone)}`}><Prose text={words(node.text)} /></Tag>;
    }
    case "Column": return <div className={`fleet-column ${gap}`}>{children(kids)}</div>;
    case "Row":
      return (
        <div className={`fleet-row ${gap} align-${oneOf(node.align, ["start", "center", "end"], "center")}${node.wrap === false ? " no-wrap" : ""}`}>
          {kids.map((child) => {
            const weight = Number(ctx.view.byId.get(child)?.weight);
            return <div key={child} className="fleet-cell" style={weight > 0 ? { flex: `${weight} 1 0`, minWidth: 0 } : undefined}><Node id={child} ctx={ctx} seen={path} /></div>;
          })}
        </div>
      );
    case "List":
      return <div className={`fleet-list dir-${oneOf(node.direction, ["vertical", "horizontal"], "vertical")}`}>{kids.map((child) => <div key={child} className="fleet-list-item"><Node id={child} ctx={ctx} seen={path} /></div>)}</div>;
    case "Card": return <section className={`fleet-card ${tone(node.tone)}`}>{children(kids)}</section>;
    case "Divider": return <hr className="fleet-divider" />;
    case "Icon": {
      const name = str(node.name);
      const Glyph = ICONS[name] ?? CircleHelp;
      return <Glyph size={14} className={`fleet-icon icon-${domIdentity(name)}`} aria-hidden="true" />;
    }
    case "Stat": return <div className={`fleet-stat ${tone(node.tone)}`}><strong>{words(node.value, DISPLAY_LIMITS.name)}</strong><span>{words(node.label, DISPLAY_LIMITS.name)}</span></div>;
    case "Chip": return <span className={`fleet-chip ${tone(node.tone)}`}>{words(node.text, DISPLAY_LIMITS.name)}</span>;
    case "Progress": {
      const max = Number(node.max) > 0 ? Number(node.max) : 1;
      const value = Math.max(0, Math.min(max, Number(node.value) || 0));
      return (
        <div className={`fleet-progress ${tone(node.tone)}`}>
          <div className="fleet-progress-head"><span>{words(node.label, DISPLAY_LIMITS.name)}</span><small>{value} of {max}</small></div>
          <div className="fleet-progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={max} aria-valuenow={value} aria-label={words(node.label, DISPLAY_LIMITS.name) || undefined}><i style={{ width: `${(value / max) * 100}%` }} /></div>
        </div>
      );
    }
    case "Chart": {
      const data = (Array.isArray(node.data) ? node.data : []).filter((row): row is Record<string, unknown> => typeof row === "object" && row !== null);
      const title = node.title === undefined ? undefined : words(node.title, DISPLAY_LIMITS.name);
      if (str(node.kind) === "donut") {
        const total = data.reduce((sum, row) => sum + Math.max(0, Number(row.value) || 0), 0) || 1;
        let offset = 0;
        return (
          <figure className="fleet-chart is-donut">
            {title !== undefined && <figcaption>{title}</figcaption>}
            <div className="fleet-donut-body">
              <svg viewBox="0 0 42 42" width="112" height="112" aria-hidden="true">
                <circle className="fleet-donut-track" cx="21" cy="21" r="15.9155" />
                {data.map((row, at) => {
                  const share = (Math.max(0, Number(row.value) || 0) / total) * 100;
                  const arc = <circle key={at} className={`fleet-donut-arc ${tone(row.tone)}`} cx="21" cy="21" r="15.9155" strokeDasharray={`${share} ${100 - share}`} strokeDashoffset={25 - offset} />;
                  offset += share;
                  return arc;
                })}
              </svg>
              <ul>{data.map((row, at) => <li key={at}><i className={`fleet-dot ${tone(row.tone)}`} />{words(row.label, DISPLAY_LIMITS.name)} <strong>{words(row.value, DISPLAY_LIMITS.name)}</strong></li>)}</ul>
            </div>
          </figure>
        );
      }
      const top = Math.max(1, ...data.map((row) => Number(row.value) || 0));
      return (
        <figure className="fleet-chart is-bar">
          {title !== undefined && <figcaption>{title}</figcaption>}
          {data.map((row, at) => (
            <div key={at} className="fleet-bar-row">
              <span className="fleet-bar-label">{words(row.label, DISPLAY_LIMITS.name)}</span>
              <span className="fleet-bar-track"><i className={tone(row.tone)} style={{ width: `${(Math.max(0, Number(row.value) || 0) / top) * 100}%` }} /></span>
              <strong>{words(row.value, DISPLAY_LIMITS.name)}</strong>
            </div>
          ))}
        </figure>
      );
    }
    case "Board": {
      const lanes = kids.filter((child) => ctx.view.byId.get(child)?.component === "Lane");
      return <div className="fleet-board" style={{ gridTemplateColumns: `repeat(${Math.max(1, lanes.length)}, minmax(0, 1fr))` }}>{children(lanes)}</div>;
    }
    case "Lane":
      return (
        <section className={`fleet-lane ${tone(node.tone)}`}>
          <header><span>{words(node.title, DISPLAY_LIMITS.name)}</span><b>{kids.length}</b></header>
          <div className="fleet-lane-body">{children(kids)}</div>
        </section>
      );
    case "Timeline": {
      const items = (Array.isArray(node.items) ? node.items : []).filter((item): item is Record<string, unknown> => typeof item === "object" && item !== null);
      return <ol className="fleet-timeline">{items.map((item, at) => <li key={at}><i className={`fleet-dot ${tone(item.tone)}`} /><time>{words(item.time, DISPLAY_LIMITS.name)}</time><span><Prose text={words(item.text)} /></span></li>)}</ol>;
    }
    case "DeckRef":
      return (
        <span className="fleet-ref" data-testid={`fleet-view-ref-${node.id}`}>
          {str(node.kind) === "main-ci" ? <MainCiFact fact={facts[node.id]} /> : <ReferenceFact id={node.id} node={node} fact={facts[node.id]} />}
        </span>
      );
    case "AgentRef": {
      const fact = facts[node.id];
      const status = str(fact?.status);
      return (
        <span className="fleet-agent" data-testid={`fleet-view-ref-${node.id}`}>
          <strong>{words(node.agent, DISPLAY_LIMITS.name)}</strong>
          {fact === undefined
            ? <small className="fleet-ref-words">checking…</small>
            : status === "not_found"
              ? <span className="fleet-chip tone-muted">not on this daemon</span>
              : <span className={`status-label ${cardStatusClass(status)}`}>{cardStatusLabel(status)}</span>}
        </span>
      );
    }
    case "ChoicePicker": return <ChoicePicker node={node} ctx={ctx} />;
    case "TextField": return <TextField node={node} ctx={ctx} />;
    case "PromptButton": return <PromptButton node={node} ctx={ctx} />;
    default: return null;
  }
}

/** The line the deck writes above a dispatcher's view: who, when, asked, not answering, and Refresh. */
function DeckLine({ dispatcher, controls }: { dispatcher: FleetDispatcher; controls: FleetDeckControls }) {
  const composed = fleetClock(dispatcher.view?.composedAt);
  const asked = fleetClock(dispatcher.askedAt);
  const name = displayText(dispatcher.name, DISPLAY_LIMITS.name) || "dispatcher";
  return (
    <header className="fleet-deck-line" data-testid="fleet-view-header">
      <strong className="fleet-deck-line-name">{name}</strong>
      <span className={`status-label ${cardStatusClass(dispatcher.status)}`}>{cardStatusLabel(dispatcher.status)}</span>
      {composed !== "" ? <span className="fleet-deck-line-when">composed {composed}</span> : <span className="fleet-deck-line-when">no view yet</span>}
      {asked !== "" && <span className="fleet-deck-line-when">asked {asked}</span>}
      {dispatcher.notAnswering && <span className="fleet-chip tone-attention fleet-not-answering" title="Asked for a fresh view and has not sent one within 5 minutes. Its last view and its buttons stay usable.">not answering</span>}
      <button
        type="button"
        className="button secondary compact fleet-refresh"
        aria-label="Refresh"
        title={`Ask ${name} for a fresh view now`}
        onClick={() => VOICE_ACTIONS.refreshFleetView.run({ refreshFleetView: () => controls.refresh(dispatcher.dispatcherPaneId) }, { dispatcherPaneId: dispatcher.dispatcherPaneId })}
      ><RefreshCw size={13} aria-hidden="true" /><span>Refresh</span></button>
    </header>
  );
}

/** One dispatcher: the deck's line, then the view it composed. */
function DispatcherView({ dispatcher, controls, values, setValue }: { dispatcher: FleetDispatcher; controls: FleetDeckControls; values: ReadonlyMap<string, unknown>; setValue: (path: string, value: unknown) => void }) {
  const view = useMemo(() => parseFleetView(dispatcher.view?.messages), [dispatcher.view?.messages]);
  const [pressed, setPressed] = useState<Readonly<Record<string, string>>>({});
  const merged = useMemo(() => {
    const next = new Map(view.data);
    for (const [path, value] of values) next.set(path, value);
    return next;
  }, [values, view.data]);
  const ctx: DrawContext = {
    dispatcher,
    view,
    values: merged,
    setValue,
    controls,
    pressed,
    onPressed: (sourceComponentId, refusal) => setPressed((current) => {
      const { [sourceComponentId]: _previous, ...rest } = current;
      return refusal === undefined ? rest : { ...rest, [sourceComponentId]: refusal };
    }),
  };
  /* A control's delivery is drawn under its button; one whose button the
     current view no longer has is listed after the view. */
  const drawn = new Set(promptButtons(view).map((button) => button.id));
  const orphaned = [...new Map(dispatcher.deliveries.filter((delivery) => !drawn.has(delivery.sourceComponentId)).map((delivery) => [delivery.sourceComponentId, delivery])).values()];
  return (
    <article className="fleet-dispatcher" data-testid={`fleet-view-dispatcher-${dispatcher.dispatcherPaneId}`} aria-label={`Fleet view of ${displayText(dispatcher.name, DISPLAY_LIMITS.name) || "the dispatcher"}`}>
      <DeckLine dispatcher={dispatcher} controls={controls} />
      {dispatcher.view
        ? <div className="fleet-surface"><Node id="root" ctx={ctx} seen={new Set()} /></div>
        : <p className="fleet-empty">This dispatcher has not sent a view yet. Opening Fleet asked it for one; it shows here when it arrives.</p>}
      {orphaned.length > 0 && <div className="fleet-sent">{orphaned.map((delivery) => <DeliveryLine key={delivery.requestId} delivery={delivery} />)}</div>}
    </article>
  );
}

/**
 * One deck's Fleet: each dispatcher's view, one below the other, then the
 * agents that belong to no dispatcher (`unowned`, the overview's Table rows).
 * `values` are what the user picked or typed in each dispatcher's inputs, by
 * dispatcher pane and path, kept by the overview so voice presses the text the
 * screen shows.
 */
export function FleetDeckBody({ views, unowned, controls, values, setValue }: {
  views: FleetViews;
  unowned: ReactNode;
  controls: FleetDeckControls;
  values: (dispatcherPaneId: string) => ReadonlyMap<string, unknown>;
  setValue: (dispatcherPaneId: string, path: string, value: unknown) => void;
}) {
  return (
    <div className="fleet-view" data-testid="fleet-view">
      {views.dispatchers.length === 0 && (
        <p className="fleet-empty" data-testid="fleet-view-no-dispatcher">Nothing composes a view on this daemon: no dispatcher runs here. Start a dispatcher pane to get one.</p>
      )}
      {views.dispatchers.map((dispatcher) => (
        <DispatcherView
          key={`${dispatcher.dispatcherPaneId}\u0000${dispatcher.agentId}\u0000${dispatcher.view?.revision ?? 0}`}
          dispatcher={dispatcher}
          controls={controls}
          values={values(dispatcher.dispatcherPaneId)}
          setValue={(path, value) => setValue(dispatcher.dispatcherPaneId, path, value)}
        />
      ))}
      {unowned !== null && unowned !== undefined && unowned !== false && (
        <section className="fleet-unowned" data-testid="fleet-view-unowned" aria-label="Agents with no dispatcher">
          <h3 className="section-kicker">Agents with no dispatcher</h3>
          {unowned}
        </section>
      )}
    </div>
  );
}
