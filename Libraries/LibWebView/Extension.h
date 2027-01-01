/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Badge.h>
#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/HashTable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibGfx/Rect.h>
#include <LibGfx/Size.h>
#include <LibHTTP/Header.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibURL/URL.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/WebExtensions/ContentScripts.h>
#include <LibWebView/Export.h>
#include <LibWebView/ExtensionButton.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct FfiExtension;
struct FfiPlacementEvent;
struct WindowModel;

}

namespace HTTP {

class ProxyConfiguration;

}

namespace Requests {

struct ProxyChoice;

}

namespace WebView {

class ExtensionToolbarIcons;

// Which files of an extension a request may load.
enum class ExtensionResourceAccess : u8 {
    // Every file: for the extension's own pages, and for what the user asks for.
    All,
    // Only the files that web_accessible_resources names: for anyone else.
    WebAccessibleOnly,
};

// Who asks for a file of an extension that is not its own. A file that web_accessible_resources of Manifest V3 names is
// only for the pages that its entry names.
struct ExtensionResourceRequester {
    // The origin of the document or worker that asks, if the Hub knows which one does.
    Optional<URL::Origin> origin;
};

// A file of an extension, with the headers of the response that serves it.
struct ExtensionResource {
    ByteBuffer data;
    Vector<HTTP::Header> response_headers;
};

// What the Hub does for a request of an extension page.
struct ExtensionAPIAnswer {
    // See api::Answer in LibWebView/Rust/src/web_extensions/api.rs.
    enum class Kind : u8 {
        Result,
        Error,
        DeliverMessage,
        // The call resolves with nothing. A value that is not empty is the JSON of the arguments of storage.onChanged.
        StorageChanged,
        Connect,
        PostPortMessage,
        DisconnectPort,
        Reload,
        // The browser looks up the hostname in the value, and the call resolves with dns_record().
        ResolveHost,
        DetectLanguage,
        RemoveBrowsingData,
        Notification,
        Omnibox,
        LaunchWebAuthFlow,
        // The browser asks the user for the permissions, as JSON in the value, and the call resolves with whether
        // they were granted.
        RequestPermissions,
        // The browser takes the permissions, as JSON in the value, away, and the call resolves with true.
        RemovePermissions,
        ConnectNative,
    };
    Kind kind;
    String value;
    u64 port_id { 0 };
};

// What the Hub does for a call of the cookies API, see cookies::Outcome in LibWebView/Rust/src/web_extensions/cookies.rs.
struct ExtensionCookiesAnswer {
    enum class Kind : u8 {
        Result,
        Error,
        // The Hub sets the cookie, then answers with Extension::cookies_set_result().
        Set,
        // The Hub removes the cookie, and the call resolves with the value.
        Remove,
    };
    Kind kind { Kind::Error };
    // The JSON of the result, or the error.
    String value;
    // The JSON of the cookie to set or remove.
    String cookie_json;
};

// What the Hub does for a call of the downloads API, see downloads::Outcome in
// LibWebView/Rust/src/web_extensions/downloads.rs.
struct ExtensionDownloadsAnswer {
    enum class Kind : u8 {
        Result,
        Error,
        // The Hub starts the download of the JSON { "url", "filename" }, and the call resolves with its ID.
        Start,
        Pause,
        Resume,
        // The Hub cancels the download of the JSON ID, and the call resolves.
        Cancel,
        // The Hub forgets the downloads of the JSON list of IDs, and the call resolves with it.
        Erase,
    };
    Kind kind { Kind::Error };
    String value;
    // Whether the user picks where the file of a download to start goes.
    bool save_as { false };
};

// What the Hub answers a request of the action API, see LibWebView/Rust/src/web_extensions/action.rs.
struct ExtensionActionAnswer {
    bool is_error { false };
    // Whether what the extension's toolbar button shows may have changed.
    bool changed { false };
    // The JSON of the result, or the error.
    String value;
};

// What the toolbar button of an extension shows for a tab. Its texts are as the UI may show them, and its colors are
// RGBA, if the extension set them.
struct ExtensionActionState {
    String title;
    String badge_text;
    Optional<Array<u8, 4>> badge_background_color;
    Optional<Array<u8, 4>> badge_text_color;
    bool enabled { true };
    bool opens_sidebar { false };
    // The path of the extension URL of the popup that a click opens, if one does.
    Optional<String> popup_url_path;
    // Whether the popup is one that the extension set, rather than that of the manifest.
    bool popup_is_set { false };
    // The icon that the extension set, if it set one, with the serial that tells it apart from any other, and its
    // pixels as RGBA.
    u64 icon_serial { 0 };
    u32 icon_width { 0 };
    u32 icon_height { 0 };
    ByteBuffer icon_rgba;
};

struct ExtensionSidebarState {
    ExtensionActionState action;
    String path;
};

// A navigation, or a change of a frame's document, that the webNavigation listeners of extensions may see.
struct ExtensionNavigation {
    u64 tab_id { 0 };
    u64 frame_id { 0 };
    // The ID of the frame's parent, if it has one.
    Optional<u64> parent_frame_id;
    // The document ID is empty until a navigation commits. The parent can be known earlier.
    String document_id;
    String parent_document_id;
    URL::URL url;
    // What made the navigation, for the events that tell of one that committed, and whether it went back or forward.
    StringView transition_type;
    bool is_forward_back { false };
    bool is_server_redirect { false };
    // Why the navigation failed, for onErrorOccurred.
    StringView error;
    // The tab and the frame that opened the tab, for onCreatedNavigationTarget.
    Optional<u64> source_tab_id;
    u64 source_frame_id { 0 };
    // Whether the tab is in a private window, which only extensions that run there hear of.
    bool is_private { false };
};

// A frame of a tab, as webNavigation describes it.
struct ExtensionFrame {
    u64 tab_id { 0 };
    u64 frame_id { 0 };
    Optional<u64> parent_frame_id;
    String document_id;
    String parent_document_id;
    ByteString url;
    bool error_occurred { false };
};

// The body of a request, for onBeforeRequest, as RequestServer read it: the names and values of a form in turn, or the
// first bytes of the body, of size in all, or why the form could not be read.
struct ExtensionWebRequestBody {
    Optional<Vector<ByteString>> form_data;
    Optional<ByteBuffer> bytes;
    u64 size { 0 };
    Optional<ByteString> error;
};

// A request that the webRequest listeners of extensions may see.
struct ExtensionWebRequest {
    u64 id { 0 };
    URL::URL url;
    ByteString method;
    // The type of the request, as the webRequest API names it.
    ByteString resource_type;
    Optional<URL::URL> document_url;
    Optional<URL::Origin> document_origin {};
    // The document that a page made the request for, if any.
    Optional<Web::HTML::CrossProcessId> document_id {};
    Optional<URL::URL> parent_document_url {};
    // The headers of the request, for onBeforeSendHeaders.
    Vector<HTTP::Header> request_headers;
    // The status code and the headers of the response, for onHeadersReceived and the events after it.
    Optional<u32> status_code;
    ByteString status_line {};
    ByteString ip {};
    Vector<HTTP::Header> response_headers;
    // The headers that the server sent with a response that asks for authentication, if listeners of onHeadersReceived
    // changed them, for onAuthRequired to name the challenge of the server.
    Optional<Vector<HTTP::Header>> challenge_headers {};
    // Whether the response is one that the HTTP cache stored.
    bool from_cache { false };
    // The tab that the request is for, if any.
    Optional<u64> tab_id;
    // The URL that the response redirects to, for onBeforeRedirect.
    Optional<URL::URL> redirect_url;
    // The error that the request failed with, for onErrorOccurred.
    StringView error;
    // The frame that the request is for, as the Hub knows it from the process that made the request: 0 for a top-level
    // one, and the ID of its parent, or -1.
    u64 frame_id { 0 };
    i64 parent_frame_id { -1 };
    // The UUID of the extension whose background page, or a frame in it, made the request, if any.
    Optional<String> background_page_extension_uuid {};
    // The child process that made the request, as the Hub knows it from the connection, if any.
    Optional<u64> child_id_of_requester {};
    // The body of the request, for onBeforeRequest, if a listener asked for it.
    Optional<ExtensionWebRequestBody> request_body {};
    // Whether the request is one of a private session, which only extensions that run there see.
    bool is_private { false };
};

// What a blocking webRequest listener asked for.
struct ExtensionBlockingResponse {
    bool cancel { false };
    Optional<URL::URL> redirect_url;
    // The body and the MIME type of the data: URL that redirect_url is, which answer the request in its place.
    Optional<ByteBuffer> response_body;
    ByteString response_content_type;
    // Why the Hub passed over each data: URL that a listener gave, as the JSON of what the extension is told: a reason
    // that the Hub names, the URL of the request, and its type.
    Vector<String> refused_data_redirects;
    // The headers that replace those of the request, for onBeforeSendHeaders, or of the response, for
    // onHeadersReceived.
    Optional<Vector<HTTP::Header>> headers;
    // The user name and the password that answer onAuthRequired. They are secrets: never logged, nor sent to a process
    // of pages.
    Optional<ByteString> username;
    Optional<ByteString> password;
};

// What a tab captures, as its sharingState tells extensions.
struct ExtensionTabSharingState {
    bool camera { false };
    bool microphone { false };
    // What kind of display the tab shares, if any.
    Optional<ScreenCapture::SurfaceKind> screen;

