// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Client code for Danphe's own compositor protocols, generated from the
//! XML in danphe-kit/protocols.

#![allow(clippy::all, missing_docs, unused_imports, non_upper_case_globals, non_camel_case_types)]

macro_rules! danphe_protocol {
    ($module:ident, $file:literal) => {
        pub mod $module {
            use wayland_client;
            use wayland_client::protocol::*;
            pub mod __interfaces {
                use wayland_client::protocol::__interfaces::*;
                wayland_scanner::generate_interfaces!($file);
            }
            use self::__interfaces::*;
            wayland_scanner::generate_client_code!($file);
        }
    };
}

danphe_protocol!(main_menu, "../protocols/danphe-main-menu-v1.xml");
danphe_protocol!(surface_blur, "../protocols/danphe-surface-blur-v1.xml");
danphe_protocol!(window_hints, "../protocols/danphe-window-hints-v1.xml");
danphe_protocol!(shell, "../protocols/danphe-shell-v1.xml");
danphe_protocol!(window_placement, "../protocols/danphe-window-placement-v1.xml");

// Status items hand popups over, so they name xdg-shell's interfaces too.
pub mod status_item {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::xdg::shell::client::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::xdg::shell::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("../protocols/danphe-status-item-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("../protocols/danphe-status-item-v1.xml");
}
