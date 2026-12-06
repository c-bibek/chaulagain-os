# Danphe

<p align="center"><img src="branding/danphe.svg" width="160" alt="The Danphe logo"></p>

**Danphe** is the desktop of **Chaulagain OS**, named after the Danphe, Nepal's national bird.

## What's here

| Folder | What it is |
|---|---|
| `desktop/` | The Danphe desktop: the window system, menu bar and Dock (`danphe-compositor`), the apps (Files, Settings, Terminal, Calendar and more), the login screen, the installer, the boot screen, and `packaging/`, which turns them into installable packages and the installer USB image |
| `branding/` | The Danphe logo: full colour (`danphe.svg`), one colour (`danphe-symbolic.svg`), round for the account picture (`danphe-avatar.svg`), and the About-page version (`danphe-about.svg`) |

## Moving to Rust

Danphe is moving from C++ to Rust, one part at a time; nothing it does or shows
changes on the way. New code is written in Rust, on the building blocks in
`desktop/danphe-kit`. The C++ parts get fixes only, until each is replaced by a
Rust one that passes its tests and looks the same.

## Status

Early days: Danphe runs on one test laptop. The installer and updates come next.
