# Settings and clipboard history

## Settings

Open **Settings** through **Controls** in the bar. **Appearance** and **Bar** contain searchable controls with a draft preview. Enter colors as six-digit hex values. Use **Set** or Enter to apply an edited input to the draft. Buttons and toggles update the draft directly. The preview uses the last valid draft while the TOML is incomplete or invalid.

Open **TOML** to edit the complete file and **Changes** to compare the exact changed lines with the loaded file before saving. Visual controls retain existing TOML comments on edited values. **Validate** checks the draft with the same parser as `cubicle check-config`. **Save** writes the single file selected at launch, including a file specified with `--config`.

The accent comes from your configured theme by default. Select **Wallpaper** under **Accent source** to use a color sampled from the decoded wallpaper on the bar's output. Cubicle checks the resulting accent and text colors against the configured surfaces and the range of backgrounds visible through the bar. The configured accent stays in use while wallpaper is disabled, unavailable, or unable to provide sufficient contrast. The preview uses a wallpaper sample already loaded for the selected image.

Cubicle checks for external edits before atomically replacing the file. An independent editor can still write between the final check and replacement, so avoid saving in two editors at the same time. If the save reports a conflict, copy your edits, reload the file, and reapply them. The panel saves regular config files owned by you with a single link and standard mode permissions. For a symlink, hard-linked file, or file with a POSIX access ACL, use your usual editor. Newly created config files are private to the user and omit ACLs inherited from the configuration directory.

Cubicle watches the file for edits, including editors that replace the file on save. A valid change to the theme, clock, bar padding, or bar spacing applies immediately. Changes to layer geometry, modules, services, or clipboard capture require restarting Cubicle. If an external edit fails validation, the running shell keeps its last valid configuration.

## Clipboard history

Set `clipboard.enabled = true` and restart Cubicle to expose **Clipboard** under **Controls**. The feature uses the first Wayland seat, preferring `ext-data-control-v1` with `wlr-data-control` as a fallback. It captures UTF-8 text from the regular clipboard and loads the current regular selection when capture starts.

Search the history or click **Copy** to offer an entry as the current clipboard selection. **Remove** deletes an entry, and **Clear** discards the list. **Pause capture** stops new captures until you resume. These controls preserve the current clipboard selection.

Entries live in memory for the Cubicle session. Capture ignores primary selections, non-text offers, and offers marked as sensitive by supported application MIME hints. Applications can copy private text without marking it. Leave capture disabled in sessions that should keep no history. Text transfers have a two-second timeout and a 64 KiB limit per item. History uses at most 2 MiB of text plus bookkeeping. Images and disk persistence are outside the text-history scope.
