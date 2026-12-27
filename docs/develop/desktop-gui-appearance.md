# The desktop app: appearance, text size and zoom

Read this before you add a colour or a font size to `desktop/src/styles.css`, or change the light and dark appearance or zoom.

## Colours

**Each colour is a token.** The palette is on `:root` in `desktop/src/styles.css`, and its comments say what each family is for. Use a token that has the role you need. If there is none, add one in **three** places: `:root` and both dark blocks.

- The dark values are written twice, and both copies are needed. `@media (prefers-color-scheme: dark)` with `:root:not([data-theme="light"])` follows the system and lets an explicit Light win. `:root[data-theme="dark"]` lets an explicit Dark win on a light machine.
- Repeat a token in the dark blocks even when its value does not change. That shows it was decided.
- For a colour with an alpha, use a channel token: `rgb(var(--scrim-rgb) / .12)`. `--scrim-rgb` follows no other token. It is black in dark, because a shadow in a light ink would glow.
- **System** means that the `data-theme` attribute is **absent**. There is no `[data-theme="system"]`.
- `desktop/index.html` declares `color-scheme`, so that the webview's own scrollbars and controls follow too.

**The terminals stay dark in both appearances.** This is a decision. The app controls the background and the 16 ANSI colours, but not what an agent prints: dim greys chosen for black vanish on white, and truecolor ignores the palette. A setting for it was considered and deferred, because nobody has measured a light terminal against real agents.

### The guards

Both are in `xtask/linkage-check/src/desktop_palette.rs`, and a required CI job runs them. Run them alone with `cargo test -p xtask-linkage-check desktop_palette`. A guard matters here because a colour that stays light in dark mode is easy to miss.

- **The colour guard** fails on a hard-coded colour in `desktop/src`: a hex value, a colour function without a token, or `white` and `black`. Fix it with a token. If the colour is really outside the theme, such as xterm's palette, put `theme-invariant: <reason>` in a comment on that line. "It is only a shadow" is not a reason.
- **`check_dark_palette`** fails when the three blocks disagree, or when a dark block is in the wrong place. Make the blocks agree.

**A false positive to know:** `#` and three digits in a **string**, such as `"#803"`, reads as a colour unless a word like `PRD`, `issue` or `PR` comes before it, or it stands alone in parentheses, `(#803)`. Rewrite the string. Do not widen the guard or use the marker.

### The appearance is set before the first paint

`desktop/src-tauri/src/appearance.rs` reads the stored choice and sets `data-theme` in a script that runs before the document is parsed. Without it, a user who chose Dark on a light machine sees a light window first.

- **The effect in `App.tsx` waits for `chosen`, not for `loaded`.** Applying System removes the attribute, so running it with the placeholder would undo the script. `chosen` is also true for a click made while the file is still being read, which `loaded` would ignore.
- It is a plugin's `js_init_script` and not the window builder's, because the builder needs the window to be created in `setup()`, and a failure there is an app with no window.
- Tests cover the script and the effect. That the first frame is right is checked [by hand](desktop-gui-manual-checks.md#both-appearances-and-the-settings-surface).

## Text size

`:root` declares six steps, from `--text-xs` (11 px, the smallest allowed) to `--text-2xl`. `--text-base` is the terminal's font size (`TERMINAL_FONT_SIZE` in `desktop/src/lib/typeScale.ts`), because zoom scales the terminal too and so cannot make the app's text readable beside it.

- Use `--text-base` for text a person reads, `--text-sm` and `--text-xs` for labels, badges and timestamps, and larger steps for headings.
- `typeScale.test.ts` fails on a `font-size` in `styles.css` that is not a step. Change the tokens to change the scale.
- CI's fallback font is wider than most. Leave room, and see [the browser tier's font notes](desktop-gui-browser-tier.md#fonts-why-a-layout-test-passes-locally-and-fails-in-ci).

## Zoom

`Cmd` or `Ctrl` with `+`, `-` and `0` scale the whole window, terminals included, in ten steps from 75% to 300% (`desktop/src/lib/zoom.ts`). The level is in `[zoom]` in `desktop.toml`.

- **It is the webview's zoom and not a CSS font size.** The styles are in `px`, and xterm draws to a canvas from its own font size, so a root font size would scale neither.
- **300% is the limit for a reason.** Zoom shrinks the window in CSS pixels. The window is at least 1024 px wide and the page at least 320, and `body` cuts off what is wider, so a higher step would hide content.
- **`zoomHotkeysEnabled` is not used.** Tauri's option stores no level, does not refit the terminals, and works differently on Windows.
- **The call goes through a Rust command**, `desktop_set_zoom`, so the webview needs no extra permission.
- **Rust applies the stored level at launch**, before the page runs, so the window does not jump. `useZoom` records its first value and does not apply it.

**Do not move the key listener out of the capture phase, or into `App.tsx`'s handler** (`desktop/src/hooks/useZoom.ts`). xterm turns `Ctrl` with these keys into a byte for the agent, and a listener that runs after it is too late to stop that. On a Mac nothing looks wrong, because xterm ignores `Cmd`. `useZoom.test.ts` guards this. `useZoom` is called in `DeckShell`, which is mounted for each view, so that the keys work everywhere.

**A change of zoom does three things at three rates:** the webview scales at once, the terminals refit once per frame, and the level is saved at once and then at most every 400 ms while a key is held. The daemon's resize has its own coalescing in the bridge, so do not add another.

**The refit is explicit** (`refitAllTerminals()`). A `ResizeObserver` alone is not enough, because an element's CSS height can stay the same while zoom changes.

jsdom lays nothing out, so its tests cannot show that anything became larger. `terminal_005` in the [driver tier](desktop-gui-driver-tier.md) zooms the real window on Linux and reads the terminal's size. The ends of the range, sharpness, the level at launch and macOS are [checked by hand](desktop-gui-manual-checks.md#zoom-at-both-ends-of-the-ladder).
