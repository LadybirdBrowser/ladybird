/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <AK/JsonArray.h>
#include <AK/NumericLimits.h>
#include <AK/StringBuilder.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/EventLoop.h>
#include <LibCore/MimeData.h>
#include <LibCore/Timer.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibRequests/RequestControlClient.h>
#include <LibThreading/ThreadPool.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/BuildInformation.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionIdle.h>
#include <LibWebView/ExtensionMenus.h>
#include <LibWebView/ExtensionOmnibox.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionTheme.h>
#include <LibWebView/ExtensionToolbarIcons.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/URL.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>
#include <RustFFI.h>

namespace WebView {

static StringView string_view_of(FFI::FfiBytes bytes)
{
    return { reinterpret_cast<char const*>(bytes.data), bytes.length };
}

static String string_of(FFI::FfiBytes bytes)
{
    return MUST(String::from_utf8(string_view_of(bytes)));
}

static FFI::FfiBytes bytes_of(StringView string)
{
    return { reinterpret_cast<u8 const*>(string.characters_without_null_termination()), string.length() };
}

NonnullRefPtr<Extension> Extension::create(Badge<ExtensionRegistry>, FFI::FfiExtension* ffi_extension)
{
    return adopt_ref(*new Extension(ffi_extension));
}

static u64 s_last_load_serial { 0 };

u64 Extension::last_load_serial()
{
    return s_last_load_serial;
}

Extension::Extension(FFI::FfiExtension* extension)
    : m_extension(extension)
    , m_load_serial(++s_last_load_serial)
{
    auto info = FFI::web_extensions_extension_info(m_extension);
    m_id = string_of(info.id);
    m_uuid = string_of(info.uuid);
    // NB: The UUID is lowercase hexadecimal digits and dashes, and the scheme is one of liburl_rust's, so the base URL
    //     parses as it is.
    m_base_url = URL::Parser::basic_parse(string_view_of(info.base_url)).release_value();
    m_name = string_of(info.name);
    m_omnibox_keyword = string_of(info.omnibox_keyword);
    m_version = string_of(info.version);
    m_content_security_policy = string_of(info.content_security_policy);
    m_has_browser_action = info.has_browser_action;
    m_has_page_action = info.has_page_action;
    m_has_sidebar_action = info.has_sidebar_action;
    if (info.action_icon_url_path.length != 0)
        m_action_icon_url_path = string_of(info.action_icon_url_path);
    if (info.dark_theme_action_icon_url_path.length != 0)
        m_dark_theme_action_icon_url_path = string_of(info.dark_theme_action_icon_url_path);
    if (info.page_action_icon_url_path.length != 0)
        m_page_action_icon_url_path = string_of(info.page_action_icon_url_path);
    if (info.sidebar_icon_url_path.length != 0)
        m_sidebar_icon_url_path = string_of(info.sidebar_icon_url_path);
    if (info.options_url_path.length != 0)
        m_options_url_path = string_of(info.options_url_path);
    m_is_new_to_profile = info.is_new_to_profile;
    m_private_browsing_allowed = info.private_browsing_allowed;
    if (info.was_updated)
        m_previous_version = string_of(info.previous_version);
    // NB: The path is one that the manifest parser made, so it parses as it is.
    if (info.has_background)
        m_background_page_url = URL::Parser::basic_parse(ByteString::formatted("{}://{}{}", m_base_url.scheme(), m_uuid, string_view_of(info.background_page_url_path)));

    read_permission_state();

    FFI::web_extensions_extension_for_each_warning(m_extension, &m_id, [](void* context, FFI::FfiBytes warning) {
        warnln("Extension {}: {}", *static_cast<String const*>(context), string_view_of(warning));
    });
}

bool Extension::may_run_in(IsPrivate is_private) const
{
    return is_private == IsPrivate::No || m_private_browsing_allowed;
}

void Extension::permissions_did_change(Badge<ExtensionRegistry>)
{
    read_permission_state();
    if (!has_api_permission("theme"sv))
        ExtensionTheme::clear_themes_of(*this);
}

void Extension::read_permission_state()
{
    auto info = FFI::web_extensions_extension_info(m_extension);
    if (!has_api_permission("userScripts"sv))
        m_user_script_serial = 0;
    else if (!m_user_script_serial)
        m_user_script_serial = ++s_last_load_serial;
    m_has_side_panel_permission = info.has_side_panel_permission;
    m_uses_web_requests = info.uses_web_requests;
    m_uses_request_rules = info.uses_request_rules;
    m_uses_web_navigation = info.uses_web_navigation;
    for (auto* bootstrap_json : { &m_api_bootstrap_json, &m_private_api_bootstrap_json }) {
        FFI::web_extensions_extension_api_bootstrap(m_extension, bytes_of(BROWSER_NAME ""sv), bytes_of(BROWSER_VERSION ""sv), bytes_of(LADYBIRD_COMMIT), bootstrap_json == &m_private_api_bootstrap_json, bootstrap_json, [](void* context, FFI::FfiBytes json) {
            *static_cast<String*>(context) = string_of(json);
        });
    }
}

Extension::MenuItems Extension::menu_items(StringView context_json) const
{
    MenuItems items;
    if (m_extension) {
        FFI::web_extensions_extension_menu_items(m_extension, bytes_of(context_json), &items, [](void* context, FFI::FfiBytes json) { static_cast<MenuItems*>(context)->items_json = string_of(json); }, [](void* context, FFI::FfiBytes json) { static_cast<MenuItems*>(context)->on_shown_json = string_of(json); });
    }
    return items;
}

Optional<String> Extension::click_menu_item(StringView item_id_json, StringView context_json, URL::URL const& tab_url) const
{
    Optional<String> info;
    if (m_extension) {
        auto serialized_tab_url = tab_url.serialize();
        FFI::web_extensions_extension_menu_click(m_extension, bytes_of(item_id_json), bytes_of(context_json), bytes_of(serialized_tab_url), &info, [](void* context, FFI::FfiBytes json) {
            *static_cast<Optional<String>*>(context) = string_of(json);
        });
    }
    if (info.has_value() && m_uses_request_rules)
        ExtensionWebRequests::listeners_may_have_changed();
    return info;
}

Extension::~Extension()
{
    if (m_extension)
        FFI::web_extensions_extension_destroy(m_extension);
}

// Owns a reader of a file of an extension, which the FFI gave. Any thread may read the file, since the reader touches
// nothing but the file and the bytes it returns.
class FileReader {
    AK_MAKE_NONCOPYABLE(FileReader);

public:
    explicit FileReader(FFI::FfiFileReader* reader)
        : m_reader(reader)
    {
    }

    FileReader(FileReader&& other)
        : m_reader(exchange(other.m_reader, nullptr))
    {
    }

    FileReader& operator=(FileReader&& other)
    {
        if (this != &other) {
            destroy();
            m_reader = exchange(other.m_reader, nullptr);
        }
        return *this;
    }

    ~FileReader() { destroy(); }

    Optional<ByteBuffer> read(size_t maximum_size) const
    {
        Optional<ByteBuffer> contents;
        FFI::web_extensions_file_reader_read(m_reader, maximum_size, &contents, [](void* context, FFI::FfiBytes bytes) {
            auto data = ByteBuffer::copy(bytes.data, bytes.length);
            if (!data.is_error())
                *static_cast<Optional<ByteBuffer>*>(context) = data.release_value();
        });
        return contents;
    }

private:
    void destroy()
    {
        if (m_reader)
            FFI::web_extensions_file_reader_destroy(exchange(m_reader, nullptr));
    }