    bool operator==(ExtensionTabSharingState const&) const = default;
};

// A tab, as the Hub describes it to the tabs API of extensions.
struct ExtensionTab {
    u64 id { 0 };
    u64 successor_tab_id { 0 };
    u64 opener_tab_id { 0 };
    // The position of the tab in its window.
    u32 index { 0 };
    u64 window_id { 0 };
    // Whether the tab is the one that its window shows.
    bool active { false };
    // Whether the tab is the one that the user works in.
    bool focused { false };
    bool pinned { false };
    bool audible { false };
    bool muted { false };
    bool discarded { false };
    bool auto_discardable { true };
    Optional<String> last_mute_extension_id;
    ExtensionTabSharingState sharing_state;
    bool loading { false };
    double zoom { 1 };
    double default_zoom { 1 };
    bool zoom_is_per_tab { false };
    i64 last_accessed { 0 };
    Gfx::IntSize size;
    ByteString url;
    ByteString title;
    // Empty if the tab has no favicon.
    ByteString favicon_url;
    bool is_private { false };
};

// Which parts of a tab changed, for tabs.onUpdated.
struct ExtensionTabChanges {
    bool status { false };
    bool url { false };
    bool title { false };
    bool favicon_url { false };
    bool pinned { false };
    bool audible { false };
    bool muted { false };
    bool discarded { false };
    bool auto_discardable { false };
    bool opener { false };
    bool sharing_state { false };

