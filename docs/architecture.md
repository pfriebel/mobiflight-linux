# Architecture

mfx prepares MobiFlight hardware and project files on Linux. It doesn't connect to a
simulator; MobiFlight Connector on Windows does that with the boards and files made here.

```
             serial (CmdMessenger)                         files
 Arduino  ◄───────────────────────►  board::*      config::*  ◄──►  .mfproj / .mcc
 (MobiFlight firmware)               │  flash, layout (.mfmc)     │
                                     │  bench (live I/O test) ◄───┤ (items name the events,
                                     ▼                            │  outputs get test patterns)
                       ui::gui (boards) / ui::tui / main.rs ◄─────┘
```

## Modules
| Module | Role |
|---|---|
| `board` | `Board` serial session, handshake, `BoardApi` trait (outputs), `BoardEvent` (inputs) |
| `board::protocol` | CmdMessenger codec (`id,arg,arg;`) and command ids |
| `board::device` | parse the device list from the firmware's GetConfig reply |
| `board::defs` | built-in MobiFlight board definitions (`boards/*.json`), USB discovery, avrdude settings |
| `board::layout` | read/write the board's stored device layout over serial |
| `board::mfmc` | `.mfmc` XML ⇄ wire format for that layout |
| `board::flash` | install firmware with `avrdude`; fetch MobiFlight releases into one cache folder each (`~/.cache/mfx/mobiflight/<version>`, only `firmware/` and `Boards/`); the firmware version comes from the release's own board files |
| `board::bench` | live test: match input events to project items, drive outputs with test patterns |
| `board::edit` | layout editing rules: pins per device, conflicts, board limits, EEPROM size, new-device defaults |
| `config` | `Project` / `Item` model, `load_any`, atomic `.mfproj` save |
| `config::mfproj` | `.mfproj` (JSON) import and lossless export |
| `config::mcc` | legacy `.mcc` (XML) import |
| `config::expr` | MobiFlight-compatible expression evaluator (transforms, comparisons) |
| `config::author` | build items from CLI arguments (`add-output`, `add-input`) |
| `xplane` | catalog of X-Plane commands and datarefs (HubHop presets, X-Plane's `Commands.txt` / `DataRefs.txt`): parsing, merging by path, aircraft/system groups, search; lists kept in the user cache folder (`dirs`) under `mfx/xplane` |
| `ui::gui` | board GUI (egui). `state::App` holds all logic and runs serial jobs on background threads through the `Ops` trait; `mod.rs` only draws it and collects `Action`s |
| `ui::tui` | terminal project editor (`Editor` holds the state; `run` draws it and handles keys) |

## Lossless `.mfproj` round-trip
`.mfproj` is the working format, and files have to come back to MobiFlight Connector
without losing anything mfx doesn't model.

- On import every item keeps an `Origin`. That holds `raw`, the item's original JSON, and
  `baseline`, the JSON mfx would generate for the item as it was imported.
- On export mfx generates JSON for the item's current state and three-way merges it
  (`mfproj::merge`). Where generated equals baseline, `raw` is kept. Otherwise only the
  differing keys are replaced, recursively. Keys mfx doesn't know about stay untouched.
  If an object's `Type` changes (for example the output device changes from a pin to a
  7-segment display), that object is replaced as a whole.
- Items mfx can't model become `ItemKind::Unsupported`. Only `Name` and `Active` can change.
- The document outside the items (`Sim`, `Aircraft`, `Features`, `ConfigFiles` labels and
  so on) is kept from `Project::source`. Items stay in their original `ConfigFiles` entry
  (`Item::file`).
- `serde_json`'s `preserve_order` keeps key order, so an unedited file is written back
  byte-identical (tested against `tests/fixtures/toliss_mini_ovh.mfproj`).

`.mcc` has no such origin. Converting one produces a fresh `.mfproj`, and its unsupported
items are dropped with a warning.

## GUI
`mfx gui` (the default with no arguments) configures boards (Board Setup, Outputs test,
firmware) and assigns X-Plane actions to buttons (Inputs page). `App::tick` runs every frame: it collects finished
jobs, live events and hotplug changes (a port rescan every 2 s). A newly plugged port
with a known board USB id is read in the background after 1.5 s (time to boot, and for udev
to set permissions), up to 3 tries; this only updates the board's identity and stored layout,
never the layout being edited. Other serial devices are only read when clicked. Every job opens the
serial port itself, so starting one drops the live test connection first. The live test
shows the layout stored on the board, not the edited one.

### Inputs page (project assignments)
`state/assign.rs` holds one `ProjectDoc` (a `config::Project` plus its file) for all boards.
Edits go through `config::author` (`set_button_event`, `reassign`, `move_board_items`), so
they stay plain library functions. MobiFlight identifies a board by the serial in
`Controller`, so items are matched by serial and the name part is refreshed on edit.
`App::input_view` lists the selected board's buttons and encoders (from the edited layout
when it belongs to that board, so unwritten controls can be assigned), the board's items
whose control is gone (orphans), and the other boards in the project. New items are
written the way MobiFlight writes them (no empty lists, inputs without
`DeviceType`/`DeviceName`, same key order), checked against the ToLiss fixture. The last
saved or opened project path is kept in `$XDG_CONFIG_HOME/mfx/last-project`.
Renaming a control in the layout retargets its items (`author::items_using` / `retarget`):
the items are picked when the rename starts and carried through every keystroke, so
typing past another control's name doesn't take that control's items.

### Command / dataref picker
`state/picker.rs` drives the picker window and the suggestions under a path field; the
catalog and `search` live in `xplane` so other front ends can use them. Lists load in a
background job when the Inputs page first shows. HubHop is fetched from the URL MobiFlight
Connector uses (`xplane::HUBHOP_URL`); the download (curl) is done by the GUI's `Hardware`
ops, and `xplane::store_hubhop` keeps it only if it parses. Imported X-Plane
files are told apart by content. The picker opens on the aircraft remembered for the
project (`$XDG_CONFIG_HOME/mfx/project-aircraft.json`, never in the `.mfproj`), else the
HubHop aircraft most of the project's paths belong to. "Set dataref" hides datarefs known
to be read-only; array datarefs ask for the element.

## Testing
Unit tests sit in each module. Board code is tested with in-memory serial streams, bench
logic with a fake `BoardApi`, and importers and exporters against the real MobiFlight files
in `tests/fixtures/` and `samples/`. Nothing exercises real serial ports automatically;
see `hardware-status.md` for what has been tried by hand.