    FFI::FfiFileReader* m_reader { nullptr };
};

// A resource that the FFI found: a file to read, or contents that the browser makes. The headers lack Content-Length
// until the contents are read.
struct LocatedResource {
    Optional<FileReader> file_reader;
    ByteBuffer contents;
    Vector<HTTP::Header> response_headers;
};

static Optional<LocatedResource> locate_resource(FFI::FfiExtension const* ffi_extension, String const& content_security_policy, StringView url_path, ExtensionResourceAccess access, ExtensionResourceRequester const& requester)
{
    if (!ffi_extension)
        return {};

    // NB: A document or worker of an extension's origin asks as that extension, which web_accessible_resources may
    //     name. One of an opaque origin is of no extension, whatever its URL.
    String requester_origin;
    Optional<String> requester_extension_id;
    if (requester.origin.has_value()) {
        requester_origin = requester.origin->serialize();
        if (!requester.origin->is_opaque()) {
            if (auto origin_url = URL::Parser::basic_parse(requester_origin); origin_url.has_value()) {
                if (auto extension = Application::extension_registry().extension_for_url(*origin_url))
                    requester_extension_id = extension->id();
            }
        }
    }
    auto requester_extension_id_view = requester_extension_id.has_value() ? requester_extension_id->bytes_as_string_view() : StringView {};
    FFI::FfiResourceRequester ffi_requester {
        .origin = bytes_of(requester_origin.bytes_as_string_view()),
        .extension_id = bytes_of(requester_extension_id_view),
    };

    struct Context {
        String const& content_security_policy;
        Optional<LocatedResource> resource;
    } context { content_security_policy, {} };
    auto ffi_access = access == ExtensionResourceAccess::All ? FFI::ResourceAccess::All : FFI::ResourceAccess::WebAccessibleOnly;
    FFI::web_extensions_extension_locate_resource(ffi_extension, bytes_of(url_path), ffi_access, &ffi_requester, &context, [](void* context_pointer, FFI::FfiFileReader* file_reader, FFI::FfiBytes contents, FFI::FfiBytes relative_path) {
        auto& context = *static_cast<Context*>(context_pointer);
        LocatedResource resource;
        if (file_reader) {
            resource.file_reader = FileReader { file_reader };
        } else {
            auto data = ByteBuffer::copy(contents.data, contents.length);
            if (data.is_error())
                return;
            resource.contents = data.release_value();
        }
        auto mime_type = Core::guess_mime_type_based_on_filename(string_view_of(relative_path));
        resource.response_headers.append({ "Content-Type"sv, mime_type });
        // The extension's pages, and the workers they start, run under its Content Security Policy.
        resource.response_headers.append({ "Content-Security-Policy"sv, context.content_security_policy.to_byte_string() });
        context.resource = move(resource);
    });
    return move(context.resource);
}

static ExtensionResource resource_with_contents(Vector<HTTP::Header> response_headers, ByteBuffer contents)
{
    response_headers.insert(1, { "Content-Length"sv, ByteString::number(contents.size()) });
    return ExtensionResource { move(contents), move(response_headers) };
}

bool Extension::may_load_resource(StringView url_path, ExtensionResourceAccess access, ExtensionResourceRequester const& requester) const
{
    return locate_resource(m_extension, m_content_security_policy, url_path, access, requester).has_value();
}

// INTEROP: A load that a redirect led to, which a server or a webRequest listener of an extension can make, loads only a
//          web-accessible file that web_accessible_resources gives the origin of the URL that redirected. Naming that URL
//          can only narrow what a load gets: a load that may get every file of the extension, as its own pages may,
//          gets the web-accessible files that the origin of the URL may load in place of them, and any other load still
//          has to be allowed the file itself.
bool Extension::narrow_access_after_redirect(StringView url_path, URL::URL const& url_that_redirected, ExtensionResourceAccess& access, ExtensionResourceRequester& requester) const
{
    ExtensionResourceRequester redirecting_requester { url_that_redirected.origin() };
    if (access == ExtensionResourceAccess::All) {
        access = ExtensionResourceAccess::WebAccessibleOnly;
        requester = move(redirecting_requester);
        return true;
    }
    return may_load_resource(url_path, access, redirecting_requester);
}

void Extension::read_resource_in_background(StringView url_path, ExtensionResourceAccess access, ExtensionResourceRequester const& requester, Function<void(Optional<ExtensionResource>)> on_complete, size_t size_limit) const
{
    auto located = locate_resource(m_extension, m_content_security_policy, url_path, access, requester);
    if (!located.has_value() || !located->file_reader.has_value()) {
        Optional<ExtensionResource> resource;
        if (located.has_value() && located->contents.size() <= size_limit)
            resource = resource_with_contents(move(located->response_headers), move(located->contents));
        Core::deferred_invoke([resource = move(resource), on_complete = move(on_complete)] mutable {
            on_complete(move(resource));
        });
        return;
    }

    // NB: The Hub reads the file off its main thread, and answers on the loop that asked.
    Threading::ThreadPool::the().submit([size_limit, file_reader = located->file_reader.release_value(), response_headers = move(located->response_headers), event_loop = Core::EventLoop::current_weak(), on_complete = move(on_complete)] mutable {
        auto contents = file_reader.read(min(size_limit, maximum_resource_size));
        event_loop->deferred_invoke([contents = move(contents), response_headers = move(response_headers), on_complete = move(on_complete)] mutable {
            if (!contents.has_value()) {
                on_complete({});
                return;
            }
            on_complete(resource_with_contents(move(response_headers), contents.release_value()));
        });
    });
}

ExtensionToolbarIcons& Extension::menu_icons() const
{
    if (!m_menu_icons)
        m_menu_icons = make<ExtensionToolbarIcons>([this] { ExtensionMenus::icons_did_change(*this); }, ExtensionToolbarIcons::Use::Menu);
    return *m_menu_icons;
}

Optional<String> const& Extension::action_icon_url_path(Web::CSS::PreferredColorScheme color_scheme) const
{
    return color_scheme == Web::CSS::PreferredColorScheme::Dark ? m_dark_theme_action_icon_url_path : m_action_icon_url_path;
}

Optional<URL::URL> Extension::options_url() const
{
    if (!m_extension || !m_options_url_path.has_value())
        return {};
    // NB: The path names a file of the extension, which this checks again on the URL it makes.
    auto url = URL::Parser::basic_parse(*m_options_url_path, m_base_url);
    if (!url.has_value() || !url->origin().is_same_origin(m_base_url.origin()))
        return {};
    return url.release_value();
}

ErrorOr<URL::URL, String> Extension::popup_url(Optional<u64> tab_id, ExtensionButton button) const
{
    if (!m_extension)
        return "The extension is not loaded"_string;
    // NB: The path that the extension set names a file of the extension, which this checks again on the URL it makes.
    if (auto state = action_state(tab_id, button); state.has_value() && state->popup_is_set) {
        if (!state->popup_url_path.has_value())
            return "The extension has no popup"_string;
        auto url = URL::Parser::basic_parse(*state->popup_url_path, m_base_url);
        if (!url.has_value() || !url->origin().is_same_origin(m_base_url.origin()))
            return "The path of the extension's popup is not a path inside the extension"_string;
        return url.release_value();
    }
    struct Context {
        Optional<String> path;
        Optional<String> error;
    } context;
    auto on_path = [](void* context, FFI::FfiBytes path) { static_cast<Context*>(context)->path = string_of(path); };
    auto on_error = [](void* context, FFI::FfiBytes error) { static_cast<Context*>(context)->error = string_of(error); };
    if (!FFI::web_extensions_extension_popup_url_path(m_extension, button == ExtensionButton::PageAction, &context, on_path, on_error))
        return context.error.value_or("The extension has no popup"_string);
    // NB: The path starts with "/" and names a file of the extension, which this checks again on the URL it makes.
    auto url = URL::Parser::basic_parse(*context.path, m_base_url);
    if (!url.has_value() || !url->origin().is_same_origin(m_base_url.origin()))
        return "The path of the extension's popup is not a path inside the extension"_string;
    return url.release_value();
}

ExtensionActionAnswer Extension::handle_action_request(StringView namespace_name, StringView function_name, StringView arguments_json, ReadonlySpan<u64> tab_ids, Optional<u64> current_window)
{
    // NB: A page of the extension can still send requests after the extension is unloaded.
    if (!m_extension)
        return { .is_error = true, .value = "The extension is not loaded"_string };
    ExtensionActionAnswer answer;
    FFI::web_extensions_extension_handle_action_request(m_extension, bytes_of(namespace_name), bytes_of(function_name), bytes_of(arguments_json), tab_ids.data(), tab_ids.size(), &ExtensionTabs::window_model(), current_window.value_or(0), &answer, [](void* context, bool is_error, bool changed, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionActionAnswer*>(context);
        answer.is_error = is_error;
        answer.changed = changed;
        answer.value = string_of(string);
    });
    return answer;
}

Optional<String> Extension::action_namespace(ExtensionButton button) const
{
    if (button == ExtensionButton::PageAction)
        return has_page_action() ? Optional<String> { "pageAction"_string } : Optional<String> {};
    if (button == ExtensionButton::Sidebar)
        return {};
    Optional<String> result;
    if (m_extension) {
        FFI::web_extensions_extension_action_namespace(m_extension, &result, [](void* context, FFI::FfiBytes name) {
            *static_cast<Optional<String>*>(context) = string_of(name);
        });
    }
    return result;
}

Optional<String> Extension::uninstall_url() const
{
    Optional<String> result;
    if (m_extension) {
        FFI::web_extensions_extension_uninstall_url(m_extension, &result, [](void* context, FFI::FfiBytes url) {
            *static_cast<Optional<String>*>(context) = string_of(url);
        });
    }
    return result;
}

Optional<ExtensionActionState> Extension::toolbar_state(Optional<u64> tab_id, ExtensionButton button) const
{
    if (button != ExtensionButton::Sidebar)
        return action_state(tab_id, button);
    if (!has_sidebar())
        return {};
    if (auto panel = sidebar_state(tab_id); panel.has_value())
        return move(panel->action);
    ExtensionActionState disabled;
    disabled.title = name();
    disabled.enabled = false;
    return disabled;
}

bool Extension::has_side_panel(Optional<u64> tab_id) const
{
    return m_extension && FFI::web_extensions_extension_has_side_panel(m_extension, tab_id.has_value(), tab_id.value_or(0));
}

void Extension::register_side_panel(u64 window_id, u64 tab_id)
{
    m_side_panel_windows.set(window_id);
    m_side_panel_tabs.set(tab_id);
}

void Extension::duplicate_tab_values(u64 source, u64 destination)
{
    if (m_extension)
        FFI::web_extensions_extension_duplicate_tab_values(m_extension, source, destination);
}

void Extension::keep_session_values(u64 source, bool is_window)
{
    if (m_extension)
        FFI::web_extensions_extension_keep_session_values(m_extension, &ExtensionTabs::window_model(), source, is_window);
}

void Extension::release_session_values(u64 source, bool is_window, Optional<u64> destination)
{
    if (m_extension)
        FFI::web_extensions_extension_release_session_values(m_extension, &ExtensionTabs::window_model(), source, is_window, destination.value_or(0));
}

bool Extension::did_change_placement(FFI::FfiPlacementEvent const& event)
{
    using Kind = FFI::FfiPlacementEventKind;
    if (event.kind == Kind::WindowRemoved)
        m_side_panel_windows.remove(event.window_id);
    else if (event.kind == Kind::TabRemoved)
        m_side_panel_tabs.remove(event.tab_id);
    else if (has_side_panel_permission() && event.kind == Kind::WindowCreated)
        m_side_panel_windows.set(event.window_id);
    else if (has_side_panel_permission() && event.kind == Kind::TabCreated)
        m_side_panel_tabs.set(event.tab_id);
    return m_extension && FFI::web_extensions_extension_did_change_placement(m_extension, &event);
}

bool Extension::has_side_panel_registration(u64 window_id, Optional<u64> tab_id) const
{
    return tab_id.has_value() ? m_side_panel_tabs.contains(*tab_id) : m_side_panel_windows.contains(window_id);
}

bool Extension::opens_sidebar_on_click() const
{
    return m_extension && FFI::web_extensions_extension_opens_sidebar_on_click(m_extension);
}

Optional<ExtensionSidebarState> Extension::sidebar_state(Optional<u64> tab_id, Optional<u64> window_id) const
{
    Optional<ExtensionSidebarState> result;
    if (m_extension) {
        FFI::web_extensions_extension_sidebar_state(m_extension, &ExtensionTabs::window_model(), window_id.value_or(0), tab_id.has_value(), tab_id.value_or(0), &result, [](void* context, FFI::FfiBytes title, FFI::FfiBytes path, u64 serial, u32 width, u32 height, FFI::FfiBytes pixels) {
            ExtensionSidebarState state;
            state.path = string_of(path);
            state.action.title = string_of(title);
            state.action.icon_serial = serial;
            state.action.icon_width = width;
            state.action.icon_height = height;
            if (serial)
                state.action.icon_rgba = MUST(ByteBuffer::copy(pixels.data, pixels.length));
            *static_cast<Optional<ExtensionSidebarState>*>(context) = move(state);
        });
    }
    return result;
}

Optional<ExtensionActionState> Extension::action_state(Optional<u64> tab_id, ExtensionButton button) const
{
    if (!m_extension || button == ExtensionButton::Sidebar)
        return {};
    Optional<ExtensionActionState> result;
    FFI::web_extensions_extension_action_state(m_extension, &ExtensionTabs::window_model(), button == ExtensionButton::PageAction, tab_id.has_value(), tab_id.value_or(0), &result, [](void* context, FFI::FfiActionState const* ffi_state) {
        ExtensionActionState state;
        state.title = string_of(ffi_state->title);
        state.badge_text = string_of(ffi_state->badge_text);
        auto color_of = [](u8 const(&rgba)[4], bool is_set) -> Optional<Array<u8, 4>> {
            if (!is_set)
                return {};
            return Array<u8, 4> { rgba[0], rgba[1], rgba[2], rgba[3] };
        };
        state.badge_background_color = color_of(ffi_state->badge_background_color, ffi_state->badge_background_color_is_set);
        state.badge_text_color = color_of(ffi_state->badge_text_color, ffi_state->badge_text_color_is_set);
        state.enabled = ffi_state->enabled;
        state.opens_sidebar = ffi_state->opens_sidebar;
        if (ffi_state->popup_url_path.length > 0)
            state.popup_url_path = string_of(ffi_state->popup_url_path);
        state.popup_is_set = ffi_state->popup_is_set;
        state.icon_serial = ffi_state->icon_serial;
        state.icon_width = ffi_state->icon_width;
        state.icon_height = ffi_state->icon_height;
        if (ffi_state->icon_serial != 0)
            state.icon_rgba = MUST(ByteBuffer::copy(ffi_state->icon_rgba.data, ffi_state->icon_rgba.length));
        *static_cast<Optional<ExtensionActionState>*>(context) = move(state);
    });
    if (result.has_value() && result->opens_sidebar) {
        result->opens_sidebar = Application::the().can_toggle_extension_sidebar(*this, tab_id);
        result->enabled = result->enabled || result->opens_sidebar;
    }
    return result;
}

Vector<u64> Extension::action_tabs(ExtensionButton button) const
{
    Vector<u64> tab_ids;
    if (m_extension) {
        FFI::web_extensions_extension_action_tabs(m_extension, &ExtensionTabs::window_model(), button == ExtensionButton::PageAction, &tab_ids, [](void* context, u64 tab_id) {
            static_cast<Vector<u64>*>(context)->append(tab_id);
        });
    }
    return tab_ids;
}

bool Extension::clear_action_tab(u64 tab_id)
{
    return m_extension && FFI::web_extensions_extension_clear_action_tab(m_extension, tab_id);
}

void Extension::set_background_page(OwnPtr<ExtensionBackgroundPage> background_page)
{
    m_background_page = move(background_page);
}

void Extension::pages_process_lost()
{
    if (m_extension)
        FFI::web_extensions_extension_pages_process_lost(m_extension);
}

Optional<String> Extension::check_api_request(IsPrivate is_private, StringView namespace_name, StringView function_name, size_t arguments_length)
{
    if (is_private == IsPrivate::Yes && namespace_name == "identity"sv && function_name == "launchWebAuthFlow"sv)
        return "Identity API is disabled in incognito windows."_string;

    Optional<String> error;
    auto on_error = [](void* context, FFI::FfiBytes message) { *static_cast<Optional<String>*>(context) = string_of(message); };
    FFI::web_extensions_check_api_request(bytes_of(namespace_name), bytes_of(function_name), arguments_length, &error, on_error);
    return error;
}

bool Extension::storage_area_is_open_to_content_scripts(StringView area_name) const
{
    return m_extension && FFI::web_extensions_extension_storage_area_is_open_to_content_scripts(m_extension, bytes_of(area_name));
}

ExtensionAPIAnswer Extension::handle_api_request(Web::HTML::CrossProcessId document_id, APIRequester requester, StringView namespace_name, StringView function_name, StringView arguments_json) const
{
    // NB: A page of the extension can still send requests after the extension is unloaded.
    if (!m_extension)
        return { ExtensionAPIAnswer::Kind::Error, "The extension is not loaded"_string };
    // NB: Only the i18n API reads the languages of the system. Test results must not depend on those of the machine that
    //     runs them.
    ByteString system_languages;
    if (namespace_name == "i18n"sv && function_name == "getPreferredSystemLanguages"sv && Application::web_content_options().is_test_mode == IsTestMode::No)
        system_languages = ByteString::join(',', Application::the().platform_preferred_languages());
    StringBuilder native_messaging_directories;
    if (namespace_name == "runtime"sv && function_name == "connectNative"sv) {
        for (auto const& directory : Application::the().native_messaging_host_directories()) {
            native_messaging_directories.append(directory);
            native_messaging_directories.append('\0');
        }
    }
    ExtensionAPIAnswer answer { ExtensionAPIAnswer::Kind::Error, {} };
    FFI::web_extensions_extension_handle_api_request(m_extension, document_id.namespace_id, document_id.local_id, requester == APIRequester::ContentScript, bytes_of(namespace_name), bytes_of(function_name), bytes_of(arguments_json), bytes_of(system_languages), bytes_of(native_messaging_directories.string_view()), &answer, [](void* context, FFI::FfiAnswerKind kind, u64 port_id, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionAPIAnswer*>(context);
        switch (kind) {
        case FFI::FfiAnswerKind::Result:
            answer.kind = ExtensionAPIAnswer::Kind::Result;
            break;
        case FFI::FfiAnswerKind::Error:
            answer.kind = ExtensionAPIAnswer::Kind::Error;
            break;
        case FFI::FfiAnswerKind::DeliverMessage:
            answer.kind = ExtensionAPIAnswer::Kind::DeliverMessage;
            break;
        case FFI::FfiAnswerKind::StorageChanged:
            answer.kind = ExtensionAPIAnswer::Kind::StorageChanged;
            break;
        case FFI::FfiAnswerKind::Connect:
            answer.kind = ExtensionAPIAnswer::Kind::Connect;
            break;
        case FFI::FfiAnswerKind::PostPortMessage:
            answer.kind = ExtensionAPIAnswer::Kind::PostPortMessage;
            break;
        case FFI::FfiAnswerKind::DisconnectPort:
            answer.kind = ExtensionAPIAnswer::Kind::DisconnectPort;
            break;
        case FFI::FfiAnswerKind::Reload:
            answer.kind = ExtensionAPIAnswer::Kind::Reload;
            break;
        case FFI::FfiAnswerKind::ResolveHost:
            answer.kind = ExtensionAPIAnswer::Kind::ResolveHost;
            break;
        case FFI::FfiAnswerKind::DetectLanguage:
            answer.kind = ExtensionAPIAnswer::Kind::DetectLanguage;
            break;
        case FFI::FfiAnswerKind::Omnibox:
            answer.kind = ExtensionAPIAnswer::Kind::Omnibox;
            break;
        case FFI::FfiAnswerKind::RemoveBrowsingData:
            answer.kind = ExtensionAPIAnswer::Kind::RemoveBrowsingData;
            break;
        case FFI::FfiAnswerKind::Notification:
            answer.kind = ExtensionAPIAnswer::Kind::Notification;
            break;
        case FFI::FfiAnswerKind::LaunchWebAuthFlow:
            answer.kind = ExtensionAPIAnswer::Kind::LaunchWebAuthFlow;
            break;
        case FFI::FfiAnswerKind::RequestPermissions:
            answer.kind = ExtensionAPIAnswer::Kind::RequestPermissions;
            break;
        case FFI::FfiAnswerKind::RemovePermissions:
            answer.kind = ExtensionAPIAnswer::Kind::RemovePermissions;
            break;
        case FFI::FfiAnswerKind::ConnectNative:
            answer.kind = ExtensionAPIAnswer::Kind::ConnectNative;
            break;
        }
        answer.port_id = port_id;
        answer.value = string_of(string);
    });
    return answer;
}

ExtensionAPIAnswer Extension::dns_record(StringView arguments_json, ReadonlySpan<ByteString> addresses, StringView canonical_name) const
{
    if (!m_extension)
        return { ExtensionAPIAnswer::Kind::Error, "The extension is not loaded"_string };
    ExtensionAPIAnswer answer { ExtensionAPIAnswer::Kind::Error, {} };
    auto lines = ByteString::join('\n', addresses);
    FFI::web_extensions_extension_dns_record(m_extension, bytes_of(arguments_json), bytes_of(lines), bytes_of(canonical_name), &answer, [](void* context, bool is_error, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionAPIAnswer*>(context);
        answer.kind = is_error ? ExtensionAPIAnswer::Kind::Error : ExtensionAPIAnswer::Kind::Result;
        answer.value = string_of(string);
    });
    return answer;
}

// The serialized site of the URL, as the cookie jar partitions by it.
static void partition_site_of(FFI::FfiBytes url_bytes, void* context, void (*on_site)(void*, FFI::FfiBytes))
{
    auto url = URL::Parser::basic_parse(string_of(url_bytes));
    if (!url.has_value())
        return;
    auto site = URL::Site::serialize_for_partitioning(url->origin());
    if (!site.has_value())
        return;
    auto utf8 = site->to_utf8();
    on_site(context, bytes_of(utf8));
}

// Whether the cookie jar counts a connection to the URL as secure.
static bool cookie_jar_counts_as_secure(FFI::FfiBytes url_bytes)
{
    auto url = URL::Parser::basic_parse(string_of(url_bytes));
    return url.has_value() && HTTP::Cookie::denotes_secure_connection(*url);
}

// Whether the cookie jar gives the host the cookies of the domain that are not host-only.
static bool cookie_jar_domain_matches(FFI::FfiBytes host, FFI::FfiBytes domain)
{
    return HTTP::Cookie::domain_matches(string_of(host), string_of(domain));
}

ExtensionCookiesAnswer Extension::handle_cookies_request(StringView function_name, StringView arguments_json, StringView cookies_json, ReadonlySpan<u64> tab_ids, Optional<ReadonlySpan<u64>> private_tab_ids, IsPrivate caller) const
{
    // NB: A page of the extension can still send requests after the extension is unloaded.
    if (!m_extension)
        return { .kind = ExtensionCookiesAnswer::Kind::Error, .value = "The extension is not loaded"_string, .cookie_json = {} };
    ExtensionCookiesAnswer answer;
    auto open_private_tab_ids = private_tab_ids.value_or({});
    FFI::web_extensions_extension_cookies_request(m_extension, bytes_of(function_name), bytes_of(arguments_json), bytes_of(cookies_json), tab_ids.data(), tab_ids.size(), private_tab_ids.has_value(), open_private_tab_ids.data(), open_private_tab_ids.size(), caller == IsPrivate::Yes, partition_site_of, cookie_jar_counts_as_secure, cookie_jar_domain_matches, &answer, [](void* context, FFI::FfiCookiesAnswerKind kind, FFI::FfiBytes value, FFI::FfiBytes cookie) {
        auto& answer = *static_cast<ExtensionCookiesAnswer*>(context);
        switch (kind) {
        case FFI::FfiCookiesAnswerKind::Result:
            answer.kind = ExtensionCookiesAnswer::Kind::Result;
            break;
        case FFI::FfiCookiesAnswerKind::Error:
            answer.kind = ExtensionCookiesAnswer::Kind::Error;
            break;
        case FFI::FfiCookiesAnswerKind::Set:
            answer.kind = ExtensionCookiesAnswer::Kind::Set;
            break;
        case FFI::FfiCookiesAnswerKind::Remove:
            answer.kind = ExtensionCookiesAnswer::Kind::Remove;
            break;
        }
        answer.value = string_of(value);
        answer.cookie_json = string_of(cookie);
    });
    return answer;
}

ExtensionAPIAnswer Extension::cookies_set_result(StringView cookie_json, StringView stored_cookie_json) const
{
    if (!m_extension)
        return { ExtensionAPIAnswer::Kind::Error, "The extension is not loaded"_string };
    ExtensionAPIAnswer answer { ExtensionAPIAnswer::Kind::Error, {} };
    FFI::web_extensions_extension_cookies_set_result(m_extension, bytes_of(cookie_json), bytes_of(stored_cookie_json), cookie_jar_counts_as_secure, cookie_jar_domain_matches, &answer, [](void* context, bool is_error, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionAPIAnswer*>(context);
        answer.kind = is_error ? ExtensionAPIAnswer::Kind::Error : ExtensionAPIAnswer::Kind::Result;
        answer.value = string_of(string);
    });
    return answer;
}

ExtensionDownloadsAnswer Extension::handle_downloads_request(StringView function_name, StringView arguments_json, Function<bool(StringView path)> const& exists) const
{
    if (!m_extension)
        return { .kind = ExtensionDownloadsAnswer::Kind::Error, .value = "The extension is not loaded"_string, .save_as = false };
    struct Context {
        ExtensionDownloadsAnswer answer;
        Function<bool(StringView)> const& exists;
    } context { {}, exists };
    FFI::web_extensions_extension_downloads_request(
        m_extension, bytes_of(function_name), bytes_of(arguments_json), &context,
        [](void* context, FFI::FfiBytes path) {
            return static_cast<Context*>(context)->exists(string_of(path));
        },
        [](void* context, FFI::FfiDownloadsAnswerKind kind, FFI::FfiBytes value, bool save_as) {
            auto& answer = static_cast<Context*>(context)->answer;
            switch (kind) {
            case FFI::FfiDownloadsAnswerKind::Result:
                answer.kind = ExtensionDownloadsAnswer::Kind::Result;
                break;
            case FFI::FfiDownloadsAnswerKind::Error:
                answer.kind = ExtensionDownloadsAnswer::Kind::Error;
                break;
            case FFI::FfiDownloadsAnswerKind::Start:
                answer.kind = ExtensionDownloadsAnswer::Kind::Start;
                break;
            case FFI::FfiDownloadsAnswerKind::Pause:
                answer.kind = ExtensionDownloadsAnswer::Kind::Pause;
                break;
            case FFI::FfiDownloadsAnswerKind::Resume:
                answer.kind = ExtensionDownloadsAnswer::Kind::Resume;
                break;
            case FFI::FfiDownloadsAnswerKind::Cancel:
                answer.kind = ExtensionDownloadsAnswer::Kind::Cancel;
                break;
            case FFI::FfiDownloadsAnswerKind::Erase:
                answer.kind = ExtensionDownloadsAnswer::Kind::Erase;
                break;
            }
            answer.value = string_of(value);
            answer.save_as = save_as;
        });
    return move(context.answer);
}

static i64 ffi_total_size(Optional<u64> total_size)
{
    return total_size.has_value() && *total_size <= static_cast<u64>(NumericLimits<i64>::max()) ? static_cast<i64>(*total_size) : -1;
}

Optional<String> Extension::download_created(u64 id, StringView url, StringView path, StringView mime_type, Optional<u64> total_size, Optional<u64> private_session_id, Vector<u64>& evicted_ids) const
{
    if (!m_extension)
        return {};
    struct Context {
        Optional<String> json;
        Vector<u64>& evicted_ids;
    } context { {}, evicted_ids };
    FFI::web_extensions_extension_downloads_created(
        m_extension, id, bytes_of(url), bytes_of(path), bytes_of(mime_type), ffi_total_size(total_size), private_session_id.value_or(0), &context,
        [](void* context, FFI::FfiBytes string) {
            static_cast<Context*>(context)->json = string_of(string);
        },
        [](void* context, u64 evicted_id) {
            static_cast<Context*>(context)->evicted_ids.append(evicted_id);
        });
    return move(context.json);
}

Optional<String> Extension::download_changed(u64 id, DownloadState state, StringView error, StringView path, StringView mime_type, StringView redirected_url, u64 received_size, Optional<u64> total_size) const
{
    if (!m_extension)
        return {};
    auto ffi_state = [&] {
        switch (state) {
        case DownloadState::InProgress:
            return FFI::FfiDownloadState::InProgress;
        case DownloadState::Paused:
            return FFI::FfiDownloadState::Paused;
        case DownloadState::Interrupted:
            return FFI::FfiDownloadState::Interrupted;
        case DownloadState::Complete:
            break;
        }
        return FFI::FfiDownloadState::Complete;
    }();
    Optional<String> json;
    FFI::web_extensions_extension_downloads_changed(m_extension, id, ffi_state, bytes_of(error), bytes_of(path), bytes_of(mime_type), bytes_of(redirected_url), received_size, ffi_total_size(total_size), &json, [](void* context, FFI::FfiBytes string) {
        *static_cast<Optional<String>*>(context) = string_of(string);
    });
    return json;
}

Vector<u64> Extension::forget_private_downloads(u64 private_session_id) const
{
    Vector<u64> ids;
    if (m_extension) {
        FFI::web_extensions_extension_downloads_forget_private(m_extension, private_session_id, &ids, [](void* context, u64 id) {
            static_cast<Vector<u64>*>(context)->append(id);
        });
    }
    return ids;
}

bool Extension::download_erased(u64 id) const
{
    return m_extension && FFI::web_extensions_extension_downloads_erase(m_extension, id);
}

bool Extension::download_save_as_ended() const
{
    return m_extension && FFI::web_extensions_extension_downloads_save_as_ended(m_extension);
}

bool Extension::has_cookie_access() const
{
    return m_extension && FFI::web_extensions_extension_has_cookie_access(m_extension);
}

u64 Extension::manifest_version() const
{
    return m_extension ? FFI::web_extensions_extension_manifest_version(m_extension) : 0;
}

bool Extension::has_api_permission(StringView name) const
{
    return m_extension && FFI::web_extensions_extension_has_api_permission(m_extension, bytes_of(name));
}

ErrorOr<ExtensionHistorySearch, String> Extension::history_search(StringView arguments_json) const
{
    if (!m_extension)
        return "The extension is not loaded"_string;
    struct Context {
        Optional<ExtensionHistorySearch> search;
        String error;
    } context;
    auto now = UnixDateTime::now().milliseconds_since_epoch();
    FFI::web_extensions_extension_history_search(
        m_extension, bytes_of(arguments_json), now, &context,
        [](void* context, FFI::FfiBytes text, i64 start_time, i64 end_time, u32 max_results) {
            static_cast<Context*>(context)->search = ExtensionHistorySearch {
                .text = string_of(text),
                .visited_since_in_milliseconds = start_time,
                .visited_until_in_milliseconds = end_time,
                .max_results = max_results,
            };
        },
        [](void* context, FFI::FfiBytes error) { static_cast<Context*>(context)->error = string_of(error); });
    if (!context.search.has_value())
        return context.error;
    return context.search.release_value();
}

static HistoryVisitTransition history_transition(FFI::HistoryTransition transition)
{
    switch (transition) {
    case FFI::HistoryTransition::Omnibox:
        return HistoryVisitTransition::Omnibox;
    case FFI::HistoryTransition::Link:
        return HistoryVisitTransition::Link;
    case FFI::HistoryTransition::Reload:
        return HistoryVisitTransition::Reload;
    case FFI::HistoryTransition::Other:
        return HistoryVisitTransition::Other;
    }
    VERIFY_NOT_REACHED();
}

ErrorOr<ExtensionHistoryVisit, String> Extension::history_visit(StringView arguments_json) const
{
    if (!m_extension)
        return "The extension is not loaded"_string;
    struct Context {
        Optional<ExtensionHistoryVisit> visit;
        String error;
    } context;
    FFI::web_extensions_extension_history_visit(
        m_extension, bytes_of(arguments_json), UnixDateTime::now().milliseconds_since_epoch(), &context,
        [](void* context, FFI::FfiBytes url_bytes, FFI::FfiBytes title, i64 time, FFI::HistoryTransition transition) {
            auto url = URL::Parser::basic_parse(string_view_of(url_bytes));
            if (!url.has_value() || !normalize_url_for_history(*url).has_value()) {
                static_cast<Context*>(context)->error = "Invalid URL for history"_string;
                return;
            }
            static_cast<Context*>(context)->visit = ExtensionHistoryVisit {
                .url = url.release_value(),
                .title = title.length ? Optional<String> { string_of(title) } : OptionalNone {},
                .time_in_milliseconds = time,
                .transition = history_transition(transition),
            };
        },
        [](void* context, FFI::FfiBytes error) { static_cast<Context*>(context)->error = string_of(error); });
    if (!context.visit.has_value())
        return context.error;
    return context.visit.release_value();
}

String Extension::history_search_result(StringView pages_json, u32 max_results)
{
    String result;
    FFI::web_extensions_history_search_result(bytes_of(pages_json), max_results, &result, [](void* context, FFI::FfiBytes json) {
        *static_cast<String*>(context) = string_of(json);
    });
    return result;
}

Optional<String> Extension::history_visited_event(StringView page_json)
{
    Optional<String> arguments;
    FFI::web_extensions_history_visited_event(bytes_of(page_json), &arguments, [](void* context, FFI::FfiBytes json) {
        *static_cast<Optional<String>*>(context) = string_of(json);
    });
    return arguments;
}

String Extension::history_title_changed_event(StringView url, StringView title)
{
    String arguments;
    FFI::web_extensions_history_title_changed_event(bytes_of(url), bytes_of(title), &arguments, [](void* context, FFI::FfiBytes json) {
        *static_cast<String*>(context) = string_of(json);
    });
    return arguments;
}

String Extension::history_visit_removed_event(bool all_history, StringView urls_json)
{
    String arguments;
    FFI::web_extensions_history_visit_removed_event(all_history, bytes_of(urls_json), &arguments, [](void* context, FFI::FfiBytes json) {
        *static_cast<String*>(context) = string_of(json);
    });
    return arguments;
}

void Extension::for_each_bookmark_event(StringView change_json, Function<void(StringView name, String const& arguments)> const& callback)
{
    FFI::web_extensions_bookmark_events(bytes_of(change_json), const_cast<Function<void(StringView, String const&)>*>(&callback), [](void* context, FFI::FfiBytes name, FFI::FfiBytes arguments) {
        (*static_cast<Function<void(StringView, String const&)>*>(context))(StringView { name.data, name.length }, string_of(arguments));
    });
}

ErrorOr<Optional<String>, String> Extension::bookmarks_request(StringView function_name, StringView arguments_json) const
{
    if (!m_extension)
        return "The extension is not loaded"_string;
    struct Context {
        Optional<String> edit;
        Optional<String> error;
    } context;
    FFI::web_extensions_extension_bookmarks_request(
        m_extension, bytes_of(function_name), bytes_of(arguments_json), &context,
        [](void* context, FFI::FfiBytes edit) { static_cast<Context*>(context)->edit = string_of(edit); },
        [](void* context, FFI::FfiBytes error) { static_cast<Context*>(context)->error = string_of(error); });
    if (context.error.has_value())
        return context.error.release_value();
    return move(context.edit);
}

ExtensionAPIAnswer Extension::bookmarks_result(StringView function_name, StringView arguments_json, StringView items_json)
{
    ExtensionAPIAnswer answer { ExtensionAPIAnswer::Kind::Error, {} };
    FFI::web_extensions_bookmarks_result(bytes_of(function_name), bytes_of(arguments_json), bytes_of(items_json), &answer, [](void* context, bool is_error, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionAPIAnswer*>(context);
        answer.kind = is_error ? ExtensionAPIAnswer::Kind::Error : ExtensionAPIAnswer::Kind::Result;
        answer.value = string_of(string);
    });
    return answer;
}

ErrorOr<Extension::SessionsRequest, String> Extension::sessions_request(StringView function_name, StringView arguments_json) const
{
    if (!m_extension)
        return "The extension is not loaded"_string;
    struct Context {
        Optional<SessionsRequest> request;
        String error;
    } context;
    FFI::web_extensions_extension_sessions_request(
        m_extension, bytes_of(function_name), bytes_of(arguments_json), &context,
        [](void* context, u64 max_results) {
            static_cast<Context*>(context)->request.emplace(GetRecentlyClosed { max_results });
        },
        [](void* context, u64 closed_session_id, bool has_closed_session_id) {
            static_cast<Context*>(context)->request.emplace(RestoreClosedSession { has_closed_session_id ? Optional<u64> { closed_session_id } : OptionalNone {} });
        },
        [](void* context, i64 window_id, u64 closed_session_id, bool is_window) {
            static_cast<Context*>(context)->request.emplace(ForgetClosedSession { window_id, closed_session_id, is_window });
        },
        [](void* context, FFI::FfiBytes error) { static_cast<Context*>(context)->error = string_of(error); });
    if (!context.request.has_value())
        return context.error;
    return context.request.release_value();
}

ExtensionAPIAnswer Extension::sessions_recently_closed_result(StringView closed_sessions_json, u64 max_results)
{
    ExtensionAPIAnswer answer { ExtensionAPIAnswer::Kind::Error, "The extension is not loaded"_string };
    if (!m_extension)
        return answer;
    FFI::web_extensions_extension_sessions_recently_closed_result(m_extension, &ExtensionTabs::window_model(), bytes_of(closed_sessions_json), max_results, &answer, [](void* context, bool is_error, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionAPIAnswer*>(context);
        answer.kind = is_error ? ExtensionAPIAnswer::Kind::Error : ExtensionAPIAnswer::Kind::Result;
        answer.value = string_of(string);
    });
    return answer;
}

Optional<String> Extension::setting_change_event(StringView setting) const
{
    Optional<String> arguments;
    if (m_extension) {
        FFI::web_extensions_extension_setting_change_event(m_extension, bytes_of(setting), &arguments, [](void* context, FFI::FfiBytes json) {
            *static_cast<Optional<String>*>(context) = string_of(json);
        });
    }
    return arguments;
}

Optional<String> Extension::cookie_changed_event(StringView cookie_json, bool removed, StringView cause) const
{
    Optional<String> arguments;
    if (m_extension) {
        FFI::web_extensions_extension_cookie_changed(m_extension, bytes_of(cookie_json), removed, bytes_of(cause), cookie_jar_counts_as_secure, cookie_jar_domain_matches, &arguments, [](void* context, FFI::FfiBytes json) {
            *static_cast<Optional<String>*>(context) = string_of(json);
        });
    }
    return arguments;
}

bool Extension::has_web_request_listeners(StringView event_name) const
{
    return m_extension && FFI::web_extensions_extension_has_web_request_listeners(m_extension, bytes_of(event_name));
}

bool Extension::may_filter_response(URL::URL const& url, StringView resource_type, Optional<URL::URL> const& document_url) const
{
    auto serialized_url = url.serialize();
    auto serialized_document_url = document_url.has_value() ? document_url->serialize().to_byte_string() : ByteString {};
    return m_extension && FFI::web_extensions_extension_may_filter_response(m_extension, bytes_of(serialized_url.bytes_as_string_view()), bytes_of(resource_type), bytes_of(serialized_document_url));
}

bool Extension::web_request_may_block(StringView event_name, URL::URL const& url, StringView resource_type, Optional<URL::URL> const& document_url) const
{
    auto serialized_url = url.serialize();
    auto serialized_document_url = document_url.has_value() ? document_url->serialize().to_byte_string() : ByteString {};
    return m_extension && FFI::web_extensions_extension_web_request_may_block(m_extension, bytes_of(event_name), bytes_of(serialized_url.bytes_as_string_view()), bytes_of(resource_type), bytes_of(serialized_document_url));
}

bool Extension::has_host_permission(URL::URL const& url) const
{
    auto serialized_url = url.serialize();
    return m_extension && FFI::web_extensions_extension_has_host_permission(m_extension, bytes_of(serialized_url.bytes_as_string_view()));
}

bool Extension::may_capture_tab(ViewImplementation const& tab, bool visible_only) const
{
    if (!m_extension || !may_run_in(tab.is_private()) || tab.is_discarded())
        return false;
    auto url = tab.url().serialize();
    return FFI::web_extensions_extension_may_capture_tab(m_extension, tab.view_id(), bytes_of(url.bytes_as_string_view()), visible_only);
}

bool Extension::web_request_holds_at_start(StringView event_name, URL::URL const& url, StringView resource_type, IsPrivate is_private) const
{
    auto serialized_url = url.serialize();
    return m_extension && FFI::web_extensions_extension_web_request_holds_at_start(m_extension, bytes_of(event_name), bytes_of(serialized_url.bytes_as_string_view()), bytes_of(resource_type), is_private == IsPrivate::Yes);
}

bool Extension::awaits_proxy_listeners() const
{
    // NB: The listeners of an extension that failed to start stay, but it no longer needs its requests to start.
    if (m_background_page && m_background_page->start_has_failed())
        return false;
    return m_extension && FFI::web_extensions_extension_awaits_proxy_listeners(m_extension);
}

bool Extension::clear_primed_web_request_listeners(KeepThoseOfProxies keep_those_of_proxies)
{
    return m_extension && FFI::web_extensions_extension_clear_primed_web_request_listeners(m_extension, keep_those_of_proxies == KeepThoseOfProxies::Yes);
}

Vector<String> Extension::web_request_url_patterns() const
{
    Vector<String> patterns;
    if (!m_extension)
        return patterns;
    auto on_pattern = [](void* patterns, FFI::FfiBytes pattern) { static_cast<Vector<String>*>(patterns)->append(string_of(pattern)); };
    FFI::web_extensions_extension_web_request_url_patterns(m_extension, &patterns, on_pattern);
    return patterns;
}

Vector<String> Extension::web_request_body_url_patterns() const
{
    Vector<String> patterns;
    if (!m_extension)
        return patterns;
    auto on_pattern = [](void* patterns, FFI::FfiBytes pattern) { static_cast<Vector<String>*>(patterns)->append(string_of(pattern)); };
    FFI::web_extensions_extension_web_request_body_url_patterns(m_extension, &patterns, on_pattern);
    return patterns;
}

Vector<String> Extension::proxy_url_patterns() const
{
    Vector<String> patterns;
    if (!m_extension)
        return patterns;
    auto on_pattern = [](void* patterns, FFI::FfiBytes pattern) { static_cast<Vector<String>*>(patterns)->append(string_of(pattern)); };
    FFI::web_extensions_extension_proxy_url_patterns(m_extension, &patterns, on_pattern);
    return patterns;
}

static HTTP::Proxy to_proxy(FFI::FfiProxyInfo const& info)
{
    auto type = [&] {
        switch (info.proxy_type) {
        case FFI::FfiProxyType::Http:
            return HTTP::Proxy::Type::HTTP;
        case FFI::FfiProxyType::Https:
            return HTTP::Proxy::Type::HTTPS;
        case FFI::FfiProxyType::Socks4:
            return HTTP::Proxy::Type::SOCKS4;
        case FFI::FfiProxyType::Socks4a:
            return HTTP::Proxy::Type::SOCKS4A;
        case FFI::FfiProxyType::Socks5:
            return HTTP::Proxy::Type::SOCKS5;
        case FFI::FfiProxyType::Socks5Hostname:
            return HTTP::Proxy::Type::SOCKS5Hostname;
        }
        VERIFY_NOT_REACHED();
    }();
    return { type, string_view_of(info.host), info.port, string_view_of(info.userinfo) };
}

Vector<Requests::ProxyChoice> Extension::parse_proxy_answers(StringView json, Function<void(String)> on_error)
{
    struct Context {
        Function<void(String)> on_error;
        Requests::ProxyChoice choice {};
        Vector<Requests::ProxyChoice> choices {};
    } context { move(on_error) };
    FFI::web_extensions_parse_proxy_answers(
        bytes_of(json), &context,
        [](void* context, FFI::FfiProxyInfo const* info) {
            Requests::ChosenProxy proxy;
            proxy.proxy = to_proxy(*info);
            if (info->has_authorization_header)
                proxy.authorization_header = ByteString { string_view_of(info->authorization_header) };
            if (info->has_connection_isolation_key)
                proxy.connection_isolation_key = ByteString { string_view_of(info->connection_isolation_key) };
            static_cast<Context*>(context)->choice.proxies.append(move(proxy));
        },
        [](void* context, FFI::FfiProxyFallback fallback) {
            auto& answers = *static_cast<Context*>(context);
            auto choice = exchange(answers.choice, {});
            choice.ends_with_direct_connection = fallback == FFI::FfiProxyFallback::Direct;
            choice.falls_back_to_direct_connection = fallback == FFI::FfiProxyFallback::DefaultProxyOrDirect;
            answers.choices.append(move(choice));
        },
        [](void* context, FFI::FfiBytes error) { static_cast<Context*>(context)->on_error(string_of(error)); });
    return move(context.choices);
}

Optional<HTTP::ProxyConfiguration> Extension::proxy_configuration_set_by_extension()
{
    struct Context {
        Optional<HTTP::Proxy> http_proxy;
        Optional<HTTP::Proxy> https_proxy;
        Vector<ByteString> no_proxy;
    } context;
    auto is_set = FFI::web_extensions_proxy_configuration(
        &context,
        [](void* context, bool is_for_https, FFI::FfiProxyInfo const* info) {
            auto& proxies = *static_cast<Context*>(context);
            (is_for_https ? proxies.https_proxy : proxies.http_proxy) = to_proxy(*info);
        },
        [](void* context, FFI::FfiBytes entry) { static_cast<Context*>(context)->no_proxy.append(string_view_of(entry)); });
    if (!is_set)
        return {};
    return HTTP::ProxyConfiguration { move(context.http_proxy), move(context.https_proxy), move(context.no_proxy) };
}

bool Extension::keeps_state_of_documents() const
{
    return m_extension && FFI::web_extensions_extension_keeps_state_of_documents(m_extension);
}

void Extension::retain_documents(ReadonlySpan<Web::HTML::CrossProcessId> documents)
{
    if (!m_extension)
        return;
    Vector<u64> document_ids;
    document_ids.ensure_capacity(documents.size() * 2);
    for (auto const& document : documents) {
        document_ids.unchecked_append(document.namespace_id);
        document_ids.unchecked_append(document.local_id);
    }
    FFI::web_extensions_extension_retain_documents(m_extension, document_ids.data(), documents.size());
}

static i64 window_id_of(ExtensionWebRequest const& request)
{
    auto tab = request.tab_id.has_value() ? ViewImplementation::find_view_by_id(*request.tab_id) : Optional<ViewImplementation&> {};
    auto window_id = tab.has_value() ? ExtensionTabs::window_id_of(*tab) : Optional<u64> {};
    return window_id.has_value() ? static_cast<i64>(*window_id) : -1;
}

bool Extension::has_web_request_recipients(StringView event_name, ExtensionWebRequest const& request) const
{
    if (!has_web_request_listeners(event_name))
        return false;
    auto url = request.url.serialize().to_byte_string();
    auto document_url = request.document_url.has_value() ? request.document_url->serialize().to_byte_string() : ByteString {};
    auto tab_id = request.tab_id.has_value() ? static_cast<i64>(*request.tab_id) : -1;
    return FFI::web_extensions_extension_has_web_request_recipients(m_extension, bytes_of(event_name), bytes_of(url), bytes_of(request.resource_type), bytes_of(document_url), tab_id, window_id_of(request), request.is_private);
}

bool Extension::for_each_web_request_recipient(StringView event_name, ExtensionWebRequest const& request, ReadonlySpan<Web::HTML::CrossProcessId> documents, Function<void(Web::HTML::CrossProcessId, bool blocking, String arguments_json)> const& callback)
{
    // NB: An extension that is unloaded has no listeners.
    if (!m_extension)
        return false;
    Vector<u64> document_ids;
    document_ids.ensure_capacity(documents.size() * 2);
    for (auto const& document : documents) {
        document_ids.unchecked_append(document.namespace_id);
        document_ids.unchecked_append(document.local_id);
    }
    auto url = request.url.serialize().to_byte_string();
    auto document_url = request.document_url.has_value() ? request.document_url->serialize().to_byte_string() : ByteString {};
    auto parent_document_url = request.parent_document_url.has_value() ? request.parent_document_url->serialize().to_byte_string() : ByteString {};
    auto redirect_url = request.redirect_url.has_value() ? request.redirect_url->serialize().to_byte_string() : ByteString {};
    auto headers_of = [](Vector<HTTP::Header> const& headers) {
        Vector<FFI::FfiHeader> ffi_headers;
        ffi_headers.ensure_capacity(headers.size());
        for (auto const& header : headers)
            ffi_headers.unchecked_append({ .name = bytes_of(header.name), .value = bytes_of(header.value) });
        return ffi_headers;
    };
    auto request_headers = headers_of(request.request_headers);
    auto response_headers = headers_of(request.response_headers);
    auto challenge_headers = headers_of(request.challenge_headers.value_or({}));
    Vector<FFI::FfiBytes> request_body_form_data;
    if (request.request_body.has_value() && request.request_body->form_data.has_value()) {
        request_body_form_data.ensure_capacity(request.request_body->form_data->size());
        for (auto const& part : *request.request_body->form_data)
            request_body_form_data.unchecked_append(bytes_of(part));
    }
    auto const* request_body_bytes = request.request_body.has_value() && request.request_body->bytes.has_value() ? &*request.request_body->bytes : nullptr;
    auto request_body_error = request.request_body.has_value() ? request.request_body->error.value_or({}) : ByteString {};
    FFI::FfiWebRequest ffi_request {
        .web_request_id = request.id,
        .url = bytes_of(url),
        .method = bytes_of(request.method),
        .resource_type = bytes_of(request.resource_type),
        .document_url = bytes_of(document_url),
        .parent_document_url = bytes_of(parent_document_url),
        .request_headers = request_headers.data(),
        .request_header_count = request_headers.size(),
        .status_code = request.status_code.value_or(0),
        .status_line = bytes_of(request.status_line),
        .ip = bytes_of(request.ip),
        .response_headers = response_headers.data(),
        .response_header_count = response_headers.size(),
        .has_challenge_headers = request.challenge_headers.has_value(),
        .challenge_headers = challenge_headers.data(),
        .challenge_header_count = challenge_headers.size(),
        .from_cache = request.from_cache,
        .tab_id = request.tab_id.has_value() ? static_cast<i64>(*request.tab_id) : -1,
        .window_id = window_id_of(request),
        .redirect_url = bytes_of(redirect_url),
        .error = bytes_of(request.error),
        .frame_id = static_cast<i64>(request.frame_id),
        .parent_frame_id = request.parent_frame_id,
        .has_request_body_form_data = request.request_body.has_value() && request.request_body->form_data.has_value(),
        .request_body_form_data = request_body_form_data.data(),
        .request_body_form_data_count = request_body_form_data.size(),
        .has_request_body_bytes = request_body_bytes != nullptr,
        .request_body_bytes = request_body_bytes ? bytes_of(StringView { request_body_bytes->bytes() }) : FFI::FfiBytes {},
        .request_body_size = request.request_body.has_value() ? request.request_body->size : 0,
        .request_body_error = bytes_of(request_body_error),
        .incognito = request.is_private,
    };
    return FFI::web_extensions_extension_web_request_recipients(m_extension, bytes_of(event_name), &ffi_request, document_ids.data(), documents.size(), const_cast<void*>(static_cast<void const*>(&callback)), [](void* context, u64 namespace_id, u64 local_id, bool blocking, FFI::FfiBytes arguments_json) {
        auto const& callback = *static_cast<Function<void(Web::HTML::CrossProcessId, bool, String)> const*>(context);
        callback({ .namespace_id = namespace_id, .local_id = local_id }, blocking, string_of(arguments_json));
    });
}

bool Extension::holds_parser_start(URL::URL const& url, Optional<URL::URL> const& principal_url, u64 tab_id, ReadonlySpan<Web::HTML::CrossProcessId> documents)
{
    if (!m_extension)
        return false;
    Vector<u64> document_ids;
    document_ids.ensure_capacity(documents.size() * 2);
    for (auto const& document : documents) {
        document_ids.unchecked_append(document.namespace_id);
        document_ids.unchecked_append(document.local_id);
    }
    auto serialized_url = url.serialize();
    auto serialized_principal_url = principal_url.has_value() ? principal_url->serialize() : String {};
    return FFI::web_extensions_extension_holds_parser_start(m_extension, bytes_of(serialized_url.bytes_as_string_view()), bytes_of(serialized_principal_url.bytes_as_string_view()), tab_id, document_ids.data(), documents.size());
}

void Extension::for_each_web_navigation_recipient(StringView event_name, ExtensionNavigation const& navigation, ReadonlySpan<Web::HTML::CrossProcessId> documents, Function<void(Web::HTML::CrossProcessId, String)> const& callback)
{
    if (!m_extension)
        return;
    Vector<u64> document_ids;
    document_ids.ensure_capacity(documents.size() * 2);
    for (auto const& document : documents) {
        document_ids.unchecked_append(document.namespace_id);
        document_ids.unchecked_append(document.local_id);
    }
    auto url = navigation.url.serialize().to_byte_string();
    FFI::FfiNavigation ffi_navigation {
        .tab_id = navigation.tab_id,
        .frame_id = navigation.frame_id,
        .parent_frame_id = navigation.parent_frame_id.has_value() ? static_cast<i64>(*navigation.parent_frame_id) : -1,
        .document_id = bytes_of(navigation.document_id),
        .parent_document_id = bytes_of(navigation.parent_document_id),
        .url = bytes_of(url),
        .transition_type = bytes_of(navigation.transition_type),
        .is_forward_back = navigation.is_forward_back,
        .is_server_redirect = navigation.is_server_redirect,
        .error = bytes_of(navigation.error),
        .source_tab_id = navigation.source_tab_id.has_value() ? static_cast<i64>(*navigation.source_tab_id) : -1,
        .source_frame_id = navigation.source_frame_id,
    };
    FFI::web_extensions_extension_web_navigation_recipients(m_extension, bytes_of(event_name), &ffi_navigation, document_ids.data(), documents.size(), const_cast<void*>(static_cast<void const*>(&callback)), [](void* context, u64 namespace_id, u64 local_id, FFI::FfiBytes arguments_json) {
        auto const& callback = *static_cast<Function<void(Web::HTML::CrossProcessId, String)> const*>(context);
        callback({ .namespace_id = namespace_id, .local_id = local_id }, string_of(arguments_json));
    });
}

ExtensionAPIAnswer Extension::handle_web_navigation_frames_request(StringView function_name, StringView arguments_json, ReadonlySpan<ExtensionFrame> frames) const
{
    if (!m_extension)
        return { ExtensionAPIAnswer::Kind::Error, "The extension is not loaded"_string };
    Vector<FFI::FfiFrame> ffi_frames;
    ffi_frames.ensure_capacity(frames.size());
    for (auto const& frame : frames) {
        ffi_frames.unchecked_append({
            .tab_id = frame.tab_id,
            .frame_id = frame.frame_id,
            .parent_frame_id = frame.parent_frame_id.has_value() ? static_cast<i64>(*frame.parent_frame_id) : -1,
            .document_id = bytes_of(frame.document_id),
            .parent_document_id = bytes_of(frame.parent_document_id),
            .url = bytes_of(frame.url),
            .error_occurred = frame.error_occurred,
        });
    }
    ExtensionAPIAnswer answer { ExtensionAPIAnswer::Kind::Error, {} };
    FFI::web_extensions_extension_web_navigation_frames_request(m_extension, bytes_of(function_name), bytes_of(arguments_json), ffi_frames.data(), ffi_frames.size(), &answer, [](void* context, bool is_error, FFI::FfiBytes string) {
        auto& answer = *static_cast<ExtensionAPIAnswer*>(context);
        answer = { is_error ? ExtensionAPIAnswer::Kind::Error : ExtensionAPIAnswer::Kind::Result, string_of(string) };
    });
    return answer;
}

ExtensionBlockingResponse Extension::evaluate_request_rules(StringView event_name, ExtensionWebRequest const& request, Extension const* unloading)
{
    Vector<FFI::FfiExtension const*> extensions;
    auto is_private = request.is_private ? IsPrivate::Yes : IsPrivate::No;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension.ptr() != unloading && extension->m_extension && extension->m_uses_request_rules && extension->may_run_in(is_private))
            extensions.append(extension->m_extension);
    }
    if (extensions.is_empty())
        return {};

    auto url = request.url.serialize().to_byte_string();
    ByteString initiator;
    if (request.document_origin.has_value())
        initiator = request.document_origin->serialize().to_byte_string();
    else if (request.document_url.has_value())
        initiator = request.document_url->serialize().to_byte_string();
    Vector<FFI::FfiHeader> headers;
    if (event_name != "onBeforeRequest"sv) {
        auto const& source = event_name == "onBeforeSendHeaders"sv ? request.request_headers : request.response_headers;
        for (auto const& header : source)
            headers.append({ .name = bytes_of(header.name), .value = bytes_of(header.value) });
    }

    ExtensionBlockingResponse result;
    FFI::web_extensions_evaluate_rules(
        extensions.data(), extensions.size(), bytes_of(event_name), bytes_of(url), bytes_of(request.method), bytes_of(request.resource_type), bytes_of(initiator),
        request.tab_id.has_value() ? static_cast<i64>(*request.tab_id) : -1, headers.data(), headers.size(), &result,
        [](void* context, FFI::FfiBytes name, FFI::FfiBytes value) {
            auto& result = *static_cast<ExtensionBlockingResponse*>(context);
            if (!result.headers.has_value())
                result.headers.emplace();
            result.headers->append({ string_view_of(name), string_view_of(value) });
        },
        [](void* context, bool cancel, FFI::FfiBytes redirect_url, bool has_headers) {
            auto& result = *static_cast<ExtensionBlockingResponse*>(context);
            result.cancel = cancel;
            if (redirect_url.length)
                result.redirect_url = URL::Parser::basic_parse(string_view_of(redirect_url));
            if (has_headers && !result.headers.has_value())
                result.headers.emplace();
        });
    return result;
}

