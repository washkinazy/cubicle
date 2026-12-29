# Network management

Cubicle uses NetworkManager over the system D-Bus on Umbriel, niri, and Hyprland. Its bar icon shows the primary connection, with Wi-Fi signal strength when available. Hover to see the network name and the connectivity NetworkManager reports, including limited connectivity or a sign-in portal. The icon appears when NetworkManager is available. Remove `network` from the bar placement lists and restart Cubicle to hide the icon. The **Network** switch in Control Center controls all NetworkManager-managed connections, including wired and wireless. [NetworkManager D-Bus API](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.html)

Click the icon to open the network panel. Turn Wi-Fi on or off, choose an adapter when there are several, or click **Scan** to refresh nearby networks. Select a saved network to activate its existing profile, or enter a password for a new WPA or WPA2 Personal network. WPA3 access points and WPA2/WPA3 transition networks use SAE for new connections. **Disconnect Wi-Fi** disconnects the selected adapter and pauses its automatic connections until you reconnect it.

New open and personal Wi-Fi connections are temporary. NetworkManager keeps the profile until disconnection. Cubicle submits passwords directly to NetworkManager, and Wi-Fi actions use the desktop's existing NetworkManager permissions. If a permission requires interactive authorization, the session needs a PolicyKit authentication agent.

Ethernet and other primary links are shown as status. Hidden, enterprise, and legacy WEP profiles can be configured with NetworkManager's own tools. [NetworkManager D-Bus API](https://networkmanager.pages.freedesktop.org/NetworkManager/NetworkManager/gdbus-org.freedesktop.NetworkManager.html)
