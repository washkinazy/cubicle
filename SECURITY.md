# Security policy

The current `main` branch is the supported development line for security fixes.

## Report a vulnerability

Use [GitHub's private vulnerability reporting](https://github.com/washkinazy/cubicle/security/advisories/new) for security-sensitive issues. Include the affected release or commit, compositor, expected and observed behavior, and a minimal reproduction with sensitive data removed. Use public issues for ordinary defects and feature requests.

## Security boundaries

- Cubicle runs as the desktop user. The installer writes to user directories, and the systemd unit belongs to the user manager.
- Cubicle's built-in locker waits for Wayland session-lock confirmation before reporting readiness. It releases the session after successful Linux PAM authentication. An optional external locker must report readiness before Cubicle requests suspend.
- D-Bus, Wayland, compositor IPC, and local files can carry data from outside Cubicle. Components should bound input, preserve ownership where applicable, and render external text as data. Invoked executables receive literal arguments.
- Keep notification text, clipboard entries, and other user data out of debug logs and test fixtures. Run protocol and state-changing tests with fake inputs, in hosted CI, or in disposable sessions.
