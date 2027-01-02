/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/HashMap.h>
#include <LibURL/Parser.h>
#include <LibWebView/SearchEngine.h>
#include <LibWebView/Settings.h>
#include <LibWebView/URL.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ContextMenus.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Tab.h>
#include <UI/Qt/WebContentView.h>

#include <QGuiApplication>
#include <QImage>
#include <QMenu>
#include <QPixmap>
#include <QPointer>

namespace Ladybird {

using WebView::ContextMenuKind;
using WebView::ContextMenuNavigationAction;
using WebView::ContextMenuNavigationTarget;
using WebView::ContextMenuRequest;

// NB: A shown menu can outlive its view, so its actions find the view again when the user picks them.
template<typename Callback>
static Function<void()> on_view(u64 view_id, Callback callback)
{
    return [view_id, callback = move(callback)]() mutable {
        if (auto* view = RemoteView::find(view_id))
            callback(*view);
    };
}

// The application actions follow keyboard focus or the active tab. The popup's commands follow the view that opened it.
template<typename Callback>
static QAction& add_view_action(QMenu& menu, QAction const& application_action, u64 view_id, Callback callback)
{
    auto* action = menu.addAction(application_action.text(), &menu, on_view(view_id, move(callback)));
    action->setShortcutVisibleInContextMenu(application_action.isShortcutVisibleInContextMenu());
    set_shortcut_hint(*action, application_action);
    return *action;
}

static void copy_text(ByteString const& text)
{
    if (!text.is_empty())
        Application::the().set_clipboard_text(MUST(String::from_byte_string(text)));
}

static void add_copy_url_action(QMenu& menu, StringView text, URL::URL const& url)
{
    add_menu_action(menu, text, [url]() {
        copy_text(WebView::url_text_to_copy(url));
    });
}

static Function<void()> do_navigation_action(u64 view_id, u64 context_menu_id, ContextMenuNavigationTarget target, ContextMenuNavigationAction action)
{
    return [view_id, context_menu_id, target, action]() {
        HubConnection::the().async_view_do_context_menu_navigation_action(view_id, context_menu_id, target, action);
    };
}

static void add_link_actions(QMenu& menu, RemoteView& view, ContextMenuRequest const& request)
{
    auto view_id = view.view_id();
    auto const& url = *request.link_url;
    auto copy_url_text = [&] {
        switch (WebView::url_type(url)) {
        case WebView::URLType::Email:
            return "Copy Email Address"sv;
        case WebView::URLType::Telephone:
            return "Copy Phone Number"sv;
        case WebView::URLType::Other:
            return "Copy Link"sv;
        }
        VERIFY_NOT_REACHED();
    }();

    add_menu_action(menu, "Open Link in New Tab"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Link, ContextMenuNavigationAction::OpenInNewTab));
    if (view.is_private() == WebView::IsPrivate::No)
        add_menu_action(menu, "Open Link in New Window"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Link, ContextMenuNavigationAction::OpenInNewWindow));
    if (Application::the().supports_private_browsing_windows())
        add_menu_action(menu, "Open Link in Private Window"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Link, ContextMenuNavigationAction::OpenInPrivateWindow));
    menu.addSeparator();
    add_copy_url_action(menu, copy_url_text, url);
    add_menu_action(menu, "Download Linked File"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Link, ContextMenuNavigationAction::Download));
    add_menu_action(menu, "Save Link As…"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Link, ContextMenuNavigationAction::SaveAs));
}

// Text can be edited only in a field, and copied only where there is some.
static void add_text_edit_actions(QMenu& menu, u64 view_id, bool is_editable, bool has_selected_text)
{
    auto& application = Application::the();
    if (is_editable)
        add_view_action(menu, *application.cut_selection_action(), view_id, [](RemoteView& view) { view.cut_selection(); });
    if (is_editable || has_selected_text)
        add_view_action(menu, *application.copy_selection_action(), view_id, [](RemoteView& view) { view.copy_selection(); });
    if (is_editable) {
        add_view_action(menu, *application.paste_action(), view_id, [](RemoteView& view) { view.paste(Web::Clipboard::PasteMode::AllMimeTypes); });
        add_view_action(menu, *application.paste_and_match_style_action(), view_id, [](RemoteView& view) { view.paste(Web::Clipboard::PasteMode::PlainTextOnly); });
        add_view_action(menu, *application.select_all_action(), view_id, [](RemoteView& view) { view.select_all(); });
    }
}

