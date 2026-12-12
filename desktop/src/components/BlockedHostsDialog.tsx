import { useEffect, useState } from "react";
import { ShieldAlert } from "lucide-react";

import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import type { BlockedHost, BlockedHostTarget } from "../types";
import { VOICE_ACTIONS, type VoiceActionContext } from "../lib/voiceActions";

/** PRD #2662 M5a — the words both clients use (the TUI's `ui_blocked.rs`). */
export const ALLOW_AGENT = "Allow for this agent";
export const ALLOW_DECK = "Allow on this deck";
export const ROLE_HINT = "To allow it for the role, add it to the role's network in .dot-agent-deck.toml.";
export const NOTHING_BLOCKED = "Nothing this agent looked up was blocked.";

/**
 * The sentence after an allow that did not simply succeed, as the TUI's list
 * words it (`refused_words`). The deck's own sentence about the host stands
 * alone: it may say the host is still being allowed, or was added to the deck's
 * network and missed an agent, which "was not allowed" would contradict.
 */
export function refusedWords(host: string, why: string): string {
  return why.startsWith(`${host} `) ? why : `${host} was not allowed: ${why}`;
}

/** How long ago `last` (Unix seconds) was, as the TUI's list words it. */
export function ago(last: number, now: number): string {
  const secs = Math.max(0, Math.floor(now - last));
  if (secs < 60) return `${secs}s ago`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86_400) return `${Math.floor(secs / 3600)}h ago`;
  return `${Math.floor(secs / 86_400)}d ago`;
}

/** One host's row text, as the TUI's list words it. */
export function blockedRow(host: BlockedHost, now: number): string {
  return `${host.host}  ${host.count === 1 ? "1 time" : `${host.count} times`}, last ${ago(host.last, now)}`;
}

/**
 * PRD #2662 M5a — the hosts the network of agent `target` refused, with the
 * TUI's two allows (`b` there). Each button dispatches through the voice
 * action registry (CLAUDE.md rule 23): Allow for this agent is
 * `allow_blocked_host`'s entry, Allow on this deck and Close have written
 * `no_voice` reasons. A host that was allowed leaves the list when the deck
 * reports it, so the list reads the agent's hosts as the app last listed them.
 */
export function BlockedHostsDialog({ name, target, hosts, note, voice, status, onClose }: {
  name: string;
  target: BlockedHostTarget;
  hosts: readonly BlockedHost[];
  /** Audit A12-1, A12-2: what the deck could not put in force for the agent's network. */
  note?: string;
  voice: Pick<VoiceActionContext, "allowBlockedHost" | "allowBlockedHostOnDeck" | "closeBlockedHosts">;
  /** What the last allow came to: a sentence, and whether it failed. */
  status?: { text: string; failed: boolean; pending?: boolean };
  onClose: () => void;
}) {
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog, onClose);
  /* Qodo 4896924963: the pick is a host, not a row, since the list is sorted
     by the latest refusal and moves under the pointer. A host that leaves the
     list takes its pick with it, as in the TUI's list, so the buttons wait for
     a new one. */
  const [selected, setSelected] = useState<string | undefined>(() => hosts[0]?.host);
  const chosen = hosts.find((host) => host.host === selected);
  const gone = selected !== undefined && chosen === undefined;
  useEffect(() => { if (gone) setSelected(undefined); }, [gone]);
  const now = Date.now() / 1000;
  const busy = status?.pending === true;
  return <div className="dialog-backdrop" role="presentation">
    <section
      ref={ref}
      tabIndex={-1}
      className="confirm-dialog blocked-hosts-dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="blocked-hosts-title"
      data-testid="blocked-hosts-dialog"
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="star-icon"><ShieldAlert size={20} /></div>
      <h2 id="blocked-hosts-title">Blocked hosts — {name}</h2>
      {note && <p className="blocked-hosts-note" role="note" data-testid="blocked-hosts-note">{note}</p>}
      {hosts.length === 0 && <p data-testid="blocked-hosts-none">{NOTHING_BLOCKED}</p>}
      {hosts.length > 0 && <ul className="blocked-hosts-list" role="listbox" aria-label="Blocked hosts">
        {hosts.map((host) => <li key={host.host}>
          <label>
            <input type="radio" name="blocked-host" checked={chosen?.host === host.host} onChange={() => setSelected(host.host)} data-testid={`blocked-host-${host.host}`} />
            {" "}{blockedRow(host, now)}
          </label>
        </li>)}
      </ul>}
      <p className="blocked-hosts-hint">{ROLE_HINT}</p>
      {status && <p className={status.failed ? "blocked-hosts-status failed" : "blocked-hosts-status"} role="status" data-testid="blocked-hosts-status">{status.text}</p>}
      <div>
        <button className="button secondary" data-testid="blocked-hosts-close" onClick={() => VOICE_ACTIONS.closeBlockedHosts.run(voice)}>Close</button>
        <button className="button secondary" data-testid="blocked-hosts-allow-deck" disabled={!chosen || busy} onClick={() => VOICE_ACTIONS.allowBlockedHostOnDeck.run(voice, { ...target, host: chosen!.host })}>{ALLOW_DECK}</button>
        <button className="button primary" data-testid="blocked-hosts-allow-agent" disabled={!chosen || busy} onClick={() => VOICE_ACTIONS.allowBlockedHost.run(voice, { ...target, host: chosen!.host })}>{ALLOW_AGENT}</button>
      </div>
    </section>
  </div>;
}
