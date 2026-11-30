# mfx – Linux X-Plane connector for MobiFlight boards

A simplified, Linux-native, X-Plane-only replacement for MobiFlight Connector.
It talks to MobiFlight-firmware Arduino boards (Mega/Micro/Nano) over serial and to
X-Plane over UDP (port 49000).

## Build
```
cargo build --release
cargo test
```

## Linux setup
Add yourself to the serial group, then re-login: `sudo usermod -aG dialout $USER`
(`uucp` on Arch).

## Usage
```
mfx ports                              # list serial ports / detected boards
mfx import cfg.mcc -o cfg.json         # convert .mcc/.mfproj to native JSON
mfx validate cfg.mfproj                # show what imports and what is skipped
mfx run cfg.mfproj --host 127.0.0.1    # headless
mfx [cfg.mfproj] [--port /dev/ttyACM0]   # no subcommand = open the TUI (also works with no boards / no X-Plane)
```
### Board setup (device layout and firmware)
```
mfx board-read  --port COM5 -o adf.mfmc          # read the board's stored layout into a MobiFlight .mfmc
mfx board-write adf.mfmc --port COM5 [--apply]   # write a .mfmc to the board (dry run without --apply)
mfx fetch-firmware                               # download MobiFlight firmware + avrdude (needs curl, tar/unzip)
mfx board-flash --port COM5 --type nano [--apply] [--reset] [--hex f] [--version 3.1.4]
```
`board-flash` installs MobiFlight firmware on a blank Nano/Uno/Mega (the `--type` can't be auto-detected).
On Linux, install `avrdude` from your package manager; on Windows the fetched release bundles it.
Flashing keeps the stored device layout (verified on a Nano); `--reset` installs the wipe firmware.

### Authoring on Linux, running MobiFlight on Windows
Build configs here and open the exported `.mfproj` in MobiFlight Connector on the sim machine:
```
mfx new my.json
mfx add-output my.json --name "Gear Light" --controller "My Board/ SN-123" --dataref sim/cockpit/gear --pin "LED 1"
mfx add-output my.json --name Alt --controller "My Board/ SN-123" --dataref sim/altitude --seg MAX1:1 --digits 0,1,2,3 --transform '$ / 10'
mfx add-input  my.json --name Gear --controller "My Board/ SN-123" --device GearSw \
    --on onPress=cmd:sim/flight_controls/landing_gear_down --on onRelease=set:sim/foo:0
mfx export my.json            # writes my.mfproj
```
`import`/`export` also converts existing `.mcc`/`.mfproj`. Export is X-Plane only: items using other
sources, steppers/servos/shift-register outputs are dropped on import. Exported files use the
documented MobiFlight JSON shape (round-trip tested against `.mfproj`/`.mcc` fixtures) but
have not been opened in a real Windows MobiFlight yet. The board's own device layout
(EEPROM config) can be read and written with `mfx board-read` / `board-write`.

TUI keys: `d` delete item, `x` export `.mfproj`,  up/down select, space toggle item, `s` save native JSON (`<project>.mfx.json`), `q` quit.

## Supported
Buttons, encoders (incl. input shift registers / multiplexers), outputs/LEDs (on/PWM),
MAX7219 7-segment modules, I2C LCDs; X-Plane datarefs and commands; modifiers
(transform, comparison, interpolation), preconditions and config references.

## Not supported (skipped with a warning on import)
Servos, steppers, shift-register outputs, analog inputs, non-X-Plane sources/actions,
variable preconditions, HID devices, firmware flashing on the Arduino Micro.

Note: `.mfproj` JSON field names for LED/LCD/interpolation are inferred and only verified
against the bundled fixtures.

## Development
See `docs/architecture.md` for the module layout and `docs/hardware-status.md` for what has
been verified on real hardware.