    bool is_empty() const { return !status && !url && !title && !favicon_url && !pinned && !audible && !muted && !discarded && !auto_discardable && !opener && !sharing_state; }
};

// What the Hub does for a request of the tabs API.
struct ExtensionTabsAction {
    // See tabs::Action in LibWebView/Rust/src/web_extensions/tabs.rs.
    enum class Kind : u8 {
        Result,
        Error,
        Create,
        Update,
        Remove,
        Discard,
        DetectLanguage,
        Capture,
        Reload,
        GoBack,
        GoForward,
        SetZoom,
        SetZoomScope,
        DeliverMessage,
        Connect,
        ExecuteScript,
        InsertCSS,
        RemoveCSS,
        // Requests that the UI does, see WindowRequest in ExtensionTabs.h. They resolve with what the Hub knows once the
        // UI answered.
        MoveTabs,
        ActivateTab,
        OpenWindow,
        ChangeWindow,
        RemoveWindow,
        Search,
        ListSearchEngines,
    };
    Kind kind { Kind::Error };
    // The JSON of a Result, the message of an Error, the JSON of the message of DeliverMessage, or the text that Search
    // searches for.
    String string;
    // The search engine that Search uses, if not the default one.
    Optional<String> search_engine;
    u64 tab_id { 0 };
    Optional<u64> opener_tab_id;
    Optional<URL::URL> url;
    Optional<bool> active;
    Optional<bool> muted;
    Optional<String> discarded_title;
    Optional<bool> auto_discardable;
    double zoom { 0 };
    Optional<u8> jpeg_quality;
    Optional<Gfx::IntRect> capture_rect;
    double capture_scale { 0 };
    bool zoom_is_per_tab { false };
    bool bypass_cache { false };
    bool load_replace { false };
    Optional<u64> frame_id;
    Vector<Web::HTML::CrossProcessId> document_ids;
    Vector<u64> tab_ids;
    // For ExecuteScript, InsertCSS and RemoveCSS: the scripts or the style sheets, with the extension's URL for code,
    // and the frames that they go into. With all_frames, they go into every frame of the tab that the extension has the host
    // permission for, and frame_ids names the frame that they need it for, if any. With match_about_blank, they go into
    // about:blank and about:srcdoc frames, as the document that those inherit their origin from. The injections of the
    // scripting API name the frame of each result and take a throw as a result.
    Vector<Web::WebExtensions::ContentScriptFile> files;
    Vector<u64> frame_ids;
    bool all_frames { false };
    bool match_about_blank { false };
    Web::WebExtensions::ContentInjectionTime run_at { Web::WebExtensions::ContentInjectionTime::DocumentIdle };
    bool is_user_style_sheet { false };
    bool is_of_scripting_api { false };
    bool clone_result { false };
    // Whether Create resolves with the window of the tab and its tabs, as windows.create() does from a window that no UI
    // reported, or Search opens a new window from such a window.
    bool opens_window { false };
    bool allow_scripts_to_close { false };
    // Whether Update has the UI pin the tab or unpin it.
    Optional<bool> pinned;
    // The UI's name for the window that the request is of: of the tab that Update pins, of the tab that ActivateTab
    // shows, of the window that ChangeWindow and RemoveWindow change, and that OpenWindow is asked from.
    u64 window_key { 0 };
    // The window that ActivateTab and ChangeWindow resolve with.
    u64 window_id { 0 };
    struct TabMove {
        u64 tab_id { 0 };
        u64 from_key { 0 };
        u64 to_key { 0 };
        u32 index { 0 };
    };
    Vector<TabMove> moves;
    // For OpenWindow: the URLs that it opens, and for it and ChangeWindow, what they make of the window.
    Vector<URL::URL> urls;
    Optional<bool> focused;
    Optional<WindowState> window_state;
    bool is_popup { false };
    bool is_private { false };
    Optional<i32> left;
    Optional<i32> top;
    Optional<i32> width;
    Optional<i32> height;
    bool draw_attention { false };
    Optional<String> title_preface;
    bool populate { false };
};

// A WebExtension, loaded from an unpacked directory. The Hub owns it, and only the Hub decides what it may do.
class WEBVIEW_API Extension final : public RefCounted<Extension> {
public:
    static NonnullRefPtr<Extension> create(Badge<ExtensionRegistry>, FFI::FfiExtension*);
    ~Extension();

