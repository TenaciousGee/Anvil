# From Qt to Slint

**December 2026.** Anvil's GUI moved from Qt 6/QML (through CXX-Qt) to [Slint](https://slint.dev) 1.19. The layout, the words and the behaviour are the same as the Qt version; the engine (`anvil-core`) and the CLI did not change.

## How it was done

| Part | Qt version | Slint version |
| --- | --- | --- |
| Logic behind the pages (job editor, queue, preset editor, preferences) | `crates/anvil-app/src/*.rs`, CXX-Qt bridge objects | `crates/anvil-gui/src/controller/`: the same code as plain Rust, converted by `packaging/scripts/port-qt-bridge.py`. Results from worker threads reach the UI thread through `slint::invoke_from_event_loop` |
| Screens | 22 QML files | `crates/anvil-gui/ui/*.slint`, written to the QML's measurements (colours, sizes, spacing, fonts) |
| Glue | Qt property bindings | `crates/anvil-gui/src/ui.rs`: copies the controllers into the UI after each change (only what changed) and wires every action |
| Window icon and identity | `identity.cpp` | Slint `icon` and `set_xdg_app_id` |
| File dialogs | Qt Quick Dialogs | `rfd` through xdg-desktop-portal (your desktop's own dialogs) |
| Dropping files from the file manager | Qt `DropArea` | winit's X11 file-drop events (see below), or Slint's `DropArea` with the Qt backend |

## Checks in the build environment

- **Every page compared with the Qt app**, side by side at 1280×820 and full height: Encode (empty, loaded, Advanced, audio and subtitle editors open), Queue (empty, running, done), Presets (list, all settings, editor with encoder options and rules), Filters (empty, with a chain and the plugin check), Tools, and Forge mode. Differences found were fixed: spacing of hidden elements, the monospace font (taken from fontconfig, as Qt does), two equal columns in the preset editor, check-box padding, and how disabled buttons fade.
- **Driven with real mouse and keyboard input** (X test extension): typing a path and pressing Enter opens the film; a drop-down picks a preset (this found and fixed a bug where the pick was lost); dragging a crop handle sets the crop.
- **A file dropped as a file manager does** (XDND): the drop zone lights up and the film opens. Run again with `crates/anvil-gui/tests/x11-drop-test.sh`.
- **A full encode from the GUI**: the HDR10 + Dolby Vision 8.1 + HDR10+ test film, auto-cropped, encoded through the queue with live progress; 20 checks passed.
- Tests and clippy: clean.

![Encode page: Qt left, Slint right](screenshots/slint-vs-qt-encode.png)

![Preset editor: Qt left, Slint right](screenshots/slint-vs-qt-editor.png)

![Tools page: Qt left, Slint right](screenshots/slint-vs-qt-tools.png)

## Dropping files on Wayland

Slint's standard backend (winit) does not pass drops from other apps on yet; native support depends on winit 0.31 and [Slint pull request #11966](https://github.com/slint-ui/slint/pull/11966). Until then Anvil reads winit's own file-drop events, which exist on X11 only, so on a Wayland desktop it runs through XWayland. That is what you tested in the trial, and drops worked.

- `ANVIL_WAYLAND=1 anvil-gui` runs natively on Wayland: sharper text with fractional scaling, but drops from the file manager do nothing (Browse and typed paths work).
- `cargo build --release -p anvil-gui --features qt` uses Slint's Qt backend, which takes drops on Wayland too, but needs Qt 6 (Widgets) to build and run.

When Slint releases native drops for winit, Anvil can drop the XWayland default.

## What changed for packaging

- The AppImage holds only Anvil: Slint needs nothing beyond what every desktop has (fontconfig, FreeType, X11 or Wayland, OpenGL). It is 17.8 MB, down from 46 MB with Qt; tested here (GUI and `cli`).
- The Flatpak runs on the plain Freedesktop runtime instead of KDE's, with X11 access for drops.
- `install.sh` no longer installs Qt.
- Licences: Slint is used under GPL-3.0 (one of its three licence options); Qt's LGPL notice is gone. See [THIRD-PARTY.md](../THIRD-PARTY.md).

![Dropping a film on the Encode page](screenshots/slint-drop.png)
