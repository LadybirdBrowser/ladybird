/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Hex.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <LibGfx/Bitmap.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionMenus.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionToolbarIcons.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionMenus {

struct ShownItem {
    u64 extension_load_serial;
    String item_id_json;
    Optional<String> icon_path;
};

// The last context menu of a view: what it is for, as JSON, and the items of extensions in it, by their IDs.
struct ShownMenu {
    u64 request_id { 0 };
    // The menu can belong to a sidebar while describing a tab that the sidebar represents.
    u64 subject_view_id { 0 };
    HashTable<u64> notified_extensions;
    String context_json;
    HashMap<u64, ShownItem> items;
    Vector<ExtensionMenu> menus;
};

static HashMap<u64, ShownMenu>& shown_menus()
{
    static NeverDestroyed<HashMap<u64, ShownMenu>> menus;
    return *menus;
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/onHidden
void hide(ViewImplementation const& view, Optional<u64> request_id)
{
    auto shown = shown_menus().get(view.view_id());
    if (!shown.has_value() || (request_id.has_value() && shown->request_id != *request_id))
        return;
    if (shown->notified_extensions.is_empty() || !Application::has_extension_registry())
        return;

    // The UI can hide the menu before telling us which item was clicked. Keep the IDs for that
    // click, but release the images and paths rather than retaining them for every visited tab.
    for (auto& menu : shown->menus) {
        for (auto& item : menu.items)
            item.icon_rgba.clear();
    }
    for (auto& entry : shown->items)
        entry.value.icon_path.clear();
    auto notified = move(shown->notified_extensions);
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->may_run_in(view.is_private()) || !notified.contains(extension->load_serial()))
            continue;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, "menus.onHidden"_string, "[]"_string); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

static void forget_menu(ViewImplementation const& view)
{
    hide(view);
    shown_menus().remove(view.view_id());
}

// The page that last asked for a context menu of each view, and the document that the menu is for, which that page
// hosts. The frame is there for a document in a frame.
struct RequestingDocument {
    Web::PageId page_id;
    URL::URL url;
    Optional<u64> frame_id;
    String link_text;
    Optional<u64> target_element_id;
    u64 extension_load_serial { 0 };
    String extension_options;
};

static HashMap<u64, RequestingDocument>& requesting_documents()
{
    static NeverDestroyed<HashMap<u64, RequestingDocument>> documents;
    return *documents;
}

void page_will_request_context_menu(ViewImplementation& view, WebContentPage const& page, Web::HTML::CrossProcessId navigable_id, String extension_options, String link_text)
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
    RequestingDocument document {
        .page_id = page.id(),
        .url = navigable->active_document_url(),
        .frame_id = frame_id,
        .link_text = move(link_text),
        .target_element_id = {},
        .extension_options = {},
    };
    static constexpr size_t max_menu_options_size = 16 * KiB;
    if (!extension_options.is_empty() && extension_options.bytes().size() <= max_menu_options_size) {
        auto options = JsonValue::from_string(extension_options);
        if (!options.is_error() && options.value().is_object()) {
            auto const& object = options.value().as_object();
            document.target_element_id = object.get_u64("targetElementId"sv);

            // Only the extension's own documents can override a menu. Remember which load made
            // the request in case the extension is replaced while waiting for the selected text.
            auto extension = page.client().hosted_extension();
            if (extension && navigable->active_document().extension_uuid() == extension->uuid()) {
                document.extension_load_serial = extension->load_serial();
                document.extension_options = object.get_string("override"sv).value_or({});
            }
        }
    }
    requesting_documents().set(view.view_id(), move(document));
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

static bool fill_icon(ExtensionMenuItem& item, Extension const& extension, String const& path)
{
    auto icon = extension.menu_icons().icon_for_path(extension, path, Application::the().interface_color_scheme());
    if (!icon.has_value())
        return false;

    auto const& bitmap = *icon->bitmap();
    item.icon_size = bitmap.size();
    item.icon_is_premultiplied = bitmap.alpha_type() == Gfx::AlphaType::Premultiplied;
    item.icon_rgba = MUST(ByteBuffer::create_uninitialized(static_cast<size_t>(bitmap.width()) * bitmap.height() * 4));
    size_t offset = 0;
    for (int y = 0; y < bitmap.height(); ++y) {
        for (int x = 0; x < bitmap.width(); ++x) {
            auto color = bitmap.get_pixel(x, y);
            item.icon_rgba[offset++] = color.red();
            item.icon_rgba[offset++] = color.green();
            item.icon_rgba[offset++] = color.blue();
            item.icon_rgba[offset++] = color.alpha();
        }
    }
    return true;
}

static ExtensionMenu make_menu(ShownMenu& shown, Extension const& extension, String const& items_json, HashMap<String, u64> const& previous_ids = {})
{
    static u64 s_next_item_id = 1;
    ExtensionMenu menu { .extension_id = extension.id(), .extension_name = extension.name(), .items = {} };
    auto items = JsonValue::from_string(items_json);
    if (items.is_error() || !items.value().is_array())
        return menu;
    HashMap<String, u64> ids;
    size_t icon_count = 0;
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
        auto previous_id = previous_ids.get(item_id_json);
        auto id = previous_id.has_value() ? *previous_id : s_next_item_id++;
        ids.set(item_id_json, id);
        menu.items.append({
            .id = id,
            .parent_id = parent_id,
            .type = item.get_string("type"sv).value_or("normal"_string),
            .title = item.get_string("title"sv).value_or({}),
            .enabled = item.get_bool("enabled"sv).value_or(true),
            .checked = item.get_bool("checked"sv).value_or(false),
        });
        Optional<String> icon_path;
        if (icon_count < ExtensionToolbarIcons::maximum_menu_icons && menu.items.last().type != "separator"sv)
            icon_path = item.get_string("iconPath"sv).copy();
        if (icon_path.has_value()) {
            if (icon_count++ == 0)
                extension.menu_icons().prepare_for_menu();
            fill_icon(menu.items.last(), extension, *icon_path);
        }
        shown.items.set(id, { .extension_load_serial = extension.load_serial(), .item_id_json = move(item_id_json), .icon_path = move(icon_path) });
    }
    return menu;
}