ExtensionBlockingResponse Extension::parse_blocking_response(StringView json, StringView event_name, URL::URL const& request_url, StringView resource_type, Optional<URL::URL> const& document_url) const
{
    // NB: The answer of a page of an extension that is unloaded changes nothing.
    if (!m_extension)
        return {};
    struct Context {
        ExtensionBlockingResponse response;
        Vector<HTTP::Header> headers;
        bool has_lost_response_body { false };
        URL::URL const& request_url;
    } context { .response = {}, .headers = {}, .has_lost_response_body = false, .request_url = request_url };
    auto url = request_url.serialize().to_byte_string();
    auto serialized_document_url = document_url.has_value() ? document_url->serialize().to_byte_string() : ByteString {};
    FFI::web_extensions_extension_parse_blocking_response(
        m_extension, bytes_of(json), bytes_of(event_name), bytes_of(url), bytes_of(resource_type), bytes_of(serialized_document_url), &context,
        [](void* context, FFI::FfiBytes name, FFI::FfiBytes value) {
            static_cast<Context*>(context)->headers.append({ string_view_of(name), string_view_of(value) });
        },
        [](void* context_pointer, FFI::FfiBytes mime_type, FFI::FfiBytes body) {
            auto& context = *static_cast<Context*>(context_pointer);
            auto copy = ByteBuffer::copy(body.data, body.length);
            if (copy.is_error()) {
                context.has_lost_response_body = true;
                return;
            }
            context.response.response_content_type = string_view_of(mime_type);
            context.response.response_body = copy.release_value();
        },
        [](void* context_pointer, FFI::FfiBytes reason, FFI::FfiBytes resource_type) {
            auto& context = *static_cast<Context*>(context_pointer);
            JsonArray refusal;
            refusal.must_append(string_view_of(reason));
            refusal.must_append(context.request_url.serialize());
            refusal.must_append(string_view_of(resource_type));
            context.response.refused_data_redirects.append(refusal.serialized());
        },
        [](void* context_pointer, FFI::FfiBytes username, FFI::FfiBytes password) {
            auto& context = *static_cast<Context*>(context_pointer);
            context.response.username = ByteString { string_view_of(username) };
            context.response.password = ByteString { string_view_of(password) };
        },
        [](void* context_pointer, bool cancel, FFI::FfiBytes redirect_url, bool has_headers) {
            auto& context = *static_cast<Context*>(context_pointer);
            context.response.cancel = cancel;
            // NB: The FFI gives a URL that it parsed, or nothing.
            // NB: A redirect to a data: URL whose body did not fit in memory is not followed, and a body goes only with
            //     the URL that it is of.
            if (redirect_url.length > 0 && !context.has_lost_response_body)
                context.response.redirect_url = URL::Parser::basic_parse(string_view_of(redirect_url));
            if (!context.response.redirect_url.has_value())
                context.response.response_body = {};
            if (has_headers)
                context.response.headers = move(context.headers);
        });
    return move(context.response);
}

