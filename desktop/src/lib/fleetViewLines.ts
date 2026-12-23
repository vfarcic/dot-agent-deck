/*
 * PRD #2737 — which line the deck adds under a Fleet press or message, by the view its dispatcher has: a page is updated
 * by section, anything else is sent whole. The same choice as the daemon's (`ViewLine` in `src/fleet_view_store.rs`), read
 * from the view's own messages, so the line shown under the message box is the one that goes out. A page the deck says has
 * no element a section update could replace (`pageSections: false`, from the deck's own rule) is sent whole too; a deck
 * that predates the flag sends none, and its page keeps the section lines it adds.
 */
import { FLEET_PAGE_COMPONENT } from "./fleetPage";
import { FLEET_MESSAGE_VIEW_LINE, FLEET_MESSAGE_WHOLE_VIEW_LINE, FLEET_PRESS_VIEW_LINE, FLEET_PRESS_WHOLE_VIEW_LINE } from "./typedDelivery";

/** The parts of a view the user can press or type into, besides a page. */
const OTHER_CONTROLS = new Set(["PromptButton", "TextField"]);

const recordOf = (value: unknown): Record<string, unknown> => (typeof value === "object" && value !== null ? value as Record<string, unknown> : {});

/** Every component of a view's messages. */
function componentsOf(messages: unknown): Record<string, unknown>[] {
  if (!Array.isArray(messages)) return [];
  return messages.flatMap((message) => {
    const { components } = recordOf(recordOf(message).updateComponents);
    return Array.isArray(components) ? components.map(recordOf) : [];
  });
}

/** The line under a press of `componentId`: by what was pressed, a page's button or any other, and whether the page has a section (`sections`, the view's `pageSections`). */
export function fleetPressLine(messages: unknown, componentId: string, sections?: boolean): string {
  return sections !== false && componentsOf(messages).some(({ id, component }) => id === componentId && component === FLEET_PAGE_COMPONENT) ? FLEET_PRESS_VIEW_LINE : FLEET_PRESS_WHOLE_VIEW_LINE;
}

/** The line under a message to a dispatcher whose view is `messages`, or that has none, and whether its page has a section (`sections`). */
export function fleetMessageLine(messages: unknown, sections?: boolean): string {
  return sections !== false && componentsOf(messages).some(({ component }) => component === FLEET_PAGE_COMPONENT) ? FLEET_MESSAGE_VIEW_LINE : FLEET_MESSAGE_WHOLE_VIEW_LINE;
}

/** The lines the view on screen can add: the message's, a page's press's when it has a page with a section, and any other press's when it has another control or a page without one. With no view there is nothing to press. */
export function fleetViewLines(messages: unknown, sections?: boolean): { message: string; pagePress?: string; otherPress?: string } {
  const kinds = componentsOf(messages).map(({ component }) => component);
  const hasPage = kinds.includes(FLEET_PAGE_COMPONENT);
  const page = hasPage && sections !== false;
  const other = kinds.some((kind) => typeof kind === "string" && OTHER_CONTROLS.has(kind));
  return {
    message: fleetMessageLine(messages, sections),
    ...(page ? { pagePress: FLEET_PRESS_VIEW_LINE } : {}),
    ...(other || (!page && kinds.length > 0) ? { otherPress: FLEET_PRESS_WHOLE_VIEW_LINE } : {}),
  };
}
