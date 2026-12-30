/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/ExtensionsUI.h>

namespace WebView {

static NeverDestroyed<HashTable<ExtensionsUI*>> s_open_pages;

ExtensionsUI::~ExtensionsUI()
{
    s_open_pages->remove(this);
}

// NB: The page names an extension by its ID, which the registry checks against what is installed.
static Optional<String> id_of(JsonValue const& data)
{
    if (!data.is_object())
        return {};
    auto id = data.as_object().get_string("id"sv);
    if (!id.has_value())
        return {};
    return *id;
}

// The loaded extension with the ID, if it has an options page.
static RefPtr<Extension> extension_with_options_page(StringView id)
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->is_loaded() && extension->id() == id && extension->options_url().has_value())
            return extension;
    }
    return {};
}

static void add_commands(JsonObject& object, Extension const& extension)
{
    auto commands = Application::extension_registry().command_request(extension.id(), "getAll"sv, "[]"sv);
    if (commands.is_error())
        return;
    object.set("loadSerial"sv, extension.load_serial());
    object.set("commands"sv, MUST(JsonValue::from_string(commands.value().result)));
}

void ExtensionsUI::commands_changed(Extension const& extension)
{
    if (s_open_pages->is_empty())
        return;
    JsonObject data;
    add_commands(data, extension);
    for (auto* page : *s_open_pages) {
        if (page->has_client())
            page->async_send_message("commandsChanged"sv, data);
    }
}

void ExtensionsUI::focus_shortcuts(String const& url)
{
    if (has_client())
        async_send_message("focusShortcuts"sv, url);
}

void ExtensionsUI::register_interfaces()
{
    s_open_pages->set(this);
    register_interface("loadExtensions"sv, [this](auto const&) {
        load_extensions();
    });
    register_interface("setEnabled"sv, [](auto const& data) {
        auto id = id_of(data);
        auto enabled = data.is_object() ? data.as_object().get_bool("enabled"sv) : Optional<bool> {};
        if (!id.has_value() || !enabled.has_value())
            return;
        Application::the().set_installed_extension_enabled(*id, *enabled);
    });
    register_interface("setPrivateBrowsingAllowed"sv, [](auto const& data) {
        auto id = id_of(data);
        auto allowed = data.is_object() ? data.as_object().get_bool("allowed"sv) : Optional<bool> {};
        if (!id.has_value() || !allowed.has_value())
            return;
        if (!data.as_object().get_bool("fromFolder"sv).value_or(false)) {
            (void)Application::the().set_installed_extension_private_browsing_allowed(*id, *allowed);
            return;
        }
        // NB: The copy may have stopped since the page showed it, and the installed extension with its ID stays as it is.
        auto is_loaded = any_of(Application::extension_registry().folder_extensions(), [&](auto const& extension) {
            return extension.get_string("id"sv) == *id;
        });
        if (is_loaded)
            (void)Application::the().set_extension_private_browsing_allowed(*id, *allowed);
        else
            installed_extensions_changed();
    });
    register_interface("setUserScriptsAllowed"sv, [this](auto const& data) {
        auto id = id_of(data);
        if (!id.has_value())
            return;
        auto allowed = data.as_object().get_bool("allowed"sv);
        auto from_folder = data.as_object().get_bool("fromFolder"sv);
        auto* page = client().page(page_id());
        if (!allowed.has_value() || !from_folder.has_value() || !page || !page->consume_transient_user_activation()) {
            load_extensions();
            return;
        }
        Application::the().set_user_scripts_allowed({}, *id, *from_folder, *allowed);
    });
    register_interface("review"sv, [](auto const& data) {
        if (auto id = id_of(data); id.has_value())
            Application::the().begin_extension_install(*id, Application::ExtensionInstallSource::Installed);
    });
    register_interface("remove"sv, [](auto const& data) {
        auto id = id_of(data);
        if (!id.has_value())
            return;
        Application::the().remove_installed_extension(*id);
    });
    register_interface("openOptions"sv, [this](auto const& data) {
        auto id = id_of(data);
        auto extension = id.has_value() ? extension_with_options_page(*id) : nullptr;
        if (!extension || !has_client())
            return;
        auto* page = client().page(page_id());
        auto opener = page && page->displays_tab() ? Optional<ViewImplementation&> { page->view() } : Optional<ViewImplementation&> {};
        if (auto result = ExtensionTabs::open_options_page(*extension, opener); result.is_error())
            warnln("Could not open the options page of the extension {}: {}", *id, result.error());
    });
    register_interface("setShortcut"sv, [this](auto const& data) {
        auto id = id_of(data);
        if (!id.has_value())
            return;
        auto& registry = Application::extension_registry();
        auto extension = registry.find_by_id(*id);
        // The user may still see a command of an extension that was just reloaded or replaced.
        if (!extension || !extension->is_loaded() || data.as_object().get_u64("loadSerial"sv) != extension->load_serial()) {
            load_extensions();
            return;
        }
        auto name = data.as_object().get_string("name"sv);
        auto shortcut = data.as_object().get_string("shortcut"sv);
        auto request_id = data.as_object().get_u64("requestId"sv);
        if (!name.has_value() || !shortcut.has_value() || !request_id.has_value())
            return;
        JsonObject details;
        details.set("name"sv, *name);
        details.set("shortcut"sv, *shortcut);
        JsonArray arguments;
        arguments.must_append(move(details));
        auto answer = registry.command_request(*id, "update"sv, arguments.serialized(), ExtensionRegistry::CommandSource::Settings);
        JsonObject result;
        result.set("loadSerial"sv, extension->load_serial());
        result.set("name"sv, *name);
        result.set("requestId"sv, *request_id);
        if (answer.is_error())
            result.set("error"sv, answer.release_error());
        else
            ExtensionActions::commands_changed(*extension, answer.value().change);
        // A successful save broadcasts the new bindings to every page first. Only the page
        // that made the request should consider one of its pending saves complete.
        async_send_message("shortcutResult"sv, move(result));
    });
    register_interface("installFromFile"sv, [](auto const&) {
        Application::the().choose_extension_to_install();
    });
}

