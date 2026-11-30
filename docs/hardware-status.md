# Hardware / interoperability status

What is known to work against real hardware or real MobiFlight, versus only covered by
unit tests or inferred. Update this when something is tried on the bench.

Status: **verified** = tried on real hardware/software; **tested** = unit tests against
real files or fakes only; **inferred** = written from documentation or guesswork.

| Area | Status | Notes |
|---|---|---|
| Firmware flash on Nano (`board-flash`) | verified | before the move to Linux; stored device layout survived the flash |
| Firmware flash on Uno / Mega | tested | same avrdude path as Nano (`arduino`/`wiring` programmers) |
| Firmware flash on Micro | not supported | avr109 (Caterina) bootloader needs a 1200-baud touch reset first |
| `board-read` / `board-write` (`.mfmc`) | tested | `samples/adf.mfmc` matches what a board reported |
| Bench test (`monitor`, editor `c`/`t`) | tested | fake board only; never run against a real board |
| `.mfproj` unedited round-trip | tested | byte-identical for the ToLiss fixture |
| `.mfproj` edited items | tested | only edited fields change; **not yet opened in Windows MobiFlight** |
| `.mfproj` for new items (`add-*`) | inferred | field names for LED / LCD / interpolation only checked against fixtures |
| `.mcc` import (X-Plane) | tested | ZIBO MCP/EFIS/overhead fixtures |
| Running on Linux | partly | builds and tests pass; editor runs; no board connected yet |

## Linux-specific to check
- Board auto-detect via USB VID/PID under udev (`/dev/ttyACM*`, `/dev/ttyUSB*`).
- Serial permissions (`dialout` / `uucp` group).
- DTR reset behaviour on connect (Nano/Uno reset when the port opens).
- `avrdude` from the distro package vs. the one bundled in MobiFlight releases.

## Round trip to check on Windows
1. Edit a real project here (toggle an item, add one with `add-output`), then open it in
   MobiFlight Connector and run it against X-Plane.
2. Save it in MobiFlight, bring it back, and confirm `mfx validate` still reads it.