void icons_did_change(Extension const& extension)
{
    for (auto& [view_id, shown] : shown_menus()) {
        if (!shown.notified_extensions.contains(extension.load_serial()))
            continue;
        auto view = ViewImplementation::find_view_by_id(view_id);
        if (!view.has_value() || !extension.may_run_in(view->is_private()))
            continue;

        // Only fill in icons from this snapshot. The extension may have changed the underlying
        // items without calling menus.refresh(), or the user may have opened a different menu.
        for (auto& menu : shown.menus) {
            if (menu.extension_id != extension.id())
                continue;
            ExtensionMenu icons { .extension_id = extension.id(), .extension_name = extension.name(), .items = {}, .icons_only = true };
            for (auto& item : menu.items) {
                auto source = shown.items.get(item.id);
                if (!source.has_value() || !source->icon_path.has_value() || !item.icon_rgba.is_empty())
                    continue;
                if (fill_icon(item, extension, *source->icon_path))
                    icons.items.append(item);
            }
            if (!icons.items.is_empty() && view->on_refresh_extension_menu)
                view->on_refresh_extension_menu(shown.request_id, icons);
        }
    }
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/refresh
void refresh(Extension const& extension)
{
    for (auto& [view_id, shown] : shown_menus()) {
        if (!shown.notified_extensions.contains(extension.load_serial()))
            continue;
        auto view = ViewImplementation::find_view_by_id(view_id);
        if (!view.has_value() || !extension.may_run_in(view->is_private()))
            continue;

        // Qt can send a click on the previous menu while the refresh is in transit. Reuse IDs for
        // items that are still present, leaving the other extensions' items alone.
        auto index = shown.menus.find_first_index_if([&](auto const& menu) { return menu.extension_id == extension.id(); });
        HashMap<String, u64> previous_ids;
        if (index.has_value()) {
            for (auto const& item : shown.menus[*index].items) {
                auto previous = shown.items.take(item.id).release_value();
                previous_ids.set(move(previous.item_id_json), item.id);
            }
        }
        auto menu = make_menu(shown, extension, extension.menu_items(shown.context_json).items_json, previous_ids);
        if (index.has_value()) {
            if (menu.items.is_empty())
                shown.menus.remove(*index);
            else
                shown.menus[*index] = menu;
        } else if (!menu.items.is_empty()) {
            shown.menus.append(menu);
        }
        if (view->on_refresh_extension_menu)
            view->on_refresh_extension_menu(shown.request_id, menu);
    }
}

// The items of each loaded extension for the context, or of the one extension, which the view keeps.
static Vector<ExtensionMenu> build(ViewImplementation& view, JsonObject const& context, u64 request_id, Optional<StringView> only_extension_id = {}, Optional<ViewImplementation&> target_tab = {})
{
    auto& subject = target_tab.has_value() ? *target_tab : view;
    auto context_json = context.serialized();
    ShownMenu shown { .request_id = request_id, .subject_view_id = subject.view_id(), .notified_extensions = {}, .context_json = context_json, .items = {}, .menus = {} };
    Vector<ExtensionMenu> menus;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->may_run_in(view.is_private()) || (only_extension_id.has_value() && extension->id() != *only_extension_id))
            continue;
        auto contents = extension->menu_items(context_json);
        if (contents.on_shown_json.has_value()) {
            shown.notified_extensions.set(extension->load_serial());
            auto arguments = context.has("bookmarkId"sv)
                ? MUST(String::formatted("[{}]", *contents.on_shown_json))
                : MUST(String::formatted("[{},{}]", *contents.on_shown_json, ExtensionTabs::tab_json(*extension, subject).value_or("null"_string)));
            WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, "menus.onShown"_string, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        }
        auto menu = make_menu(shown, *extension, contents.items_json);
        if (!menu.items.is_empty())
            menus.append(move(menu));
    }
    shown.menus = menus;
    shown_menus().set(view.view_id(), move(shown));
    return menus;
}

