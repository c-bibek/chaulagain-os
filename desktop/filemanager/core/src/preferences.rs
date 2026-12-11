// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The browser's settings in ~/.config/danphe/filemanager.conf, which this
//! process alone writes; every window shares one instance.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::settings_file::SettingsFile;
use danphe_base::signal::Signal;

use crate::config::settings_file;

const MAX_RECENT_SERVERS: usize = 10;

/// How a folder shows its files.
pub mod view_method {
    pub const LIST: i32 = 0;
    pub const GRID: i32 = 1;
}

/// Sort columns, the directory model's.
pub mod sort_column {
    pub const NAME: i32 = 0;
    pub const SIZE: i32 = 1;
    pub const MODIFIED_TIME: i32 = 2;
    pub const TYPE: i32 = 3;
    pub const ORIGINAL_PATH: i32 = 7;
    pub const DELETION_TIME: i32 = 8;
}

use sort_column::{DELETION_TIME, NAME, TYPE};

pub struct Preferences {
    settings: RefCell<SettingsFile>,
    read_only: Cell<bool>,
    view_method: Cell<i32>,
    sort_mode: Cell<i32>,
    sort_desc: Cell<bool>,
    trash_sort_mode: Cell<i32>,
    trash_sort_desc: Cell<bool>,
    list_origin_column_width: Cell<f64>,
    list_date_column_width: Cell<f64>,
    list_size_column_width: Cell<f64>,
    list_type_column_width: Cell<f64>,
    maximum_icon_size: Cell<i32>,
    minimum_icon_size: Cell<i32>,
    grid_icon_size: Cell<f64>,
    sidebar_width: Cell<f64>,
    show_hidden_files: Cell<bool>,

    /// Any of the above changed.
    pub changed: Signal<()>,
}

thread_local! {
    static INSTANCE: RefCell<Option<Rc<Preferences>>> = const { RefCell::new(None) };
}

impl Preferences {
    /// The settings every window of the thread shares.
    pub fn instance() -> Rc<Preferences> {
        INSTANCE.with(|instance| {
            instance.borrow_mut().get_or_insert_with(|| Rc::new(Preferences::new(&settings_file()))).clone()
        })
    }

    /// For tests: another file.
    pub fn new(path: &str) -> Preferences {
        let settings = SettingsFile::new(path);
        let preferences = Preferences {
            view_method: Cell::new(settings.int_value("viewMethod", i64::from(view_method::GRID)) as i32),
            sort_mode: Cell::new(settings.int_value("sortMode", i64::from(NAME)) as i32),
            sort_desc: Cell::new(settings.bool_value("sortDesc", false)),
            trash_sort_mode: Cell::new(settings.int_value("trashSortMode", i64::from(DELETION_TIME)) as i32),
            trash_sort_desc: Cell::new(settings.bool_value("trashSortDesc", true)),
            list_origin_column_width: Cell::new(settings.double_value("listOriginColumnWidth", 200.0)),
            list_date_column_width: Cell::new(settings.double_value("listDateColumnWidth", 180.0)),
            list_size_column_width: Cell::new(settings.double_value("listSizeColumnWidth", 96.0)),
            list_type_column_width: Cell::new(settings.double_value("listTypeColumnWidth", 150.0)),
            maximum_icon_size: Cell::new(settings.int_value("maximumIconSize", 256) as i32),
            minimum_icon_size: Cell::new(settings.int_value("minimumIconSize", 64) as i32),
            grid_icon_size: Cell::new(settings.double_value("gridIconSize", 64.0)),
            sidebar_width: Cell::new(settings.double_value("sidebarWidth", 190.0)),
            show_hidden_files: Cell::new(settings.bool_value("showHiddenFiles", false)),
            settings: RefCell::new(settings),
            read_only: Cell::new(false),
            changed: Signal::new(),
        };
        // Type sorting used to be stored as 6, which is not a model column.
        if preferences.sort_mode.get() == 6 {
            preferences.sort_mode.set(TYPE);
        }
        preferences
    }

    fn save(&self) {
        if self.read_only.get() {
            self.changed.fire();
            return;
        }
        {
            let mut s = self.settings.borrow_mut();
            s.set_int("viewMethod", i64::from(self.view_method.get()));
            s.set_int("sortMode", i64::from(self.sort_mode.get()));
            s.set_bool("sortDesc", self.sort_desc.get());
            s.set_int("trashSortMode", i64::from(self.trash_sort_mode.get()));
            s.set_bool("trashSortDesc", self.trash_sort_desc.get());
            s.set_double("listOriginColumnWidth", self.list_origin_column_width.get());
            s.set_double("listDateColumnWidth", self.list_date_column_width.get());
            s.set_double("listSizeColumnWidth", self.list_size_column_width.get());
            s.set_double("listTypeColumnWidth", self.list_type_column_width.get());
            s.set_int("maximumIconSize", i64::from(self.maximum_icon_size.get()));
            s.set_int("minimumIconSize", i64::from(self.minimum_icon_size.get()));
            s.set_double("gridIconSize", self.grid_icon_size.get());
            s.set_double("sidebarWidth", self.sidebar_width.get());
            s.set_bool("showHiddenFiles", self.show_hidden_files.get());
            s.sync();
        }
        self.changed.fire();
    }