static void add_look_up_action(QMenu& menu, u64 view_id, ContextMenuRequest const& request)
{
    if (!request.dictionary_lookup.has_value())
        return;

    add_menu_action(menu, "Look Up"sv, on_view(view_id, [lookup = *request.dictionary_lookup, position = request.dictionary_lookup_position](RemoteView& view) {
        if (view.on_request_dictionary_lookup)
            view.on_request_dictionary_lookup(lookup, position);
    }));
}

static void add_search_action(QMenu& menu, u64 view_id, Optional<String> const& selected_text)
{
    auto const& search_engine = Application::settings().search_engine_settings().engine;
    if (!search_engine.has_value() || !selected_text.has_value())
        return;

    auto url = URL::Parser::basic_parse(search_engine->format_search_query_for_navigation(*selected_text));
    VERIFY(url.has_value());

    auto* action = add_menu_action(menu, search_engine->format_search_query_for_display(*selected_text), on_view(view_id, [url = url.release_value()](RemoteView& view) {
        view.open_url_in_new_tab(url, Web::HTML::ActivateTab::Yes);
    }));
    action->setText(escape_ampersands(action->text()));
}

static void add_spelling_actions(QMenu& menu, u64 view_id, ContextMenuRequest const& request)
{
    if (!request.misspelled_word.has_value())
        return;

    for (auto const& guess : request.spelling_guesses) {
        add_menu_action(menu, MUST(guess.utf16_view().to_utf8()), [view_id, guess]() {
            HubConnection::the().async_view_replace_context_menu_misspelling(view_id, guess);
        });
    }
    if (request.spelling_guesses.is_empty()) {
        auto* no_guesses_action = add_menu_action(menu, "No Guesses Found"sv);
        no_guesses_action->setEnabled(false);
    }
    menu.addSeparator();
    add_menu_action(menu, "Ignore Spelling"sv, [view_id, word = *request.misspelled_word]() {
        HubConnection::the().async_view_ignore_misspelling(view_id, word);
    });
    add_menu_action(menu, "Learn Spelling"sv, [view_id, word = *request.misspelled_word]() {
        HubConnection::the().async_view_learn_misspelling(view_id, word);
    });
}

static void add_copy_link_to_highlight_action(QMenu& menu, RemoteView& view, ContextMenuRequest const& request)
{
    if (request.makes_link_to_highlight)
        menu.addAction(&view.copy_link_to_highlight_action());
}

// The element is the one under the cursor when the context menu opened, so a page that changes while the menu is open
// still has the element the user clicked on.
static void add_inspect_element_action(QMenu& menu, u64 view_id, ContextMenuRequest const& request)
{
    if (!request.can_inspect_element)
        return;
    menu.addSeparator();
    add_menu_action(menu, "Inspect Element"sv, [view_id, is_inspected_by_another_program = request.is_inspected_by_another_program]() {
        // NB: The tools show the element once they listen, so they can open after this.
        HubConnection::the().async_view_inspect_context_menu_element(view_id);
        if (is_inspected_by_another_program)
            return;
        auto* view = RemoteView::find(view_id);
        auto* window = Application::the().window_of_view(view_id);
        if (auto* tab = window ? window->tab_for_view(*view) : nullptr)
            tab->request_devtools(Tab::DevToolsRequest::ShowElements);
    });
}

