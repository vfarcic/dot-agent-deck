// Linux only, in every frame of a page before anything of the page's. There, what
// is selected is on a clipboard at once: the one a middle click pastes. So this
// keeps a script from selecting text. The user still selects what they like.
//
// As in guard.js, nothing is looked up once the page runs. That is why the lists
// here are linked by hand: a loop over an array, and its `push`, are the page's.
(() => {
  const { apply } = Reflect;
  const { defineProperty, getOwnPropertyDescriptor } = Object;
  const fix = (owner, name, value) => {
    if (owner) defineProperty(owner, name, { value, writable: false, configurable: false });
  };
  const nothing = () => {};
  const setCaret = HTMLInputElement.prototype.setSelectionRange;
  const setAreaCaret = HTMLTextAreaElement.prototype.setSelectionRange;
  const value = getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
  const findIn = Document.prototype.querySelectorAll;
  const findInShadow = DocumentFragment.prototype.querySelectorAll;
  const { get: lengthOf } = getOwnPropertyDescriptor(NodeList.prototype, "length");
  const { item } = NodeList.prototype;
  const { has, add } = WeakSet.prototype;
  const { observe } = MutationObserver.prototype;

  for (const name of ["addRange", "setBaseAndExtent", "selectAllChildren", "extend", "modify"]) {
    fix(Selection.prototype, name, nothing);
  }
  for (const { prototype } of [HTMLInputElement, HTMLTextAreaElement]) {
    for (const name of ["select", "setSelectionRange", "setRangeText"]) fix(prototype, name, nothing);
    for (const name of ["selectionStart", "selectionEnd", "selectionDirection"]) {
      const { get } = getOwnPropertyDescriptor(prototype, name);
      defineProperty(prototype, name, { get, set: nothing, configurable: false });
    }
  }
  // Shadow trees made from markup, which `attachShadow` below does not see. Those
  // in the page as it is served are undone by the deck (`policy.rs`).
  fix(Element.prototype, "setHTMLUnsafe", nothing);
  fix(ShadowRoot.prototype, "setHTMLUnsafe", nothing);
  fix(Document, "parseHTMLUnsafe", nothing);

  // WebKit selects all of a field that is focused for the first time, and later
  // puts back what was selected in it. So each field gets a caret before that.
  const known = new WeakSet();
  const giveCaret = (field) => {
    if (apply(has, known, [field])) return;
    apply(add, known, [field]);
    try {
      apply(setCaret, field, [0, 0]);
      return;
    } catch {}
    try {
      apply(setAreaCaret, field, [0, 0]);
      return;
    } catch {}
    // An email or a number has no caret to set. A new value sets one.
    const old = apply(value.get, field, []);
    apply(value.set, field, [old ? "" : "0"]);
    apply(value.set, field, [old]);
  };
  let roots = { root: document, find: findIn, next: null };
  const settle = () => {
    for (let at = roots; at !== null; at = at.next) {
      const fields = apply(at.find, at.root, ["input, textarea"]);
      const count = apply(lengthOf, fields, []);
      for (let i = 0; i < count; i++) giveCaret(apply(item, fields, [i]));
    }
  };
  const observer = new MutationObserver(settle);
  const watch = (root) => {
    apply(observe, observer, [root, { __proto__: null, childList: true, subtree: true }]);
  };
  watch(document);
  const attach = Element.prototype.attachShadow;
  fix(Element.prototype, "attachShadow", function (options) {
    // Not `clonable`: a copy of the element would have a tree nobody was told of.
    const { mode, delegatesFocus, slotAssignment = "named" } = options;
    const root = apply(attach, this, [{ __proto__: null, mode, delegatesFocus, slotAssignment }]);
    roots = { root, find: findInShadow, next: roots };
    watch(root);
    return root;
  });
  // What a script can focus a field with before the observer has run.
  const settled = (owner, name) => {
    const real = owner && owner[name];
    if (real) {
      fix(owner, name, function (...rest) {
        settle();
        return apply(real, this, rest);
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
  for (const { prototype } of [HTMLFormElement, HTMLInputElement, HTMLTextAreaElement]) {
    settled(prototype, "reportValidity");
    settled(prototype, "requestSubmit");
  }
})();
