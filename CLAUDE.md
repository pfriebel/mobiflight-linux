# mfx

Linux-native, X-Plane-only replacement for MobiFlight Connector. Single Rust crate:
library (`src/lib.rs`) plus a thin clap CLI (`src/main.rs`). User docs are in `README.md`;
design notes in `docs/architecture.md`; what has/hasn't been checked on real hardware in
`docs/hardware-status.md` (keep it current when something gets verified).

## Commands
Cargo comes from rustup; if `cargo` is not on PATH, run `source ~/.cargo/env` first.
```
cargo build
cargo test                      # unit tests live next to the code; fixtures in tests/fixtures/
cargo clippy --all-targets
cargo run -- validate tests/fixtures/zibo_mcp_xp11.mcc
```
Runtime needs `libudev` (serialport) and, for `board-flash`, `avrdude`.

## Layout
- `src/board/` — serial side: `protocol` (CmdMessenger codec), `device` (GetConfig parsing),
  `defs` (embedded `boards/*.board.json`, USB matching), `layout` (read/write the board's
  stored config), `mfmc` (`.mfmc` file format), `flash` (avrdude firmware install).
  `mod.rs` holds the live `Board` session and the `BoardApi` trait.
- `src/config/` — `Project` model, `mcc` / `mfproj` importers (+ `.mfproj` export),
  `expr` (MobiFlight-compatible transform expressions), `author` (CLI item builders).
- `src/sim/xplane.rs` — UDP RREF/DREF/CMND; `SimApi` trait.
- `src/engine.rs` — maps board events to sim actions and sim values to outputs.
- `src/app.rs` — wiring/event loop; `src/ui/tui.rs` — ratatui front end.

## Conventions
- Engine depends only on the `BoardApi` / `SimApi` traits so it can be tested with fakes;
  keep hardware and network code behind them.
- Unsupported MobiFlight content is skipped with a warning on import, never a hard error
  for the whole file.
- `samples/` and `tests/fixtures/` are real MobiFlight files kept byte-for-byte
  (`-text` in `.gitattributes`); don't reformat them.
- Code is not yet `rustfmt`-clean and has a few clippy lints inherited from the original
  port; avoid mixing mass reformatting into functional changes.
