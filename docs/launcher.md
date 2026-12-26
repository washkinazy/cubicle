# Launcher

Run `cubicle launcher` from a compositor shortcut or add `launcher` to a bar region. The launcher opens on **Apps**. The shortcut uses Cubicle's own session D-Bus endpoint. The bar works in sessions without a D-Bus connection.

- **Actions** shows available Cubicle controls and panels.
- **Apps** searches applications installed in the standard XDG data directories. App titles follow the session locale. Cubicle uses `gio launch` to open the selected desktop entry.
- **Files** searches file and directory names only after you enter two characters. Cubicle searches the configured directories or your home if no directories are configured. It skips hidden entries, symbolic links and other filesystems. Each search has a time, depth and result limit. Cubicle uses `gio open` to open the selection with your desktop's default handler.

Use the arrow keys to select a result, Enter to open it, and Escape to dismiss the launcher. **Ctrl+1**, **Ctrl+2**, and **Ctrl+3** switch between Actions, Apps, and Files. All tabs and results also accept clicks. The search starts fresh when you reopen the launcher.

```yaml
launcher: {}
  # Optional. Omit file_roots to search HOME.
  # file_roots: ["/home/example/Documents", "/home/example/Pictures"]
```

Install GLib's `gio` command for launching apps and opening files. Cubicle's own actions are available independently.

App and file discovery use [Linux's directory-constrained opens](https://man7.org/linux/man-pages/man2/openat2.2.html) to keep traversals inside their search roots. This requires Linux 5.6 or newer. Shell actions remain available if path resolution is unavailable.
