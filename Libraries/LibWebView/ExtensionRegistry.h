/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibWebView/Export.h>
#include <LibWebView/Extension.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct ExtensionRegistry;

}

namespace WebView {

// A group of what an extension may do, with its heading, in plain words that the UI shows as plain text.
struct ExtensionPermissionGroup {
    String heading;
    Vector<String> lines;
};

// What the user is asked before an extension is installed, all of it in words that the UI lays out as plain text.
struct ExtensionInstallPrompt {
    u64 request_id { 0 };
    // Whether the extension updates one that is installed.
    bool is_update { false };
    String title;
    String version_line;
    // What comes before the groups, which are what the extension may do, or what an update adds.
    String intro;
    Vector<ExtensionPermissionGroup> groups;
    // What comes before the groups of what an update keeps, if it keeps anything.
    Optional<String> kept_intro;
    Vector<ExtensionPermissionGroup> kept_groups;
    String notice;
    // Whether the extension replaces one with the same ID that is loaded from a folder, whose data is deleted.
    bool is_signed { false };
    bool is_reapproval { false };
    bool replaces_folder_copy { false };
};

// What the user is asked before an extension gets optional permissions that one of its pages requested, all of it in
// words that the UI lays out as plain text.
struct ExtensionPermissionPrompt {
    u64 request_id { 0 };
    String title;
    String intro;
    Vector<ExtensionPermissionGroup> groups;
};

// Why an extension could not be installed, or an installed one could not load: what the user is told, one short sentence
// for a dialog, and the details, for the terminal.
struct ExtensionError {
    String message;
    String detail;
};

// An extension that the user installed.
struct InstalledExtension {
    String id;
    String name;
    String version;
    bool enabled { false };
    bool is_loaded { false };
    Optional<String> load_error;
    bool can_review { false };
    // Whether the extension may not run, as it is unsigned.
    bool is_blocked { false };
    // Whether an extension that is loaded from a folder runs with the ID, which keeps this one from loading.
    bool is_folder_copy_loaded { false };
    u64 install_time { 0 };
    bool is_update_pending { false };
    // Marked removed, as while it was loaded.
    bool removed { false };
    // Removed, and deleted at the next start, rather than removed by a removal that failed.
    bool is_removal_pending { false };
    bool private_browsing_allowed { false };
    // Whether the manifest of the loaded extension keeps it out of private windows.
    bool private_browsing_refused { false };
    Optional<bool> user_scripts_allowed;
    String user_scripts_warning;
};

// What became of an extension that the user installed, enabled or removed.
enum class InstalledExtensionChange : u8 {
    // Nothing, as for an install that the user declined.
    Nothing,
    // The change takes effect at the next start, as the extension is loaded.
    AtNextStart,
    // The extension may load now, which load_installed() does.
    LoadNow,
    // The extension is loaded, and stops now, which unloading it does.
    UnloadNow,
    // The extension is loaded, and a new version of it runs now, which unloading it and then load_installed() do.
    ReloadNow,
    ReplacementBlocked,
    Done,
};

// Whether a browser owns its profile, as the one browser of the profile that runs with a UI does, rather than running
// next to that one, as a headless browser may.
enum class ProfileOwnership : u8 {
    Owner,
    NotOwner,
};

// The WebExtensions that the browser has loaded. The Hub is the authority on them: which extensions there are, what
// their files are, and what each may do.
class WEBVIEW_API ExtensionRegistry {
    AK_MAKE_NONCOPYABLE(ExtensionRegistry);
    AK_MAKE_NONMOVABLE(ExtensionRegistry);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The extensions keep their UUIDs in the file at the path, or only in memory if there is none. Their messages are
    // in the user's locale, such as "en-US", as far as they have it.
    ExtensionRegistry(Optional<ByteString> uuids_path, StringView ui_locale);
    ~ExtensionRegistry();
    // Stops each extension as the browser exits, while the registry can still be reached: the requests that wait for
    // their listeners go on, and may reach the next listeners.
    void unload_all_for_exit();

    // Forgets the UUID of the extension with the ID and the directory that the ID is bound to, as the user asked with
    // --forget-extension.
    ErrorOr<void, String> forget(StringView id);

    void reserve_browser_shortcuts(Vector<String> const&);
    struct Shortcuts {
        Vector<String> normal;
        Vector<String> private_windows;
    };
    Shortcuts shortcuts() const;

    struct CommandTarget {
        String extension_id;
        String name;
    };
    Optional<CommandTarget> command_target(StringView shortcut) const;

    struct CommandResponse {
        String result;
        String change;
    };
    enum class CommandSource {
        Extension,
        Settings,
    };
    ErrorOr<CommandResponse, String> command_request(StringView id, StringView function, StringView arguments, CommandSource = CommandSource::Extension);

    // Whether the toolbar button of the extension with the ID shows in the toolbar, rather than only in the extensions
    // menu. Each one does until the user takes it off.
    bool is_pinned_to_toolbar(StringView id) const;
    ErrorOr<void, String> set_pinned_to_toolbar(StringView id, bool pinned);

    // Gives the extension with the ID the UUID, which is never written to the file, so that tests know its URLs.
    ErrorOr<void, String> pin_uuid_for_testing(StringView id, StringView uuid);

