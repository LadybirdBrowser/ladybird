/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NumericLimits.h>
#include <AK/Random.h>
#include <AK/StdLibExtras.h>
#include <LibURL/Parser.h>
#include <LibWebView/BookmarkStore.h>
#include <LibWebView/ExtensionPlaces.h>
#include <RustFFI.h>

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

static String bookmark_change_json(BookmarkChange const& change)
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

void for_each_bookmark_change(BookmarkChange const& change, Function<void(String const&)> const& report)
{
    report(bookmark_change_json(change));

    // An import creates the folder and all of its descendants. Removing a folder reports only the folder.
    auto const& item = change.item;
    if (change.kind != BookmarkChange::Kind::Created || !item.is_folder())
        return;
    auto const& children = item.folder().children;
    for (size_t i = 0; i < children.size(); ++i)
        for_each_bookmark_change({ BookmarkChange::Kind::Created, children[i], { item.id, i } }, report);
}

static ErrorOr<JsonObject, String> edited_item(BookmarkStore const& store, StringView id)
{
    BookmarkPosition position;
    auto item = store.find_item_by_id(id, &position);
    if (!item.has_value())
        return "Bookmark not found"_string;
    return bookmark_json(*item, position, true);
}

static Optional<size_t> folder_depth(ReadonlySpan<BookmarkItem> items, StringView id, size_t depth = 1)
{
    for (auto const& item : items) {
        if (item.id == id)
            return item.is_folder() ? Optional<size_t> { depth } : Optional<size_t> {};
        if (item.is_folder()) {
            if (auto found = folder_depth(item.folder().children, id, depth + 1); found.has_value())
                return found;
        }
    }
    return {};
}

static size_t subtree_depth(BookmarkItem const& item)
{
    size_t depth = 1;
    if (item.is_folder()) {
        for (auto const& child : item.folder().children)
            depth = max(depth, subtree_depth(child) + 1);
    }
    return depth;
}

static ErrorOr<JsonObject, String> update_bookmark(BookmarkStore& store, JsonObject const& edit)
{
    auto id = edit.get_string("id"sv).value_or({});
    auto item = store.find_item_by_id(id);
    if (!item.has_value())
        return "Bookmark not found"_string;
    auto title = edit.get_string("title"sv).copy();
    auto text = edit.get_string("url"sv);
    auto updated = *item;
    auto now = UnixDateTime::now();
    updated.last_modified = now;
    if (item->is_folder()) {
        if (text.has_value())
            return "Cannot give a bookmark folder a URL"_string;
        updated.folder().title = title;
        if (!store.can_replace_item(updated, FFI::MAX_TREE_JSON_LENGTH))
            return "Bookmark tree is too large"_string;
        if (!store.edit_folder(id, move(title), {}, now))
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
        updated.bookmark().url = url;
        updated.bookmark().title = title;
        if (!bookmark.url.equals(url, URL::ExcludeFragment::Yes)) {
            updated.bookmark().favicon_hash.clear();
            updated.bookmark().favicon_is_site_fallback = false;
        }
        if (!store.can_replace_item(updated, FFI::MAX_TREE_JSON_LENGTH))
            return "Bookmark tree is too large"_string;
        if (!store.edit_bookmark(id, move(url), move(title), {}, false, {}, now))
            return "Could not save bookmarks"_string;
    }
    return edited_item(store, id);
}

static ErrorOr<JsonObject, String> move_bookmark(BookmarkStore& store, JsonObject const& edit)
{
    auto id = edit.get_string("id"sv).value_or({});
    BookmarkPosition previous;
    auto item = store.find_item_by_id(id, &previous);
    if (!item.has_value())
        return "Bookmark not found"_string;

    auto parent = edit.get_string("parentId"sv).copy();
    if (!parent.has_value())
        parent = previous.parent_id;
    else if (parent->is_empty())
        parent.clear();

    size_t target_depth = 0;
    if (parent.has_value()) {
        auto depth = folder_depth(store.root_items(), *parent);
        if (!depth.has_value())
            return "Bookmark folder not found"_string;
        target_depth = *depth;
    }
    if (target_depth + subtree_depth(*item) > 63)
        return "Bookmark nesting limit exceeded"_string;

    auto index = edit.get_integer<size_t>("index"sv).value_or(NumericLimits<size_t>::max());
    // The API gives the final index. The store takes a drop position in the original list.
    if (parent == previous.parent_id && previous.index < index && index != NumericLimits<size_t>::max())
        ++index;
    if (!store.move_item(id, parent, index, FFI::MAX_TREE_JSON_LENGTH))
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
        auto depth = folder_depth(store.root_items(), *parent);
        if (!depth.has_value())
            return "Bookmark folder not found"_string;
        // The Hub's JSON reader cannot parse a tree with more than 63 nested items.
        if (*depth >= 63)
            return "Bookmark nesting limit exceeded"_string;
    }
    auto title = edit.get_string("title"sv).copy();
    auto index = edit.get_integer<size_t>("index"sv);
    auto now = UnixDateTime::now();
    BookmarkItem item {
        .id = generate_random_uuid(),
        .date_added = now,
        .last_modified = now,
        .data = BookmarkItem::Folder {},
    };
    if (auto text = edit.get_string("url"sv); text.has_value()) {
        auto url = URL::Parser::basic_parse(*text);
        if (!url.has_value())
            return "Invalid bookmark URL"_string;
        item.data = BookmarkItem::Bookmark { .url = url.release_value(), .title = move(title), .favicon_hash = {}, .favicon_is_site_fallback = false };
    } else {
        item.data = BookmarkItem::Folder { .title = move(title), .children = {} };
    }
    bool limit_exceeded = false;
    auto id = store.try_insert_item(move(item), parent, index, FFI::MAX_TREE_JSON_LENGTH, &limit_exceeded);
    if (!id.has_value())
        return limit_exceeded ? "Bookmark store limit exceeded"_string : "Could not save bookmarks"_string;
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
        bool size_limit_exceeded = false;
        if (!store.remove_item(id, FFI::MAX_TREE_JSON_LENGTH, &size_limit_exceeded))
            return size_limit_exceeded ? "Bookmark tree is too large"_string : "Could not save bookmarks"_string;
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
