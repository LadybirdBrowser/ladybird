/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <LibCore/File.h>
#include <LibCore/Promise.h>
#include <LibWebView/BookmarkStore.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/BookmarksPage.h>
#include <UI/Qt/CardDialog.h>
#include <UI/Qt/DialogLifetime.h>
#include <UI/Qt/StringUtils.h>

#include <QDir>
#include <QPointer>
#include <QStandardPaths>

namespace Ladybird {

static Vector<String> item_ids(JsonObject const& object)
{
    Vector<String> ids;
    if (auto array = object.get_array("ids"sv); array.has_value()) {
        array->for_each([&](JsonValue const& id) {
            if (id.is_string())
                ids.append(id.as_string());
        });
    }
    return ids;
}

BookmarksPage::BookmarksPage(u64 web_ui_id)
    : WebUIPage(web_ui_id)
    , WebView::BookmarkStoreObserver(Application::bookmark_store())
{
}

void BookmarksPage::received_message(String const& name, JsonValue const& data)
{
    if (name == "loadBookmarks"sv)
        load_bookmarks();
    else if (name == "moveItems"sv)
        move_items(data);
    else if (name == "deleteItems"sv)
        delete_items(data);
    else if (name == "newFolder"sv)
        new_folder(data);
    else if (name == "showContextMenu"sv)
        show_context_menu(data);
    else if (name == "importBookmarks"sv)
        import_bookmarks(data);
    else if (name == "exportBookmarks"sv)
        export_bookmarks(data);
    else
        warnln("Received message from about:bookmarks for unrecognized interface: {}", name);
}

void BookmarksPage::bookmarks_changed()
{
    load_bookmarks();
}

void BookmarksPage::load_bookmarks()
{
    auto items = Application::bookmark_store().serialize_items([](String const& favicon_hash) {
        return Application::bookmark_store().favicon_png(favicon_hash);
    });
    send_message("loadBookmarks"_string, move(items));
}

void BookmarksPage::move_items(JsonValue const& data)
{
    if (!data.is_object())
        return;
    auto const& object = data.as_object();

    auto index = object.get_integer<size_t>("index"sv);
    if (!index.has_value())
        return;

    auto target_folder_id = object.get_string("targetFolderId"sv);
    Application::bookmark_store().move_items(item_ids(object), target_folder_id, *index);
}

void BookmarksPage::delete_items(JsonValue const& data)
{
    if (data.is_object())
        Application::bookmark_store().remove_items(item_ids(data.as_object()));
}

void BookmarksPage::new_folder(JsonValue const& data)
{
    Optional<String> target_folder_id;
    if (data.is_object()) {
        if (auto folder_id = data.as_object().get_string("targetFolderId"sv); folder_id.has_value())
            target_folder_id = *folder_id;
    }

    Application::the().display_add_bookmark_folder_dialog({}, target_folder_id)->when_resolved([](Application::BookmarkDialogResult result) {
        auto& folder = result.data.get<WebView::BookmarkItem::Folder>();
        if (!Application::bookmark_store().add_folder(move(folder.title), result.target_folder_id).has_value())
            Application::the().display_error_dialog("Could not save the bookmark folder."sv);
    });
}

void BookmarksPage::import_bookmarks(JsonValue const& data)
{
    if (!data.is_array())
        return;

    if (!Application::bookmark_store().import_items(data.as_array()))
        Application::the().display_error_dialog("Could not import the bookmarks."sv);
}

static void show_export_error(Error const& error)
{
    show_notice_dialog(Application::the().active_window_if_any(), "Bookmarks", "Unable to export bookmarks", qstring_from_ak_string(MUST(String::formatted("{}", error))));
}

void BookmarksPage::export_bookmarks(JsonValue const& data)
{
    if (!data.is_string())
        return;

    // NB: A dialog given a directory that does not exist suggests the name of that directory for the file.
    auto directory = QStandardPaths::writableLocation(QStandardPaths::DownloadLocation);
    if (!QDir { directory }.exists())
        directory = QDir::homePath();
    auto* dialog = new FileDialog(nullptr, "Select save location", directory);
    dialog->setAcceptMode(QFileDialog::AcceptSave);
    dialog->selectFile("bookmarks.html");

    QObject::connect(dialog, &QDialog::finished, [bookmarks = data.as_string(), dialog = QPointer { dialog }](auto result) {
        if (result != QDialog::Accepted || !dialog || dialog->selectedFiles().isEmpty())
            return;

        auto destination = ak_byte_string_from_qstring(dialog->selectedFiles().first());
        auto file = Core::File::open(destination, Core::File::OpenMode::Write);
        if (file.is_error()) {
            show_export_error(file.error());
            return;
        }

        if (auto result = file.value()->write_until_depleted(bookmarks.bytes()); result.is_error())
            show_export_error(result.error());
    });
    dialog->open();
}

void BookmarksPage::show_context_menu(JsonValue const& data)
{
    if (!data.is_object())
        return;
    auto const& object = data.as_object();

    auto client_x = object.get_integer<i32>("clientX"sv);
    auto client_y = object.get_integer<i32>("clientY"sv);
    if (!client_x.has_value() || !client_y.has_value())
        return;

    if (auto ids = item_ids(object); !ids.is_empty()) {
        // The page has these items selected, and asks the user about them with dialogs of its own.
        auto ask_page = [weak_this = make_weak_ptr()](String message) {
            return [weak_this, message = move(message)] {
                if (weak_this)
                    weak_this->send_message(message, {});
            };
        };
        Application::the().show_bookmark_context_menu_for_items({ *client_x, *client_y }, ids, ask_page("moveSelectedItems"_string), ask_page("deleteSelectedItems"_string));
    } else if (auto id = object.get_string("id"sv); id.has_value()) {
        auto item = Application::bookmark_store().find_item_by_id(*id);
        auto target_folder_id = object.get_string("targetFolderId"sv);
        auto parent_folder_id = object.get_string("parentFolderId"sv);

        Application::the().show_bookmark_context_menu({ *client_x, *client_y }, item, target_folder_id, parent_folder_id);
    } else {
        // NB: Empty space shows the menu for the folder being shown.
        auto target_folder_id = object.get_string("targetFolderId"sv);
        Application::the().show_bookmark_context_menu({ *client_x, *client_y }, {}, target_folder_id, {});
    }
}

}
