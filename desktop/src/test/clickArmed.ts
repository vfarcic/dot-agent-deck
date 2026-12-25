import { fireEvent, waitFor } from "@testing-library/react";
import { expect } from "vitest";

/**
 * A mouse click on a button of a dialog that opens by itself, made once the
 * dialog takes an answer: until it has been on screen a moment its buttons are
 * `aria-disabled` (`unavailableUntil` in `hooks/useReminderKeys.ts`).
 */
export async function clickArmed(button: HTMLElement): Promise<void> {
  await waitFor(() => expect(button).not.toHaveAttribute("aria-disabled"), { timeout: 3_000 });
  fireEvent.click(button, { detail: 1 });
}
