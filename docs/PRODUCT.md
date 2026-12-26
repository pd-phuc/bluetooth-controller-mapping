# AnyPad: product description

## Problem

Many Bluetooth controllers are made for phones. They work on a phone right away, but on a computer they offer only a cable or a 2.4 GHz receiver. When paired with a computer over Bluetooth anyway, they may:

- show up as a keyboard or an unknown device,
- have shifted or missing buttons,
- connect but send no input,
- drop the connection after a short time.

## Product

AnyPad makes phone-oriented Bluetooth controllers work on Windows and Linux as a standard controller (Xbox by default), using the computer's own Bluetooth. No cable, receiver or phone in between.

## Users

People who own one or more phone controllers and want to play on a computer without buying new hardware.

## Requirements

| # | Requirement | Target |
|---|---|---|
| R1 | Works with controllers in general | No model-specific logic in the core; differences live in profiles |
| R2 | Stable connection | 60 minutes of play without a drop caused by the computer |
| R3 | Low latency | AnyPad adds less than 1 ms for 99% of inputs |
| R4 | Correct layout | Every control the controller has maps to the right control on the virtual pad |
| R5 | One controller visible to games | The original is hidden while AnyPad runs |
| R6 | Recovers by itself | Reconnects within 3 seconds once the controller is reachable |
| R7 | Leaves no trace | All system settings are restored on exit |
| R8 | Adjustable | Users can remap controls, choose the virtual pad type and calibrate sticks and triggers |
| R9 | Windows and Linux | Same behavior and the same profiles on both |

## Out of scope

- Controllers with no Bluetooth (2.4 GHz only).
- Lowering the latency of the controller or the radio itself.
- Using a phone as a relay.
- Rumble, gyro and audio in the first release.