static QMenu& create_page_context_menu(WebContentView& view, ContextMenuRequest const& request)
{
    auto& application = Application::the();
    auto view_id = view.view_id();

    // The page's own items are left out where the menu is about the text.
    auto is_about_page = !request.is_editable && !request.has_selection;

    auto* menu = new QMenu("Page Context Menu", &view);
    add_spelling_actions(*menu, view_id, request);
    menu->addSeparator();
    add_look_up_action(*menu, view_id, request);
    if (is_about_page) {
        menu->addAction(&view.navigate_back_action());
        menu->addAction(&view.navigate_forward_action());
        add_view_action(*menu, *application.reload_action(), view_id, [](RemoteView& view) {
            view.reload();
            if (auto* active_tab = Application::the().active_tab())
                active_tab->view().setFocus();
        });
    }
    menu->addSeparator();
    add_text_edit_actions(*menu, view_id, request.is_editable, request.has_selection);
    menu->addSeparator();
    add_search_action(*menu, view_id, request.selected_text);
    add_copy_link_to_highlight_action(*menu, view, request);
    menu->addSeparator();
    if (is_about_page) {
        auto& view_source_action = add_view_action(*menu, *application.view_source_action(), view_id, [](RemoteView& view) { view.view_source(); });
        view_source_action.setEnabled(view.can_view_source());
    }
    auto& report_website_issue_action = add_view_action(*menu, *application.report_website_issue_action(), view_id, [](RemoteView& view) { view.report_website_issue(); });
    report_website_issue_action.setEnabled(view.can_report_website_issue());
    menu->addSeparator();
    if (is_about_page) {
        add_menu_action(*menu, "Take Screenshot…"sv, on_view(view_id, [](RemoteView& view) {
            if (view.on_request_screenshot)
                view.on_request_screenshot();
        }));
    }
    add_inspect_element_action(*menu, view_id, request);
    return *menu;
}

static QMenu& create_selected_text_link_context_menu(WebContentView& view, ContextMenuRequest const& request, URL::URL const& url)
{
    auto view_id = view.view_id();

    auto* menu = new QMenu("Selected Text Link Context Menu", &view);
    add_look_up_action(*menu, view_id, request);
    // NB: The user selected the URL as text, so it's opened from the browser's UI rather than from the page.
    add_menu_action(*menu, "Open Link in New Tab"sv, on_view(view_id, [url](RemoteView& view) {
        view.open_url_in_new_tab(url, Web::HTML::ActivateTab::No);
    }));
    if (view.is_private() == WebView::IsPrivate::No) {
        add_menu_action(*menu, "Open Link in New Window"sv, on_view(view_id, [url](RemoteView& view) {
            view.open_url_in_new_window(url, WebView::IsPrivate::No);
        }));
    }
    if (Application::the().supports_private_browsing_windows()) {
        add_menu_action(*menu, "Open Link in Private Window"sv, on_view(view_id, [url](RemoteView& view) {
            view.open_url_in_new_window(url, WebView::IsPrivate::Yes);
        }));
    }
    menu->addSeparator();
    add_text_edit_actions(*menu, view_id, request.is_editable, true);
    menu->addSeparator();
    add_search_action(*menu, view_id, request.selected_text);
    add_copy_link_to_highlight_action(*menu, view, request);
    add_inspect_element_action(*menu, view_id, request);
    return *menu;
}

static QMenu& create_link_context_menu(WebContentView& view, ContextMenuRequest const& request)
{
    auto view_id = view.view_id();

    auto* menu = new QMenu("Link Context Menu", &view);
    add_link_actions(*menu, view, request);
    menu->addSeparator();
    add_text_edit_actions(*menu, view_id, false, request.has_selection);
    menu->addSeparator();
    add_search_action(*menu, view_id, request.selected_text);
    add_copy_link_to_highlight_action(*menu, view, request);
    add_inspect_element_action(*menu, view_id, request);
    return *menu;
}

static QMenu& create_image_context_menu(WebContentView& view, ContextMenuRequest const& request)
{
    auto view_id = view.view_id();
    auto const& url = *request.resource_url;

    auto* menu = new QMenu("Image Context Menu", &view);
    auto* copy_image_action = create_action(*menu, "Copy Image"sv, [view_id]() {
        HubConnection::the().async_view_copy_context_menu_image(view_id);
    });
    copy_image_action->setEnabled(request.image_can_be_copied);

    if (request.link_url.has_value()) {
        add_link_actions(*menu, view, request);
        menu->addSeparator();
    }
    add_menu_action(*menu, "Open Image in New Tab"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Resource, ContextMenuNavigationAction::OpenInNewTab));
    add_menu_action(*menu, "Open Image"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Resource, ContextMenuNavigationAction::Open));
    menu->addSeparator();
    menu->addAction(copy_image_action);
    add_copy_url_action(*menu, "Copy Image Address"sv, url);
    add_menu_action(*menu, "Save Image As…"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Resource, ContextMenuNavigationAction::SaveAs));
    add_inspect_element_action(*menu, view_id, request);
    return *menu;
}

