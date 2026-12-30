// Linux only, in every frame of a page before anything of the page's. There, what
// is selected is on a clipboard at once: the one a middle click pastes. So this
// takes away the ways we found for a script to select text by itself; how they were
// looked for is in `docs/develop/agent-page.md`. **One is open**: a script that turns
// a box or a button into a text field while it has the keyboard selects its text. The
// user still selects what they like, and a script can still change the text in what
// they have selected.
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
  const { get: typeOf } = getOwnPropertyDescriptor(HTMLInputElement.prototype, "type");
  const { get: caretAt } = getOwnPropertyDescriptor(HTMLInputElement.prototype, "selectionEnd");
  const { get: areaCaretAt } = getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "selectionEnd");
  const { addEventListener } = EventTarget.prototype;
  const findIn = Document.prototype.querySelectorAll;
  const findInShadow = DocumentFragment.prototype.querySelectorAll;
  const { get: lengthOf } = getOwnPropertyDescriptor(NodeList.prototype, "length");
  const { item } = NodeList.prototype;
  const { has, add } = WeakSet.prototype;
  const { observe } = MutationObserver.prototype;

  for (const name of ["addRange", "setBaseAndExtent", "selectAllChildren", "extend", "modify"]) {
    fix(Selection.prototype, name, nothing);
  }
  fix(window, "find", () => false);
  fix(SVGTextContentElement.prototype, "selectSubString", nothing);
  // The engine hands out the range the selection follows, and a script that moves an
  // end of it, or adds to what is in it, changes what is selected. So it gets a copy,
  // and the engine's own is never made.
  const { getRangeAt } = Selection.prototype;
  const read = (name) => getOwnPropertyDescriptor(Selection.prototype, name).get;
  const anchor = read("anchorNode");
  const anchorAt = read("anchorOffset");
  const end = read("focusNode");
  const endAt = read("focusOffset");
  const count = read("rangeCount");
  const { setStart, setEnd, comparePoint } = Range.prototype;
  const NewRange = Range;
  fix(Selection.prototype, "getRangeAt", function (index) {
    const which = index >>> 0;
    // There is one range at most, so this throws what the engine throws.
    if (which !== 0 || apply(count, this, []) === 0) return apply(getRangeAt, this, [1]);
    const range = new NewRange();
    const from = [apply(anchor, this, []), apply(anchorAt, this, [])];
    const to = [apply(end, this, []), apply(endAt, this, [])];
    apply(setStart, range, from);
    apply(setEnd, range, from);
    apply(apply(comparePoint, range, to) < 0 ? setStart : setEnd, range, to);
    return range;
  });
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
  // Only a field that holds text gets one: a box or a button is left as the page
  // made it, and is looked at again once it is such a field.
  const known = new WeakSet();
  const giveCaret = (field) => {
    if (apply(has, known, [field])) return;
    try {
      // Where it is already. The page can hear a `select` of it, afterwards.
      const at = apply(caretAt, field, []);
      if (at === null) {
        const type = apply(typeOf, field, []);
        if (type !== "email" && type !== "number") return;
        // These have no caret to set. A new value sets one, and from then on the
        // field no longer follows its `value` attribute.
        const old = apply(value.get, field, []);
        apply(value.set, field, [old ? "" : "0"]);
        apply(value.set, field, [old]);
      } else apply(setCaret, field, [at, at]);
    } catch {
      const at = apply(areaCaretAt, field, []);
      apply(setAreaCaret, field, [at, at]);
    }
    apply(add, known, [field]);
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
    // After the page's `blur` handlers and before the engine selects: a handler can
    // add the field that is focused next. First in line, and the page cannot take it
    // off. An event that stays in a shadow tree is heard at its root.
    apply(addEventListener, root === document ? window : root, ["focus", settle, true]);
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
