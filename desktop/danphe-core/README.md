# Core

The Danphe session, system services and their helpers.

Every part is written in Rust: the members of the Cargo workspace in
[Cargo.toml](Cargo.toml), built with cargo, taking the danphe-kit crates
beside this folder. CMake installs every part's data, bus, systemd and
polkit files and the translations.

## Dependencies

Rust 1.85 or newer and cargo; libsystemd, ICU, Fontconfig, Wayland
development libraries and wayland-protocols (>= 1.39); danphe-toolkit for
the translations' CMake functions. The language tests need generated
locales (`locales`), the time zone tests `tzdata`.

The screen recorder also
needs FFmpeg, libva, GBM, PipeWire and pkg-config (libdrm for a test of its
bindings); the password window draws with Skia, which it takes prebuilt from
danphe-kit-skia (see ../danphe-kit), and needs EGL, GLES, FreeType,
HarfBuzz and xkbcommon. Some tests start their own `dbus-daemon`.

## Build

```shell
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX:PATH=/usr ..
make
cd ..
cargo build --release --locked
cargo test --release --locked
```

## Install

```shell
cd build
sudo make install
```

Then copy the programs from `target/release/`: `danphe-session`,
`danphe-services`, `danphe-appruntime` and `danphe-polkit-agent` to
`/usr/bin/` (the login screen starts the session, and the compositor knows
the password window, by that path), the others to `/usr/libexec/`.

Install `danphe-compositor` and `danphe-filemanager` as well, then select
`Danphe (Wayland)` in the display manager.

## License

BSD-3-Clause; see [LICENSE](LICENSE).
