// Runs in every frame of a page before anything of the page's. The engines let a
// script fill the clipboard while the user presses something, and we found no
// setting against it, so this takes away what a script does it with. The user's own copy
// goes on working: it needs none of these.
//
// The page can replace every built-in later, so nothing here is looked up once
// the page runs: not a method of a prototype, and not `call` or `apply` of a
// function. `apply(f, it, [])` is safe, as an array written out is the engine's.
(() => {
  const { apply } = Reflect;
  const { defineProperty } = Object;
  const stop = Event.prototype.stopImmediatePropagation;
  const fix = (owner, name, value) => {
    if (owner) defineProperty(owner, name, { value, writable: false, configurable: false });
  };
  fix(Document.prototype, "execCommand", () => false);
  fix(Navigator.prototype, "clipboard", undefined);
  // First in line on the window, so no handler of the page's hears the copy and swaps
  // what goes out. The engine still copies.
  for (const name of ["beforecopy", "beforecut", "copy", "cut"]) {
    window.addEventListener(name, (event) => { apply(stop, event, []); }, true);
  }
  // Each of these can begin the document anew, and that takes the listeners away.
  for (const name of ["open", "write", "writeln"]) fix(Document.prototype, name, () => {});
})();
