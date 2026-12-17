/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionMenus.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionMenus {

struct ShownItem {
    String extension_id;
    String item_id_json;
};

// The last context menu of a view: what it is for, as JSON, and the items of extensions in it, by their IDs.
struct ShownMenu {
    String context_json;
    HashMap<u64, ShownItem> items;
    Vector<ExtensionMenu> menus;
};

static HashMap<u64, ShownMenu>& shown_menus()
{
    static NeverDestroyed<HashMap<u64, ShownMenu>> menus;
    return *menus;
}

// The page that last asked for a context menu of each view, and the document that the menu is for, which that page
// hosts. The frame is there for a document in a frame.
struct RequestingDocument {
    Web::PageId page_id;
    URL::URL url;
    Optional<u64> frame_id;
};

static HashMap<u64, RequestingDocument>& requesting_documents()
{
    static NeverDestroyed<HashMap<u64, RequestingDocument>> documents;
    return *documents;
}

void page_will_request_context_menu(ViewImplementation& view, WebContentPage const& page, Web::HTML::CrossProcessId navigable_id)
{
    // NB: A page names only a document it hosts, so the menu is for one of its own documents, or for none.
    auto navigable = page.hosted_navigable(navigable_id);
    if (!navigable.has_value() || !page.hosts_active_document_of(*navigable)) {
        requesting_documents().remove(view.view_id());
        return;
    }
    Optional<u64> frame_id;
    if (!navigable->is_top_level_traversable())
        frame_id = navigable->extension_frame_id();
    requesting_documents().set(view.view_id(), { .page_id = page.id(), .url = navigable->active_document_url(), .frame_id = frame_id });
}

// The URLs of the documents of the view's tab that the page hosts.
static void append_document_urls(ViewImplementation& view, WebContentPage const& page, JsonArray& urls)
{
    view.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        if (page.hosts_active_document_of(navigable))
            urls.must_append(navigable.active_document_url().serialize());
        return IterationDecision::Continue;
    });
}

// The items of each loaded extension for the context, or of the one extension, which the view keeps.
static Vector<ExtensionMenu> build(ViewImplementation& view, String context_json, Optional<StringView> only_extension_id = {})
{
    static u64 s_next_item_id = 1;
    ShownMenu shown { .context_json = context_json, .items = {}, .menus = {} };
    Vector<ExtensionMenu> menus;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->may_run_in(view.is_private()) || (only_extension_id.has_value() && extension->id() != *only_extension_id))
            continue;
        auto items = JsonValue::from_string(extension->menu_items_json(context_json));
        if (items.is_error() || !items.value().is_array() || items.value().as_array().is_empty())
            continue;
        ExtensionMenu menu { .extension_id = extension->id(), .extension_name = extension->name(), .items = {} };
        HashMap<String, u64> ids;
        for (auto const& value : items.value().as_array().values()) {
            if (!value.is_object())
                continue;
            auto const& item = value.as_object();
            auto item_id_json = item.get("id"sv).value_or(JsonValue {}).serialized();
            auto parent = item.get("parentId"sv);
            Optional<u64> parent_id;
            if (parent.has_value() && !parent->is_null()) {
                // NB: An item comes after its parent, as the Hub lists them.
                parent_id = ids.get(parent->serialized());
                if (!parent_id.has_value())
                    continue;
            }
            auto id = s_next_item_id++;
            ids.set(item_id_json, id);
            shown.items.set(id, { .extension_id = extension->id(), .item_id_json = move(item_id_json) });
            menu.items.append({
                .id = id,
                .parent_id = parent_id,
                .type = item.get_string("type"sv).value_or("normal"_string),
                .title = item.get_string("title"sv).value_or({}),
                .enabled = item.get_bool("enabled"sv).value_or(true),
                .checked = item.get_bool("checked"sv).value_or(false),
            });
        }
        if (!menu.items.is_empty())
            menus.append(move(menu));
    }
    shown.menus = menus;
    shown_menus().set(view.view_id(), move(shown));
    return menus;
}

bool shows_extension_items(ViewImplementation const& view)
{
    return ExtensionTabs::is_tab(view);
}

bool shows_selection_items(ViewImplementation const& view)
{
    if (!shows_extension_items(view))
        return false;
    return any_of(Application::extension_registry().extensions(), [&](auto const& extension) {
        return extension->is_loaded() && extension->may_run_in(view.is_private()) && extension->has_selection_menu_items();
    });
}

