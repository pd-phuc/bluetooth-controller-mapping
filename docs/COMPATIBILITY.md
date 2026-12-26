# Tested controllers

| Controller | Mode | System | Bluetooth adapter | Result |
|---|---|---|---|---|
| GameSir T1s | Android (`A + Home`) | Ubuntu, Linux 7.0, BlueZ 5.85 | Realtek RTL8852BU | Works with the anti-disconnect settings |

## GameSir T1s

- Identifies as `FFFF:0450`; sometimes as an Apple keyboard, `05AC:022D`.
- With default Bluetooth settings it drops about 30 seconds after connecting (HCI reason `0x22`).
- With basic packets it stayed connected for more than 11 minutes. The 60-minute test is still to be done.
- It sometimes connects but sends no input. Not yet seen with AnyPad running.
- Face buttons, triggers and both sticks confirmed in Chrome. Rumble not tested.
- If the computer disconnects it while it stays powered on, it may not answer new connection attempts (seen once: three timeouts in a row). Turning it off and on is reliable so far.
- The sticks were once reported off-center after such a reconnect, and correct after a power cycle. Cause not confirmed.