static FFI::FfiSharedScreen ffi_shared_screen(Optional<ScreenCapture::SurfaceKind> kind)
{
    if (!kind.has_value())
        return FFI::FfiSharedScreen::None;
    switch (*kind) {
    case ScreenCapture::SurfaceKind::Monitor:
        return FFI::FfiSharedScreen::Screen;
    case ScreenCapture::SurfaceKind::Window:
        return FFI::FfiSharedScreen::Window;
    }
    VERIFY_NOT_REACHED();
}

static FFI::FfiTab ffi_tab_of(ExtensionTab const& tab)
{
    return {
        .id = tab.id,
        .successor_tab_id = tab.successor_tab_id,
        .opener_tab_id = tab.opener_tab_id,
        .index = tab.index,
        .window_id = tab.window_id,
        .active = tab.active,
        .focused = tab.focused,
        .pinned = tab.pinned,
        .audible = tab.audible,
        .muted = tab.muted,
        .discarded = tab.discarded,
        .auto_discardable = tab.auto_discardable,
        .has_mute_reason = tab.last_mute_extension_id.has_value(),
        .mute_extension_id = tab.last_mute_extension_id.has_value() ? bytes_of(*tab.last_mute_extension_id) : FFI::FfiBytes {},
        .camera = tab.sharing_state.camera,
        .microphone = tab.sharing_state.microphone,
        .screen = ffi_shared_screen(tab.sharing_state.screen),
        .loading = tab.loading,
        .zoom = tab.zoom,
        .default_zoom = tab.default_zoom,
        .zoom_is_per_tab = tab.zoom_is_per_tab,
        .last_accessed = tab.last_accessed,
        .width = tab.size.width(),
        .height = tab.size.height(),
        .url = bytes_of(tab.url),
        .title = bytes_of(tab.title),
        .fav_icon_url = bytes_of(tab.favicon_url),
        .incognito = tab.is_private,
    };
}

