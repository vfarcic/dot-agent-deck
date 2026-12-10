/**
 * PRD #2662 — two requests a spoken command makes of the Settings sheet
 * before it is necessarily on screen: open on one section, and run the
 * Substrate connection check once that section shows a deck (the section's
 * own Test connection button makes the second one too, with the sheet open).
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

/** Ask the Settings sheet to show section `id`. */
export const requestSettingsSection = (id: string) => sections.request(id);
/** The Settings sheet's side of {@link requestSettingsSection}. */
export const onSettingsSection = (listener: Listener<string>) => sections.listen(listener);
/** Ask the Substrate section to run the connection check. */
export const requestSubstrateTest = () => substrateTests.request(true);
/** The Substrate section's side of {@link requestSubstrateTest}. */
export const onSubstrateTest = (listener: () => void) => substrateTests.listen(() => listener());
