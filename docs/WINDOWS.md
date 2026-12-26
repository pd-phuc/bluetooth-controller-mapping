# Windows feasibility (M3)

Checked on 2026-12-26 from official documentation and project pages. Nothing has been measured on Windows yet.

## Decision so far

**Continue with Windows, on the default Bluetooth stack.** Everything around Bluetooth has a usable solution. Whether the default stack can keep every controller connected has to be measured, see "Open question".

| Need | Choice | Why |
|---|---|---|
| Virtual pad | [VIIPER](https://github.com/Alia5/VIIPER) | Actively developed. Emulates Xbox 360, DualShock 4 and Switch 2 Pro. Its authors report well under 0.1 ms on the same computer |
| Driver for it | [usbip-win2](https://github.com/vadimgrn/usbip-win2) | Signed driver, Windows 10 1903 or later. Administrator rights only for installation |
| Hiding the original | [HidHide](https://github.com/nefarius/HidHide) | Latest release is from May 2024, but the established tool for this |
| Reading the controller | Windows HID | To be confirmed by the probe |

Not chosen: [ViGEmBus](https://github.com/nefarius/ViGEmBus). Its signed driver still exists, but the project is archived and gets no fixes. It is the fallback if VIIPER causes trouble.

VIIPER is GPL-3.0. AnyPad would run it as a separate program and talk to it over a local connection, which its authors allow for software under other licenses.

## Open question: the 30-second drop

On Linux the drop is avoided by changing packet types, role and link policy. Windows documents no way for a program to change these. The only documented command channel, `IOCTL_BTH_HCI_VENDOR_COMMAND`, is meant for vendor-specific commands and needs administrator rights.

| Measured on Windows | Then |
|---|---|
| Stays connected | Build M5 on the default stack |
| Drops at about 30 seconds | Controllers without the problem still work. For the others, use a dedicated USB Bluetooth dongle |

A dedicated dongle would be taken away from Windows with the WinUSB driver and controlled by AnyPad directly. [BTstack](https://github.com/bluekitchen/btstack) supports this but restricts commercial use; [Bumble](https://github.com/google/bumble) is an alternative. Both need more work than the default stack.

## The probe

`tools/windows-probe` records connections, drops and whether input arrives. It is read-only, needs no administrator rights, and counts input without reading which keys were pressed. CI builds `windows-probe.exe`.

Run it, turn the controller on and keep pressing buttons for 3 minutes. The result is saved to `anypad-windows-probe.txt`.