// The tabs that an extension sees, which are those outside private windows unless it runs in them.
static Vector<FFI::FfiTab> ffi_tabs_of(ReadonlySpan<ExtensionTab> tabs, bool private_browsing_allowed)
{
    Vector<FFI::FfiTab> ffi_tabs;
    ffi_tabs.ensure_capacity(tabs.size());
    for (auto const& tab : tabs) {
        if (!tab.is_private || private_browsing_allowed)
            ffi_tabs.unchecked_append(ffi_tab_of(tab));
    }
    return ffi_tabs;
}

ExtensionTabsAction Extension::handle_tabs_request(StringView function_name, StringView arguments_json, ReadonlySpan<ExtensionTab> tabs, FFI::WindowModel& windows, Optional<u64> sender_tab_id, Optional<u64> sender_window_id) const
{
    // NB: A page of the extension can still send requests after the extension is unloaded.
    if (!m_extension) {
        ExtensionTabsAction action;
        action.string = "The extension is not loaded"_string;
        return action;
    }
    auto ffi_tabs = ffi_tabs_of(tabs, m_private_browsing_allowed);
    ExtensionTabsAction action;
    FFI::web_extensions_extension_handle_tabs_request(m_extension, bytes_of(function_name), bytes_of(arguments_json), ffi_tabs.data(), ffi_tabs.size(), &windows, sender_tab_id.value_or(0), sender_window_id.value_or(0), &action, [](void* context, FFI::FfiTabsAction const* ffi_action) {
        auto& action = *static_cast<ExtensionTabsAction*>(context);
        switch (ffi_action->kind) {
        case FFI::FfiTabsActionKind::Result:
            action.kind = ExtensionTabsAction::Kind::Result;
            break;
        case FFI::FfiTabsActionKind::Error:
            action.kind = ExtensionTabsAction::Kind::Error;
            break;
        case FFI::FfiTabsActionKind::Create:
            action.kind = ExtensionTabsAction::Kind::Create;
            break;
        case FFI::FfiTabsActionKind::Update:
            action.kind = ExtensionTabsAction::Kind::Update;
            break;
        case FFI::FfiTabsActionKind::Discard:
            action.kind = ExtensionTabsAction::Kind::Discard;
            break;
        case FFI::FfiTabsActionKind::Remove:
            action.kind = ExtensionTabsAction::Kind::Remove;
            break;
        case FFI::FfiTabsActionKind::Capture:
            action.kind = ExtensionTabsAction::Kind::Capture;
            if (ffi_action->jpeg_quality >= 0)
                action.jpeg_quality = static_cast<u8>(ffi_action->jpeg_quality);
            if (ffi_action->capture_rect[2] > 0)
                action.capture_rect = Gfx::IntRect { ffi_action->capture_rect[0], ffi_action->capture_rect[1], ffi_action->capture_rect[2], ffi_action->capture_rect[3] };
            action.capture_scale = ffi_action->capture_scale;
            break;
        case FFI::FfiTabsActionKind::DetectLanguage:
            action.kind = ExtensionTabsAction::Kind::DetectLanguage;
            break;
        case FFI::FfiTabsActionKind::Reload:
            action.kind = ExtensionTabsAction::Kind::Reload;
            break;
        case FFI::FfiTabsActionKind::DeliverMessage:
            action.kind = ExtensionTabsAction::Kind::DeliverMessage;
            break;
        case FFI::FfiTabsActionKind::Connect:
            action.kind = ExtensionTabsAction::Kind::Connect;
            break;
        case FFI::FfiTabsActionKind::ExecuteScript:
            action.kind = ExtensionTabsAction::Kind::ExecuteScript;
            break;
        case FFI::FfiTabsActionKind::InsertCss:
            action.kind = ExtensionTabsAction::Kind::InsertCSS;
            break;
        case FFI::FfiTabsActionKind::RemoveCss:
            action.kind = ExtensionTabsAction::Kind::RemoveCSS;
            break;
        case FFI::FfiTabsActionKind::GoBack:
            action.kind = ExtensionTabsAction::Kind::GoBack;
            break;
        case FFI::FfiTabsActionKind::GoForward:
            action.kind = ExtensionTabsAction::Kind::GoForward;
            break;
        case FFI::FfiTabsActionKind::SetZoomScope:
            action.kind = ExtensionTabsAction::Kind::SetZoomScope;
            break;
        case FFI::FfiTabsActionKind::SetZoom:
            action.kind = ExtensionTabsAction::Kind::SetZoom;
            break;
        case FFI::FfiTabsActionKind::MoveTabs:
            action.kind = ExtensionTabsAction::Kind::MoveTabs;
            break;
        case FFI::FfiTabsActionKind::ActivateTab:
            action.kind = ExtensionTabsAction::Kind::ActivateTab;
            break;
        case FFI::FfiTabsActionKind::OpenWindow:
            action.kind = ExtensionTabsAction::Kind::OpenWindow;
            break;
        case FFI::FfiTabsActionKind::ChangeWindow:
            action.kind = ExtensionTabsAction::Kind::ChangeWindow;
            break;
        case FFI::FfiTabsActionKind::RemoveWindow:
            action.kind = ExtensionTabsAction::Kind::RemoveWindow;
            break;
        case FFI::FfiTabsActionKind::Search:
            action.kind = ExtensionTabsAction::Kind::Search;
            break;
        case FFI::FfiTabsActionKind::ListSearchEngines:
            action.kind = ExtensionTabsAction::Kind::ListSearchEngines;
            break;
        }
        action.string = string_of(ffi_action->string);
        if (ffi_action->search_engine.length > 0)
            action.search_engine = string_of(ffi_action->search_engine);
        action.tab_id = ffi_action->tab_id;
        if (ffi_action->set_opener)
            action.opener_tab_id = ffi_action->opener_tab_id;
        // NB: The FFI gives a URL that it parsed, or nothing.
        if (ffi_action->url.length > 0)
            action.url = URL::Parser::basic_parse(string_view_of(ffi_action->url));
        if (ffi_action->active >= 0)
            action.active = ffi_action->active > 0;
        if (ffi_action->muted >= 0)
            action.muted = ffi_action->muted > 0;
        if (ffi_action->discarded_title.length > 0)
            action.discarded_title = string_of(ffi_action->discarded_title);
        if (ffi_action->auto_discardable >= 0)
            action.auto_discardable = ffi_action->auto_discardable > 0;
        action.zoom = ffi_action->zoom;
        action.zoom_is_per_tab = ffi_action->zoom_is_per_tab;
        action.bypass_cache = ffi_action->bypass_cache;
        action.load_replace = ffi_action->load_replace;
        if (ffi_action->frame_id >= 0)
            action.frame_id = static_cast<u64>(ffi_action->frame_id);
        for (size_t i = 0; i < ffi_action->document_id_count; ++i)
            action.document_ids.append({ ffi_action->document_ids[i * 2], ffi_action->document_ids[i * 2 + 1] });
        if (ffi_action->tab_id_count > 0)
            action.tab_ids.append(ffi_action->tab_ids, ffi_action->tab_id_count);
        action.all_frames = ffi_action->all_frames;
        action.match_about_blank = ffi_action->match_about_blank;
        switch (ffi_action->run_at) {
        case FFI::ContentScriptInjection::DocumentStart:
            action.run_at = Web::WebExtensions::ContentInjectionTime::DocumentStart;
            break;
        case FFI::ContentScriptInjection::DocumentEnd:
            action.run_at = Web::WebExtensions::ContentInjectionTime::DocumentEnd;
            break;
        case FFI::ContentScriptInjection::StyleSheet:
        case FFI::ContentScriptInjection::UserStyleSheet:
        case FFI::ContentScriptInjection::DocumentIdle:
        case FFI::ContentScriptInjection::UserScriptApiScript:
            action.run_at = Web::WebExtensions::ContentInjectionTime::DocumentIdle;
            break;
        }
        action.is_user_style_sheet = ffi_action->is_user_style_sheet;
        action.is_of_scripting_api = ffi_action->is_of_scripting_api;
        action.clone_result = ffi_action->clone_result;
        if (ffi_action->frame_id_count > 0)
            action.frame_ids.append(ffi_action->frame_ids, ffi_action->frame_id_count);
        action.opens_window = ffi_action->opens_window;
        action.allow_scripts_to_close = ffi_action->allow_scripts_to_close;
        if (ffi_action->pinned >= 0)
            action.pinned = ffi_action->pinned > 0;
        action.window_key = ffi_action->window_key;
        action.window_id = ffi_action->window_id;
        for (size_t index = 0; index < ffi_action->move_count; ++index) {
            auto const& step = ffi_action->moves[index];
            action.moves.append({ step.tab_id, step.from_key, step.to_key, step.index });
        }
        // NB: The FFI gives URLs that it parsed.
        for (size_t index = 0; index < ffi_action->url_count; ++index) {
            if (auto url = URL::Parser::basic_parse(string_view_of(ffi_action->urls[index])); url.has_value())
                action.urls.append(url.release_value());
        }
        if (ffi_action->focused >= 0)
            action.focused = ffi_action->focused > 0;
        if (ffi_action->window_state >= 0)
            action.window_state = static_cast<WindowState>(ffi_action->window_state);
        action.is_popup = ffi_action->is_popup;
        action.is_private = ffi_action->is_private;
        Array<Optional<i32>*, 4> bounds { &action.left, &action.top, &action.width, &action.height };
        for (size_t index = 0; index < bounds.size(); ++index) {
            if (ffi_action->bounds_given & (1 << index))
                *bounds[index] = ffi_action->bounds[index];
        }
        action.draw_attention = ffi_action->draw_attention;
        if (ffi_action->set_title_preface)
            action.title_preface = string_of(ffi_action->title_preface);
        action.populate = ffi_action->populate;
        auto world = ffi_action->is_in_main_world ? Web::WebExtensions::ContentScriptWorld::Main : Web::WebExtensions::ContentScriptWorld::Isolated;
        for (size_t index = 0; index < ffi_action->file_count; ++index) {
            auto const& file = ffi_action->files[index];
            action.files.append({ string_of(file.url), string_of(file.source), world });
        }
    });
    // NB: The URL of code is the extension's own, against which what it imports resolves.
    for (auto& file : action.files) {
        if (file.url.is_empty())
            file.url = m_base_url.serialize();
    }
    return action;
}