Vector<ExtensionMenu> menus_for(ViewImplementation& view, ContextMenuRequest const& request, Optional<String> const& selected_text, Optional<Web::PageId> selection_page)
{
    shown_menus().remove(view.view_id());
    auto requesting_document = requesting_documents().take(view.view_id());
    if (!shows_extension_items(view))
        return {};
    Optional<Web::PageId> requesting_page_id;
    JsonObject context;
    context.set("pageUrl"sv, view.url().serialize());
    if (requesting_document.has_value()) {
        requesting_page_id = requesting_document->page_id;
        if (requesting_document->frame_id.has_value()) {
            context.set("frameUrl"sv, requesting_document->url.serialize());
            context.set("frameId"sv, *requesting_document->frame_id);
        }
    }
    // NB: The link and the media come from a document that the requesting page hosts, and the selected text from one
    //     that the page that answered for it hosts. The Hub knows which pages those are, but not which of their
    //     documents, so a click tells what they hold only to an extension that sees them all.
    JsonArray document_urls;
    // NB: The frame may be gone by now, but a click still tells its URL, so access to it is part of the check.
    if (context.has("frameUrl"sv))
        document_urls.must_append(requesting_document->url.serialize());
    if (auto page = requesting_page_id.has_value() ? WebContentPage::page_with_id(*requesting_page_id) : nullptr; page && view.has_traversable())
        append_document_urls(view, *page, document_urls);
    auto selection_host = selection_page.has_value() ? WebContentPage::page_with_id(*selection_page) : nullptr;
    if (selection_host && selection_host->view_if_exists() != &view)
        selection_host = nullptr;
    if (selection_host && selection_host->id() != requesting_page_id && view.has_traversable())
        append_document_urls(view, *selection_host, document_urls);
    context.set("documentUrls"sv, move(document_urls));
    context.set("tabId"sv, view.view_id());
    if (request.link_navigation.has_value())
        context.set("linkUrl"sv, request.link_navigation->url.serialize());
    if (request.kind == ContextMenuKind::Image && request.navigation.has_value()) {
        context.set("srcUrl"sv, request.navigation->url.serialize());
        context.set("mediaType"sv, "image"sv);
    }
    if (request.kind == ContextMenuKind::Media && request.media.has_value()) {
        if (request.media->media_url.has_value())
            context.set("srcUrl"sv, request.media->media_url->serialize());
        context.set("mediaType"sv, request.media->is_video ? "video"sv : "audio"sv);
    }
    // NB: onClicked tells no more of the selection than this.
    static constexpr size_t max_selection_length = 64 * 1024;
    if (selected_text.has_value() && selection_host) {
        auto selection = selected_text->code_points();
        context.set("selectionText"sv, MUST(String::from_utf8(selection.unicode_substring_view(0, min(selection.length(), max_selection_length)).as_string())));
    }
    context.set("editable"sv, request.is_editable);
    return build(view, context.serialized());
}

Vector<ExtensionMenu> button_menu_for(ViewImplementation& view, StringView extension_id)
{
    shown_menus().remove(view.view_id());
    if (!shows_extension_items(view))
        return {};
    // NB: The menu of the toolbar button is for the tab, and for no document of its page.
    JsonObject context;
    context.set("button"sv, true);
    context.set("pageUrl"sv, view.url().serialize());
    context.set("documentUrls"sv, JsonArray {});
    context.set("tabId"sv, view.view_id());
    return build(view, context.serialized(), extension_id);
}

static RefPtr<Extension> loaded_extension(StringView extension_id)
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->id() == extension_id && extension->is_loaded())
            return extension;
    }
    return {};
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/OnClickData
// NB: The names and their order are those of other browsers, which also name the Control key of macOS MacCtrl.
static JsonArray modifier_names(u32 modifiers)
{
    JsonArray names;
    if (modifiers & Web::UIEvents::Mod_Shift)
        names.must_append("Shift"sv);
    if (modifiers & Web::UIEvents::Mod_Alt)
        names.must_append("Alt"sv);
    if (modifiers & Web::UIEvents::Mod_Super)
        names.must_append("Command"sv);
    if (modifiers & Web::UIEvents::Mod_Ctrl) {
        names.must_append("Ctrl"sv);
#if defined(AK_OS_MACOS)
        names.must_append("MacCtrl"sv);
#endif
    }
    return names;
}