    String const& id() const { return m_id; }
    // The host of the extension's URLs, which the extension has in this profile.
    String const& uuid() const { return m_uuid; }
    // <scheme>://<UUID>/, with the scheme of the extension's flavor.
    URL::URL const& base_url() const { return m_base_url; }
    String const& name() const { return m_name; }
    String const& omnibox_keyword() const { return m_omnibox_keyword; }
    String const& omnibox_description() const { return m_omnibox_description.is_empty() ? m_name : m_omnibox_description; }
    void set_omnibox_description(String description) { m_omnibox_description = move(description); }
    String const& version() const { return m_version; }

    // The manifest's, or the default one.
    String const& content_security_policy() const { return m_content_security_policy; }

    Optional<URL::URL> const& background_page_url() const { return m_background_page_url; }
    ExtensionBackgroundPage* background_page() { return m_background_page.ptr(); }
    void set_background_page(OwnPtr<ExtensionBackgroundPage>);
    // The background page starts again after a crash, see LibWebView/Rust/src/web_extensions/ffi.rs.
    void pages_process_lost();

    bool has_browser_action() const { return m_has_browser_action; }
    bool has_page_action() const { return m_has_page_action; }
    ExtensionButton primary_button() const
    {
        if (has_browser_action())
            return ExtensionButton::Action;
        return has_page_action() ? ExtensionButton::PageAction : ExtensionButton::Sidebar;
    }
    bool has_sidebar_action() const { return m_has_sidebar_action; }
    bool has_side_panel_permission() const { return m_has_side_panel_permission; }
    bool opens_sidebar_on_click() const;
    void register_side_panel(u64 window_id, u64 tab_id);
    void duplicate_tab_values(u64 source, u64 destination);
    void keep_session_values(u64 source, bool is_window);
    void release_session_values(u64 source, bool is_window, Optional<u64> destination);
    // Returns whether the toolbar needs the new values of a tab that changed windows or became active.
    bool did_change_placement(FFI::FfiPlacementEvent const&);
    bool has_side_panel_registration(u64 window_id, Optional<u64> tab_id) const;
    bool has_sidebar() const { return has_sidebar_action() || has_side_panel_permission(); }
    ExtensionToolbarIcons& menu_icons() const;
    Optional<String> const& action_icon_url_path(Web::CSS::PreferredColorScheme) const;
    Optional<String> const& page_action_icon_url_path() const { return m_page_action_icon_url_path; }
    Optional<String> const& sidebar_icon_url_path() const { return m_sidebar_icon_url_path; }
    // The URL of the page that the extension's toolbar button opens in a popup for the tab, or for any tab without
    // one of its own, if the extension or the manifest names a file of the extension for it, or why it has none.
    ErrorOr<URL::URL, String> popup_url(Optional<u64> tab_id, ExtensionButton) const;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/options_ui
    Optional<URL::URL> options_url() const;

    // Runs the function of the action API that a page of the extension called, with its arguments as a JSON array. The
    // tabs are those that the extension sees.
    ExtensionActionAnswer handle_action_request(StringView namespace_name, StringView function_name, StringView arguments_json, ReadonlySpan<u64> tab_ids, Optional<u64> current_window = {});
    // The name of the API of the extension's toolbar button, if it has one: action, browserAction or pageAction.
    Optional<String> action_namespace(ExtensionButton = ExtensionButton::Action) const;
    // The URL that runtime.setUninstallURL() set, which opens once the user removes the extension.
    Optional<String> uninstall_url() const;
    // What the extension's toolbar button shows for the tab, or for any tab without values of its own.
    Optional<ExtensionActionState> toolbar_state(Optional<u64> tab_id, ExtensionButton) const;
    bool has_side_panel(Optional<u64> tab_id) const;
    Optional<ExtensionSidebarState> sidebar_state(Optional<u64> tab_id, Optional<u64> window_id = {}) const;
    Optional<ExtensionActionState> action_state(Optional<u64> tab_id, ExtensionButton = ExtensionButton::Action) const;
    Vector<u64> action_tabs(ExtensionButton) const;
    // Forgets what the extension set its toolbar button to show for the tab. Returns whether it set anything.
    bool clear_action_tab(u64 tab_id);

