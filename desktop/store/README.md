# App Store

The Danphe App Store: Danphe's own apps, from the signed update server, to
get, open, update and remove. It lists only what the update server's catalog
lists, and changes packages only through PackageKit, which asks for the
password itself.

## How it works

- **The catalog.** APT downloads `main/store/catalog.json` beside the package
  lists from every package source whose signed Release file lists it
  (`/etc/apt/apt.conf.d/50danphe-store`). The store finds the files with
  `apt-get indextargets` and merges them. For development, `--catalog <file>`
  or `DANPHE_STORE_CATALOG` names a file instead.
- **What is installed** comes from `/var/lib/dpkg/status`, followed as it
  changes; versions are compared as dpkg compares them.
- **Get** installs the package by its name, **Update** installs the newer
  version, **Remove** removes the package alone: when other packages need it,
  the store says so and removes nothing.
- **Screenshots** are fetched over https when an app's page opens, from the
  catalog's own address for relative ones, and shown only when their SHA-256
  is the one the signed catalog gives; verified files are cached in
  `~/.cache/danphe-store/screenshots`.
- **Open** starts the app through the session's app runtime, as the dock does.
- Package lists older than six hours are fetched again when the store opens.

## Dependencies

The store uses danphe-toolkit and danphe-framework's PackageKit client, ICU,
libcurl (as the calendar does), and GoogleTest for the tests. At run time it
needs PackageKit and APT.

```sh
sudo apt install cmake libicu-dev libcurl4-openssl-dev libgtest-dev
```

## Build and install

```sh
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX=/usr ..
make
sudo make install
```

## Tests

```sh
cmake -DBUILD_TESTING=ON ..
make
ctest --output-on-failure
```

## License

BSD-3-Clause; see [LICENSE](LICENSE).
