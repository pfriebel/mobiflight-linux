# mfx – configure MobiFlight boards on Linux

mfx is the Linux half of a MobiFlight setup for X-Plane. On the Linux machine you set up
the Arduino boards and build the MobiFlight project; the boards and the `.mfproj` file then
go to the Windows machine, where the real MobiFlight Connector runs alongside X-Plane.
mfx never talks to a simulator.

```
 Linux (mfx)                                         Windows
 ───────────                                         ───────
 flash MobiFlight firmware   ──  Arduino board  ──►  MobiFlight Connector ◄─► X-Plane
 write device layout (.mfmc)                               ▲
 bench-test buttons / LEDs                                 │
 edit X-Plane items (.mfproj) ─────  .mfproj file  ────────┘
```

## Build
```
cargo build --release
cargo test
```
Needs `libudev` (Debian/Ubuntu: `sudo apt install libudev-dev pkg-config`). Flashing
firmware also needs `avrdude` from your package manager.

## Linux setup
Add yourself to the serial group, then log out and back in:
`sudo usermod -aG dialout $USER` (`uucp` on Arch).

## Usage

### Boards
```
mfx ports                                        # USB serial ports and detected MobiFlight boards
mfx fetch-firmware                               # download MobiFlight firmware (needs curl, tar/unzip)
mfx board-flash --port /dev/ttyUSB0 --type nano [--apply] [--reset] [--hex f] [--version 3.1.4]
mfx board-read  --port /dev/ttyUSB0 -o panel.mfmc       # save the board's device layout
mfx board-write panel.mfmc --port /dev/ttyUSB0 [--apply] # write a layout (dry run without --apply)
mfx monitor [my.mfproj] [--port /dev/ttyUSB0]    # print button/encoder events (and which item they hit)
```
`board-flash` installs MobiFlight firmware on a blank Nano/Uno/Mega; `--type` can't be
auto-detected. Flashing keeps the stored device layout. `--reset` installs the wipe firmware.

### Projects (`.mfproj`)
`.mfproj` is the working format, and mfx edits it in place. Items mfx doesn't understand
(servos, steppers, shift-register outputs, MobiFlight variables, other simulators) are kept
unchanged. Saving a file you haven't edited writes it back byte-for-byte, and an edit only
changes the fields it touches.
```
mfx new my.mfproj
mfx add-output my.mfproj --name "Gear Light" --controller "My Board/ SN-123" --dataref sim/cockpit/gear --pin "LED 1"
mfx add-output my.mfproj --name Alt --controller "My Board/ SN-123" --dataref sim/altitude --seg MAX1:1 --digits 0,1,2,3 --transform '$ / 10'
mfx add-input  my.mfproj --name Gear --controller "My Board/ SN-123" --device GearSw \
    --on onPress=cmd:sim/flight_controls/landing_gear_down --on onRelease=set:sim/foo:0
mfx remove     my.mfproj "Gear Light"
mfx validate   my.mfproj                 # summary plus the items mfx can't edit
mfx export     old.mcc                   # convert a legacy .mcc to old.mfproj
```
Legacy `.mcc` files are import-only, and any items mfx can't represent are dropped (and
listed) when you convert one. For a lossless conversion, open the `.mcc` in MobiFlight
Connector and save it as `.mfproj` there.

### Editor
`mfx my.mfproj` (or `mfx tui my.mfproj`) opens the terminal editor.

| Key | Action |
|---|---|
| ↑/↓, j/k, PgUp/PgDn | select item |
| space | toggle item active |
| d | delete item |
| s | save the `.mfproj` (opening a `.mcc` saves a new `.mfproj` next to it) |
| c | connect to / disconnect from the detected boards for bench testing |
| t | (connected) toggle a test pattern on the selected output |
| r | rescan serial ports |
| q | quit (asks again if there are unsaved changes) |

While connected, pressing a button or turning an encoder logs the event and selects the
item configured for it.

## Supported
Buttons and encoders (including input shift registers and multiplexers), outputs/LEDs
(on/off and PWM), MAX7219 7-segment modules, I2C LCDs. X-Plane datarefs and commands,
modifiers (transform, comparison, interpolation), preconditions and config references.

## Not editable (kept as-is in `.mfproj`)
Servos, steppers, shift-register outputs, analog inputs, non-X-Plane sources and actions,
MobiFlight variables. Firmware flashing on the Arduino Micro is not supported.

See `docs/hardware-status.md` for what has been checked against real boards and a real
MobiFlight install, and `docs/architecture.md` for the code layout.
