// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The pages and what is known of each before it is built: its place in the
//! sidebar, its title, icon and search terms.

/// A page's entry. Titles and keywords are source strings; they go through
/// `tr` where they are shown.
#[derive(Clone, Copy, Debug)]
pub struct PageInfo {
    /// Unique among the pages.
    pub id: &'static str,
    /// What `-m` and `switch_to_page` take; empty for pages they cannot open.
    pub name: &'static str,
    pub title: &'static str,
    /// A file under images/sidebar/dark, or a toolkit glyph name.
    pub icon: &'static str,
    /// 0xRRGGBB.
    pub icon_color: u32,
    /// Sidebar pages only: the group they sit in, numbered from 1 in sidebar
    /// order; 0 for sub pages.
    pub group: u32,
    /// Comma-separated search terms.
    pub keywords: &'static str,
    /// Sub pages: the id of the sidebar page they are opened from.
    pub parent_id: &'static str,
    /// Whether the entry is there before its watch first answers: entries
    /// that come with hardware join the sidebar later, others may leave it.
    pub initially_available: bool,
}

/// Sidebar pages in sidebar order, then sub pages.
pub static PAGES: &[PageInfo] = &[
    PageInfo { id: "wlan", name: "wlan", title: "Wi-Fi", icon: "network-wireless-connected-100", icon_color: 0x0067FF, group: 1, keywords: "wireless, WLAN, network, internet, password, DNS, IP address", parent_id: "", initially_available: true },
    PageInfo { id: "ethernet", name: "ethernet", title: "Ethernet", icon: "network.svg", icon_color: 0x0067FF, group: 1, keywords: "wired, LAN, network, internet, cable, IP address", parent_id: "", initially_available: false },
    PageInfo { id: "bluetooth", name: "bluetooth", title: "Bluetooth", icon: "bluetooth.svg", icon_color: 0x0067FF, group: 1, keywords: "wireless, devices, pairing, headphones", parent_id: "", initially_available: false },
    PageInfo { id: "network", name: "network", title: "Network", icon: "globe-grid.svg", icon_color: 0x0067FF, group: 1, keywords: "VPN, proxy, hotspot, tethering, internet", parent_id: "", initially_available: true },
    PageInfo { id: "battery", name: "battery", title: "Battery", icon: "battery.svg", icon_color: 0x2EC347, group: 1, keywords: "charge, charging limit, battery health, capacity, history, percentage", parent_id: "", initially_available: true },
    PageInfo { id: "general", name: "general", title: "General", icon: "general.svg", icon_color: 0x999999, group: 2, keywords: "", parent_id: "", initially_available: true },
    PageInfo { id: "appearance", name: "appearance", title: "Appearance", icon: "appearance.svg", icon_color: 0x03B4CB, group: 2, keywords: "theme, dark mode, light mode, accent color, dim wallpaper", parent_id: "", initially_available: true },
    PageInfo { id: "dock", name: "dock", title: "Dock & Desktop", icon: "dock.svg", icon_color: 0x8585FC, group: 2, keywords: "taskbar, position, size, auto hide, glass effect", parent_id: "", initially_available: true },
    PageInfo { id: "display", name: "display", title: "Display", icon: "display.svg", icon_color: 0x0087ED, group: 2, keywords: "monitor, screen, resolution, refresh rate, scaling, brightness, rotation", parent_id: "", initially_available: true },
    PageInfo { id: "menubar", name: "menubar", title: "Menu Bar", icon: "menubar.svg", icon_color: 0x999999, group: 2, keywords: "top bar, controls, Wi-Fi, Bluetooth, battery, sound, volume", parent_id: "", initially_available: true },
    PageInfo { id: "background", name: "background", title: "Wallpaper", icon: "wallpaper.svg", icon_color: 0x34B4A7, group: 2, keywords: "background, desktop picture, image", parent_id: "", initially_available: true },
    PageInfo { id: "notifications", name: "notifications", title: "Notifications", icon: "notifications.svg", icon_color: 0xF16884, group: 3, keywords: "do not disturb, banners, alerts", parent_id: "", initially_available: true },
    PageInfo { id: "sound", name: "sound", title: "Sound", icon: "sound.svg", icon_color: 0xF16884, group: 3, keywords: "audio, volume, speakers, headphones, microphone, input, output", parent_id: "", initially_available: true },
    PageInfo { id: "privacy", name: "privacy", title: "Privacy", icon: "lock", icon_color: 0x418CFF, group: 4, keywords: "computer control, agents, allowed apps, permissions", parent_id: "", initially_available: true },
    PageInfo { id: "power", name: "power", title: "Power", icon: "power.svg", icon_color: 0xFE8433, group: 4, keywords: "energy, performance, power saving, sleep, turn off display", parent_id: "", initially_available: true },
    PageInfo { id: "fingerprint", name: "fingerprint", title: "Fingerprint", icon: "fingerprint.svg", icon_color: 0xFF5C6D, group: 4, keywords: "fingerprint reader, sensor, biometrics, unlock, authenticate, scan, finger", parent_id: "", initially_available: false },
    PageInfo { id: "accounts", name: "accounts", title: "Users", icon: "accounts.svg", icon_color: 0xDA7C43, group: 4, keywords: "accounts, password, login, administrator, avatar", parent_id: "", initially_available: true },
    PageInfo { id: "keyboard", name: "keyboard", title: "Keyboard", icon: "keyboard.svg", icon_color: 0x5E6AD2, group: 5, keywords: "input method, key repeat, keyboard style", parent_id: "", initially_available: true },
    PageInfo { id: "mouse", name: "mouse", title: "Mouse", icon: "cursor.svg", icon_color: 0x3385FF, group: 5, keywords: "pointer speed, acceleration, natural scrolling, left-handed", parent_id: "", initially_available: true },
    PageInfo { id: "touchpad", name: "touchpad", title: "Touchpad", icon: "touchpad.svg", icon_color: 0x999999, group: 5, keywords: "trackpad, tap to click, natural scrolling, secondary click, pointer speed", parent_id: "", initially_available: true },
    PageInfo { id: "touchscreen", name: "touchscreen", title: "Touchscreen", icon: "touchscreen.svg", icon_color: 0x999999, group: 5, keywords: "touch, touch screen, touch panel", parent_id: "", initially_available: true },
    PageInfo { id: "about", name: "about", title: "About", icon: "about.svg", icon_color: 0x24A7FD, group: 0, keywords: "system, version, kernel, processor, memory, storage, hardware", parent_id: "general", initially_available: true },
    PageInfo { id: "language", name: "language", title: "Language & Region", icon: "globe.svg", icon_color: 0x20A7FF, group: 0, keywords: "region, locale, system language, country, formats, first day of week, measurement system, temperature", parent_id: "general", initially_available: true },
    PageInfo { id: "datetime", name: "datetime", title: "Date & Time", icon: "datetime.svg", icon_color: 0x418CFF, group: 0, keywords: "clock, time zone, 24-hour time, NTP, sync", parent_id: "general", initially_available: true },
    PageInfo { id: "defaultapps", name: "defaultapps", title: "Default Apps", icon: "defaultapps.svg", icon_color: 0x418CFF, group: 0, keywords: "web browser, email client, terminal", parent_id: "general", initially_available: true },
    PageInfo { id: "softwareupdate", name: "softwareupdate", title: "Software Update", icon: "softwareupdate.svg", icon_color: 0x999999, group: 0, keywords: "updates, upgrade, packages, security, install, restart", parent_id: "general", initially_available: true },
    PageInfo { id: "vpn", name: "vpn", title: "VPN", icon: "network-vpn", icon_color: 0x48484C, group: 0, keywords: "VPN, WireGuard, OpenVPN, tunnel, network", parent_id: "network", initially_available: true },
    PageInfo { id: "proxy", name: "proxy", title: "Proxy", icon: "proxy.svg", icon_color: 0x0067FF, group: 0, keywords: "HTTP, HTTPS, SOCKS, FTP, PAC, network", parent_id: "network", initially_available: true },
    PageInfo { id: "hotspot", name: "hotspot", title: "Hotspot", icon: "network-wireless-hotspot", icon_color: 0x2EBC6B, group: 0, keywords: "tethering, share internet, access point, Wi-Fi, wireless", parent_id: "network", initially_available: true },
    PageInfo { id: "fonts", name: "", title: "Fonts", icon: "fonts.svg", icon_color: 0xFE8433, group: 0, keywords: "general font, fixed font, font size, anti-aliasing, hinting", parent_id: "appearance", initially_available: true },
    PageInfo { id: "icontheme", name: "", title: "Icon Theme", icon: "icontheme.svg", icon_color: 0x2EC347, group: 0, keywords: "icons", parent_id: "appearance", initially_available: true },
    PageInfo { id: "cursortheme", name: "", title: "Cursor Style", icon: "cursor.svg", icon_color: 0x3385FF, group: 0, keywords: "cursor theme, cursor size, pointer", parent_id: "appearance", initially_available: true },
    PageInfo { id: "addinputsource", name: "", title: "Add Input Source", icon: "keyboard.svg", icon_color: 0x5E6AD2, group: 0, keywords: "keyboard layout, input method, language, typing", parent_id: "keyboard", initially_available: true },
    PageInfo { id: "hotcorners", name: "hotcorners", title: "Hot Corners", icon: "dock.svg", icon_color: 0x8585FC, group: 0, keywords: "screen corners, show desktop, show all windows", parent_id: "dock", initially_available: true },
    PageInfo { id: "shortcuts", name: "", title: "Keyboard Shortcuts", icon: "keyboard.svg", icon_color: 0x5E6AD2, group: 0, keywords: "hotkeys, key bindings", parent_id: "keyboard", initially_available: true },
    PageInfo { id: "licenses", name: "licenses", title: "Open-Source Licenses", icon: "about.svg", icon_color: 0x24A7FD, group: 0, keywords: "license, copyright, source code, open source", parent_id: "general", initially_available: true },

];

