# Notifications

Cubicle takes desktop notifications from applications over the session D-Bus when no other daemon owns the notification service. Set `enabled: false` under `notifications` to disable it. The settings below are the defaults.

```yaml
notifications:
  placement: "follow-bar"
  timeout_ms: 5000
  history_limit: 50
  do_not_disturb: false
```

If another service already owns `org.freedesktop.Notifications`, Cubicle leaves it in control and reports the conflict in the history panel. Cubicle retries after the name is released. To switch back, disable Cubicle notifications, restart Cubicle, and start the previous daemon.

The bar shows a bell when notification history has entries and a muted bell whenever **Do Not Disturb** is on. The muted bell takes precedence. With empty history and Do Not Disturb off, the icon is hidden. Click either bell to open history, or run or bind `cubicle notifications` at any time. If you use a custom bar layout, place `notifications` in the desired region. The history panel lists recent notifications and offers **Do Not Disturb** and **Clear history**. Close it with the button or Escape. History and the in-session Do Not Disturb state reset when Cubicle exits.

Set `notifications.placement` to `top-left`, `top-center`, `top-right`, `bottom-left`, `bottom-center`, or `bottom-right` to choose the popup location. `follow-bar` places the popup on the right, on the same edge as the bar. Popups inset by the bar height when they share its edge. The history panel stays on the bar edge. Restart Cubicle after changing placement.

One popup shows the most recent active notification. The history panel shows earlier notices and offers action buttons while each notice is active. Do Not Disturb silences ordinary popups while keeping their history. Critical notifications can still appear. Clear history removes archived entries. The popup's **Dismiss** button closes that notification.

Cubicle supports plain-text titles and bodies, actions, expiry, and requests to replace or close a notification from its sender. The service limits active notifications to 32 and accepts up to six actions per notice. An explicit positive expiry is capped at one hour. An expiry of zero leaves the notice active until it is dismissed, closed, or evicted. [Desktop Notifications Specification](https://specifications.freedesktop.org/notification/latest/)
