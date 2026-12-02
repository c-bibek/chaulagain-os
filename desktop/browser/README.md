# Danphe Browser

Danphe's web browser: the system's Chromium, which Debian keeps patched with
every security release, under Danphe's name, icon and settings.

<img src="danphe-browser.svg" alt="Danphe Browser" width="96">

- **Its own name and icon** in the dock and the app launcher. The window is
  called `danphe-browser`, so the dock groups it under Danphe Browser.
- **Private by default:**
  - it searches with DuckDuckGo;
  - it opens the New Tab page;
  - third-party cookies are blocked;
  - usage reports, the web service that suggests pages for typing errors, the
    online spell check and the ad features are off.

  Settings → Search engine and the privacy pages still change the defaults.
  Only the ad features stay off.
- **The default browser:** Danphe opens web links with it, and it is the
  system's `x-www-browser`.
- **Chromium's own menu entry is hidden** while Danphe Browser is installed, so
  the launcher shows one browser. The dock moves a Chromium pin to Danphe
  Browser.
- **The same profile as Chromium:** bookmarks, passwords and sign-ins carry
  over.

Chromium's own pages, such as About, still name Chromium.

## What it installs

| File | What it is |
|---|---|
| `/usr/bin/danphe-browser` | Starts Chromium as Danphe Browser |
| `/usr/share/applications/danphe-browser.desktop` | The menu entry, for web pages and links |
| `/usr/share/icons/hicolor/scalable/apps/danphe-browser.svg` | The icon |
| `/etc/chromium/policies/recommended/danphe-browser.json` | Defaults a user can change |
| `/etc/chromium/policies/managed/danphe-browser.json` | The ad features, kept off |

See what Chromium took from them at `chrome://policy`.

## Build and install

```sh
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX=/usr ..
sudo make install
```

The Debian package also hides Chromium's menu entry (a `dpkg-divert`) and
registers the browser as `x-www-browser` and `gnome-www-browser`.

## License

BSD-3-Clause; see [LICENSE](LICENSE).