static QMenu& create_media_context_menu(WebContentView& view, ContextMenuRequest const& request)
{
    auto view_id = view.view_id();
    auto const& media = *request.media;

    auto send = [view_id](Web::MediaContextMenuAction action) {
        return [view_id, action]() {
            HubConnection::the().async_view_do_context_menu_media_action(view_id, action);
        };
    };

    auto* menu = new QMenu("Media Context Menu", &view);
    if (media.is_playing)
        add_menu_action(*menu, "Pause"sv, send(Web::MediaContextMenuAction::TogglePlay));
    else
        add_menu_action(*menu, "Play"sv, send(Web::MediaContextMenuAction::TogglePlay));
    if (media.is_muted)
        add_menu_action(*menu, "Unmute"sv, send(Web::MediaContextMenuAction::ToggleMute));
    else
        add_menu_action(*menu, "Mute"sv, send(Web::MediaContextMenuAction::ToggleMute));
    if (media.has_user_agent_controls)
        add_menu_action(*menu, "Hide Controls"sv, send(Web::MediaContextMenuAction::ToggleControls));
    else
        add_menu_action(*menu, "Show Controls"sv, send(Web::MediaContextMenuAction::ToggleControls));
    auto* loop_action = add_checkable_menu_action(*menu, "Loop"sv, [toggle_loop = send(Web::MediaContextMenuAction::ToggleLoop)](bool) { toggle_loop(); });
    loop_action->setChecked(media.is_looping);
    if (media.playback_rate.has_value()) {
        auto set_playback_rate = [view_id] {
            return [view_id](double playback_rate) {
                HubConnection::the().async_view_set_context_menu_media_playback_rate(view_id, playback_rate);
            };
        };
        auto* speed_row = new MenuPlaybackSpeedRow(*menu, media.playback_rate.value(), set_playback_rate());
        menu->addAction(speed_row);
#if defined(AK_OS_MACOS)
        use_native_playback_speed_view(*menu, *speed_row, media.playback_rate.value(), set_playback_rate());
#endif
    }
    if (media.is_video && Application::settings().config_variable_as_bool(WebView::ConfigVariableID::ShowAdvancedDebugMenu)) {
        auto* statistics_action = add_checkable_menu_action(*menu, "Statistics"sv, [toggle_statistics = send(Web::MediaContextMenuAction::ToggleStatistics)](bool) { toggle_statistics(); });
        statistics_action->setChecked(media.is_showing_statistics);
    }
    menu->addSeparator();
    if (media.is_picture_in_picture)
        add_menu_action(*menu, "Exit Picture in Picture"sv, send(Web::MediaContextMenuAction::TogglePictureInPicture));
    else if (media.can_enter_picture_in_picture)
        add_menu_action(*menu, "Picture in Picture"sv, send(Web::MediaContextMenuAction::TogglePictureInPicture));
    if (media.is_video && media.is_fullscreen)
        add_menu_action(*menu, "Exit Full Screen"sv, send(Web::MediaContextMenuAction::ToggleFullscreen));
    else if (media.is_video)
        add_menu_action(*menu, "Full Screen"sv, send(Web::MediaContextMenuAction::ToggleFullscreen));
    menu->addSeparator();
    if (media.media_url.has_value()) {
        auto url = *media.media_url;
        // NB: The page controls the media URL, so it's opened only as a navigation from the page.
        if (request.resource_url.has_value()) {
            add_menu_action(*menu, media.is_video ? "Open Video in New Tab"sv : "Open Audio in New Tab"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Resource, ContextMenuNavigationAction::OpenInNewTab));
            add_menu_action(*menu, media.is_video ? "Open Video"sv : "Open Audio"sv, do_navigation_action(view_id, request.id, ContextMenuNavigationTarget::Resource, ContextMenuNavigationAction::Open));
        }
        add_copy_url_action(*menu, media.is_video ? "Copy Video Address"sv : "Copy Audio Address"sv, url);
    }
    add_inspect_element_action(*menu, view_id, request);
    return *menu;
}