String Extension::tab_json(ExtensionTab const& tab) const
{
    if (!m_extension)
        return "null"_string;
    String json;
    auto ffi_tab = ffi_tab_of(tab);
    FFI::web_extensions_extension_tab_json(m_extension, &ffi_tab, &json, [](void* context, FFI::FfiBytes string) {
        *static_cast<String*>(context) = string_of(string);
    });
    return json;
}

Optional<String> Extension::tab_updated_event_arguments(ExtensionTab const& tab, ExtensionTabChanges changes) const
{
    if (!m_extension || (tab.is_private && !m_private_browsing_allowed))
        return {};
    Optional<String> arguments;
    auto ffi_tab = ffi_tab_of(tab);
    FFI::web_extensions_extension_tab_updated_event(m_extension, &ffi_tab, changes.status, changes.url, changes.title, changes.favicon_url, changes.pinned, changes.audible, changes.muted, changes.discarded, changes.auto_discardable, changes.opener, changes.sharing_state, &arguments, [](void* context, FFI::FfiBytes string) {
        *static_cast<Optional<String>*>(context) = string_of(string);
    });
    return arguments;
}

void Extension::for_each_placement_event(FFI::FfiPlacementEvent const& event, ReadonlySpan<ExtensionTab> tabs, FFI::WindowModel const& windows, Function<void(StringView name, String const& arguments)> const& callback) const
{
    if (!m_extension)
        return;
    auto ffi_tabs = ffi_tabs_of(tabs, m_private_browsing_allowed);
    FFI::web_extensions_extension_placement_event(m_extension, &event, ffi_tabs.data(), ffi_tabs.size(), &windows, const_cast<Function<void(StringView, String const&)>*>(&callback), [](void* context, FFI::FfiBytes name, FFI::FfiBytes arguments) {
        (*static_cast<Function<void(StringView, String const&)>*>(context))(StringView { name.data, name.length }, string_of(arguments));
    });
}

