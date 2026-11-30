# Hardware / interoperability status

What is known to work against real hardware or real MobiFlight, versus only covered by
unit tests or inferred. Update this when something is tried on the bench.

Status: **verified** = tried on real hardware/software; **tested** = unit tests against
real files or fakes only; **inferred** = written from documentation or guesswork.

| Area | Status | Notes |
|---|---|---|
| Firmware flash on Nano (`board-flash`) | verified | stored device layout survived the flash |
| Firmware flash on Uno / Mega | tested | same avrdude path as Nano (`arduino`/`wiring` programmers) |
| Firmware flash on Micro | not supported | avr109 (Caterina) bootloader needs a 1200-baud touch reset first |
| `board-read` / `board-write` (`.mfmc`) | tested | `samples/adf.mfmc` matches what a board reported |
| `.mcc` import (X-Plane) | tested | ZIBO MCP/EFIS/overhead fixtures |
| `.mfproj` import | tested | ToLiss overhead fixture |
| `.mfproj` export | tested | round-trips through the importer; **never opened in Windows MobiFlight** |
| `.mfproj` field names for LED / LCD / interpolation | inferred | only checked against the bundled fixtures |
| Running on Linux | unknown | developed on Windows (`COM` ports); first Linux run pending |
| X-Plane 11 / 12 UDP live | unknown | packet format unit-tested only |

## Linux-specific to check
- Board auto-detect via USB VID/PID under udev (`/dev/ttyACM*`, `/dev/ttyUSB*`).
- Serial permissions (`dialout` / `uucp` group).
- DTR reset behaviour on connect (Nano/Uno reset when the port opens).
- `avrdude` from the distro package vs. the one bundled in MobiFlight releases.
