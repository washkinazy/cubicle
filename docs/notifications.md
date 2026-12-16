# Notifications

Cubicle can take desktop notifications from applications over the session D-Bus. Add this section to your config or set `enabled = true` in the existing section.

```toml
[notifications]
enabled = true
timeout_ms = 5000
history_limit = 50
do_not_disturb = false
```

Stop the current notification daemon before restarting Cubicle with this enabled. If another service already owns `org.freedesktop.Notifications`, Cubicle leaves it in control and reports the conflict in the history panel. Restart Cubicle after releasing that name. To switch back, disable Cubicle notifications, restart Cubicle, and start the previous daemon.

Open **Notifications** through **Controls** in the bar or bind `cubicle notifications` to a compositor shortcut. The history panel lists recent notifications and offers **Do Not Disturb** and **Clear history**. Close it with the button or Escape. History and the in-session Do Not Disturb state reset when Cubicle exits.

One popup shows the most recent active notification. The history panel shows earlier notices and offers action buttons while each notice is active. Do Not Disturb silences ordinary popups while keeping their history. Critical notifications can still appear. Clear history removes archived entries. The popup's **Dismiss** button closes that notification.

Cubicle supports plain-text titles and bodies, actions, expiry, and requests to replace or close a notification from its sender. The service limits active notifications to 32 and accepts up to six actions per notice. An explicit positive expiry is capped at one hour. An expiry of zero leaves the notice active until it is dismissed, closed, or evicted. [Desktop Notifications Specification](https://specifications.freedesktop.org/notification/latest/)