void ExtensionsUI::installed_extensions_changed()
{
    for (auto* page : *s_open_pages) {
        if (page->has_client())
            page->load_extensions();
    }
}

void ExtensionsUI::load_extensions()
{
    JsonArray extensions;
    for (auto const& extension : Application::extension_registry().installed()) {
        JsonObject object;
        object.set("id"sv, extension.id);
        object.set("name"sv, extension.name);
        object.set("version"sv, extension.version);
        object.set("enabled"sv, extension.enabled);
        object.set("loaded"sv, extension.is_loaded);
        object.set("canReview"sv, extension.can_review);
        object.set("blocked"sv, extension.is_blocked);
        object.set("folderCopyLoaded"sv, extension.is_folder_copy_loaded);
        object.set("installTime"sv, extension.install_time);
        if (extension.load_error.has_value())
            object.set("loadError"sv, *extension.load_error);
        object.set("updatePending"sv, extension.is_update_pending);
        object.set("removed"sv, extension.removed);
        object.set("removalPending"sv, extension.is_removal_pending);
        if (extension.user_scripts_allowed.has_value()) {
            object.set("userScriptsAllowed"sv, *extension.user_scripts_allowed);
            object.set("userScriptsWarning"sv, extension.user_scripts_warning);
        }
        object.set("privateBrowsingAllowed"sv, extension.private_browsing_allowed);
        object.set("privateBrowsingRefused"sv, extension.private_browsing_refused);
        object.set("hasOptions"sv, extension.is_loaded && extension_with_options_page(extension.id) != nullptr);
        if (extension.is_loaded && !extension.removed) {
            if (auto loaded = Application::extension_registry().find_by_id(extension.id))
                add_commands(object, *loaded);
        }
        // NB: What the extension may do is in the Hub's words, which the page shows as plain text.
        if (auto groups = Application::extension_registry().installed_permissions(extension.id); groups.is_error()) {
            // NB: The page tells only that the permissions are unavailable. The details go to the terminal.
            warnln("Could not read the permissions of the extension {}: {}", extension.id, groups.error());
        } else {
            JsonArray permissions;
            for (auto const& group : groups.value()) {
                JsonObject group_object;
                group_object.set("heading"sv, group.heading);
                JsonArray lines;
                for (auto const& line : group.lines)
                    lines.must_append(line);
                group_object.set("lines"sv, move(lines));
                permissions.must_append(move(group_object));
            }
            object.set("permissions"sv, move(permissions));
        }
        extensions.must_append(move(object));
    }
    for (auto& object : Application::extension_registry().folder_extensions()) {
        object.set("hasOptions"sv, extension_with_options_page(*object.get_string("id"sv)) != nullptr);
        if (auto loaded = Application::extension_registry().find_by_id(*object.get_string("id"sv)))
            add_commands(object, *loaded);
        extensions.must_append(move(object));
    }
    async_send_message("loadExtensions"sv, move(extensions));
}

}
