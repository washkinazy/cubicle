# Launcher

Bind each command to its own compositor shortcut. The launcher opens centered on the active output with the search field focused. Shortcuts use Cubicle's session D-Bus endpoint. The optional `launcher` bar module opens Apps directly.

| Command | Searches |
| --- | --- |
| `cubicle launcher` | Apps installed in the standard XDG data directories. Titles follow the session locale. App rows show installed SVG or PNG icons from icon themes and pixmaps, with a generic icon when artwork is unavailable. Cubicle opens apps using `gio launch`. |
| `cubicle launcher --actions` | Cubicle controls and panels. |
| `cubicle launcher --files` | File and directory names under configured folders or your home, starting after two characters. Search skips hidden entries, symbolic links, and other filesystems. Cubicle opens selections using `gio open`. |

Use Up and Down to select a result, Enter or a click to open it, and Escape to dismiss. A different shortcut switches search modes and clears the query. Opening the same mode while it is visible refocuses the search and keeps the query. Each file search has a time, depth, and result limit.

```yaml
launcher: {}
  # Optional. Omit file_roots to search HOME.
  # file_roots: ["/home/example/Documents", "/home/example/Pictures"]
```

Install GLib's `gio` command for launching apps and opening files. Cubicle's own actions are available independently.

The installed systemd user service launches selections in separate user scopes, so applications survive a Cubicle restart and stop with the graphical session. Scoped launching requires systemd 254 or newer. Foreground `cubicle run` launches through Gio directly. [systemd-run](https://www.freedesktop.org/software/systemd/man/latest/systemd-run.html)

App and file discovery use [Linux's directory-constrained opens](https://man7.org/linux/man-pages/man2/openat2.2.html) to keep traversals inside their search roots. This requires Linux 5.6 or newer. Shell actions remain available if path resolution is unavailable.
