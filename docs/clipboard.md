# Clipboard history

Open **Clipboard** from its bar icon. If you use a custom bar layout, place `clipboard` in the desired region. Clipboard history is enabled by default. Set `enabled: false` under `clipboard` and restart Cubicle to disable capture. The feature uses the first Wayland seat, preferring `ext-data-control-v1` with `wlr-data-control` as a fallback. It captures UTF-8 text from the regular clipboard and loads the current regular selection when capture starts.

Search the history or click **Copy** to offer an entry as the current clipboard selection. **Remove** deletes an entry, and **Clear** discards the list. **Pause capture** stops new captures until you resume. These controls preserve the current clipboard selection.

Entries live in memory for the Cubicle session. Capture ignores primary selections, non-text offers, and offers marked as sensitive by supported application MIME hints. Applications can copy private text without marking it. Disable capture in sessions that should keep no history. Text transfers have a two-second timeout and a 64 KiB limit per item. History uses at most 2 MiB of text plus bookkeeping. Images and disk persistence are outside the text-history scope.