static ErrorOr<void, String> click_item(ViewImplementation& view, u64 item_id, u32 modifiers)
{
    auto shown = shown_menus().get(view.view_id());
    auto item = shown.has_value() ? shown->items.get(item_id) : Optional<ShownItem const&> {};
    if (!item.has_value())
        return "The menu has no such item"_string;
    auto extension = loaded_extension(item->extension_id);
    // NB: The user may have let the extension out of private windows since the menu was made.
    if (!extension || !extension->may_run_in(view.is_private()))
        return "The extension of the item is gone"_string;
    auto info_json = extension->click_menu_item(item->item_id_json, shown->context_json, view.url());
    if (!info_json.has_value())
        return "The item is gone"_string;
    auto answer = JsonValue::from_string(*info_json);
    if (answer.is_error() || !answer.value().is_array() || answer.value().as_array().size() != 2 || !answer.value().as_array().at(0).is_object())
        return "The item is gone"_string;
    Optional<Web::HTML::CrossProcessId> onclick_document;
    if (auto const& owner = answer.value().as_array().at(1); owner.is_array() && owner.as_array().size() == 2) {
        auto namespace_id = owner.as_array().at(0).get_u64();
        auto local_id = owner.as_array().at(1).get_u64();
        if (namespace_id.has_value() && local_id.has_value())
            onclick_document = Web::HTML::CrossProcessId { .namespace_id = *namespace_id, .local_id = *local_id };
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/onClicked
    // NB: The click is a left click, as the UI tells of no other.
    auto object = answer.value().as_array().at(0).as_object();
    object.set("modifiers"sv, modifier_names(modifiers));
    object.set("button"sv, 0);
    auto tab_json = ExtensionTabs::tab_json(*extension, view);
    // NB: The third argument tells the document whose onclick of the item runs, as the pages keep their own.
    auto arguments = MUST(String::formatted("[{},{},false]", object.serialized(), tab_json.value_or("null"_string)));
    auto owner_arguments = MUST(String::formatted("[{},{},true]", object.serialized(), tab_json.value_or("null"_string)));
    auto event_name = "menus.onClicked"_string;
<<<<<<< HEAD
    WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, event_name, document_id == onclick_document ? owner_arguments : arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
=======
    auto token = Extension::allocate_event_token();
    WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        page.note_extension_click(document_id, token);
        page.async_deliver_extension_event(document_id, {}, token, event_name, document_id == onclick_document ? owner_arguments : arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
>>>>>>> 80aa7bb28 (LibWebView+LibWeb+UI/Qt: Run extensions in private windows if allowed)
    return {};
}

void click(ViewImplementation& view, u64 item_id, u32 modifiers)
{
    (void)click_item(view, item_id, modifiers);
}

String items_for_testing(ViewImplementation& view, StringView context_json)
{
    Vector<ExtensionMenu> menus;
    if (context_json.is_empty()) {
        if (auto shown = shown_menus().get(view.view_id()); shown.has_value())
            menus = shown->menus;
    } else {
        auto parsed = JsonValue::from_string(context_json);
        if (parsed.is_error() || !parsed.value().is_object())
            return "The context is not an object"_string;
        if (auto extension_id = parsed.value().as_object().get_string("buttonOf"sv); extension_id.has_value()) {
            menus = button_menu_for(view, *extension_id);
        } else if (!shows_extension_items(view)) {
            shown_menus().remove(view.view_id());
            return "[]"_string;
        } else {
            // NB: The menu is for the page of the test, which is all that the menu holds.
            auto context = parsed.release_value().as_object();
            context.set("pageUrl"sv, view.url().serialize());
            JsonArray document_urls;
            document_urls.must_append(view.url().serialize());
            context.set("documentUrls"sv, move(document_urls));
            menus = build(view, context.serialized());
        }
    }
    JsonArray list;
    for (auto const& menu : menus) {
        for (auto const& item : menu.items) {
            JsonObject object;
            object.set("id"sv, item.id);
            object.set("parentId"sv, item.parent_id.has_value() ? JsonValue { *item.parent_id } : JsonValue {});
            object.set("extension"sv, menu.extension_id);
            object.set("type"sv, item.type);
            object.set("title"sv, item.title);
            object.set("enabled"sv, item.enabled);
            object.set("checked"sv, item.checked);
            list.must_append(move(object));
        }
    }
    return list.serialized();
}

String click_for_testing(ViewImplementation& view, StringView item_id_and_modifiers)
{
    auto parts = item_id_and_modifiers.split_view(' ');
    auto id = parts.size() == 2 ? parts[0].to_number<u64>() : Optional<u64> {};
    auto modifiers = parts.size() == 2 ? parts[1].to_number<u32>() : Optional<u32> {};
    if (!id.has_value() || !modifiers.has_value())
        return "The ID or the modifiers are not a number"_string;
    auto result = click_item(view, *id, *modifiers);
    return result.is_error() ? result.release_error() : String {};
}

void view_will_close(ViewImplementation const& view)
{
    shown_menus().remove(view.view_id());
    requesting_documents().remove(view.view_id());
}

}
