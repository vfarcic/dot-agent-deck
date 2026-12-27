// WebKit only. Runs before the page's scripts in a script world of the deck's,
// which shares the document with the page and nothing else: no script of the page
// sees the app's handler, or can change what this uses. So nothing larger than the
// app takes ever leaves the page's process, however the page asks.
((longest, most) => {
  const { ipc } = window.webkit.messageHandlers;
  const encoder = new TextEncoder();
  let since = 0;
  let count = 0;
  window.addEventListener("deck-page-says", ({ detail }) => {
    const now = performance.now();
    if (now - since >= 1000) [since, count] = [now, 0];
    count += 1;
    if (count === most + 1) ipc.postMessage(FLOOD);
    if (count > most) return;
    if (typeof detail !== "string") ipc.postMessage(OTHER);
    // The first is cheap however long the text is, and lets three bytes a unit by.
    else if (detail.length > longest || encoder.encode(detail).length > longest) ipc.postMessage(TOO_LONG);
    else ipc.postMessage(detail);
  });
})
