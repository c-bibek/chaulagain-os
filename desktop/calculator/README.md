# Calculator

A simple calculator for Danphe Desktop, and nothing more: + − × ÷ and
percentages on a keypad you can also drive from the keyboard, with the last
calculations above the one you are typing.

<img src="screenshots/calculator.png" alt="Calculator" width="280">

Written in Rust on Danphe's building blocks (`../danphe-kit`). The arithmetic
is its own crate, `engine/`: exact decimals, the expression rules, the keys and
the history.

## Build

Skia comes prebuilt from the `danphe-kit-skia` package:

```sh
export SKIA_USE_SYSTEM_LIBRARIES=1
export SKIA_BINARIES_URL='file:///usr/lib/x86_64-linux-gnu/danphe-kit/skia/{tag}/skia-binaries-{key}.tar.gz'
cargo build --release
```

## Tests

```sh
cargo test --workspace
```

## License

BSD-3-Clause; see [LICENSE](LICENSE).
