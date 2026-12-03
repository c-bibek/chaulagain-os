# Danphe Share

Send photos, files and links between a Danphe computer and the phones around
it, in both directions, with nothing to install on the phone. The computer
shows up in the phone's own share screen; drop files on a phone in Danphe
Share's window to send them to it.

<img src="screenshots/danphe-share.png" alt="Danphe Share" width="900">

- **Nearby** shows the devices around this computer on rings. A phone appears
  while its share screen is open on Receive. Drop files on it, or click it to
  choose files; its ring fills as they go, and both screens show the same PIN.
- **QR Code** is for phones that can't see this computer directly, whatever
  they run: the phone's camera opens a small web page where it sends photos
  and files here and saves the ones offered to it. The page runs only while
  the QR Code page is in use, behind a one-time key, on TCP 47128.
- **Received** and **Sent** keep what came and went, with Open, Show in Folder
  and Copy. A question waiting for an answer comes first, with Accept and
  Decline.
- **Settings** has the name phones see, who can see this computer (no one,
  everyone for 10 minutes, or everyone), where received files go, and whether
  links open and text is copied straight away.
- Every transfer asks first. A phone's name can be copied and there is no
  account to prove who is who, so nothing is ever accepted on its own.
- "Everyone for 10 minutes" starts whenever the window or its Control Center
  panel opens, then turns itself off.
- `danphe-share --send FILE…` opens Nearby to pick a device for those files.

## How it works

Two programs:

- **`danphe-share`**, the window (C++, the Danphe toolkit, BSD-3-Clause).
- **`danphe-share-service`** (`service/`, Rust, GPL-3.0), started at login by an
  autostart entry, or on demand by D-Bus. It speaks the phones' nearby-sharing
  protocol through the library in `service/vendor/rqs_lib`. Phones find the
  computer over Bluetooth LE and over the shared Wi-Fi (mDNS). A transfer
  starts over Bluetooth and moves to Wi-Fi once it's accepted: phones connect
  on TCP **47120** first and **47121–47129** for the move. The package opens
  exactly these to private network addresses, through the firewall's folder of
  app rules (`/usr/lib/danphe/firewall.d/danphe-share.nft`).
  `service/Cargo.toml` explains the library and our changes to it.

The window, the Control Center and anything else talk to the service on the
session bus: `org.danphe.Share`, object `/org/danphe/Share`, interface
`org.danphe.Share1`. `GetState` returns everything as one JSON object, and
`StateChanged` says when to read it again; `service/src/api.rs` lists the rest.
Received text goes onto the clipboard through the desktop's
`org.danphe.Clipboard1.SetText`.

The service keeps its settings in `~/.config/danphe-share/settings` and the
history in `~/.local/share/danphe-share/history.json`.

## Dependencies

danphe-toolkit for the window; Rust (cargo and rustc), the D-Bus headers and
the protobuf compiler for the service; GoogleTest for the tests.

```sh
sudo apt install cmake pkgconf cargo rustc libdbus-1-dev protobuf-compiler libgtest-dev
```

cargo fetches the service's crates, pinned by `service/Cargo.lock`.

## Build and install

```sh
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX=/usr ..
make
sudo make install
```

`-DDANPHE_SHARE_BUILD_SERVICE=OFF` builds the window alone.

## Tests

```sh
cmake -DBUILD_TESTING=ON ..
make
ctest --output-on-failure
```

The window's tests run headless against a stand-in service; `service-tests`
runs the service's own. `tests/share-capture DIR` renders each page, light and
dark, for a look at the layout.

## License

The window is BSD-3-Clause; see [LICENSE](LICENSE). The service is GPL-3.0;
see [service/LICENSE](service/LICENSE).
