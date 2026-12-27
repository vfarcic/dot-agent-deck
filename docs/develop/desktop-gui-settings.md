# The desktop app: settings

Read this before you add a setting, or change how the app reads or writes its settings file. Whether something is a setting at all is decided in [desktop-gui-ownership.md](desktop-gui-ownership.md): it is one only if it describes this installation.

The store is `desktop/src-tauri/src/settings.rs`, and the file `desktop.toml` in the config directory, beside the TUI's `config.toml`. It is not a section of that file, because `DashboardConfig::save()` would delete a table it does not know. `DOT_AGENT_DECK_DESKTOP_CONFIG` moves it, and the tests use that. The decks are in another file ([desktop-gui-remote-decks.md](desktop-gui-remote-decks.md#where-the-decks-are-stored)).

## Adding a setting

1. **Storage.** Add a field to a section struct in `settings.rs`, or a new struct and one line on `DesktopSettings`. Use `#[serde(default)]` and no `deny_unknown_fields`. Prefer a name of one word, because the same struct is written as TOML for the user and as JSON for the webview. Declare a section whose frontend half is not there yet as an `Option`, for the reason in [merge protection](desktop-gui-remote-decks.md#optionendpointsettings-is-merge-protection-and-it-puts-an-obligation-on-every-future-panel).
2. **Type.** The type has to be in `ALLOWED_FIELD_TYPES` in `xtask/linkage-check/src/desktop_settings_secrets.rs`, and `String` is not. Write a newtype that validates. When a rule spans two fields, enforce it in a `Deserialize` for the struct.
3. **Webview.** Add the field to the DTO and to `normalizeDesktopSettings` in `bridge.ts`. That function builds its result from known keys and does not spread its input, so a field it does not name is dropped.
4. **Panel.** Edit your panel, or add one row to `SETTINGS_SECTIONS` in `desktop/src/lib/settingsRegistry.ts` and a component that takes `SettingsPanelProps`. Send the **whole** document to `onSave`: spread `settings` and replace your section.

`default_document_shape_is_pinned` fails for a new field on purpose. Updating it is the moment to ask whether the client owns the setting. A new `localStorage` key fails a test in the same way ([the list](desktop-gui-ownership.md#every-webview-storage-key-classified-issue-824)).

**When you change the shape of a section, accept the old shape too, in the same change.** A key that turns from a value into a table is a type error for an old file and not an unknown key, so the default does not apply, and the user loses the section and cannot save.

### The layout of a row

`desktop/e2e/settings-rows.spec.ts` measures these in each section, in both engines:

- **One setting is one row with two columns**: a label column of 132 px, a gutter of 16 px, and the control at the left of the second column. Do not push the control to the right edge, which leaves a wide gap after the label. Below 420 px the row stacks.
- **The label is `--text-xl` at weight 650.**
- **Do not use `<fieldset>` and `<legend>` for a row.** WebKit, which the app runs on, does not let a legend float, so the control lands under the label's column. Use `<span class="settings-row-label" id>` with `role="radiogroup" aria-labelledby`, as `AppearancePanel` does. A single control takes a plain `<label for>`.

By convention:

- **Pick the control by the number of options**: a switch for yes or no, a segmented control for up to about four short options, and a select for more.
- **No heading above a control that labels itself.**
- **Text on a panel must change what the reader does next.** An error stays, and so does a consequence the user has to act on. Why the software works as it does belongs in the docs. Do not write a hint that repeats its option's label.

## How the file is read and written

- **Loading does not fail the launch.** A missing file means defaults. When a value is refused, only its section goes to defaults, or only the nested key that failed (`sections_this_build_can_read`). It goes no finer on purpose, because half of a setting could mean something the user did not write.
- **A file the app cannot read is not written over.** Saving is refused, and the settings sheet names the line. Before that, the next save replaced everything with defaults. There is no "replace anyway" button: a user who wants defaults can delete the file.
- **A save writes only what changed.** `save_to` compares the webview's `base` with the new document and merges the differences into the file, so another window's edit, an unknown section, comments and the order of keys survive. When two writers change the same field, the later one wins. A **changed** list is written as a whole and loses the comments in it.
- **A lock file, `.desktop.toml.lock`, covers a save** from the read to the rename. Do not delete it. A lock that cannot be taken fails the save, except on a filesystem without locks. A text editor takes no lock.
- **The path is checked first**: a regular file or none, and at most 256 KiB (`MAX_SETTINGS_BYTES`). A symlink is refused.
- The file stays editable by hand, by decision (issue #1072). The validating types make that safe.
- The crate uses `toml_edit` and not `toml`, because it keeps the user's formatting, and because two parsers could disagree about one file.

`useDesktopSettings` applies a choice at once and saves behind it, one request at a time. When the write itself fails, the choice stays in force and the sheet says that it will not survive a restart.

## Credentials stay out

**A credential goes neither into the document nor into `localStorage`.** The document may hold a reference, such as "a key is stored". No store for credentials exists, so a feature that needs one has to bring it and argue for it.

| Check | What it proves |
|---|---|
| `no_settings_key_name_trips_the_credential_tripwire` | No key has a **name** like a credential. It does not look at values, so do not read a pass as more than that. |
| `every_settings_field_has_a_type_that_cannot_carry_a_credential` | Each field has a type from the pinned list, and none is free text. The `ssh` types only bound and restrict their text: a token can have the shape of a host name. |
| `the_typescript_settings_dtos_carry_exactly_the_pinned_fields` and `the_settings_normaliser_…` | The webview's copy has no other field and drops one it does not know. |
| `the_localstorage_key_set_is_pinned_and_holds_no_credential` | The set of `localStorage` keys, in `.ts` and `.tsx` files under `desktop/src`. |
| The sentinel tests in `settings.rs` | For the settings in the **default** document, a submitted credential is not stored, echoed by a later read or logged. An optional section, or a list that starts empty, such as the remote decks, is not in that document, so a text field there needs its own test. Tauri's decoding of the arguments is not covered either, and its error can quote a refused value back to the webview that sent it. A parse error gives a line and column and not the text there, because people paste logs into bug reports. |

The tests that scan source are in linkage-check, which a required CI job runs. The desktop web checks are advisory, so a guard there could be merged past. **What none of them proves:** a key this build does not know keeps its value in the file, and a later feature could store a credential somewhere else.
