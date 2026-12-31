import type { NotifiedAgent } from "./questionNotifier";

/**
 * Issue #2075 — post one operating-system notification.
 *
 * Inside the app the crate posts it (`question_notification.rs`). `agent`
 * travels with the notification: when the user clicks it, the crate brings the
 * window forward and hands `agent` back to {@link onNotificationClick}
 * (issue #3099).
 *
 * Outside the app (the browser tier and the `vite` preview, which have no Tauri
 * bridge) it uses the web Notification API when the page may, and otherwise
 * does nothing: the tile's badge still shows the question waiting.
 *
 * Never throws. A notification that cannot be shown is not worth an error the
 * user did not ask about; the badge is the record. Resolves `false` when it
 * could not post, so the caller can try again later.
 */
let coreInvoke: Promise<typeof import("@tauri-apps/api/core")["invoke"]> | undefined;

export async function postOsNotification(title: string, body: string, agent: NotifiedAgent): Promise<boolean> {
  try {
    if (window.__TAURI_INTERNALS__) {
      coreInvoke ??= import("@tauri-apps/api/core").then((core) => core.invoke);
      const invoke = await coreInvoke;
      await invoke("desktop_question_notification_post", { title, body, agent });
      return true;
    }
    if (typeof Notification !== "undefined" && Notification.permission === "granted") {
      new Notification(title, { body });
      return true;
    }
    return false;
  } catch {
    // See the module comment: the badge is the record.
    return false;
  }
}

/**
 * Issue #3099 — hear which agent a clicked notification was about, until the
 * returned function is called. Outside the app there is nothing to hear.
 *
 * `early` hears instead the agent of a click from before this page listened: on
 * Windows a click starts the app when it is not running (issue #3111).
 */
export async function onNotificationClick(
  listener: (agent: NotifiedAgent) => void,
  early: (agent: NotifiedAgent) => void,
): Promise<() => void> {
  if (!window.__TAURI_INTERNALS__) return () => undefined;
  const [{ listen }, { invoke }] = await Promise.all([import("@tauri-apps/api/event"), import("@tauri-apps/api/core")]);
  const stop = await listen<NotifiedAgent>("desktop://question-notification-clicked", (event) => listener(event.payload));
  // Asked for only now, so that no click falls between the two.
  invoke<NotifiedAgent | null>("desktop_question_notification_early_click").then((agent) => {
    if (agent) early(agent);
  }, () => undefined);
  return stop;
}
