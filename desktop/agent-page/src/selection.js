// Linux only, in every frame of a page before anything of the page's. There, what
// is selected is on a clipboard at once: the one a middle click pastes. So this
// keeps a script from selecting text. The user still selects what they like.
(() => {
  const fix = (owner, name, value) => {
    Object.defineProperty(owner, name, { value, writable: false, configurable: false });
  };
  const nothing = () => {};
  const setCaret = HTMLInputElement.prototype.setSelectionRange;
  const setAreaCaret = HTMLTextAreaElement.prototype.setSelectionRange;
  const value = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");

  for (const name of ["addRange", "setBaseAndExtent", "selectAllChildren", "extend", "modify"]) {
    fix(Selection.prototype, name, nothing);
  }
  for (const { prototype } of [HTMLInputElement, HTMLTextAreaElement]) {
    for (const name of ["select", "setSelectionRange", "setRangeText"]) fix(prototype, name, nothing);
    for (const name of ["selectionStart", "selectionEnd", "selectionDirection"]) {
      const { get } = Object.getOwnPropertyDescriptor(prototype, name);
      Object.defineProperty(prototype, name, { get, set: nothing, configurable: false });
    }
  }

  // WebKit selects all of a field that is focused for the first time, and later
  // puts back what was selected in it. So each field gets a caret before that.
  const roots = [document];
  const known = new WeakSet();
  const settle = () => {
    for (const root of roots) {
      for (const field of root.querySelectorAll("input, textarea")) {
        if (known.has(field)) continue;
        known.add(field);
        try {
          (field instanceof HTMLInputElement ? setCaret : setAreaCaret).call(field, 0, 0);
        } catch {
          // An email or a number has no caret to set. A new value sets one.
          const old = value.get.call(field);
          value.set.call(field, old ? "" : "0");
          value.set.call(field, old);
        }
      }
    }
  };
  const observer = new MutationObserver(settle);
  const watch = (root) => observer.observe(root, { childList: true, subtree: true });
  watch(document);
  const attach = Element.prototype.attachShadow;
  fix(Element.prototype, "attachShadow", function (options) {
    const root = attach.call(this, options);
    roots.push(root);
    watch(root);
    return root;
  });
  // What a script can focus a field with before the observer has run.
  const settled = (owner, name) => {
    const real = owner[name];
    if (real) {
      fix(owner, name, function (...rest) {
        settle();
        return real.apply(this, rest);
      });
    }
  };
  settled(HTMLElement.prototype, "focus");
  settled(HTMLElement.prototype, "click");
  settled(HTMLElement.prototype, "showPopover");
  settled(HTMLElement.prototype, "togglePopover");
  settled(HTMLDialogElement.prototype, "show");
  settled(HTMLDialogElement.prototype, "showModal");
  settled(EventTarget.prototype, "dispatchEvent");
})();