static RefPtr<Extension> loaded_extension(u64 load_serial)
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->load_serial() == load_serial && extension->is_loaded())
            return extension;
    }
    return {};
}

static Optional<StringView> menu_view_type(ViewImplementation const& view)
{
    if (ExtensionTabs::is_tab(view))
        return "tab"sv;
    // A popup or sidebar offers items of the extension whose page it shows. As with a tab,
    // offers_items_on() checks the page URL against each extension's own base URL.
    if (!Application::extension_registry().extension_for_url(view.url()))
        return {};
    if (view.is_extension_popup())
        return "popup"sv;
    if (view.extension_sidebar_window().has_value())
        return "sidebar"sv;
    return {};
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/overrideContext
// An extension may replace its document's menu with its own items, or with the items for
// a tab or bookmark, including those of other extensions. Recheck permissions in the Hub.
static Optional<Vector<ExtensionMenu>> override_menu(ViewImplementation& view, ContextMenuRequest& request, RequestingDocument const& document, JsonObject& context)
{
    auto extension = loaded_extension(document.extension_load_serial);
    if (!extension || !extension->may_run_in(view.is_private()) || !extension->has_api_permission("menus"sv) || !extension->has_api_permission("menus.overrideContext"sv))
        return {};
    auto options = JsonValue::from_string(document.extension_options);
    if (options.is_error() || !options.value().is_object())
        return {};
    auto const& object = options.value().as_object();
    auto type = object.get_string("context"sv);
    if (!type.has_value()) {
        request.overriding_extension = extension->id();
        request.hide_default_items = !object.get_bool("showDefaults"sv).value_or(false);
        return {};
    }

    Optional<ViewImplementation&> tab;
    if (*type == "tab"sv && extension->has_api_permission("tabs"sv)) {
        auto id = object.get_u64("tabId"sv);
        if (!id.has_value())
            return {};
        tab = ViewImplementation::find_view_by_id(*id);
        if (!tab.has_value() || !ExtensionTabs::is_tab_of(*extension, *tab) || tab->is_private() != view.is_private())
            return {};
        context.set("location"sv, "tab"sv);
        context.set("tabId"sv, *id);
        context.set("pageUrl"sv, tab->deferred_first_load().value_or(tab->url()).serialize());
        context.set("documentUrls"sv, JsonArray {});
    } else if (*type == "bookmark"sv && extension->has_api_permission("bookmarks"sv)) {
        auto bookmark_id = object.get_string("bookmarkId"sv);
        if (!bookmark_id.has_value() || bookmark_id->is_empty())
            return {};
        context.set("bookmarkId"sv, *bookmark_id);
    } else {
        return {};
    }

    request.overriding_extension = extension->id();
    request.hide_default_items = true;
    context.set("originalViewUrl"sv, document.url.serialize());
    return build(view, context, request.id, {}, tab);
}

Vector<ExtensionMenu> menus_for(ViewImplementation& view, ContextMenuRequest& request, Optional<String> const& selected_text, Optional<Web::PageId> selection_page)
{
    forget_menu(view);
    auto requesting_document = requesting_documents().take(view.view_id());
    auto view_type = menu_view_type(view);
    if (!view_type.has_value())
        return {};
    Optional<Web::PageId> requesting_page_id;
    JsonObject context;
    context.set("viewType"sv, *view_type);
    if (requesting_document.has_value() && !requesting_document->extension_options.is_empty()) {
        if (auto menus = override_menu(view, request, *requesting_document, context); menus.has_value())
            return menus.release_value();
    }
    context.set("pageUrl"sv, view.url().serialize());
    if (requesting_document.has_value()) {
        requesting_page_id = requesting_document->page_id;
        if (requesting_document->target_element_id.has_value())
            context.set("targetElementId"sv, *requesting_document->target_element_id);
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
    if (ExtensionTabs::is_tab(view))
        context.set("tabId"sv, view.view_id());
    if (request.link_url.has_value()) {
        context.set("linkUrl"sv, request.link_url->serialize());
        if (requesting_document.has_value())
            context.set("linkText"sv, requesting_document->link_text);
    }
    if (request.kind == ContextMenuKind::Image && request.resource_url.has_value()) {
        context.set("srcUrl"sv, request.resource_url->serialize());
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
    if (request.hide_default_items && request.overriding_extension.has_value())
        return build(view, context, request.id, *request.overriding_extension);
    return build(view, context, request.id);
}

static Vector<ExtensionMenu> browser_menu_for(ViewImplementation& view, u64 request_id, StringView location, Optional<StringView> only_extension_id)
{
    forget_menu(view);
    if (!ExtensionTabs::is_tab(view))
        return {};
    // These menus are for the tab and for no particular document of its page.
    JsonObject context;
    context.set("location"sv, location);
    context.set("pageUrl"sv, view.url().serialize());
    context.set("documentUrls"sv, JsonArray {});
    context.set("tabId"sv, view.view_id());
    return build(view, context, request_id, only_extension_id);
}

Vector<ExtensionMenu> tab_menu_for(ViewImplementation& view, u64 request_id, Optional<StringView> button_of)
{
    return browser_menu_for(view, request_id, button_of.has_value() ? "button"sv : "tab"sv, button_of);
}

Vector<ExtensionMenu> tools_menu_for(ViewImplementation& view, u64 request_id)
{
    return browser_menu_for(view, request_id, "tools"sv, {});
}

Vector<ExtensionMenu> bookmark_menu_for(ViewImplementation& view, u64 request_id, StringView bookmark_id)
{
    forget_menu(view);
    if (!ExtensionTabs::is_tab(view))
        return {};
    JsonObject context;
    context.set("bookmarkId"sv, bookmark_id);
    return build(view, context, request_id);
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
    auto extension = loaded_extension(item->extension_load_serial);
    // NB: The user may have let the extension out of private windows since the menu was made.
    if (!extension || !extension->may_run_in(view.is_private()))
        return "The extension of the item is gone"_string;
    auto subject = ViewImplementation::find_view_by_id(shown->subject_view_id);
    if (!subject.has_value() || subject->is_private() != view.is_private())
        return "The tab of the menu is gone"_string;
    auto info_json = extension->click_menu_item(item->item_id_json, shown->context_json, subject->url());
    if (!info_json.has_value())
        return "The item is gone"_string;
    auto answer = JsonValue::from_string(*info_json);
    if (answer.is_error() || !answer.value().is_array() || answer.value().as_array().size() != 3 || !answer.value().as_array().at(0).is_object())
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
    auto tab_json = object.has("bookmarkId"sv) ? Optional<String> {} : ExtensionTabs::tab_json(*extension, *subject);
    // NB: The third argument tells the document whose onclick of the item runs, as the pages keep their own.
    auto arguments = MUST(String::formatted("[{},{},false]", object.serialized(), tab_json.value_or("null"_string)));
    auto owner_arguments = MUST(String::formatted("[{},{},true]", object.serialized(), tab_json.value_or("null"_string)));
    // A built-in command acts on the active tab of the menu's window, even for the tab strip
    // menu of a different tab. A menu click also fires the usual events for its own subject.
    if (auto const& command = answer.value().as_array().at(2); command.is_string()) {
        auto window = ExtensionTabs::window_id_of(view);
        if (window.has_value()) {
            if (auto tab = ExtensionTabs::active_tab_of(*window); tab.has_value() && ExtensionTabs::is_tab_of(*extension, *tab))
                (void)ExtensionActions::dispatch_action_command(*tab, *extension, command.as_string());
        }
    }

    auto event_name = "menus.onClicked"_string;
    auto click = make_ref_counted<WebContentPage::ExtensionClick>(Extension::allocate_event_token());
    WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        page.note_extension_click(document_id, click);
        page.async_deliver_extension_event(document_id, {}, click->token, event_name, document_id == onclick_document ? owner_arguments : arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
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
            menus = tab_menu_for(view, 0, *extension_id);
        } else if (auto bookmark_id = parsed.value().as_object().get_string("bookmarkId"sv); bookmark_id.has_value()) {
            menus = bookmark_menu_for(view, 0, *bookmark_id);
        } else if (parsed.value().as_object().get_bool("tabMenu"sv).value_or(false)) {
            menus = tab_menu_for(view, 0);
        } else if (parsed.value().as_object().get_bool("toolsMenu"sv).value_or(false)) {
            menus = tools_menu_for(view, 0);
        } else {
            forget_menu(view);
            auto view_type = menu_view_type(view);
            if (!view_type.has_value())
                return "[]"_string;
            // NB: The menu is for the page of the test, which is all that the menu holds.
            auto context = parsed.release_value().as_object();
            context.set("viewType"sv, *view_type);
            context.set("pageUrl"sv, view.url().serialize());
            JsonArray document_urls;
            document_urls.must_append(view.url().serialize());
            context.set("documentUrls"sv, move(document_urls));
            menus = build(view, context, 0);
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
            if (!item.icon_rgba.is_empty()) {
                JsonObject icon;
                icon.set("width"sv, item.icon_size.width());
                icon.set("height"sv, item.icon_size.height());
                auto data = encode_hex(item.icon_rgba.bytes());
                icon.set("data"sv, data.view());
                object.set("icon"sv, move(icon));
            }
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
    if (!result.is_error())
        hide(view);
    return result.is_error() ? result.release_error() : String {};
}

void view_will_close(ViewImplementation const& view)
{
    forget_menu(view);
    requesting_documents().remove(view.view_id());
}

}
