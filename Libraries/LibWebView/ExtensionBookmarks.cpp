/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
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

}
