# Hardware / interoperability status

What is known to work against real hardware or real MobiFlight, versus only covered by
unit tests or inferred. Update this when something is tried on the bench.

Status: **verified** = tried on real hardware/software; **tested** = unit tests against
real files or fakes only; **inferred** = written from documentation or guesswork.

| Area | Status | Notes |
|---|---|---|
| Firmware flash on Nano (`board-flash`) | verified | before the move to Linux; stored device layout survived the flash. On Linux via the GUI: fresh FTDI Nano clone flashed to 3.1.4 (distro avrdude) |
| Firmware flash on Uno / Mega | tested | same avrdude path as Nano (`arduino`/`wiring` programmers) |
| Firmware flash on Micro | not supported | avr109 (Caterina) bootloader needs a 1200-baud touch reset first |
| `board-read` (`.mfmc`) | verified | Linux, Nano clone (FTDI) `adf`, fw 3.1.4: layout matches `samples/adf.mfmc` (no `PowerSavingTime` in the read) |
| `board-write` (`.mfmc`) | verified | via the GUI (same `layout::write`): Linux, `adf` board, added a button on A3 (pin 17); written, read back and verified |
| Bench test: inputs (`monitor`) | verified | Linux, `adf` board: encoders onLeft/onRight and button onPress/onRelease, each matched to its `.mfproj` item. onLeftFast/onRightFast not seen; onHold/onLongRelease are probably computed by MobiFlight Connector, not sent by firmware |
| Bench test: 7-segment outputs (editor `t`) | verified | Linux, `adf` board: MAX7219 modules show 8s and blank again |
| Bench test: pin/LED and LCD outputs | tested | fake board only; no such device on the test board |
| Board auto-detect | verified | Linux, `/dev/ttyUSB0` found by USB id; FTDI/CH340 ids are shared by Nano/Uno/Mega, so the type comes from the firmware |
| GUI: detect + read board | verified | Linux, `adf` board: found on `/dev/ttyUSB0` at startup, layout and pin map match `samples/adf.mfmc` |
| GUI: live test | verified | Linux, `adf` board: connects, lists the stored devices, the newly written A3 button shows its events, and the 7-segment toggles light and blank both MAX7219 modules |
| GUI: per-control test (Board Setup pane) | partly | Linux, `Test Nano`: connects from the pane, waits for the selected button, and switches to "write first" when its pin is edited. User tested several controls on hardware, including a MAX7219 7-segment (DIN 6, CS 7, CLK 8) showing 8888. The reconnect after a write not confirmed |
| GUI: hotplug (replug while open) | verified | Linux, Nano: replugged while the GUI was open, recognised again automatically. Fakes cover the retry while it boots and that edits are kept |
| GUI: write layout | verified | see `board-write` |
| GUI: flash firmware | verified | Linux, fresh Nano clone: reset firmware installed (board then not recognised as MobiFlight), then MobiFlight 3.1.4 flashed and read back |
| GUI: choose MobiFlight version | tested | fakes, plus the real GitHub release list format; per-release download not yet tried on hardware |
| `.mfproj` unedited round-trip | tested | byte-identical for the ToLiss fixture |
| `.mfproj` edited items | tested | only edited fields change; **not yet opened in Windows MobiFlight** |
| `.mfproj` for new items (`add-*`) | inferred | field names for LED / LCD / interpolation only checked against fixtures |
| GUI Inputs page: button → command | verified | Board configured and project made on Linux (Nano `SN-F4D-8FB`), then moved to the Windows sim PC: MobiFlight Connector saw the board as a native MobiFlight board, opened the mfx `.mfproj` and associated it with the board, and passed the button's command to X-Plane. Dataref (Set dataref / Toggle) actions are only checked on Linux so far |
| `.mcc` import (X-Plane) | tested | ZIBO MCP/EFIS/overhead fixtures |
| Running on Linux | partly | builds, tests pass, GUI runs, board read/write + input test work; needs the `dialout` group |

## Linux-specific to check
- DTR reset behaviour on connect (Nano/Uno reset when the port opens). It worked on the
  FTDI Nano with the 2000 ms delay; untested on CH340 or native-USB boards.
- `avrdude` from the distro package vs. the one bundled in MobiFlight releases.

## Round trip to check on Windows
1. Edit a real project here (toggle an item, add one with `add-output`), then open it in
   MobiFlight Connector and run it against X-Plane.
2. Save it in MobiFlight, bring it back, and confirm `mfx validate` still reads it.
3. Done for a button command (see the table). Still to try: a *Set dataref* action, and a
   project with several boards.
4. Wipe and reflash a board: does it keep its serial? If not, use **Move to this board**.
