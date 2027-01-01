/**
 * Issue #3115 — the app's own Copy and Paste menu, for a right click in a
 * terminal on Windows that the webview would answer with a picture's menu
 * (`TerminalViewport` has when). It opens at the pointer. An action left out
 * is drawn disabled.
 */
export async function openTerminalMenu(actions: { copy?: () => void; paste?: () => void }): Promise<void> {
  const { Menu } = await import("@tauri-apps/api/menu");
  const item = (text: string, action: (() => void) | undefined) => ({ text, enabled: action !== undefined, action: () => action?.() });
  const menu = await Menu.new({ items: [item("Copy", actions.copy), item("Paste", actions.paste)] });
  // The one before is released now and not when it closed, because what was
  // chosen from a menu is told after it closed.
  const previous = lastMenu;
  lastMenu = menu;
  await previous?.close().catch(() => undefined);
  await menu.popup();
}

let lastMenu: { close: () => Promise<void> } | undefined;