u64 Extension::allocate_event_token()
{
    static u64 s_next_token = 1;
    return s_next_token++;
}

Optional<String> Extension::message_response_error(StringView json)
{
    Optional<String> error;
    FFI::web_extensions_message_response_error(bytes_of(json), &error, [](void* context, FFI::FfiBytes message) { *static_cast<Optional<String>*>(context) = string_of(message); });
    return error;
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/alarms
// NB: The Hub owns the timer, so that the alarms outlive the pages of the extension.
void Extension::schedule_alarms()
{
    if (!m_extension)
        return;
    auto delay = FFI::web_extensions_extension_milliseconds_until_next_alarm(m_extension);
    if (delay < 0) {
        if (m_alarm_timer)
            m_alarm_timer->stop();
        return;
    }
    // NB: The timer waits an hour at most, and then for the alarm again, so that its interval stays small.
    static constexpr i64 longest_wait = 60 * 60 * 1000;
    if (!m_alarm_timer)
        m_alarm_timer = Core::Timer::create_single_shot(AK::Duration::zero(), [this] { fire_due_alarms(); });
    m_alarm_timer->restart(AK::Duration::from_milliseconds(min(delay, longest_wait)));
}

void Extension::fire_due_alarms()
{
    if (!m_extension)
        return;
    NonnullRefPtr protector { *this };
    Vector<String> event_arguments;
    FFI::web_extensions_extension_take_due_alarms(m_extension, &event_arguments, [](void* context, FFI::FfiBytes json) {
        static_cast<Vector<String>*>(context)->append(string_of(json));
    });
    for (auto const& arguments_json : event_arguments)
        WebContentPage::fire_alarm(*this, arguments_json);
    schedule_alarms();
}

void Extension::did_unload(Badge<ExtensionRegistry>)
{
    m_is_unloading = true;
    m_menu_icons = nullptr;
    ExtensionIdle::extension_did_unload(*this);
    ExtensionOmnibox::extension_did_unload(*this);
    ExtensionTheme::clear_themes_of(*this);
    if (m_alarm_timer)
        m_alarm_timer->stop();
    m_background_page = nullptr;
    if (m_extension)
        FFI::web_extensions_extension_destroy(exchange(m_extension, nullptr));
}

bool Extension::content_scripts_run_in_document(URL::URL const& url, Optional<URL::URL> const& principal_url, bool is_top_level) const
{
    if (!m_extension)
        return false;
    auto serialized_url = url.serialize();
    auto serialized_principal_url = principal_url.has_value() ? principal_url->serialize() : String {};
    return FFI::web_extensions_extension_content_scripts_run_in_document(m_extension, bytes_of(serialized_url.bytes_as_string_view()), bytes_of(serialized_principal_url.bytes_as_string_view()), is_top_level);
}

bool Extension::may_inject_into(URL::URL const& url, Optional<URL::URL> const& principal_url, bool match_about_blank, u64 tab_id) const
{
    if (!m_extension)
        return false;
    auto serialized_url = url.serialize();
    auto serialized_principal_url = principal_url.has_value() ? principal_url->serialize() : String {};
    return FFI::web_extensions_extension_may_inject_into(m_extension, bytes_of(serialized_url.bytes_as_string_view()), bytes_of(serialized_principal_url.bytes_as_string_view()), match_about_blank, tab_id);
}

void Extension::grant_active_tab(ViewImplementation const& tab) const
{
    if (!m_extension || !ExtensionTabs::is_tab_of(*this, tab))
        return;
    auto url = tab.url().serialize();
    if (FFI::web_extensions_extension_grant_active_tab(m_extension, tab.view_id(), bytes_of(url)) && m_uses_request_rules)
        ExtensionWebRequests::listeners_may_have_changed();
}

bool Extension::tab_did_change(u64 tab_id, Optional<URL::URL> const& url) const
{
    if (!m_extension)
        return false;
    auto serialized_url = url.has_value() ? url->serialize() : String {};
    auto changes = FFI::web_extensions_extension_tab_did_change(m_extension, tab_id, bytes_of(serialized_url), !url.has_value());
    if (changes.revoked && m_uses_request_rules)
        ExtensionWebRequests::listeners_may_have_changed();
    return changes.page_action_changed;
}

String const& Extension::api_bootstrap_json(IsPrivate is_private) const
{
    return is_private == IsPrivate::Yes ? m_private_api_bootstrap_json : m_api_bootstrap_json;
}

String Extension::user_script_context_id() const
{
    return MUST(String::formatted("{}{}", user_script_prefix, m_uuid));
}

Optional<Web::WebExtensions::ContentScriptsOfExtension> Extension::user_scripts_of_document(URL::URL const& url, bool is_top_level, bool& messaging) const
{
    if (!m_extension || !m_user_script_serial)
        return {};
    Web::WebExtensions::ContentScriptsOfExtension scripts {};
    scripts.extension_load_serial = m_user_script_serial;
    struct Context {
        Web::WebExtensions::ContentScriptsOfExtension& scripts;
        Extension const& extension;
    } context { scripts, *this };
    auto serialized = url.serialize();
    messaging = FFI::web_extensions_extension_user_scripts_of_document(m_extension, bytes_of(serialized.bytes_as_string_view()), is_top_level, &context, [](void* pointer, FFI::FfiBytes bootstrap) { static_cast<Context*>(pointer)->scripts.api_bootstrap_json = string_of(bootstrap); }, [](void* pointer, FFI::ContentScriptInjection injection, bool main, FFI::FfiBytes path, FFI::FfiBytes contents) {
        auto& context = *static_cast<Context*>(pointer);
        Web::WebExtensions::ContentScriptFile file {
            .url = MUST(String::formatted("{}{}", context.extension.base_url().serialize(), string_view_of(path))),
            .source = string_of(contents),
            .world = main ? Web::WebExtensions::ContentScriptWorld::Main : Web::WebExtensions::ContentScriptWorld::Isolated,
        };
        switch (injection) {
        case FFI::ContentScriptInjection::DocumentStart:
            context.scripts.document_start_scripts.append(move(file));
            break;
        case FFI::ContentScriptInjection::DocumentEnd:
            context.scripts.document_end_scripts.append(move(file));
            break;
        case FFI::ContentScriptInjection::DocumentIdle:
            context.scripts.document_idle_scripts.append(move(file));
            break;
        default:
            VERIFY_NOT_REACHED();
        } });
    if (scripts.document_start_scripts.is_empty() && scripts.document_end_scripts.is_empty() && scripts.document_idle_scripts.is_empty())
        return {};
    scripts.extension_uuid = user_script_context_id();
    return scripts;
}

Optional<Web::WebExtensions::ContentScriptsOfExtension> Extension::content_scripts_of_document(URL::URL const& url, Optional<URL::URL> const& principal_url, StringView fallback_url, bool is_top_level, IsPrivate is_private) const
{
    if (!m_extension)
        return {};
    struct Context {
        Extension const& extension;
        Web::WebExtensions::ContentScriptsOfExtension scripts;
    } context {
        *this,
        {
            .extension_uuid = m_uuid,
            .extension_load_serial = m_load_serial,
            .api_bootstrap_json = api_bootstrap_json(is_private),
            .style_sheets = {},
            .user_style_sheets = {},
            .document_start_scripts = {},
            .document_end_scripts = {},
            .document_idle_scripts = {},
            .user_script_api_script = {},
        },
    };
    auto serialized_url = url.serialize();
    auto serialized_principal_url = principal_url.has_value() ? principal_url->serialize() : String {};
    FFI::web_extensions_extension_content_scripts_of_document(m_extension, bytes_of(serialized_url.bytes_as_string_view()), bytes_of(serialized_principal_url.bytes_as_string_view()), bytes_of(fallback_url), is_top_level, &context, [](void* context_pointer, FFI::ContentScriptInjection injection, bool is_in_main_world, u64 user_script_number, FFI::FfiBytes user_script_metadata_json, FFI::FfiBytes path, FFI::FfiBytes contents) {
        auto& context = *static_cast<Context*>(context_pointer);
        auto world = is_in_main_world ? Web::WebExtensions::ContentScriptWorld::Main : Web::WebExtensions::ContentScriptWorld::Isolated;
        if (user_script_number != 0)
            world = Web::WebExtensions::ContentScriptWorld::UserScript;
        Web::WebExtensions::ContentScriptFile file {
            .url = MUST(String::formatted("{}{}", context.extension.base_url().serialize(), string_view_of(path))),
            .source = string_of(contents),
            .world = world,
            .user_script_number = user_script_number,
            .user_script_metadata_json = string_of(user_script_metadata_json),
        };
        switch (injection) {
        case FFI::ContentScriptInjection::StyleSheet:
            context.scripts.style_sheets.append(move(file));
            break;
        case FFI::ContentScriptInjection::UserStyleSheet:
            context.scripts.user_style_sheets.append(move(file));
            break;
        case FFI::ContentScriptInjection::DocumentStart:
            context.scripts.document_start_scripts.append(move(file));
            break;
        case FFI::ContentScriptInjection::DocumentEnd:
            context.scripts.document_end_scripts.append(move(file));
            break;
        case FFI::ContentScriptInjection::DocumentIdle:
            context.scripts.document_idle_scripts.append(move(file));
            break;
        case FFI::ContentScriptInjection::UserScriptApiScript:
            context.scripts.user_script_api_script = move(file);
            break;
        }
    });
    auto const& scripts = context.scripts;
    if (scripts.style_sheets.is_empty() && scripts.user_style_sheets.is_empty() && scripts.document_start_scripts.is_empty() && scripts.document_end_scripts.is_empty() && scripts.document_idle_scripts.is_empty())
        return {};
    return move(context.scripts);
}

}
