# xdg-desktop-portal-danphe

The `xdg-desktop-portal` backend for Danphe: Settings, FileChooser, Inhibit
and ScreenCast.

The program is written in Rust (`Cargo.toml` here); CMake installs its portal
file, its frontend configuration and its bus and systemd files.

## Dependencies

Rust 1.85 or newer with cargo, and the danphe-kit crates beside this folder
(`../danphe-kit`):

```sh
sudo apt install cargo rustc cmake pkg-config libpipewire-0.3-dev \
    libwayland-dev wayland-protocols libgbm-dev libdrm-dev
```

At runtime it needs `xdg-desktop-portal`, PipeWire, danphe-services and the
File Manager daemon (file dialogs); `danphe-portals.conf` names the backends
that serve the other portals. The tests need `dbus-daemon`; with
`xdg-desktop-portal`, `pipewire` and `pipewire-bin` installed they also run
through the real frontend and a private PipeWire.

## Build

```sh
cargo build --release --locked
cmake -S . -B build -DCMAKE_INSTALL_PREFIX=/usr
sudo cmake --install build
sudo install -m 755 target/release/xdg-desktop-portal-danphe /usr/libexec/
```

## Tests

```sh
cargo test --release --locked
```

## License

BSD-3-Clause; see [LICENSE](LICENSE).
