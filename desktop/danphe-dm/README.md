# danphe-dm

The Danphe display manager. It runs the login screen and starts the Wayland
session the user picks.

The daemon (`danphe-dm`) and the helper that runs one login through PAM
(`danphe-dm-helper`) are written in Rust; CMake installs the data files and
the translations.

## Dependencies

Rust 1.85 or newer with cargo, PAM (`libpam0g-dev`), and the danphe-kit
crates beside this folder (`../danphe-kit`); `danphe-compositor` at runtime.
CMake and gettext for the data files and translations, and `dbus-daemon`
for the bus test.

## Build

```shell
cargo build --release --locked
cmake -S . -B build -DCMAKE_INSTALL_PREFIX=/usr
cmake --build build
sudo cmake --install build
sudo install -m 755 target/release/danphe-dm /usr/bin/danphe-dm
sudo install -m 755 target/release/danphe-dm-helper /usr/libexec/danphe-dm-helper
```

A source install needs the login screen's user once:

```shell
sudo adduser --system --group --home /var/lib/danphe-greeter danphe-greeter
```

## Enable

Turn off the display manager that runs now, then:

```shell
sudo systemctl enable --force danphe-dm
```

To log a user in without a password once per boot, as a live system does,
add to `/etc/danphe-dm.conf`:

```ini
[Autologin]
User=danphe
# Optional; the default session otherwise.
Session=danphe-wayland
# Optional: log the user in again whenever the session ends, unless it ended
# within five seconds of being shown.
Relogin=true
```

## Tests

```shell
cargo test --release --locked --workspace
```
