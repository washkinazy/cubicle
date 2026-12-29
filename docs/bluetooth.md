# Bluetooth

Cubicle shows a Bluetooth icon at its configured bar position when BlueZ reports a Bluetooth adapter. The icon indicates whether an adapter is on and whether devices are connected. Hover for details and click to open the Bluetooth panel. Remove `bluetooth` from the bar placement lists and restart Cubicle to hide the icon. Control Center can still switch Bluetooth on or off.

Choose an adapter if you have more than one. Turn Bluetooth on or off, connect or disconnect paired devices, or select **Forget** and confirm to remove a pairing. **Scan** looks for nearby devices for up to 20 seconds. **Stop scan** or closing the panel ends Cubicle's scan. Devices other applications have already discovered can also appear in the list.

Put the remote device in pairing mode before scanning. Select **Pair** beside the device and follow the prompt if BlueZ requests a PIN or passkey. Compare a confirmation number with the number shown on your device before approving. Some keyboards ask you to type a code on the keyboard itself. After pairing, select **Connect** if the device has not connected automatically. Cancel or close the panel to end Cubicle's pending pairing request.

The panel uses BlueZ on the system D-Bus. Install and enable your distribution's BlueZ service if Bluetooth is unavailable. The logged-in session needs permission to control the adapter. Cubicle registers a temporary pairing agent for the selected device. Incoming pairing and service authorization remain with the system's existing policy. [BlueZ Adapter API](https://github.com/bluez/bluez/blob/master/doc/org.bluez.Adapter.rst) · [BlueZ Agent API](https://github.com/bluez/bluez/blob/master/doc/org.bluez.Agent.rst)