struct ExtensionMenuActions {
    QList<QAction*> top_level;
    HashMap<u64, QPointer<QAction>> by_id;
};

static QIcon extension_item_icon(WebView::ExtensionMenuItem const& item)
{
    if (item.icon_rgba.is_empty())
        return {};
    auto format = item.icon_is_premultiplied ? QImage::Format_RGBA8888_Premultiplied : QImage::Format_RGBA8888;
    auto image = QImage(item.icon_rgba.data(), item.icon_size.width(), item.icon_size.height(), format);
    // The menu can outlive the IPC message backing this image.
    return QIcon(QPixmap::fromImage(image.copy()));
}

static void add_extension_menu_items(QMenu& menu, u64 view_id, Vector<WebView::ExtensionMenuItem> const& items, ExtensionMenuActions& actions)
{
    HashMap<u64, QMenu*> submenus;
    for (auto const& item : items) {
        auto* target = item.parent_id.has_value() ? submenus.get(*item.parent_id).value_or(nullptr) : &menu;
        if (!target)
            continue;
        if (item.type == "separator"sv) {
            target->addSeparator();
            continue;
        }
        auto icon = extension_item_icon(item);
        auto has_children = any_of(items, [&](auto const& other) { return other.parent_id == item.id; });
        if (has_children) {
            auto* submenu = target->addMenu(icon, qstring_from_ak_string(item.title));
            submenu->setEnabled(item.enabled);
            actions.by_id.set(item.id, submenu->menuAction());
            submenus.set(item.id, submenu);
            continue;
        }
        auto* action = add_menu_action(*target, item.title, [view_id, item_id = item.id] {
            // NB: The window system is asked, as an open menu may keep Qt from seeing keys that were pressed meanwhile.
            auto modifiers = get_modifiers_from_qt_keyboard_modifiers(QGuiApplication::queryKeyboardModifiers());
            HubConnection::the().async_view_click_extension_menu_item(view_id, item_id, modifiers);
        });
        actions.by_id.set(item.id, action);
        if (!icon.isNull())
            action->setIcon(icon);
        action->setEnabled(item.enabled);
        if (item.type.is_one_of("checkbox"sv, "radio"sv)) {
            action->setCheckable(true);
            action->setChecked(item.checked);
        }
    }
}

// A page menu groups multiple top-level items under the extension's name. The menu of the extension's
// own toolbar button shows them directly after the browser's actions.
static void add_extension_menu(QMenu& menu, u64 view_id, bool for_button, WebView::ExtensionMenu const& extension_menu, ExtensionMenuActions& actions)
{
    auto start = menu.actions().size();
    menu.addSeparator();
    size_t top_level_count = 0;
    for (auto const& item : extension_menu.items)
        top_level_count += item.parent_id.has_value() ? 0 : 1;
    auto* target = !for_button && top_level_count > 1 ? menu.addMenu(escape_ampersands(qstring_from_ak_string(extension_menu.extension_name))) : &menu;
    add_extension_menu_items(*target, view_id, extension_menu.items, actions);
    actions.top_level = menu.actions().sliced(start);
}

static void remove_extension_actions(QMenu& menu, QList<QAction*> const& actions)
{
    for (auto* action : actions) {
        menu.removeAction(action);
        if (auto* submenu = action->menu())
            submenu->deleteLater();
        else
            action->deleteLater();
    }
}

u64 allocate_browser_menu_request_id()
{
    // Page menus use ViewImplementation's request IDs, which start at 1. Allocate browser
    // menus from the upper half so Qt knows the ID even if the reply is too large to send.
    static u64 s_next_request_id = 1ull << 63;
    return s_next_request_id++;
}