    static constexpr size_t maximum_resource_size = 64 * MiB;

    // Reads the file that the path of an extension URL names, if the access allows it for the requester, off the main
    // thread, and calls back on this thread later. A file that the access does not allow is missing, as one that does
    // not exist is.
    void read_resource_in_background(StringView url_path, ExtensionResourceAccess, ExtensionResourceRequester const&, Function<void(Optional<ExtensionResource>)> on_complete, size_t size_limit = maximum_resource_size) const;
    // Whether the access lets the requester load the file that the path of an extension URL names.
    bool may_load_resource(StringView url_path, ExtensionResourceAccess, ExtensionResourceRequester const&) const;
    // Narrows the access and the requester of a load that a redirect led to the file that the path names. Returns
    // whether the load may get the file at all.
    bool narrow_access_after_redirect(StringView url_path, URL::URL const& url_that_redirected, ExtensionResourceAccess&, ExtensionResourceRequester&) const;

    // The JSON from which the renderer builds the API of the extension's pages and content scripts in a session that is
    // as private as given.
    String const& api_bootstrap_json(IsPrivate) const;

    // The JSON list of the items that a context menu shows and the OnShownData for extensions with the menus
    // permission. See LibWebView/Rust/src/web_extensions/menus.rs.
    struct MenuItems {
        String items_json { "[]"_string };
        Optional<String> on_shown_json;
    };
    MenuItems menu_items(StringView context_json) const;
    // If the clicked item is still in the menu for the context, return its OnClickData, onclick document and
    // action command as a JSON list. The tab shows the page with the URL now.
    Optional<String> click_menu_item(StringView item_id_json, StringView context_json, URL::URL const& tab_url) const;
    // The error of a request that the Hub refuses before it reads its arguments, if it does.
    static Optional<String> check_api_request(IsPrivate, StringView namespace_name, StringView function_name, size_t arguments_length);
    // Who sent a request, which the Hub knows from the process that it came from.
    enum class APIRequester : u8 {
        ExtensionPage,
        ContentScript,
    };
    // Runs the function of the namespace that a document of the extension called, with its arguments as a JSON array.
    ExtensionAPIAnswer handle_api_request(Web::HTML::CrossProcessId document_id, APIRequester, StringView namespace_name, StringView function_name, StringView arguments_json) const;
    // Ends the lookup of a call of dns.resolve() with the arguments, and gives its result for the addresses that were
    // found, or its error. Each ResolveHost answer is followed by one call of this.
    ExtensionAPIAnswer dns_record(StringView arguments_json, ReadonlySpan<ByteString> addresses, StringView canonical_name) const;

    // The cookies API, on the cookies of the jar that the call may find, as JSON, see ExtensionCookies.cpp. The answer
    // to a set() comes with the cookie that the jar kept, as JSON, or the empty string if it refused it.
    // The cookies are those of the jars, and the tabs those of the default store and, if the private store is open,
    // those of that one. See cookies::Stores.
    ExtensionCookiesAnswer handle_cookies_request(StringView function_name, StringView arguments_json, StringView cookies_json, ReadonlySpan<u64> tab_ids, Optional<ReadonlySpan<u64>> private_tab_ids, IsPrivate caller) const;
    ExtensionAPIAnswer cookies_set_result(StringView cookie_json, StringView stored_cookie_json) const;
    // `exists` says whether the file at the path is still there.
    ExtensionDownloadsAnswer handle_downloads_request(StringView function_name, StringView arguments_json, Function<bool(StringView path)> const& exists) const;
    // The JSON of the item of a download that the extension started, for downloads.onCreated. Appends the IDs of the
    // downloads that the extension no longer keeps to `evicted_ids`.
    // A private download gives the ID of its private session, which is never 0.
    Optional<String> download_created(u64 id, StringView url, StringView path, StringView mime_type, Optional<u64> total_size, Optional<u64> private_session_id, Vector<u64>& evicted_ids) const;
    // Forgets the downloads of the private session with the ID, which ended, and gives their IDs.
    Vector<u64> forget_private_downloads(u64 private_session_id) const;
    enum class DownloadState : u8 {
        InProgress,
        Paused,
        Interrupted,
        Complete,
    };
    // The JSON of the delta of the download for downloads.onChanged, if anything that the event tells of changed.
    Optional<String> download_changed(u64 id, DownloadState, StringView error, StringView path, StringView mime_type, StringView redirected_url, u64 received_size, Optional<u64> total_size) const;
    bool download_erased(u64 id) const;
    // The save dialog of a download closed. Whether the download may start.
    bool download_save_as_ended() const;
    bool has_cookie_access() const;
    u64 manifest_version() const;

