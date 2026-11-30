# Architecture

```
 MobiFlight board(s)                                        X-Plane
  (Arduino, serial)                                       (UDP :49000)
        |                                                      |
  board::Board  --BoardEvent-->  app::App  <--SimEvent--  sim::xplane::XPlane
   (BoardApi)                   event loop                  (SimApi)
        ^                           |                          ^
        |                           v                          |
        +---- set outputs ---  engine::Engine  --- DREF / CMND -+
                                    ^
                                    |
                           config::Project  <-- .mcc / .mfproj / native JSON
```

## Runtime flow
1. `App::start` connects to X-Plane and to each board (auto-detected through
   `board::defs::discover` by USB id, or forced with `--port`). Each board and the sim
   run on their own threads and send events into one channel.
2. `Engine::new` binds each project item to a board by matching the item's controller
   serial against the board's `BoardInfo`, and subscribes (RREF) to the datarefs that
   outputs need at `OUTPUT_HZ`.
3. `App::pump` drains the channel:
   - `SimEvent::Value` → `Engine::on_sim_value` → recompute affected outputs (modifiers,
     preconditions, config refs via `config::expr`) → send to the board only if the
     rendered value changed.
   - `BoardEvent` (button/encoder/…) → `Engine::on_board_event` → matching input actions
     → `SimApi::write_dataref` / `SimApi::command`.
   - `SimEvent::Connected` → `Engine::refresh` re-sends everything; on silence the
     X-Plane client re-subscribes.
4. The TUI (`ui::tui`) or headless `mfx run` calls `pump` in a loop.

## Modules
| Module | Role |
|---|---|
| `board` | `Board` serial session, handshake, `BoardApi` trait |
| `board::protocol` | CmdMessenger codec (`id,arg,arg;`) and command ids |
| `board::device` | parse the device list from the firmware's GetConfig reply |
| `board::defs` | built-in MobiFlight board definitions (`boards/*.json`), USB matching, avrdude settings |
| `board::layout` | read/write the board's stored device layout over serial |
| `board::mfmc` | `.mfmc` XML ⇄ wire format for that layout |
| `board::flash` | install firmware with `avrdude`, fetch MobiFlight releases |
| `config` | `Project` / `Item` model, native JSON load/save, `load_any` |
| `config::mcc` | `.mcc` (XML) importer |
| `config::mfproj` | `.mfproj` (JSON) importer and exporter |
| `config::expr` | expression evaluator for transforms/comparisons |
| `config::author` | build items from CLI arguments (`add-output`, `add-input`) |
| `sim::xplane` | X-Plane UDP packets and client |
| `engine` | binding and value/event mapping |
| `app` | wiring and the event loop |
| `ui::tui` | terminal UI |

## Testing
Unit tests sit in each module. The engine is tested against fake `BoardApi`/`SimApi`
implementations; importers are tested against real files in `tests/fixtures/`.
Nothing exercises real serial ports or a running X-Plane automatically. See
`hardware-status.md` for what has been tried by hand.
