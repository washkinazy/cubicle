# Settings and clipboard history

## Settings

Open **Settings** through **Controls** in the bar. Edit the full TOML file or use the shortcuts for clock seconds, the 24-hour clock, and the OSD. The shortcuts edit the draft and retain existing TOML comments. **Validate** checks the draft using the same parser as `cubicle check-config`. **Save** writes it to the same file selected at launch, including a file specified with `--config`.

Cubicle checks for external edits before atomically replacing the file. An independent editor can still write between the final check and replacement, so avoid saving in two editors at the same time. If the save reports a conflict, copy your edits, reload the file, and reapply them. The panel saves regular config files owned by you with a single link and standard mode permissions. For a symlink, hard-linked file, or file with a POSIX access ACL, use your usual editor. Newly created config files are private to the user and omit ACLs inherited from the configuration directory.

Cubicle watches the file for edits, including editors that replace the file on save. A valid change to the theme, clock, bar padding, or bar spacing applies immediately. Changes to layer geometry, modules, services, or clipboard capture require restarting Cubicle. If an external edit fails validation, the running shell keeps its last valid configuration.

## Clipboard history

Set `clipboard.enabled = true` and restart Cubicle to expose **Clipboard** under **Controls**. The feature uses the first Wayland seat, preferring `ext-data-control-v1` with `wlr-data-control` as a fallback. It captures UTF-8 text from the regular clipboard and loads the current regular selection when capture starts.

Search the history or click **Copy** to offer an entry as the current clipboard selection. **Remove** deletes an entry, and **Clear** discards the list. **Pause capture** stops new captures until you resume. These controls preserve the current clipboard selection.

Entries live in memory for the Cubicle session. Capture ignores primary selections, non-text offers, and offers marked as sensitive by supported application MIME hints. Applications can copy private text without marking it. Leave capture disabled in sessions that should keep no history. Text transfers have a two-second timeout and a 64 KiB limit per item. History uses at most 2 MiB of text plus bookkeeping. Images and disk persistence are outside the text-history scope.
