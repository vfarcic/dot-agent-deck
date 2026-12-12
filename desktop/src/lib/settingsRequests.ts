/**
 * PRD #2662 — the requests a spoken command makes of the Settings sheet
 * before it is necessarily on screen: open on one section, run the
 * Substrate connection check once that section shows a deck (the section's
 * own Test connection button makes that one too, with the sheet open), and
 * (M4) save the `sleep_after` setting on the deck the section shows.
 *
 * A request made while nothing listens is kept until something does, so
 * "test the Substrate connection" said with the sheet closed opens it and the
 * check runs once the Substrate section has read its deck's settings. Each
 * request is delivered once.
 */

type Listener<T> = (value: T) => void;

function channel<T>() {
  let pending: { value: T } | undefined;
  const listeners = new Set<Listener<T>>();
  return {
    request(value: T) {
      if (listeners.size === 0) {
        pending = { value };
        return;
      }
      pending = undefined;
      for (const listener of listeners) listener(value);
    },
    /** Listen; a request kept while nothing listened is delivered now. */
    listen(listener: Listener<T>): () => void {
      listeners.add(listener);
      if (pending) {
        const { value } = pending;
        pending = undefined;
        listener(value);
      }
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

const sections = channel<string>();
const substrateTests = channel<true>();
const substrateSleeps = channel<string>();

/** Ask the Settings sheet to show section `id`. */
export const requestSettingsSection = (id: string) => sections.request(id);
/** The Settings sheet's side of {@link requestSettingsSection}. */
export const onSettingsSection = (listener: Listener<string>) => sections.listen(listener);
/** Ask the Substrate section to run the connection check. */
export const requestSubstrateTest = () => substrateTests.request(true);
/** The Substrate section's side of {@link requestSubstrateTest}. */
export const onSubstrateTest = (listener: () => void) => substrateTests.listen(() => listener());
/** PRD #2662 M4 — ask the Substrate section to save `sleep_after` as `value` (`5m`, `off`, …). */
export const requestSubstrateSleep = (value: string) => substrateSleeps.request(value);
/** The Substrate section's side of {@link requestSubstrateSleep}. */
export const onSubstrateSleep = (listener: (value: string) => void) => substrateSleeps.listen(listener);
