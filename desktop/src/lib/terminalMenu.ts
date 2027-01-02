/**
 * Issue #3115 — the app's own Copy and Paste menu, for a right click in a
 * terminal on Windows that the webview would answer with a picture's menu
 * (`TerminalViewport` has when). An action left out is drawn disabled.
 *
 * It opens where the click was. Left to itself it opens where the pointer is
 * once it has been built, about 40 ms later, which was up to 80 pixels away
 * with the mouse in motion. The place is given in the window's real pixels,
 * counted from the top left of what the webview fills: a logical position
 * would follow the display's scaling but not the app's own zoom. WebView2's
 * `devicePixelRatio` holds both. Not every WebKit's holds the zoom, so this is
 * right on Windows only, the one platform that opens this menu.
 */
export async function openTerminalMenu(click: { clientX: number; clientY: number }, actions: { copy?: () => void; paste?: () => void }): Promise<void> {
  const at = { x: Math.round(click.clientX * window.devicePixelRatio), y: Math.round(click.clientY * window.devicePixelRatio) };
  const [{ Menu }, { PhysicalPosition }] = await Promise.all([import("@tauri-apps/api/menu"), import("@tauri-apps/api/dpi")]);
  const item = (text: string, action: (() => void) | undefined) => ({ text, enabled: action !== undefined, action: () => action?.() });
  const menu = await Menu.new({ items: [item("Copy", actions.copy), item("Paste", actions.paste)] });
  // The one before is released now and not when it closed, because what was
  // chosen from a menu is told after it closed.
  const previous = lastMenu;
  lastMenu = menu;
  await previous?.close().catch(() => undefined);
  await menu.popup(new PhysicalPosition(at.x, at.y));
}

let lastMenu: { close: () => Promise<void> } | undefined;
