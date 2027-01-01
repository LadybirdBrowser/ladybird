/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/Time.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/Origin.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/Settings.h>
#include <LibWebView/WebContentPage.h>
#include <RustFFI.h>

namespace WebView {

static FFI::FfiBytes bytes_of(StringView string)
{
    return { reinterpret_cast<u8 const*>(string.characters_without_null_termination()), string.length() };
}

static void set_error(void* context, FFI::FfiBytes message)
{
    *static_cast<String*>(context) = String::from_utf8_with_replacement_character({ reinterpret_cast<char const*>(message.data), message.length });
}

ExtensionRegistry::ExtensionRegistry(Optional<ByteString> uuids_path, StringView ui_locale)
    : m_registry(FFI::web_extensions_registry_create(bytes_of(uuids_path.value_or({})), bytes_of(ui_locale)))
{
}

void ExtensionRegistry::set_allow_unsigned(bool allow)
{
    FFI::web_extensions_registry_allow_unsigned(m_registry, allow);
}

ExtensionRegistry::~ExtensionRegistry()
{
    unload_all_for_exit();
    FFI::web_extensions_registry_destroy(m_registry);
}

void ExtensionRegistry::unload_all_for_exit()
{
    for (auto& extension : exchange(m_extensions, {}))
        extension->did_unload({});
}

ErrorOr<void, String> ExtensionRegistry::forget(StringView id)
{
    String error;
    if (!FFI::web_extensions_registry_forget(m_registry, bytes_of(id), &error, set_error))
        return error;
    return {};
}

void ExtensionRegistry::reserve_browser_shortcuts(Vector<String> const& shortcuts)
{
    for (auto const& shortcut : shortcuts)
        FFI::web_extensions_registry_reserve_shortcut(m_registry, bytes_of(shortcut));
}

ExtensionRegistry::Shortcuts ExtensionRegistry::shortcuts() const
{
    struct Context {
        ExtensionRegistry const& registry;
        Shortcuts shortcuts;
    } context { *this, {} };
    FFI::web_extensions_registry_shortcuts(m_registry, &context, [](void* data, FFI::FfiBytes key, FFI::FfiBytes id) {
        auto& context = *static_cast<Context*>(data);
        auto extension = context.registry.find_by_id({ reinterpret_cast<char const*>(id.data), id.length });
        if (!extension || !extension->is_loaded())
            return;
        auto shortcut = String::from_utf8_with_replacement_character({ reinterpret_cast<char const*>(key.data), key.length });
        context.shortcuts.normal.append(shortcut);
        if (extension->may_run_in(IsPrivate::Yes))
            context.shortcuts.private_windows.append(shortcut);
    });
    return move(context.shortcuts);
}

Optional<ExtensionRegistry::CommandTarget> ExtensionRegistry::command_target(StringView shortcut) const
{
    CommandTarget target;
    if (!FFI::web_extensions_registry_command_target(m_registry, bytes_of(shortcut), &target, [](void* context, FFI::FfiBytes id) { set_error(&static_cast<CommandTarget*>(context)->extension_id, id); }, [](void* context, FFI::FfiBytes name) { set_error(&static_cast<CommandTarget*>(context)->name, name); }))
        return {};
    return target;
}

ErrorOr<ExtensionRegistry::CommandResponse, String> ExtensionRegistry::command_request(StringView id, StringView function, StringView arguments, CommandSource source)
{
    CommandResponse response;
    auto success = FFI::web_extensions_registry_command_request(m_registry, bytes_of(id), bytes_of(function), bytes_of(arguments), source == CommandSource::Settings, &response, [](void* context, FFI::FfiBytes result) { set_error(&static_cast<CommandResponse*>(context)->result, result); }, [](void* context, FFI::FfiBytes change) { set_error(&static_cast<CommandResponse*>(context)->change, change); });
    if (!success)
        return move(response.result);
    return response;
}

bool ExtensionRegistry::is_pinned_to_toolbar(StringView id) const
{
    return FFI::web_extensions_registry_is_pinned_to_toolbar(m_registry, bytes_of(id));
}

ErrorOr<void, String> ExtensionRegistry::set_pinned_to_toolbar(StringView id, bool pinned)
{
    auto was_pinned = is_pinned_to_toolbar(id);
    String error;
    if (!FFI::web_extensions_registry_set_pinned_to_toolbar(m_registry, bytes_of(id), pinned, &error, set_error))
        return error;
    if (was_pinned == pinned)
        return {};

    // https://developer.chrome.com/docs/extensions/reference/api/action#event-onUserSettingsChanged
    auto extension = find_by_id(id);
    if (!extension || extension->action_namespace() != "action"sv)
        return {};
    JsonObject settings;
    settings.set("isOnToolbar"sv, pinned);
    auto arguments = MUST(String::formatted("[{}]", settings.serialized()));
    WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, "action.onUserSettingsChanged"_string, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    return {};
}

ErrorOr<void, String> ExtensionRegistry::pin_uuid_for_testing(StringView id, StringView uuid)
{
    String error;
    if (!FFI::web_extensions_registry_pin_uuid_for_testing(m_registry, bytes_of(id), bytes_of(uuid), &error, set_error))
        return error;
    return {};
}

ErrorOr<NonnullRefPtr<Extension>, String> ExtensionRegistry::load(StringView directory)
{
    String error;
    auto* ffi_extension = FFI::web_extensions_registry_load(m_registry, bytes_of(directory), &error, set_error);
    if (!ffi_extension)
        return error;

    auto extension = Extension::create({}, ffi_extension);
    m_extensions.append(extension);
    return extension;
}

static void append_string(void* context, FFI::FfiBytes string)
{
    static_cast<Vector<String>*>(context)->append(String::from_utf8_with_replacement_character({ reinterpret_cast<char const*>(string.data), string.length }));
}

Vector<String> ExtensionRegistry::disable_blocked_unsigned()
{
    Vector<String> ids;
    FFI::web_extensions_registry_disable_blocked_unsigned(m_registry, &ids, append_string);
    return ids;
}

Vector<String> ExtensionRegistry::take_installed_warnings()
{
    Vector<String> warnings;
    FFI::web_extensions_registry_take_installed_warnings(m_registry, &warnings, append_string);
    return warnings;
}

Vector<String> ExtensionRegistry::take_forgotten_origins()
{
    Vector<String> origins;
    FFI::web_extensions_registry_take_forgotten_origins(m_registry, &origins, append_string);
    return origins;
}

ErrorOr<Vector<String>> ExtensionRegistry::origins_for_cache_clear() const
{
    Vector<String> origins;
    if (!FFI::web_extensions_registry_origins_for_cache_clear(m_registry, &origins, append_string))
        return Error::from_string_literal("Cannot determine which caches belong to extensions");

    // A loaded extension may have lost its binding in another browser of the same profile.
    for (auto const& extension : m_extensions)
        origins.append(extension->base_url().origin().serialize());
    return origins;
}

ExtensionRegistry::StorageKeyRange ExtensionRegistry::storage_key_range()
{
    Vector<String> keys;
    FFI::web_extensions_storage_key_range(&keys, append_string);
    return { keys[0], keys[1] };
}

void ExtensionRegistry::find_orphaned_origins(ReadonlySpan<String> storage_keys)
{
    Vector<FFI::FfiBytes> keys;
    keys.ensure_capacity(storage_keys.size());
    for (auto const& storage_key : storage_keys)
        keys.unchecked_append(bytes_of(storage_key));
    FFI::web_extensions_registry_find_orphaned_origins(m_registry, keys.data(), keys.size());
}

Vector<String> ExtensionRegistry::prepare_installed_for_start(ProfileOwnership ownership, Vector<String>& warnings)
{
    struct Lists {
        Vector<String> ids;
        Vector<String>& warnings;
    } lists { {}, warnings };
    FFI::web_extensions_registry_prepare_installed_for_start(
        m_registry, ownership == ProfileOwnership::Owner, &lists,
        [](void* context, FFI::FfiBytes id) { append_string(&static_cast<Lists*>(context)->ids, id); },
        [](void* context, FFI::FfiBytes warning) { append_string(&static_cast<Lists*>(context)->warnings, warning); });
    return move(lists.ids);
}

static void set_error_message(void* context, FFI::FfiBytes message)
{
    set_error(&static_cast<ExtensionError*>(context)->message, message);
}

static void set_error_detail(void* context, FFI::FfiBytes detail)
{
    set_error(&static_cast<ExtensionError*>(context)->detail, detail);
}

ErrorOr<NonnullRefPtr<Extension>, ExtensionError> ExtensionRegistry::load_installed(StringView id)
{
    ExtensionError error;
    auto* ffi_extension = FFI::web_extensions_registry_load_installed(m_registry, bytes_of(id), &error, set_error_message, set_error_detail);
    if (!ffi_extension)
        return error;

    auto extension = Extension::create({}, ffi_extension);
    m_extensions.append(extension);
    return extension;
}

static Vector<String> strings_of(JsonObject const& object, StringView key)
{
    Vector<String> strings;
    if (auto array = object.get_array(key); array.has_value()) {
        array->for_each([&](JsonValue const& value) {
            if (value.is_string())
                strings.append(value.as_string());
        });
    }
    return strings;
}

static Vector<ExtensionPermissionGroup> permission_groups_of(JsonObject const& object, StringView key)
{
    Vector<ExtensionPermissionGroup> groups;
    if (auto array = object.get_array(key); array.has_value()) {
        array->for_each([&](JsonValue const& value) {
            if (!value.is_object())
                return;
            groups.append({
                .heading = value.as_object().get_string("heading"sv).value_or({}),
                .lines = strings_of(value.as_object(), "lines"sv),
            });
        });
    }
    return groups;
}

ErrorOr<ExtensionInstallPrompt, ExtensionError> ExtensionRegistry::begin_install(StringView source, bool is_reapproval)
{
    struct Answer {
        ExtensionError error;
        Optional<String> prompt;
    } answer;
    FFI::web_extensions_registry_begin_install(
        m_registry, bytes_of(source), is_reapproval, &answer,
        [](void* context, FFI::FfiBytes prompt) {
            String text;
            set_error(&text, prompt);
            static_cast<Answer*>(context)->prompt = move(text);
        },
        [](void* context, FFI::FfiBytes message) { set_error_message(&static_cast<Answer*>(context)->error, message); },
        [](void* context, FFI::FfiBytes detail) { set_error_detail(&static_cast<Answer*>(context)->error, detail); });
    if (!answer.prompt.has_value())
        return answer.error;

    // NB: The crate made the JSON, so it has every key.
    auto json = MUST(JsonValue::from_string(*answer.prompt));
    auto const& object = json.as_object();
    ExtensionInstallPrompt prompt;
    prompt.request_id = object.get_u64("requestId"sv).value_or(0);
    prompt.is_update = object.get_bool("isUpdate"sv).value_or(false);
    prompt.title = object.get_string("title"sv).value_or({});
    prompt.version_line = object.get_string("versionLine"sv).value_or({});
    prompt.intro = object.get_string("intro"sv).value_or({});
    prompt.groups = permission_groups_of(object, "groups"sv);
    if (auto kept_intro = object.get_string("keptIntro"sv); kept_intro.has_value())
        prompt.kept_intro = *kept_intro;
    prompt.kept_groups = permission_groups_of(object, "keptGroups"sv);
    prompt.notice = object.get_string("notice"sv).value_or({});
    prompt.is_signed = object.get_bool("signed"sv).value_or(false);
    prompt.is_reapproval = object.get_bool("isReapproval"sv).value_or(false);
    prompt.replaces_folder_copy = object.get_bool("replacesFolderCopy"sv).value_or(false);
    return prompt;
}

bool ExtensionRegistry::permission_prompt(Extension const& extension, StringView permissions_json, Optional<ExtensionPermissionPrompt>& prompt) const
{
    Optional<String> prompt_json;
    auto is_valid = FFI::web_extensions_registry_permission_prompt(m_registry, extension.ffi_extension({}), bytes_of(permissions_json), &prompt_json, [](void* context, FFI::FfiBytes json) {
        String text;
        set_error(&text, json);
        *static_cast<Optional<String>*>(context) = move(text);
    });
    if (!is_valid || !prompt_json.has_value())
        return is_valid;
    // NB: The crate made the JSON, so it has every key.
    auto json = MUST(JsonValue::from_string(*prompt_json));
    auto const& object = json.as_object();
    prompt = ExtensionPermissionPrompt {
        .title = object.get_string("title"sv).value_or({}),
        .intro = object.get_string("intro"sv).value_or({}),
        .groups = permission_groups_of(object, "groups"sv),
    };
    return true;
}

ErrorOr<String> ExtensionRegistry::change_granted_permissions(Extension& extension, StringView permissions_json, bool is_grant)
{
    if (!extension.is_loaded())
        return Error::from_string_literal("The extension is not loaded");
    String changed;
    if (!FFI::web_extensions_registry_change_granted_permissions(m_registry, extension.ffi_extension({}), bytes_of(permissions_json), is_grant, &changed, set_error))
        return Error::from_string_literal("The permissions could not be changed");
    extension.permissions_did_change({});
    return changed;
}

ErrorOr<Vector<ExtensionPermissionGroup>, String> ExtensionRegistry::installed_permissions(StringView id) const
{
    struct Answer {
        Optional<String> groups;
        String error;
    } answer;
    FFI::web_extensions_registry_installed_permissions(
        m_registry, bytes_of(id), &answer,
        [](void* context, FFI::FfiBytes groups) {
            String text;
            set_error(&text, groups);
            static_cast<Answer*>(context)->groups = move(text);
        },
        [](void* context, FFI::FfiBytes error) { set_error(&static_cast<Answer*>(context)->error, error); });
    if (!answer.groups.has_value())
        return answer.error;
    // NB: The crate made the JSON, so it is an array of groups.
    JsonObject object;
    object.set("groups"sv, MUST(JsonValue::from_string(*answer.groups)));
    return permission_groups_of(object, "groups"sv);
}

static ErrorOr<InstalledExtensionChange, String> change_of(FFI::FfiInstalledChange change, String error)
{
    switch (change) {
    case FFI::FfiInstalledChange::Failed:
        return error;
    case FFI::FfiInstalledChange::Nothing:
        return InstalledExtensionChange::Nothing;
    case FFI::FfiInstalledChange::AtNextStart:
        return InstalledExtensionChange::AtNextStart;
    case FFI::FfiInstalledChange::LoadNow:
        return InstalledExtensionChange::LoadNow;
    case FFI::FfiInstalledChange::UnloadNow:
        return InstalledExtensionChange::UnloadNow;
    case FFI::FfiInstalledChange::ReloadNow:
        return InstalledExtensionChange::ReloadNow;
    case FFI::FfiInstalledChange::ReplacementBlocked:
        return InstalledExtensionChange::ReplacementBlocked;
    case FFI::FfiInstalledChange::Done:
        return InstalledExtensionChange::Done;
    }
    VERIFY_NOT_REACHED();
}

ErrorOr<ExtensionRegistry::InstallAnswer, ExtensionError> ExtensionRegistry::answer_install(u64 request_id, bool accepted)
{
    struct Answer {
        String id;
        ExtensionError error;
    } answer;
    auto now = static_cast<u64>(UnixDateTime::now().milliseconds_since_epoch());
    auto change = FFI::web_extensions_registry_answer_install(
        m_registry, request_id, accepted, now, &answer,
        [](void* context, FFI::FfiBytes id) { set_error(&static_cast<Answer*>(context)->id, id); },
        [](void* context, FFI::FfiBytes message) { set_error_message(&static_cast<Answer*>(context)->error, message); },
        [](void* context, FFI::FfiBytes detail) { set_error_detail(&static_cast<Answer*>(context)->error, detail); });
    if (change == FFI::FfiInstalledChange::Failed)
        return move(answer.error);
    return InstallAnswer { move(answer.id), MUST(change_of(change, {})) };
}

ExtensionRegistry::ManagementAnswer ExtensionRegistry::management_request(Extension const& caller, StringView function_name, StringView arguments_json) const
{
    Vector<FFI::FfiExtension const*> extensions;
    extensions.ensure_capacity(m_extensions.size());
    for (auto const& extension : m_extensions)
        extensions.unchecked_append(extension->ffi_extension({}));
    ManagementAnswer answer;
    FFI::web_extensions_registry_management_request(
        m_registry, caller.ffi_extension({}), extensions.data(), extensions.size(), bytes_of(function_name), bytes_of(arguments_json), &answer,
        [](void* context, FFI::FfiBytes result) { set_error(&static_cast<ManagementAnswer*>(context)->result_json, result); },
        [](void* context, FFI::FfiBytes error) {
            String message;
            set_error(&message, error);
            static_cast<ManagementAnswer*>(context)->error = move(message);
        });
    return answer;
}

Vector<JsonObject> ExtensionRegistry::folder_extensions() const
{
    Vector<JsonObject> extensions;
    for (auto const& extension : m_extensions) {
        String details;
        FFI::web_extensions_registry_folder_extension(m_registry, extension->ffi_extension({}), &details, set_error);
        // NB: The crate made the JSON, so it is an object.
        if (!details.is_empty())
            extensions.append(MUST(JsonValue::from_string(details)).as_object());
    }
    return extensions;
}

void ExtensionRegistry::store_user_scripts_allowed(StringView id, bool allowed)
{
    FFI::web_extensions_registry_store_user_scripts_allowed(m_registry, bytes_of(id), allowed);
}

Vector<InstalledExtension> ExtensionRegistry::installed() const
{
    String list;
    FFI::web_extensions_registry_installed(m_registry, &list, set_error);

    // NB: The crate made the JSON, so it is an array of objects.
    Vector<InstalledExtension> extensions;
    MUST(JsonValue::from_string(list)).as_array().for_each([&](JsonValue const& value) {
        auto const& object = value.as_object();
        extensions.append({
            .id = object.get_string("id"sv).value_or({}),
            .name = object.get_string("name"sv).value_or({}),
            .version = object.get_string("version"sv).value_or({}),
            .enabled = object.get_bool("enabled"sv).value_or(false),
            .is_loaded = object.get_bool("loaded"sv).value_or(false),
            .load_error = object.get_string("loadError"sv).copy(),
            .can_review = object.get_bool("canReview"sv).value_or(false),
            .is_blocked = object.get_bool("blocked"sv).value_or(false),
            .is_folder_copy_loaded = object.get_bool("folderCopyLoaded"sv).value_or(false),
            .install_time = object.get_u64("installTime"sv).value_or(0),
            .is_update_pending = object.get_bool("updatePending"sv).value_or(false),
            .removed = object.get_bool("removed"sv).value_or(false),
            .is_removal_pending = object.get_bool("removalPending"sv).value_or(false),
            .private_browsing_allowed = object.get_bool("privateBrowsingAllowed"sv).value_or(false),
            .private_browsing_refused = object.get_bool("privateBrowsingRefused"sv).value_or(false),
            .user_scripts_allowed = object.get_bool("userScriptsAllowed"sv),
            .user_scripts_warning = object.get_string("userScriptsWarning"sv).value_or({}),
        });
    });
    return extensions;
}

ErrorOr<InstalledExtensionChange, String> ExtensionRegistry::set_private_browsing_allowed(StringView id, bool allowed)
{
    String error;
    auto change = FFI::web_extensions_registry_set_private_browsing_allowed(m_registry, bytes_of(id), allowed, &error, set_error);
    return change_of(change, move(error));
}

ErrorOr<InstalledExtensionChange, String> ExtensionRegistry::set_installed_private_browsing_allowed(StringView id, bool allowed)
{
    String error;
    auto change = FFI::web_extensions_registry_set_installed_private_browsing_allowed(m_registry, bytes_of(id), allowed, &error, set_error);
    return change_of(change, move(error));
}

ErrorOr<InstalledExtensionChange, ExtensionError> ExtensionRegistry::set_installed_enabled(StringView id, bool enabled)
{
    ExtensionError error;
    auto change = FFI::web_extensions_registry_set_installed_enabled(m_registry, bytes_of(id), enabled, &error, set_error_message, set_error_detail);
    if (change == FFI::FfiInstalledChange::Failed)
        return error;
    return MUST(change_of(change, {}));
}

ErrorOr<InstalledExtensionChange, String> ExtensionRegistry::remove_installed(StringView id)
{
    String error;
    auto change = FFI::web_extensions_registry_remove_installed(m_registry, bytes_of(id), &error, set_error);
    return change_of(change, move(error));
}

ErrorOr<NonnullRefPtr<Extension>, String> ExtensionRegistry::load_with_new_id_for_testing(StringView directory)
{
    String error;
    auto* ffi_extension = FFI::web_extensions_registry_load_with_new_id_for_testing(m_registry, bytes_of(directory), &error, set_error);
    if (!ffi_extension)
        return error;

    auto extension = Extension::create({}, ffi_extension);
    m_extensions.append(extension);
    return extension;
}

ErrorOr<NonnullRefPtr<Extension>, String> ExtensionRegistry::load_again(StringView id)
{
    String error;
    auto* ffi_extension = FFI::web_extensions_registry_load_again(m_registry, bytes_of(id), &error, set_error);
    if (!ffi_extension)
        return error;

    auto extension = Extension::create({}, ffi_extension);
    m_extensions.append(extension);
    return extension;
}

void ExtensionRegistry::unload(Extension& extension)
{
    auto index = m_extensions.find_first_index_if([&](auto const& candidate) { return candidate.ptr() == &extension; });
    if (!index.has_value())
        return;
    NonnullRefPtr protector = m_extensions.take(*index);
    FFI::web_extensions_registry_did_unload(m_registry, bytes_of(extension.id().bytes_as_string_view()));
    extension.did_unload({});
}

void ExtensionRegistry::did_deliver_install_event(Extension const& extension)
{
    if (!FFI::web_extensions_registry_did_deliver_install_event(m_registry, bytes_of(extension.id().bytes_as_string_view())))
        warnln("Could not note that the extension {} was told that it was installed", extension.id());
}

void ExtensionRegistry::prime_web_request_listeners(Extension& extension, OnlyThoseOfProxies only_those_of_proxies)
{
    auto which = only_those_of_proxies == OnlyThoseOfProxies::Yes ? FFI::PrimedListeners::OfProxies : FFI::PrimedListeners::All;
    FFI::web_extensions_registry_prime_web_request_listeners(m_registry, extension.ffi_extension({}), which);
}

void ExtensionRegistry::record_blocking_web_request_listeners(Extension const& extension, Web::HTML::CrossProcessId background_document)
{
    if (!FFI::web_extensions_registry_record_blocking_listeners(m_registry, extension.ffi_extension({}), background_document.namespace_id, background_document.local_id))
        warnln("Could not keep the webRequest listeners of the extension {} for its next start", extension.id());
}

URL::URL ExtensionRegistry::resolve_new_tab_page_url(IsPrivate is_private, URL::URL const& url) const
{
    if (!Settings::allows_new_tab_page_override(is_private, url))
        return url;
    return new_tab_page_override().value_or(url);
}

Optional<URL::URL> ExtensionRegistry::new_tab_page_override() const
{
    auto page = FFI::web_extensions_registry_new_tab_page(m_registry);
    if (page.length == 0)
        return {};
    auto url = URL::Parser::basic_parse(StringView { reinterpret_cast<char const*>(page.data), page.length });
    if (!url.has_value() || !extension_for_url(*url))
        return {};
    return url;
}

RefPtr<Extension> ExtensionRegistry::find_by_id(StringView id) const
{
    for (auto const& extension : m_extensions) {
        if (extension->id() == id)
            return extension;
    }
    return nullptr;
}

RefPtr<Extension> ExtensionRegistry::find_by_uuid(StringView uuid) const
{
    for (auto const& extension : m_extensions) {
        if (extension->uuid() == uuid)
            return extension;
    }
    return nullptr;
}

RefPtr<Extension> ExtensionRegistry::extension_for_url(URL::URL const& url) const
{
    // NB: A page can name an extension URL without a host, which names no extension.
    if (!url.host().has_value())
        return nullptr;
    return find_by_scheme_and_host(url.scheme(), url.serialized_host());
}

RefPtr<Extension> ExtensionRegistry::extension_for_origin(URL::Origin const& origin) const
{
    if (origin.is_opaque())
        return nullptr;
    return find_by_scheme_and_host(origin.scheme().value_or({}), origin.host().serialize());
}

RefPtr<Extension> ExtensionRegistry::find_by_scheme_and_host(StringView scheme, StringView host) const
{
    if (!URL::is_extension_scheme(scheme))
        return nullptr;
    // NB: A URL of another flavor's scheme names no extension, even with the UUID of one.
    auto extension = find_by_uuid(host);
    if (!extension || extension->base_url().scheme() != scheme)
        return nullptr;
    return extension;
}

Vector<String> ExtensionRegistry::take_changed_settings()
{
    auto const& settings = Application::settings();
    auto const& configured_new_tab_page = settings.new_tab_page_url();
    auto const& homepage = configured_new_tab_page.serialize();
    auto color_scheme = settings.appearance().website_color_scheme;
    FFI::FfiUserSettings user_settings {
        .content_blocking = Application::the().content_blocking_enabled(),
        .global_privacy_control = settings.global_privacy_control() == GlobalPrivacyControl::Yes,
        .homepage = bytes_of(homepage),
        .vertical_tabs = settings.tab_settings().vertical_tabs_enabled,
        .color_scheme = bytes_of(color_scheme == ThemePreference::Light ? "light"sv : color_scheme == ThemePreference::Dark ? "dark"sv
                                                                                                                            : "auto"sv),
        .cache_enabled = Application::web_content_options().enable_http_memory_cache == EnableMemoryHTTPCache::Yes
            || Application::request_server_options().http_disk_cache_mode == HTTPDiskCacheMode::Enabled,
    };
    auto page = resolve_new_tab_page_url(IsPrivate::No, configured_new_tab_page);
    auto owner = page == configured_new_tab_page ? nullptr : extension_for_url(page);
    auto url = page.serialize();
    auto owner_id = owner ? owner->id().bytes_as_string_view() : StringView {};
    Vector<String> changed;
    FFI::web_extensions_take_changed_settings(user_settings, bytes_of(url), bytes_of(owner_id), &changed, append_string);
    return changed;
}

void ExtensionRegistry::keep_browser_settings()
{
    if (!FFI::web_extensions_registry_keep_browser_settings(m_registry))
        warnln("Could not keep the browser settings of extensions for their next start");
}

bool ExtensionRegistry::network_prediction_enabled()
{
    return FFI::web_extensions_network_prediction_enabled();
}

bool ExtensionRegistry::webrtc_may_bypass_proxies()
{
    return FFI::web_extensions_webrtc_may_bypass_proxies();
}

}
