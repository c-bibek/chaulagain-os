# Core

The Danphe session, system services and their helpers.

## Dependencies

danphe-toolkit, the display client of danphe-framework, libsystemd, ICU,
Fontconfig, Wayland development libraries and wayland-protocols (>= 1.39).
The screen recorder also needs FFmpeg, libva, libdrm, GBM and PipeWire; the
tests need GoogleTest.

## Build

```shell
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX:PATH=/usr ..
make
```

## Install

```shell
sudo make install
```

Install `danphe-compositor` and `danphe-filemanager` as well, then select
`Danphe (Wayland)` in the display manager.

## License

BSD-3-Clause; see [LICENSE](LICENSE).