    // Loads the extension in the directory, which must be an absolute path.
    ErrorOr<NonnullRefPtr<Extension>, String> load(StringView directory);
    // Loads the extension in the directory as a new one, with an ID of its own if its manifest declares none, so that a
    // test can load it once for each copy of itself that runs.
    ErrorOr<NonnullRefPtr<Extension>, String> load_with_new_id_for_testing(StringView directory);
    // Forgets the extension, which stops it, so that another with its ID may load. See Application::unload_extension().
    void unload(Extension&);
    // Notes that the extension was told that it was installed or updated, so that it is not told again as it next loads.
    void did_deliver_install_event(Extension const&);
    // Holds the requests that the blocking webRequest listeners of the extension's background page in its last session
    // match, as other browsers do at start, until Extension::clear_primed_web_request_listeners().
    enum class OnlyThoseOfProxies : u8 {
        No,
        Yes,
    };
    void prime_web_request_listeners(Extension&, OnlyThoseOfProxies);
    // Keeps the blocking webRequest listeners of the document, the background page of the extension, for its next start.
    void record_blocking_web_request_listeners(Extension const&, Web::HTML::CrossProcessId background_document);
    // Loads the extension with the ID, which was unloaded, again from where it last loaded, so that what changed in its
    // files applies.
    ErrorOr<NonnullRefPtr<Extension>, String> load_again(StringView id);

    // The origins of the extension UUIDs that were forgotten since the last call, whose site data is to be deleted.
    Vector<String> take_forgotten_origins();

    ErrorOr<Vector<String>> origins_for_cache_clear() const;
    // The storage keys of the origins of extensions are those from the first up to the end, but not the end.
    struct StorageKeyRange {
        String first;
        String end;
    };
    static StorageKeyRange storage_key_range();
    void find_orphaned_origins(ReadonlySpan<String> storage_keys);
    // The warnings about the list of installed extensions, given once. See installed.rs.
    Vector<String> take_installed_warnings();
    void set_allow_unsigned(bool);
    // Disables the unsigned installed extensions if they are blocked now. Gives the IDs of those that run, which the
    // caller unloads.
    Vector<String> disable_blocked_unsigned();
    // Gives the IDs of the installed extensions that load at the start. The browser that owns the profile first deletes
    // those that the user removed, and the packages of installs that were never answered.
    Vector<String> prepare_installed_for_start(ProfileOwnership, Vector<String>& warnings);
    ErrorOr<NonnullRefPtr<Extension>, ExtensionError> load_installed(StringView id);
    // The source is an installed ID for reapproval and a user-selected file path otherwise.
    ErrorOr<ExtensionInstallPrompt, ExtensionError> begin_install(StringView source, bool is_reapproval);
    struct InstallAnswer {
        String id;
        InstalledExtensionChange change { InstalledExtensionChange::Nothing };
    };
    ErrorOr<InstallAnswer, ExtensionError> answer_install(u64 request_id, bool accepted);
    Vector<InstalledExtension> installed() const;
    void store_user_scripts_allowed(StringView id, bool allowed);
    // Describes the extensions that are loaded from folders, for about:extensions.
    Vector<JsonObject> folder_extensions() const;
    // What the user is asked before the extension gets the permissions, as JSON that permissions.request() made, or
    // nothing if it gets them without asking. Returns false if the JSON is not that. See permissions.rs.
    bool permission_prompt(Extension const&, StringView permissions_json, Optional<ExtensionPermissionPrompt>&) const;
    // Grants the extension the permissions, as JSON that permissions.request() made, or takes away those that
    // permissions.remove() made, and keeps that for the extension. Returns what changed, as the same JSON, or an empty
    // string if nothing did. Fails if the JSON is not that, or if the change could not be kept, which changes nothing.
    ErrorOr<String> change_granted_permissions(Extension&, StringView permissions_json, bool is_grant);
    // What the installed extension with the ID may do, in plain words, as its package tells.
    ErrorOr<Vector<ExtensionPermissionGroup>, String> installed_permissions(StringView id) const;
    ErrorOr<InstalledExtensionChange, ExtensionError> set_installed_enabled(StringView id, bool enabled);
    ErrorOr<InstalledExtensionChange, String> remove_installed(StringView id);
    // Lets the extension run in private windows or not. A loaded one is to be loaded again, which ReloadNow says.
    ErrorOr<InstalledExtensionChange, String> set_private_browsing_allowed(StringView id, bool allowed);
    // The same for the installed extension, even while one that is loaded from a folder runs with its ID.
    ErrorOr<InstalledExtensionChange, String> set_installed_private_browsing_allowed(StringView id, bool allowed);

    // Runs management.getAll() or management.get() for the extension. See management.rs.
    struct ManagementAnswer {
        Optional<String> error;
        String result_json;
    };
    ManagementAnswer management_request(Extension const&, StringView function_name, StringView arguments_json) const;

    Vector<NonnullRefPtr<Extension>> const& extensions() const { return m_extensions; }
    Optional<URL::URL> new_tab_page_override() const;
    // What the browser loads for the URL, which is a page of an extension if one replaces about:newtab.
    URL::URL resolve_new_tab_page_url(IsPrivate, URL::URL const&) const;
    RefPtr<Extension> find_by_id(StringView id) const;

    // The settings, as "namespace.name", whose controlling extension or value changed since the last call.
    Vector<String> take_changed_settings();
    // Keeps the values that extensions gave settings of the browser for their next start.
    void keep_browser_settings();
    static bool network_prediction_enabled();
    static bool webrtc_may_bypass_proxies();
    RefPtr<Extension> find_by_uuid(StringView uuid) const;
    // The extension whose files the URL names, if it is an extension URL of a loaded extension.
    RefPtr<Extension> extension_for_url(URL::URL const&) const;
    // The loaded extension whose pages have the origin, if there is one.
    RefPtr<Extension> extension_for_origin(URL::Origin const&) const;

private:
    RefPtr<Extension> find_by_scheme_and_host(StringView scheme, StringView host) const;

    FFI::ExtensionRegistry* m_registry { nullptr };
    Vector<NonnullRefPtr<Extension>> m_extensions;
};

}
