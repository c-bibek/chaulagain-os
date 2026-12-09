# Danphe Installer

Installs Danphe from the live system onto a disk. It opens full screen when
the live session starts, with the choice to try the system first; "Install
Danphe" in the launcher brings it back.

The installer erases the chosen disk, copies the live image onto it, creates
the first user and installs the boot loader. The work is done as root by
`danphe-installer-service`, a D-Bus activated system service, which only
runs from a live medium.

The window is C++ on danphe-toolkit. The service is Rust (`daemon/`), with
a Rust copy of the rules it shares with the window (`common/`); a contract
test in `tests/` keeps the two copies in agreement over the bus.

## Dependencies

The window uses danphe-toolkit; GoogleTest for its tests. The service needs
Rust 1.85 or newer with cargo and the danphe-kit crates beside this folder
(`../danphe-kit`); its tests read the `locales` and `tzdata` lists. At run
time the service needs util-linux, fdisk, e2fsprogs, dosfstools and
squashfs-tools.

```sh
sudo apt install cmake pkg-config libgtest-dev cargo rustc locales tzdata
```

## Build and install

```sh
cargo build --release --locked
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX=/usr ..
make
sudo make install
sudo install -m 755 ../target/release/danphe-installer-service /usr/libexec/danphe-installer-service
```

## Tests

```sh
cargo test --release --locked --workspace
cmake -DBUILD_TESTING=ON ..
make
ctest --output-on-failure
```

## License

BSD-3-Clause; see [LICENSE](LICENSE).