    bool has_api_permission(StringView name) const;
    // What a call of history.search() with the arguments asks the UI for, see ExtensionPlaces.h, or the error of the call.
    ErrorOr<ExtensionHistorySearch, String> history_search(StringView arguments_json) const;
    ErrorOr<ExtensionHistoryVisit, String> history_visit(StringView arguments_json) const;
    // The result of history.search(), from the JSON array of the pages that the UI found.
    static String history_search_result(StringView pages_json, u32 max_results);
    // The arguments of history.onVisited for the page, as JSON, if it is one that the event tells of.
    static Optional<String> history_visited_event(StringView page_json);
    static String history_title_changed_event(StringView url, StringView title);
    // The arguments of history.onVisitRemoved for the URLs, a JSON array, or for all history.
    static String history_visit_removed_event(bool all_history, StringView urls_json);
    static void for_each_bookmark_event(StringView change_json, Function<void(StringView name, String const& arguments)> const&);
    // Check the call and return the edit to send to the UI, or nothing for a read.
    ErrorOr<Optional<String>, String> bookmarks_request(StringView function_name, StringView arguments_json) const;
    // The answer to the call, from the tree or the single edited item returned by the UI.
    static ExtensionAPIAnswer bookmarks_result(StringView function_name, StringView arguments_json, StringView items_json);
    struct GetRecentlyClosed {
        u64 max_results;
    };
    struct RestoreClosedSession {
        Optional<u64> closed_session_id;
    };
    struct ForgetClosedSession {
        i64 window_id;
        u64 closed_session_id;
        bool is_window;
    };
    using SessionsRequest = Variant<GetRecentlyClosed, RestoreClosedSession, ForgetClosedSession>;
    ErrorOr<SessionsRequest, String> sessions_request(StringView function_name, StringView arguments_json) const;
    // The answer of sessions.getRecentlyClosed() from the UI's list of closed sessions, see ExtensionPlaces.h.
    ExtensionAPIAnswer sessions_recently_closed_result(StringView closed_sessions_json, u64 max_results);
    // The JSON of the arguments of cookies.onChanged for a change of the cookie, if the extension sees it.
    // The arguments of the onChange event of the setting, "namespace.name", if the extension may read it.
    Optional<String> setting_change_event(StringView setting) const;
    Optional<String> cookie_changed_event(StringView cookie_json, bool removed, StringView cause) const;
    // Whether content scripts may use the storage area, such as "local", and hear of its changes.
    bool storage_area_is_open_to_content_scripts(StringView area_name) const;

    // Arms the timer for the next alarm of the extension, if it has one. When alarms are due, alarms.onAlarm fires in
    // the documents of the extension.
    void schedule_alarms();

