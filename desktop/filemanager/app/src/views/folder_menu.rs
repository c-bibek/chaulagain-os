// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The folder's menu without a selection, the selection's with one.

use std::cell::Cell;
use std::rc::Rc;

use danphe_base::i18n::tr;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::launcher;
use danphe_ui::Menu;

/// What a model action of `FolderModel::action()` does.
pub fn trigger_action(model: &FolderModel, name: &str) {
    match name {
        "open" => model.open_selected(),
        "openWith" => model.show_open_with_dialog(),
        "showInFolder" => model.show_in_folder(),
        "compress" => model.compress_selected(),
        "cut" => model.cut(),
        "copy" => model.copy(),
        "paste" => model.paste(),
        "pasteInto" => model.paste_into_selection(),
        "newFolder" => model.new_folder(),
        "newTextFile" => model.new_text_file(),
        "trash" => model.move_selected_to_trash(),
        "emptyTrash" => model.empty_trash(),
        "del" => model.open_delete_dialog(),
        "rename" => model.request_rename.fire(),
        "terminal" => model.open_in_terminal(),
        "wallpaper" => model.set_wallpaper_selected(),
        "properties" => model.open_properties_dialog(),
        "changeBackground" => model.open_change_wallpaper_dialog(),
        "restore" => model.restore_from_trash(),
        "showHidden" => model.set_show_hidden_files(!model.show_hidden_files()),
        "openInNewWindow" => model.open_in_new_window(""),
        "openInNewTab" => model.open_in_new_tab(),
        "undo" => model.undo(),
        "redo" => model.redo(),
        _ => {}
    }
}

/// The folder's menu without a selection, the selection's with one. The
/// model's actions are prepared first.
pub fn create_folder_menu(model: &Rc<FolderModel>) -> Menu {
    model.prepare_context_menu();
    let menu = Menu::new();
    let selection = model.has_selection();
    // A separator goes in only between shown rows.
    let pending_separator = Cell::new(false);
    let rows = Cell::new(false);

    let separator = |visible: bool| {
        if visible && rows.get() {
            pending_separator.set(true);
        }
    };
    let flush = || {
        if pending_separator.replace(false) {
            menu.add_separator();
        }
    };
    let item = |name: &str, visible: bool| {
        let action = model.action(name);
        if !visible || !action.visible {
            return false;
        }
        flush();
        let target = model.clone();
        let owned = name.to_owned();
        let index = menu.add_item(&action.text, move || trigger_action(&target, &owned));
        menu.set_item_enabled(index, action.enabled);
        rows.set(true);
        true
    };

    // Without a selection: the folder.
    let new_folder = item("newFolder", !selection);
    let mut new_documents = false;
    if !selection && model.action("newTextFile").visible {
        flush();
        let documents = menu.add_submenu(&tr("New Documents"));
        let action = model.action("newTextFile");
        let target = model.clone();
        let index = documents.add_item(&action.text, move || trigger_action(&target, "newTextFile"));
        documents.set_item_enabled(index, action.enabled);
        new_documents = true;
        rows.set(true);
    }
    separator(!selection && (new_folder || new_documents));
    item("paste", !selection);
    if !selection {
        flush();
        let target = model.clone();
        menu.add_item(&tr("Select All"), move || target.select_all());
        rows.set(true);
    }
    separator(
        !selection
            && (model.action("terminal").visible || (model.is_desktop() && model.action("changeBackground").visible)),
    );
    item("terminal", !selection);
    item("changeBackground", !selection && model.is_desktop());
    separator(!selection && model.action("emptyTrash").visible);
    item("emptyTrash", !selection);

    // With one: the selection.
    item("restore", selection);
    item("open", selection);
    item("openInNewTab", selection);
    item("openInNewWindow", selection);
    item("showInFolder", selection);

    let open_with = model.action("openWith");
    if selection && open_with.visible {
        let rows_selected = model.selected_rows();
        let mut applications = Vec::new();
        if rows_selected.len() == 1 {
            if let Some(file) = model.item(rows_selected[0]) {
                applications = launcher::applications_for(&file.path, &file.mime_type);
            }
        }
        flush();
        let target = model.clone();
        if applications.is_empty() {
            let index = menu.add_item(&open_with.text, move || trigger_action(&target, "openWith"));
            menu.set_item_enabled(index, open_with.enabled);
        } else {
            let submenu = menu.add_submenu(&open_with.text);
            for application in &applications {
                let desktop_file = application.desktop_file.clone();
                let target = model.clone();
                let index = submenu.add_item(&application.name, move || {
                    target.open_with_application(&desktop_file);
                });
                submenu.set_item_icon(index, &application.icon);
            }
            submenu.add_separator();
            // TRANSLATORS: the last item of the Open with submenu, which lists every application.
            let other = model.clone();
            submenu.add_item(&tr("Other"), move || trigger_action(&other, "openWith"));
        }
        rows.set(true);
    }
    item("compress", selection);

    let visible = |name: &str| model.action(name).visible;
    separator(selection && (visible("cut") || visible("copy") || visible("trash") || visible("del") || visible("rename")));
    item("cut", selection);
    item("copy", selection);
    item("pasteInto", selection);
    item("trash", selection);
    item("del", selection);
    item("rename", selection);
    separator(selection && (visible("terminal") || visible("wallpaper")));
    item("terminal", selection);
    item("wallpaper", selection);
    separator(visible("properties"));
    item("properties", true);
    menu
}
