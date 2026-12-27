/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NumericLimits.h>
#include <LibURL/Parser.h>
#include <LibWebView/BookmarkStore.h>
#include <LibWebView/ExtensionPlaces.h>

namespace WebView::ExtensionPlaces {

static void set_position(JsonObject& object, BookmarkPosition const& position)
{
    if (position.parent_id.has_value())
        object.set("parentId"sv, *position.parent_id);
    object.set("index"sv, position.index);
}

// The UI sends only the affected item, without favicons or children.
static JsonObject bookmark_json(BookmarkItem const& item, BookmarkPosition const& position, bool include_dates)
{
    JsonObject object;
    object.set("id"sv, item.id);
    set_position(object, position);
    auto const& title = item.is_bookmark() ? item.bookmark().title : item.folder().title;
    object.set("title"sv, title.value_or(String {}));
    if (item.is_bookmark())
        object.set("url"sv, item.bookmark().url.serialize());
    if (include_dates) {
        object.set("dateAdded"sv, item.date_added.milliseconds_since_epoch());
        object.set("lastModified"sv, item.last_modified.milliseconds_since_epoch());
    }
    return object;
}

String bookmark_change_json(BookmarkChange const& change)
{
    using Kind = BookmarkChange::Kind;
    auto const& item = change.item;
    JsonObject object;
    switch (change.kind) {
    case Kind::Created:
    case Kind::Removed:
        object = bookmark_json(item, change.position, change.kind == Kind::Created);
        object.set("kind"sv, change.kind == Kind::Created ? "created"sv : "removed"sv);
        break;
    case Kind::Changed:
        object.set("kind"sv, "changed"sv);
        object.set("id"sv, item.id);
        if (change.title_changed) {
            auto const& title = item.is_bookmark() ? item.bookmark().title : item.folder().title;
            object.set("title"sv, title.value_or(String {}));
        }
        if (change.url_changed)
            object.set("url"sv, item.bookmark().url.serialize());
        break;
    case Kind::Moved:
        object.set("kind"sv, "moved"sv);
        object.set("id"sv, item.id);
        set_position(object, change.position);
        if (change.old_position.parent_id.has_value())
            object.set("oldParentId"sv, *change.old_position.parent_id);
        object.set("oldIndex"sv, change.old_position.index);
        break;
    }
    return object.serialized();
}

static ErrorOr<JsonObject, String> edited_item(BookmarkStore const& store, StringView id)
{
    BookmarkPosition position;
    auto item = store.find_item_by_id(id, &position);
    if (!item.has_value())
        return "Bookmark not found"_string;
    return bookmark_json(*item, position, true);
}

static ErrorOr<JsonObject, String> update_bookmark(BookmarkStore& store, JsonObject const& edit)
{
    auto id = edit.get_string("id"sv).value_or({});
    auto item = store.find_item_by_id(id);
    if (!item.has_value())
        return "Bookmark not found"_string;
    auto title = edit.get_string("title"sv).copy();
    auto text = edit.get_string("url"sv);
    if (item->is_folder()) {
        if (text.has_value())
            return "Cannot give a bookmark folder a URL"_string;
        if (!store.edit_folder(id, move(title)))
            return "Could not save bookmarks"_string;
    } else {
        auto const& bookmark = item->bookmark();
        auto url = bookmark.url;
        if (text.has_value()) {
            auto parsed = URL::Parser::basic_parse(*text);
            if (!parsed.has_value())
                return "Invalid bookmark URL"_string;
            url = parsed.release_value();
        }
        if (!title.has_value())
            title = bookmark.title;
        if (!store.edit_bookmark(id, move(url), move(title), {}))
            return "Could not save bookmarks"_string;
    }
    return edited_item(store, id);
}

static ErrorOr<JsonObject, String> move_bookmark(BookmarkStore& store, JsonObject const& edit)
{
    auto id = edit.get_string("id"sv).value_or({});
    BookmarkPosition previous;
    if (!store.find_item_by_id(id, &previous).has_value())
        return "Bookmark not found"_string;

    auto parent = edit.get_string("parentId"sv).copy();
    if (!parent.has_value())
        parent = previous.parent_id;
    else if (parent->is_empty())
        parent.clear();

    auto index = edit.get_integer<size_t>("index"sv).value_or(NumericLimits<size_t>::max());
    // The API gives the final index. The store takes a drop position in the original list.
    if (parent == previous.parent_id && previous.index < index && index != NumericLimits<size_t>::max())
        ++index;
    if (!store.move_item(id, parent, index))
        return "Cannot move this bookmark"_string;
    return edited_item(store, id);
}

static ErrorOr<JsonObject, String> create_bookmark(BookmarkStore& store, JsonObject const& edit)
{
    // The parent could have disappeared by the time the UI gets the request. Do not fall back to the toolbar.
    auto parent = edit.get_string("parentId"sv);
    if (parent.has_value() && parent->is_empty())
        parent.clear();
    if (parent.has_value()) {
        auto folder = store.find_item_by_id(*parent);
        if (!folder.has_value() || !folder->is_folder())
            return "Bookmark folder not found"_string;
    }
    auto title = edit.get_string("title"sv).copy();
    auto index = edit.get_integer<size_t>("index"sv);
    Optional<String> id;
    if (auto text = edit.get_string("url"sv); text.has_value()) {
        auto url = URL::Parser::basic_parse(*text);
        if (!url.has_value())
            return "Invalid bookmark URL"_string;
        id = store.add_bookmark(url.release_value(), move(title), {}, parent, false, index);
    } else {
        id = store.add_folder(move(title), parent, index);
    }
    if (!id.has_value())
        return "Could not save bookmarks"_string;
    return edited_item(store, *id);
}

static ErrorOr<JsonObject, String> apply_edit(BookmarkStore& store, JsonObject const& edit)
{
    auto operation = edit.get_string("operation"sv).value_or({});
    if (operation == "create"sv)
        return create_bookmark(store, edit);
    if (operation == "update"sv)
        return update_bookmark(store, edit);
    if (operation == "move"sv)
        return move_bookmark(store, edit);
    if (operation == "remove"sv || operation == "removeTree"sv) {
        auto id = edit.get_string("id"sv).value_or({});
        auto item = store.find_item_by_id(id);
        if (!item.has_value())
            return "Bookmark not found"_string;
        if (operation == "remove"sv && item->is_folder() && !item->folder().children.is_empty())
            return "Cannot remove a non-empty bookmark folder"_string;
        if (!store.remove_item(id))
            return "Could not save bookmarks"_string;
        return JsonObject {};
    }
    return "Unknown bookmark operation"_string;
}

String edit_bookmarks(BookmarkStore& store, String const& edit_json)
{
    auto edit = JsonValue::from_string(edit_json);
    JsonObject error;
    if (edit.is_error() || !edit.value().is_object()) {
        error.set("error"sv, "Invalid bookmark edit"sv);
    } else {
        auto result = apply_edit(store, edit.value().as_object());
        if (!result.is_error())
            return result.value().serialized();
        error.set("error"sv, result.release_error());
    }
    return error.serialized();
}

}