    /// Changes stay in memory, the file untouched (tools and tests).
    pub fn set_read_only(&self, read_only: bool) {
        self.read_only.set(read_only);
    }

    pub fn view_method(&self) -> i32 {
        self.view_method.get()
    }

    pub fn set_view_method(&self, method: i32) {
        if self.view_method.get() == method {
            return;
        }
        self.view_method.set(method);
        self.save();
    }

    pub fn sort_mode(&self) -> i32 {
        self.sort_mode.get()
    }

    pub fn sort_desc(&self) -> bool {
        self.sort_desc.get()
    }

    pub fn set_sort(&self, mode: i32, descending: bool) {
        if self.sort_mode.get() == mode && self.sort_desc.get() == descending {
            return;
        }
        self.sort_mode.set(mode);
        self.sort_desc.set(descending);
        self.save();
    }

    pub fn trash_sort_mode(&self) -> i32 {
        self.trash_sort_mode.get()
    }

    pub fn trash_sort_desc(&self) -> bool {
        self.trash_sort_desc.get()
    }

    pub fn set_trash_sort(&self, mode: i32, descending: bool) {
        if self.trash_sort_mode.get() == mode && self.trash_sort_desc.get() == descending {
            return;
        }
        self.trash_sort_mode.set(mode);
        self.trash_sort_desc.set(descending);
        self.save();
    }

    pub fn list_origin_column_width(&self) -> f64 {
        self.list_origin_column_width.get()
    }

    pub fn list_date_column_width(&self) -> f64 {
        self.list_date_column_width.get()
    }

    pub fn list_size_column_width(&self) -> f64 {
        self.list_size_column_width.get()
    }

    pub fn list_type_column_width(&self) -> f64 {
        self.list_type_column_width.get()
    }

    pub fn set_list_column_widths(&self, origin: f64, date: f64, size: f64, type_width: f64) {
        if self.list_origin_column_width.get() == origin
            && self.list_date_column_width.get() == date
            && self.list_size_column_width.get() == size
            && self.list_type_column_width.get() == type_width
        {
            return;
        }
        self.list_origin_column_width.set(origin);
        self.list_date_column_width.set(date);
        self.list_size_column_width.set(size);
        self.list_type_column_width.set(type_width);
        self.save();
    }

    pub fn maximum_icon_size(&self) -> i32 {
        self.maximum_icon_size.get()
    }

    pub fn minimum_icon_size(&self) -> i32 {
        self.minimum_icon_size.get()
    }

    pub fn grid_icon_size(&self) -> f64 {
        self.grid_icon_size.get()
    }

    pub fn set_grid_icon_size(&self, size: f64) {
        if self.grid_icon_size.get() == size {
            return;
        }
        self.grid_icon_size.set(size);
        self.save();
    }

    /// The width new windows open their sidebar at.
    pub fn sidebar_width(&self) -> f64 {
        self.sidebar_width.get()
    }

    pub fn set_sidebar_width(&self, width: f64) {
        if self.sidebar_width.get() == width {
            return;
        }
        self.sidebar_width.set(width);
        self.save();
    }

    /// In every folder, the desktop's included.
    pub fn show_hidden_files(&self) -> bool {
        self.show_hidden_files.get()
    }

    pub fn set_show_hidden_files(&self, show: bool) {
        if self.show_hidden_files.get() == show {
            return;
        }
        self.show_hidden_files.set(show);
        self.save();
    }

    /// [Network] recentServers, newest first, at most ten.
    pub fn recent_servers(&self) -> Vec<String> {
        let mut settings = self.settings.borrow_mut();
        settings.reload();
        settings.string_list_value("Network/recentServers", &[])
    }

    pub fn add_recent_server(&self, address: &str) {
        let mut servers = self.recent_servers();
        servers.retain(|server| server != address);
        servers.insert(0, address.to_owned());
        servers.truncate(MAX_RECENT_SERVERS);
        let mut settings = self.settings.borrow_mut();
        settings.set_string_list("Network/recentServers", &servers);
        settings.sync();
    }
}
