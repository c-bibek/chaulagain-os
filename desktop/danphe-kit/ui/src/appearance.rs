// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Follows the person's appearance settings (light or dark, the accent,
//! the fonts, the corners and window controls), which Danphe's services
//! publish on the session bus, into [`Theme`].
//!
//! The settings are read once before the first window shows, so it never
//! flashes the wrong mode; a thread then waits for changes and hands each
//! new reading to the main loop.

use std::collections::HashMap;

use danphe_base::EventLoop;
use zbus::blocking::{Connection, MessageIterator, fdo::PropertiesProxy};
use zbus::names::InterfaceName;
use zbus::zvariant::OwnedValue;
use zbus::{MatchRule, message};

use crate::theme::{Theme, accent};

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Appearance";
const INTERFACE: &str = "org.danphe.Services.Appearance";

/// One reading of the settings; unset values keep the theme's.
#[derive(Clone, Debug, Default)]
struct Settings {
    dark: Option<bool>,
    accent: Option<i32>,
    point_size: Option<f64>,
    family: Option<String>,
    fixed_family: Option<String>,
    icon_theme: Option<String>,
    continuous_corners: Option<bool>,
    colored_window_controls: Option<bool>,
}

fn read(connection: &Connection) -> Option<Settings> {
    let proxy = PropertiesProxy::builder(connection).destination(SERVICE).ok()?.path(PATH).ok()?.build().ok()?;
    let interface = InterfaceName::try_from(INTERFACE).ok()?;
    let values: HashMap<String, OwnedValue> = proxy.get_all(interface).ok()?;
    let boolean = |key: &str| values.get(key).and_then(|v| bool::try_from(v).ok());
    let text = |key: &str| values.get(key).and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok());
    Some(Settings {
        dark: boolean("isDarkMode"),
        accent: values.get("accentColor").and_then(|v| i32::try_from(v).ok()),
        point_size: values.get("systemFontPointSize").and_then(|v| f64::try_from(v).ok()).filter(|size| *size > 0.0),
        family: text("systemFont"),
        fixed_family: text("systemFixedFont"),
        icon_theme: text("iconTheme").filter(|name| !name.is_empty()),
        continuous_corners: boolean("continuousCorners"),
        colored_window_controls: boolean("coloredWindowControls"),
    })
}

fn apply(settings: &Settings) {
    let current = Theme::current();
    let dark = settings.dark.unwrap_or(current.dark_mode);
    let mut theme = if dark { Theme::dark() } else { Theme::light() };
    let index = settings.accent.unwrap_or(0);
    if let Some(color) = usize::try_from(index).ok().and_then(|i| accent::ALL.get(i)) {
        theme.highlight = *color;
    }
    theme.font_point_size = settings.point_size.unwrap_or(current.font_point_size);
    theme.font_family = settings.family.clone().unwrap_or(current.font_family);
    theme.fixed_font_family = settings.fixed_family.clone().unwrap_or(current.fixed_font_family);
    theme.icon_theme = settings.icon_theme.clone().unwrap_or(current.icon_theme);
    theme.continuous_corners = settings.continuous_corners.unwrap_or(current.continuous_corners);
    theme.colored_window_controls = settings.colored_window_controls.unwrap_or(current.colored_window_controls);
    Theme::set_current(theme);
}

/// Reads the settings now and follows their changes on `event_loop`.
/// Without the session bus or the service, the default theme stays.
pub fn follow(event_loop: &EventLoop) {
    let Ok(connection) = Connection::session() else { return };
    if let Some(settings) = read(&connection) {
        apply(&settings);
    }
    let handle = event_loop.handle();
    std::thread::Builder::new()
        .name("appearance".into())
        .spawn(move || {
            let Ok(rule) = MatchRule::builder()
                .msg_type(message::Type::Signal)
                .sender(SERVICE)
                .and_then(|rule| rule.path(PATH))
                .and_then(|rule| rule.interface(INTERFACE))
                .map(|rule| rule.build())
            else {
                return;
            };
            let Ok(messages) = MessageIterator::for_match_rule(rule, &connection, None) else { return };
            for message in messages {
                let Ok(message) = message else { break };
                let member = message.header().member().map(|m| m.to_string()).unwrap_or_default();
                // Wallpaper and cursor changes don't change what windows draw.
                if member.contains("allpaper") || member.contains("ursor") || member.contains("ackground") {
                    continue;
                }
                let Some(settings) = read(&connection) else { continue };
                if !handle.post(move || apply(&settings)) {
                    break;
                }
            }
        })
        .ok();
}
