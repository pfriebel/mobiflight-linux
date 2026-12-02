# mfx

Linux tool for preparing MobiFlight setups: flash and configure the Arduino boards,
bench-test their I/O, and edit X-Plane `.mfproj` projects. The boards and files are then
used by the real MobiFlight Connector on a Windows machine running X-Plane.
**There is no simulator connection, and none should be added.**

Single Rust crate: library (`src/lib.rs`) plus a clap CLI (`src/main.rs`). User docs are
in `README.md`, design notes in `docs/architecture.md`, and what has or hasn't been
checked on real hardware in `docs/hardware-status.md` (keep that current).

## Commands
Cargo comes from rustup; if `cargo` is not on PATH, run `source ~/.cargo/env` first.
```
cargo build
cargo test                      # unit tests live next to the code; fixtures in tests/fixtures/
cargo clippy --all-targets
cargo fmt
cargo run -- validate tests/fixtures/toliss_mini_ovh.mfproj
```
Runtime needs `libudev` (serialport), an X11/Wayland desktop with OpenGL for the GUI, and,
for flashing, `avrdude`.

## Layout
- `src/board/`: serial side. `protocol` (CmdMessenger codec), `device` (GetConfig parsing),
  `defs` (embedded `boards/*.board.json`, USB discovery), `edit` (layout rules: pin
  conflicts, limits, EEPROM size), `layout` (read/write the board's
  stored config), `mfmc` (`.mfmc` file format), `flash` (avrdude firmware install),
  `bench` (live I/O test). `mod.rs` holds the `Board` session and the `BoardApi` trait.
- `src/config/`: `Project` model; `mfproj` (lossless import/export), `mcc` (legacy
  import), `expr` (MobiFlight expressions), `author` (item builders and the project edits
  the GUI uses, e.g. `set_button_event`; items are matched to boards by serial).
- `src/ui/gui/`: GUI (egui, `mfx gui`, the default). `state.rs` holds the logic behind
  the `Ops` trait (tested with fakes), `state/assign.rs` the Inputs page (project + button
  assignments); `mod.rs` only draws. Generated items must match what MobiFlight writes
  (key set and order are tested against `tests/fixtures/`).
- `src/ui/tui.rs`: terminal project editor.

## Rules
- `.mfproj` round-trips must stay lossless: never drop or rewrite fields mfx doesn't
  model. New item fields go through `item_json` and are merged via `Origin`; extend the
  round-trip tests in `config/mod.rs` when touching import/export.
- Unsupported MobiFlight content becomes `ItemKind::Unsupported`, never an error for the
  whole file.
- Bench and editor logic must work through `BoardApi` so they can be tested with fakes.
- `samples/` and `tests/fixtures/` are real MobiFlight files kept byte-for-byte
  (`-text` in `.gitattributes`); don't reformat them.
- Keep the library core (`config/`, `xplane.rs`, `board/` protocol, defs and edit rules) free of Linux-only
  assumptions, so it could later back a Windows tool (e.g. an MCP server for mainstream MobiFlight users).
  No hard-coded `/dev/tty*` or `~/.cache` paths, shelling out to Unix tools, or `cfg(unix)`-only code there;
  use crates such as `dirs` and `std::path`. Linux-specific bits (udev, avrdude, desktop launcher) stay at the edges.
- Keep `cargo fmt --check` (max_width 120, see `rustfmt.toml`) and
  `cargo clippy --all-targets` clean.