    static ExtensionBlockingResponse evaluate_request_rules(StringView event_name, ExtensionWebRequest const&, Extension const* unloading = nullptr);
    bool uses_web_requests() const { return m_uses_web_requests; }
    // Whether a page of the extension has a listener of the webRequest event.
    bool has_web_request_listeners(StringView event_name) const;
    // The match patterns of the URLs whose requests a webRequest listener of a page of the extension may see, or of
    // more URLs.
    Vector<String> web_request_url_patterns() const;
    // The match patterns of the URLs of the requests whose body an onBeforeRequest listener of a page of the extension
    // reads, or of more URLs.
    Vector<String> web_request_body_url_patterns() const;
    // The match patterns of the URLs whose proxies a proxy.onRequest listener of a page of the extension chooses, or of
    // more URLs.
    Vector<String> proxy_url_patterns() const;
    // What the JSON answer of a proxy.onRequest listener chooses, or why it is not valid.
    static Vector<Requests::ProxyChoice> parse_proxy_answers(StringView json, Function<void(String)> on_error);
    // The proxies that an extension set through proxy.settings, if the browser is not to use its own.
    static Optional<HTTP::ProxyConfiguration> proxy_configuration_set_by_extension();
    // Whether webRequest.filterResponseData() of the extension may filter the response to the request to the URL, of the
    // type and the document.
    bool may_filter_response(URL::URL const&, StringView resource_type, Optional<URL::URL> const& document_url) const;
    // Whether a host permission of the extension grants the host of the URL.
    bool has_host_permission(URL::URL const&) const;
    bool may_capture_tab(ViewImplementation const&, bool visible_only) const;
    // Whether a blocking webRequest listener that the background page had in its last session matches the event of the
    // request to the URL, which then waits until that page added its listeners again. See
    // ExtensionRegistry::prime_web_request_listeners().
    bool web_request_holds_at_start(StringView event_name, URL::URL const&, StringView resource_type, IsPrivate) const;
    // Whether a blocking webRequest listener of the extension may still answer the event of the request, as its
    // permissions are now.
    bool web_request_may_block(StringView event_name, URL::URL const&, StringView resource_type, Optional<URL::URL> const& document_url) const;
    // Stops holding requests for the recorded listeners. Returns whether it held any.
    enum class KeepThoseOfProxies : u8 {
        No,
        Yes,
    };
    bool clear_primed_web_request_listeners(KeepThoseOfProxies);
    // Whether the extension starts, and had listeners that choose proxies.
    bool awaits_proxy_listeners() const;
    // Forgets the webRequest listeners, and the content scripts that contentScripts.register() registered, of the
    // documents of the extension that are not among the documents.
    void retain_documents(ReadonlySpan<Web::HTML::CrossProcessId> documents);
    // Whether the extension keeps state of its documents that retain_documents() may forget.
    bool keeps_state_of_documents() const;
    // Whether the event of the request goes to any webRequest listener of the extension.
    bool has_web_request_recipients(StringView event_name, ExtensionWebRequest const&) const;
    // Calls the callback for each of the documents whose webRequest listeners the event of the request goes to, with
    // whether they block the request and the JSON of the event's arguments. The documents are those of the extension
    // that are active, and it forgets the listeners of any other. Returns whether it forgot any.
    bool for_each_web_request_recipient(StringView event_name, ExtensionWebRequest const&, ReadonlySpan<Web::HTML::CrossProcessId> documents, Function<void(Web::HTML::CrossProcessId, bool blocking, String arguments_json)> const&);
    // What the JSON answer of a blocking webRequest listener of the extension to the event of the request with the URL
    // asks for.
    ExtensionBlockingResponse parse_blocking_response(StringView json, StringView event_name, URL::URL const& request_url, StringView resource_type, Optional<URL::URL> const& document_url) const;
    bool uses_web_navigation() const { return m_uses_web_navigation; }
    // Whether the profile had no UUID for the extension before it loaded, so that runtime.onInstalled fires.
    bool is_new_to_profile() const { return m_is_new_to_profile; }
    // Whether the extension sees and acts in sessions as private as this one. The user decides whether it runs in private
    // sessions, which stays the same while it is loaded.
    bool may_run_in(IsPrivate) const;
    // The version that ran before, if the extension was updated since, so that runtime.onInstalled fires.
    Optional<String> const& previous_version() const { return m_previous_version; }
    // Calls the callback for each of the documents whose webNavigation listeners see the event of the navigation, with
    // the JSON of the event's arguments. The documents are those of the extension that are active, and it forgets the
    // listeners of any other.
    void for_each_web_navigation_recipient(StringView event_name, ExtensionNavigation const&, ReadonlySpan<Web::HTML::CrossProcessId> documents, Function<void(Web::HTML::CrossProcessId, String arguments_json)> const&);
    // Whether the parser start of the document of a navigation of the tab to the URL, which inherits its origin from the
    // document with the principal URL if there is one, waits for the onCommitted listeners of the extension's documents,
    // which are its active ones.
    bool holds_parser_start(URL::URL const&, Optional<URL::URL> const& principal_url, u64 tab_id, ReadonlySpan<Web::HTML::CrossProcessId> documents);
    // Runs webNavigation.getFrame() or webNavigation.getAllFrames() for a document of the extension, with its arguments
    // as a JSON array, on the frames of all tabs. Gives the JSON of the result, or the error.
    ExtensionAPIAnswer handle_web_navigation_frames_request(StringView function_name, StringView arguments_json, ReadonlySpan<ExtensionFrame>) const;
    // Runs the function of the tabs API, or of the windows API under its qualified name, that a document of the
    // extension called, with its arguments as a JSON array, given the tabs in the order of their windows and places,
    // the windows, and the tab of the document, if it is in one.
    ExtensionTabsAction handle_tabs_request(StringView function_name, StringView arguments_json, ReadonlySpan<ExtensionTab>, FFI::WindowModel& windows, Optional<u64> sender_tab_id, Optional<u64> sender_window_id = {}) const;
    String tab_json(ExtensionTab const&) const;
    // The JSON of the arguments of tabs.onUpdated for the changes of the tab, if the extension sees any of them.
    Optional<String> tab_updated_event_arguments(ExtensionTab const&, ExtensionTabChanges) const;
    // Calls the callback with the name and the JSON of the arguments of each event that tells the extension of the change
    // of tabs and windows, given the tabs and the windows after it.
    void for_each_placement_event(FFI::FfiPlacementEvent const&, ReadonlySpan<ExtensionTab>, FFI::WindowModel const& windows, Function<void(StringView name, String const& arguments)> const&) const;
    // The files of the extension's content scripts that go into the document with the URL, if any do. The principal URL
    // is the URL of the document that an about:blank or about:srcdoc document inherits its origin from, if that origin
    // is not opaque.
    Optional<Web::WebExtensions::ContentScriptsOfExtension> content_scripts_of_document(URL::URL const&, Optional<URL::URL> const& principal_url, StringView fallback_url, bool is_top_level, IsPrivate) const;
    // Tells this load of the extension apart from its other loads, as each load has a greater serial than those before.
    // An extension that loads again keeps its UUID, but not what was given to it before.
    u64 load_serial() const { return m_load_serial; }
    u64 user_script_serial() const { return m_user_script_serial; }
    static constexpr auto user_script_prefix = "user-script:"sv;
    String user_script_context_id() const;
    Optional<Web::WebExtensions::ContentScriptsOfExtension> user_scripts_of_document(URL::URL const&, bool is_top_level, bool& messaging) const;
    static u64 last_load_serial();
    // Whether any content script of the manifest of the extension goes into the document with the URL.
    bool content_scripts_run_in_document(URL::URL const&, Optional<URL::URL> const& principal_url, bool is_top_level) const;
    // Whether the extension may put scripts and style sheets into the document with the URL, in the tab with the ID, with
    // the principal URL as for content_scripts_of_document() if the injection matches about:blank.
    bool may_inject_into(URL::URL const&, Optional<URL::URL> const& principal_url, bool match_about_blank, u64 tab_id) const;

