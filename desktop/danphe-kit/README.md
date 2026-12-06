# danphe-kit

The building blocks of Danphe's programs written in Rust.

| Crate | What it is |
|---|---|
| `base` (`danphe-base`) | What every program needs, with or without a window: the event loop, signals, translations |
| `ui` (`danphe-ui`) | Windows, views and drawing: the connection to the compositor, the GPU, the view tree, input, the theme and its colours, text, menus and the menu bar, the clipboard |
| `skia-binaries` | Builds Skia and its Rust bindings once, for the `danphe-kit-skia` package |

Programs are workspaces of their own, with their own lock files, and take these
crates by path (`danphe-ui = { path = "../danphe-kit/ui" }`). Their packages
list `danphe-kit` in `packaging/debian/<program>/crates`, so the package build
carries the kit along beside them.

## How it works

- **Views** are shared (`Rc`) and change through `&self`. A view type holds a
  `ViewCore` and implements `View`, whose methods all have defaults; make one
  with `new_view(|core| MyView { core, ... })`. A view paints itself, then its
  children over it; input goes to the topmost view under the pointer that
  takes it, keys to the focused view and up through its parents, then to the
  window's shortcuts.
- **Windows** draw on the GPU (EGL and Skia) when the compositor asks for a
  frame, and only when something changed. The compositor rounds, blurs,
  outlines and shadows a window's body.
- **Compositor events** are recorded while the connection is dispatched and
  handed to windows afterwards, so a window may do anything when it gets one.
- **Colours** are names (`ColorId`) resolved in the current theme, so dark
  mode and the accent restyle everything. Programs add their own with a mixer.
- The **appearance** (light or dark, accent, fonts) comes from Danphe's
  services on the session bus and is followed as it changes.

## Building

Skia comes prebuilt: `danphe-kit-skia` installs it, and builds point the
bindings at it with `SKIA_BINARIES_URL` and `SKIA_USE_SYSTEM_LIBRARIES=1`
(`rust.mk` sets both for package builds). To build Skia itself, fetch its
sources with `scripts/fetch-skia.sh`, build `skia-binaries` with
`SKIA_SOURCE_DIR` set (see `packaging/debian/danphe-kit/debian/rules`) and pack
the result with `scripts/pack-skia.sh`.

The compiler is Debian 13's (Rust 1.85); the lock files keep to crates that
build with it.

```sh
cargo test -p danphe-base -p danphe-ui
```
