# The UI Shell and Slint 1.19.1

"UI Shell Design" was written before the Slint facts in it had been checked
against the pinned version. This file records what Slint 1.19.1 does not do of
what the design asks, what that means for the player, and what was checked and
holds. It is the list SOFT-35 asks for.

## What Slint 1.19.1 cannot do

| The design asks for | What Slint does | In the player |
| --- | --- | --- |
| Dropping files and folders from another program onto the queue or a playlist, and plugin packages onto the window | `DropArea` takes drags that start inside the application. The winit backend does not pass on files dropped from outside | Files, folders, playlists and plugin packages are opened through dialogs, from the buttons and the File menu. Dragging rows inside the player works |
| The platform's own file dialogs | Slint has no file dialogs | The `rfd` crate shows them, off the main thread. The file type filter still comes from the installed decoders |
| A knob for a number, and a segmented control for an enum with few choices | The widget set has neither | A number is always a slider with a field to type in; an enum is always a drop-down list |
| The host is told when the visualization is covered by another window | The window says whether it is minimized. It does not say whether it is covered | The host is told when the pane is closed or the window minimized. A covered window keeps its visualizer running |
| Frames at the display's refresh rate | The refresh rate is not exposed to the application | The Visualization Host draws at most 60 frames a second |
| Shortcuts on any menu | `MenuItem.shortcut` and `MenuItem.role` work only inside a `MenuBar`. A `MenuBar` cannot be inside `if` or `for` | Every shortcut is on the menu bar. There are no context menus with shortcuts |

## What holds, with what was not checked

| The design asks for | Status |
| --- | --- |
| One menu definition, native on macOS and in the window elsewhere | The `MenuBar` in `ui/app.slint` is the one definition, with `quit` and `preferences` roles for the macOS application menu. Checked in the window on Linux. **Not checked on macOS** |
| Every transport and queue action has a shortcut | On the menu bar. Tests press the keys and check the command sent |
| All views can be operated without a pointer | Buttons take focus by Tab and are pressed with Return or Space; the widget set's sliders, lists, drop-down lists and text fields have their own keys. Tests cover Tab and Return on buttons. **A walk through every view by keyboard alone has not been done** |
| Light and dark themes following the system, with an override | `Palette.color-scheme` is left alone to follow the system and set for the override. **Following a change of the system setting was not watched happen** |
| Roles and labels for a screen reader, including generated parameter controls; the visualization decorative | Every control is found by its accessible label in the tests, and the roles of each kind of control are tested. The visualization has the role `none`. **No screen reader was run against the player** |
| All interface text through Slint's translation mechanism | Every text is `@tr(...)` in the markup; the two texts Rust needs are read from the markup. English only. No translation files exist yet: adding a language means adding `.po` files and bundling them in `build.rs` |
| The visualization as an imported texture, without a copy | Holds. See `prototypes/shared-texture` |
| The visualization's texels one to one with the display's pixels at a fractional scale | Slint does not give the area's size in device pixels. The shell works it out from the area's place in the window and the scale factor |

## Other things to know

- A texture can be imported only as `Rgba8Unorm` or `Rgba8UnormSrgb`.
- Slint's wgpu renderer keeps a small buffer for every window size it has
  drawn at and does not release them. Worth reporting upstream.
- In a debug build the process panics at exit if the wgpu queue is dropped
  after the thread-local storage it uses. The player keeps a clone of the
  device and queue alive to the end of the process.
- Tests find controls through `i-slint-backend-testing`, which needs the
  markup compiled with debug information. Release builds are compiled
  without. The backend has no public way to ask which element has the focus.