    // The user acted on the UI of the extension for the tab, which grants it host access to the tab with the activeTab
    // permission, until the tab shows a page of another origin or goes away, see tab_did_change().
    void grant_active_tab(ViewImplementation const& tab) const;
    // The tab now shows this URL, or is gone. Returns whether its page action default changed.
    bool tab_did_change(u64 tab_id, Optional<URL::URL> const&) const;

    // A token for an event that the Hub sends to the documents of extensions, which they answer with.
    static u64 allocate_event_token();
    // Why the text is not JSON that a page may answer a message with, if it is not.
    static Optional<String> message_response_error(StringView json);
    // The error of a message that nothing receives. NB: api.rs has the same.
    static constexpr StringView no_message_receiver_error = "Could not establish connection. Receiving end does not exist."sv;

    bool is_loaded() const { return m_extension; }
    bool is_unloading() const { return m_is_unloading; }
    void did_unload(Badge<ExtensionRegistry>);
    FFI::FfiExtension* ffi_extension(Badge<ExtensionRegistry>) const { return m_extension; }
    // Takes what the permissions of the extension decide anew, as after the user granted or took away some.
    void permissions_did_change(Badge<ExtensionRegistry>);

private:
    explicit Extension(FFI::FfiExtension*);
    void read_permission_state();

    void fire_due_alarms();

    FFI::FfiExtension* m_extension { nullptr };
    String m_id;
    String m_uuid;
    URL::URL m_base_url;
    String m_name;
    String m_omnibox_keyword;
    String m_omnibox_description;
    String m_version;
    String m_content_security_policy;
    bool m_uses_web_requests { false };
    bool m_uses_request_rules { false };
    bool m_uses_web_navigation { false };
    bool m_is_new_to_profile { false };
    bool m_is_unloading { false };
    bool m_private_browsing_allowed { false };
    Optional<String> m_previous_version;
    u64 m_user_script_serial { 0 };
    u64 m_load_serial { 0 };
    Optional<URL::URL> m_background_page_url;
    bool m_has_browser_action { false };
    bool m_has_page_action { false };
    bool m_has_sidebar_action { false };
    bool m_has_side_panel_permission { false };
    HashTable<u64> m_side_panel_windows;
    HashTable<u64> m_side_panel_tabs;
    Optional<String> m_action_icon_url_path;
    Optional<String> m_dark_theme_action_icon_url_path;
    Optional<String> m_page_action_icon_url_path;
    Optional<String> m_sidebar_icon_url_path;
    Optional<String> m_options_url_path;
    OwnPtr<ExtensionBackgroundPage> m_background_page;
    mutable OwnPtr<ExtensionToolbarIcons> m_menu_icons;
    String m_api_bootstrap_json;
    String m_private_api_bootstrap_json;
    RefPtr<Core::Timer> m_alarm_timer;
};

}
