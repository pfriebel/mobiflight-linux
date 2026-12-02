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

### Board GUI
`mfx` (or `mfx gui`) opens the board window:

- **Boards** (top): plugged-in USB boards, detected automatically (**Refresh** looks
  again). Selecting one reads its name, firmware and stored layout.
- **Board Setup**: the board's controls on the left; **Add new…** adds a button, encoder,
  output or MAX7219 7-segment module. The selected control is edited on the right: name,
  options and one pin list per pin, taken from the board's real pins, with analog pins under
  their board labels (`A0`…; the Nano's A6/A7 are analog-only and not offered). Pins used by
  another control are grey but can still be picked; a warning then names the other control.
  **Swap left and right pins** fixes an encoder that counts the wrong way.
  Conflicts, pins the board doesn't have, device limits and the EEPROM size are checked as
  you type. Under the editor, **Test on the board** checks the selected control on the
  real board once it is stored there as shown: a button or encoder lights up and lists its
  latest events, an output can be switched on, a 7-segment module shows `8888` with a
  brightness slider. Editing the control under test ends the test connection; it comes back by itself after
  writing. Along the bottom: open and save `.mfmc` files (the format MobiFlight Connector
  uses), start a new layout, **Write to board** (stores the layout and reads it back to
  verify it) and **Update firmware…**.
- **Inputs**: say what each button does in X-Plane and save it as a MobiFlight project
  (`.mfproj`) to open in MobiFlight Connector on Windows. **New…** / **Open…** a project
  (one project can hold all your boards, e.g. one per aircraft; the last one reopens at
  start). Select a button, then for **On press** and **On release** choose *Run command*
  (an X-Plane command such as `sim/autopilot/servos_toggle`) or *Set dataref* with a value
  (`1`, `0`, or *Toggle* = `1-$`). Items are tied to the board's serial number, so the board
  must have been read. Items whose control was renamed or removed are listed under **Not on
  this board** to reassign or remove; items of other boards are kept. Connect to see which
  row a pressed button is. Encoders come next. Renaming a control in Board Setup takes
  its assignments along.
  **Browse…** next to a command or dataref opens a picker: search by words, or browse by
  aircraft and system. It uses the lists you load there: **Get HubHop list** downloads the
  community list MobiFlight's own preset panel uses (named commands and datarefs for many
  aircraft), and **Import X-Plane lists…** takes `Commands.txt` and `DataRefs.txt` copied
  from `X-Plane 12/Resources/plugins` on the sim PC (every default path, with dataref types
  and whether they can be set). The field also suggests matches while you type. Paths in no
  list (add-on plugins) can still be typed.
- **Outputs**: connect to the board, light outputs and show `88888888` on 7-segment
  displays. It uses the layout stored on the board.
- **Update firmware…**: pick the MobiFlight Connector version your Windows PC runs (typed, or chosen
  from the downloaded versions or the list on GitHub, betas included), download it, and flash
  the firmware that version expects, so Connector won't ask to update the board. **Wipe the
  board** installs MobiFlight's reset firmware. Flashing needs `avrdude`
  (`sudo apt install avrdude`).

To start it from the desktop menu after `cargo install --path .`:
`sed "s|^Exec=.*|Exec=$HOME/.cargo/bin/mfx gui|" packaging/mfx.desktop > ~/.local/share/applications/mfx.desktop`
(the full path matters because desktop launchers don't always have `~/.cargo/bin` on `PATH`).

The GUI needs an X11 or Wayland desktop with OpenGL. Devices mfx can't edit yet
(servos, steppers, LCDs, shift registers and so on) are shown but stop **Write to board**.
They are kept when you save a `.mfmc`.

### Boards (command line)
```
mfx ports                                        # USB serial ports and detected MobiFlight boards
mfx fetch-firmware [--release 11.3.1]            # download a MobiFlight release's firmware (needs curl, unzip)
mfx board-flash --port /dev/ttyUSB0 --type nano [--release 11.3.1] [--apply] [--reset] [--hex f] [--version 3.1.4]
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

### Project editor (terminal)
`mfx my.mfproj` (or `mfx tui my.mfproj`) opens the terminal project editor.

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
