# Core

The Danphe session, system services and their helpers.

Danphe is moving to Rust one part at a time. The parts already moved are the
members of the Cargo workspace in [Cargo.toml](Cargo.toml) and build with
cargo, taking the danphe-kit crates beside this folder; the others still
build with CMake. CMake installs every part's bus, systemd and polkit files.

## Dependencies

danphe-toolkit, the display client of danphe-framework, libsystemd, ICU,
Fontconfig, Wayland development libraries and wayland-protocols (>= 1.39).
The screen recorder also needs FFmpeg, libva, libdrm, GBM and PipeWire; the
C++ tests need GoogleTest. The Rust parts need Rust 1.85 or newer and cargo.

## Build

```shell
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX:PATH=/usr ..
make
cd ..
cargo build --release
cargo test --release
```

## Install

```shell
cd build
sudo make install
```

Then copy each Rust program from `target/release/` to `/usr/libexec/`.

Install `danphe-compositor` and `danphe-filemanager` as well, then select
`Danphe (Wayland)` in the display manager.

## License

BSD-3-Clause; see [LICENSE](LICENSE).