void add_extension_menus(QMenu& menu, RemoteView& view, ExtensionMenuLocation location, Vector<WebView::ExtensionMenu> const& menus, u64 request_id, Optional<String> overriding_extension)
{
    auto view_id = view.view_id();
    auto start = menu.actions().size();
    auto add_items = [view_id, location, overriding_extension = move(overriding_extension)](QMenu& menu, WebView::ExtensionMenu const& extension_menu) {
        ExtensionMenuActions added;
        if (overriding_extension != extension_menu.extension_id) {
            add_extension_menu(menu, view_id, location == ExtensionMenuLocation::Button, extension_menu, added);
        } else {
            // An extension that supplied the context of its menu puts its own items first, ungrouped.
            auto start = menu.actions().size();
            add_extension_menu_items(menu, view_id, extension_menu.items, added);
            menu.addSeparator();
            added.top_level = menu.actions().sliced(start);
            if (start)
                menu.insertActions(menu.actions().first(), added.top_level);
        }
        return added;
    };
    HashMap<String, ExtensionMenuActions> actions;
    for (auto const& extension_menu : menus)
        actions.set(extension_menu.extension_id, add_items(menu, extension_menu));

    view.extension_menu_request_id = request_id;
    view.on_refresh_extension_menu = [menu = QPointer<QMenu>(&menu), add_items = move(add_items), actions = move(actions)](WebView::ExtensionMenu const& extension_menu) mutable {
        if (!menu)
            return;

        // A late icon must not move an action or close a submenu under the pointer.
        if (extension_menu.icons_only) {
            auto current = actions.get(extension_menu.extension_id);
            if (!current.has_value())
                return;
            for (auto const& item : extension_menu.items) {
                if (auto action = current->by_id.get(item.id); action.has_value() && *action)
                    (*action)->setIcon(extension_item_icon(item));
            }
            return;
        }

        // Leave the other extensions' actions and any open submenus in place.
        QAction* next = nullptr;
        if (auto old = actions.take(extension_menu.extension_id); old.has_value()) {
            auto current = menu->actions();
            next = current.value(current.indexOf(old->top_level.last()) + 1);
            remove_extension_actions(*menu, old->top_level);
        }
        if (!extension_menu.items.is_empty()) {
            auto added = add_items(*menu, extension_menu);
            if (next)
                menu->insertActions(next, added.top_level);
            actions.set(extension_menu.extension_id, move(added));
        }
        if (menu->isVisible())
            menu->adjustSize();
    };
    auto on_hide = [&menu, start, view_id, request_id, location] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_view_hide_extension_menu(view_id, request_id);
        if (auto* view = RemoteView::find(view_id); view && view->extension_menu_request_id == request_id)
            view->on_refresh_extension_menu = nullptr;
        // The tab strip and the Extensions button reuse their QMenu. Drop the entries before the next opening.
        if (location == ExtensionMenuLocation::Tab || location == ExtensionMenuLocation::Tools)
            remove_extension_actions(menu, menu.actions().sliced(start));
    };
    QObject::connect(&menu, &QMenu::aboutToHide, &menu, move(on_hide), Qt::SingleShotConnection);
}

// What a menu offers for a web page makes no sense for the tools, other than for the text in them.
static QMenu& create_developer_tools_context_menu(WebContentView& view, ContextMenuRequest const& request)
{
    auto* menu = new QMenu("Developer Tools Context Menu", &view);
    add_text_edit_actions(*menu, view.view_id(), request.is_editable, request.has_selection);
    return *menu;
}

static QMenu& create_menu_for_request(WebContentView& view, ContextMenuRequest const& request)
{
    if (DevToolsPane::for_view(view.view_id()))
        return create_developer_tools_context_menu(view, request);

    switch (request.kind) {
    case ContextMenuKind::Page:
        if (request.selected_text.has_value()) {
            if (auto url = WebView::url_from_text(*request.selected_text); url.has_value())
                return create_selected_text_link_context_menu(view, request, *url);
        }
        return create_page_context_menu(view, request);
    case ContextMenuKind::Link:
        if (request.link_url.has_value())
            return create_link_context_menu(view, request);
        break;
    case ContextMenuKind::Image:
        if (request.resource_url.has_value())
            return create_image_context_menu(view, request);
        break;
    case ContextMenuKind::Media:
        if (request.media.has_value())
            return create_media_context_menu(view, request);
        break;
    }
    return create_page_context_menu(view, request);
}

QMenu& create_context_menu(WebContentView& view, ContextMenuRequest const& request)
{
    auto& menu = request.hide_default_items ? *new QMenu(&view) : create_menu_for_request(view, request);
    add_extension_menus(menu, view, ExtensionMenuLocation::Page, request.extension_menus, request.id, request.overriding_extension);
    return menu;
}

}