pub fn pages() -> &'static [PageInfo] {
    PAGES
}

pub fn find_page(id: &str) -> Option<&'static PageInfo> {
    PAGES.iter().find(|page| page.id == id)
}

/// The page `-m`/`switch_to_page` names; the last of equal names wins.
pub fn find_by_name(name: &str) -> Option<&'static PageInfo> {
    PAGES.iter().filter(|page| !page.name.is_empty() && page.name == name).last()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique() {
        for (i, page) in PAGES.iter().enumerate() {
            assert!(PAGES[i + 1..].iter().all(|other| other.id != page.id), "{}", page.id);
        }
        assert_eq!(PAGES.len(), 36);
    }

    #[test]
    fn sidebar_pages_come_first_in_numbered_groups() {
        let sidebar: Vec<_> = PAGES.iter().take_while(|page| page.group != 0).collect();
        assert_eq!(sidebar.len(), 21);
        assert!(PAGES[sidebar.len()..].iter().all(|page| page.group == 0));
        let mut group = 1;
        for page in &sidebar {
            assert!(page.group == group || page.group == group + 1, "{}", page.id);
            group = page.group;
        }
        assert_eq!(group, 5);
    }

    #[test]
    fn sub_pages_hang_under_a_sidebar_page() {
        for page in PAGES.iter().filter(|page| page.group == 0) {
            let parent = find_page(page.parent_id).unwrap_or_else(|| panic!("{}", page.id));
            assert_ne!(parent.group, 0, "{}", page.id);
        }
        assert!(PAGES.iter().filter(|page| page.group != 0).all(|page| page.parent_id.is_empty()));
    }

    #[test]
    fn hardware_entries_join_later() {
        let late: Vec<_> = PAGES.iter().filter(|page| !page.initially_available).map(|page| page.id).collect();
        assert_eq!(late, ["ethernet", "bluetooth", "fingerprint"]);
    }

    #[test]
    fn names_open_pages() {
        assert_eq!(find_by_name("wlan").unwrap().id, "wlan");
        assert_eq!(find_by_name("vpn").unwrap().parent_id, "network");
        assert!(find_by_name("fonts").is_none());
        assert!(find_by_name("").is_none());
    }
}

