/**
 * PRD #2662 MD1 — how Claude Code agents in Substrate sign in to Anthropic:
 * the daemon's `claude_sign_in` words. `api_key` uses the Secret
 * `anthropic_key_secret` names; `subscription` the token Secret
 * `claude_token_secret` names.
 */
export type ClaudeSignIn = "api_key" | "subscription";

/** The setting that holds the choice. */
export const SIGN_IN_KEY = "claude_sign_in";
/** Voice named no sign-in, or named both. */
export const SIGN_IN_NOT_HEARD = "I could not tell whether Claude Code should sign in with an API key or a subscription, so nothing was changed.";

/**
 * The sign-in a spoken phrase names: `subscription` for a subscription (a
 * plan, a setup token), `api_key` for an API key, and `undefined` when it
 * names neither or both. The words come from the transcript
 * (`command_text`), so they are matched as words, case-insensitively; the
 * daemon's own words (`api_key`, `subscription`) read as themselves.
 */
export function signInOf(words: string | undefined): ClaudeSignIn | undefined {
  const text = ` ${(words ?? "").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
  const subscription = /\s(subscription|subscriptions|plan|oauth)\s/.test(text) || text.includes(" setup token ") || text.includes(" set up token ");
  const apiKey = /\s(api|key|apikey)\s/.test(text);
  if (subscription === apiKey) return undefined;
  return subscription ? "subscription" : "api_key";
}
