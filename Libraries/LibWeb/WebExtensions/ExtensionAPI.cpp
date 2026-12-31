/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibIPC/ReplyScope.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/Parser.h>
#include <LibURL/PublicSuffixData.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebExtensions/ContentScripts.h>
#include <LibWeb/WebExtensions/ExtensionAPI.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWebCommon/WebExtensions/DocumentId.h>
#include <LibWebCommon/WebExtensions/MatchPatternSet.h>
#include <LibWebCommon/WebView/HostDisplay.h>

namespace Web::WebExtensions {

extern String const& extension_api_surface_script_source;

extern "C" {
// Defined in Bindings/Rust/src/web_extensions/extension_api.rs.
void web_extensions_revoke_page_access(WebIDL::CallbackType&);
void web_extensions_call_handler(WebIDL::CallbackType&, FlatPtr kind, double id, FlatPtr text, FlatPtr json);
void web_extensions_call_handler_with_bytes(WebIDL::CallbackType&, FlatPtr kind, double id, ReadonlyBytes bytes);
// Defined in Bindings/Rust/src/web_extensions/user_scripts.rs.
void web_extensions_call_handler_before_user_script(WebIDL::CallbackType&, GC::Cell& user_script_realm, FlatPtr metadata_json);
// Defined in Bindings/Rust/src/xhr/xml_http_request.rs.
bool web_xhr_waits_for_a_synchronous_request(void const* context, bool (*matches)(void const* context, Fetch::Infrastructure::Request const&));
}

// What happens to the requests of a context that wait for their response as it is torn down.
enum class PendingRequests : u8 {
    // They fail, as the scripts of the context run on.
    Reject,
    // Nothing, as no script of the context runs any more.
    Drop,
};

// An answer to a request, or an event, that a context holds until it may run.
struct HeldDelivery {
    GC::Ptr<WebIDL::CallbackType> on_response;
    u64 token { 0 };
    // The error of a response, or the name of an event.
    Optional<String> error_or_event_name;
    // The result of a response, or the arguments of an event.
    Optional<String> json;
};

// The API of one document, or of the content scripts of one extension in a document: the handler that the surface
// script gave, its requests and the tokens of events it has yet to answer.
class ExtensionContext final : public GC::Cell {
    GC_CELL(ExtensionContext, GC::Cell);
    GC_DECLARE_ALLOCATOR(ExtensionContext);

public:
    ExtensionContext(DOM::Document& document, Optional<String> content_script_extension_uuid, u64 extension_load_serial = 0)
        : m_document(document)
        , m_content_script_extension_uuid(move(content_script_extension_uuid))
        , m_extension_load_serial(extension_load_serial)
    {
    }

    DOM::Document& document() const { return m_document; }
    // The UUID of the extension whose content scripts the context is for, or none for an extension page.
    Optional<String> const& content_script_extension_uuid() const { return m_content_script_extension_uuid; }
    // The load of the extension that the content scripts are of.
    u64 extension_load_serial() const { return m_extension_load_serial; }
    GC::Ptr<WebIDL::CallbackType> handler() const { return m_handler; }
    void set_handler(GC::Ref<WebIDL::CallbackType> handler) { m_handler = handler; }

    bool is_torn_down() const { return m_is_torn_down; }

    i64 frame_id(HTML::WindowProxy& target)
    {
        if (m_is_torn_down)
            return -1;
        auto navigable = target.navigable();
        if (!navigable || navigable->is_in_a_destroyed_subtree())
            return -1;
        if (navigable->is_top_level_traversable())
            return 0;
        // The Hub assigns the ID and the frame keeps it across navigations. Remember the last
        // lookup so a script can ask for its own ID repeatedly without another round trip.
        if (m_last_frame == navigable->id())
            return m_last_frame_id;
        auto frame = navigable->page().client().page_did_request_extension_frame_info(navigable->id());
        if (!frame.has_value())
            return -1;
        m_last_frame = navigable->id();
        m_last_frame_id = frame->frame_id;
        return m_last_frame_id;
    }

    bool send_request(String namespace_name, String function_name, String arguments_json, WebIDL::CallbackType& callback)
    {
        if (m_is_torn_down)
            return false;
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/request
        // NB: A request takes the activation of the input that led to it, as the Hub takes its own.
        if (namespace_name == "permissions"sv && function_name == "request"sv && !m_content_script_extension_uuid.has_value()) {
            if (auto window = m_document->window())
                window->consume_user_activation();
        }
        m_document->page().client().page_did_send_extension_api_request(m_document->id(), m_content_script_extension_uuid, move(namespace_name), move(function_name), move(arguments_json), m_requests, [this, callback = GC::make_root(callback)](Optional<String> error, Optional<String> json) {
            deliver({ *callback, 0, move(error), move(json) });
        });
        return true;
    }

    void did_receive_event(u64 token) { m_unanswered_events.set(token); }

    bool take_user_script_api_script_turn() { return !exchange(m_ran_user_script_api_script, true); }
    bool ran_user_script_api_script() const { return m_ran_user_script_api_script; }

    // NB: The page that the Hub generates from background.scripts runs them one after another, with tasks between
    //     them, where other browsers run them back to back, so what the Hub sends it meanwhile waits for them all.
    void hold_deliveries() { m_holds_deliveries = true; }

    void deliver(HeldDelivery delivery)
    {
        if (m_holds_deliveries) {
            m_held_deliveries.append(move(delivery));
            return;
        }
        deliver_now(delivery);
    }

    void deliver_now(HeldDelivery const& delivery)
    {
        if (!m_handler)
            return;
        // A frame may have been detached since the Hub sent the event or answer. Web IDL cannot call the
        // handler then. Answer any event that the Hub is still waiting for as having no listeners.
        if (!m_document->is_fully_active()) {
            if (delivery.token != 0)
                reply(delivery.token, false, false, {}, {});
            return;
        }
        auto raw = [](Optional<String> const& string) -> FlatPtr { return string.has_value() ? Utf16String::from_utf8(*string).into_raw() : 0; };
        if (delivery.on_response)
            web_extensions_call_handler(*delivery.on_response, 0, 0, raw(delivery.error_or_event_name), raw(delivery.json));
        else
            web_extensions_call_handler(*m_handler, "event"_utf16.into_raw(), static_cast<double>(delivery.token), raw(delivery.error_or_event_name), raw(delivery.json));
    }

    // NB: The deliveries run in a task, as the parser is still at work. The hold stays until the list is empty, so what
    //     arrives while a handler spins a nested event loop runs after what was held before it.
    void release_held_deliveries()
    {
        if (!m_holds_deliveries || m_is_releasing)
            return;
        m_is_releasing = true;
        HTML::queue_global_task(HTML::Task::Source::Unspecified, HTML::relevant_settings_object(*m_document), GC::create_function(m_document->heap(), GC::captures(GC::Ref { *this }), [](auto& self) {
            while (!self->m_held_deliveries.is_empty()) {
                if (self->m_is_torn_down)
                    return;
                self->deliver_now(self->m_held_deliveries.take_first());
            }
            self->m_holds_deliveries = false;
        }));
    }
    void did_retire_event(u64 token) { m_unanswered_events.remove(token); }

    void control_response_filter(u8 command, u64 filter_id, u64 argument, ReadonlyBytes data)
    {
        if (m_is_torn_down)
            return;
        m_document->page().client().page_did_control_extension_response_filter(m_document->id(), filter_id, command, argument, data);
    }

    // NB: What a filter gets goes to the handler at once: the filter exists only once a blocking listener ran, after
    //     any hold of deliveries.
    void deliver_response_filter_data(u64 filter_id, ReadonlyBytes data)
    {
        if (m_handler)
            web_extensions_call_handler_with_bytes(*m_handler, "filterData"_utf16.into_raw(), static_cast<double>(filter_id), data);
    }

    void end_response_filter(u64 filter_id, Optional<String> const& error)
    {
        if (m_handler)
            web_extensions_call_handler(*m_handler, "filterEnd"_utf16.into_raw(), static_cast<double>(filter_id), error.has_value() ? Utf16String::from_utf8(*error).into_raw() : 0, 0);
    }

    void reply(u64 token, bool has_listeners, bool has_response, Optional<String> response_json, Optional<String> error)
    {
        if (!m_unanswered_events.remove(token))
            return;
        m_document->page().client().page_did_reply_to_extension_event(m_document->id(), m_content_script_extension_uuid, token, has_listeners, has_response, move(response_json), move(error));
    }

    // NB: The Hub waits for an answer to each event, which a context that goes away can no longer give.
    void tear_down(PendingRequests pending_requests)
    {
        if (m_content_script_extension_uuid.has_value() && m_handler)
            web_extensions_revoke_page_access(*m_handler);
        // NB: The context stops working first, so that nothing that its scripts do from here on reaches the Hub.
        m_is_torn_down = true;
        auto handler = exchange(m_handler, nullptr);
        for (auto token : m_unanswered_events)
            m_document->page().client().page_did_reply_to_extension_event(m_document->id(), m_content_script_extension_uuid, token, false, false, {}, {});
        m_unanswered_events.clear();
        // A held response and a request still in flight both leave a promise to reject.
        m_holds_deliveries = true;
        m_requests.cancel_all();
        GC::RootVector<GC::Ref<WebIDL::CallbackType>> callbacks;
        for (auto const& delivery : m_held_deliveries) {
            if (delivery.on_response)
                callbacks.append(*delivery.on_response);
        }
        m_held_deliveries.clear();
        if (pending_requests == PendingRequests::Reject && handler && !callbacks.is_empty()) {
            // Do not run scripts while the caller still works with the document.
            HTML::queue_global_task(HTML::Task::Source::Unspecified, handler->callback_context(), GC::create_function(m_document->heap(), GC::captures(move(callbacks)), [](auto& callbacks) {
                for (auto callback : callbacks)
                    web_extensions_call_handler(*callback, 0, 0, "The API of these scripts stopped working"_utf16.into_raw(), 0);
            }));
        }
    }

private:
    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_document);
        visitor.visit(m_handler);
        for (auto const& delivery : m_held_deliveries)
            visitor.visit(delivery.on_response);
    }

    GC::Ref<DOM::Document> m_document;
    Optional<String> m_content_script_extension_uuid;
    u64 m_extension_load_serial { 0 };
    GC::Ptr<WebIDL::CallbackType> m_handler;
    bool m_is_torn_down { false };
    bool m_ran_user_script_api_script { false };
    bool m_holds_deliveries { false };
    bool m_is_releasing { false };
    Vector<HeldDelivery> m_held_deliveries;
    IPC::ReplyScope m_requests;
    HashTable<u64> m_unanswered_events;
    HTML::CrossProcessId m_last_frame;
    i64 m_last_frame_id { -1 };
};

GC_DEFINE_ALLOCATOR(ExtensionContext);

struct HostedExtension {
    String uuid;
    String bootstrap_json;
    DOM::Document::ClipboardAccessGrantedByEmbedder clipboard_access;
};

static Optional<HostedExtension>& hosted_extension()
{
    static NeverDestroyed<Optional<HostedExtension>> extension;
    return *extension;
}

// The contexts of each document: that of the document, if it is a page of the hosted extension, and those of the
// content scripts in it, until the document goes away, or until a document that takes over its Window replaces them.
// NB: The document keeps its contexts alive, so that a document that never becomes active or never goes away leaks
//     nothing here.
static HashMap<HTML::CrossProcessId, Vector<GC::Weak<ExtensionContext>>>& contexts()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, Vector<GC::Weak<ExtensionContext>>>> contexts;
    return *contexts;
}

// The latest load of each extension whose content scripts or injections reached each document. Those of an earlier
// load get no API there any more.
static HashMap<HTML::CrossProcessId, HashMap<String, u64>>& latest_load_serials()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, HashMap<String, u64>>> serials;
    return *serials;
}

// Loads of extensions that unloaded since. Like those of a load that was replaced, their scripts don't run.
static HashTable<u64>& unloaded_load_serials()
{
    static NeverDestroyed<HashTable<u64>> serials;
    return *serials;
}

static GC::Ptr<ExtensionContext> find_context(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid)
{
    auto document_contexts = contexts().get(document_id);
    if (!document_contexts.has_value())
        return nullptr;
    for (auto const& context : *document_contexts) {
        if (context && context->content_script_extension_uuid() == content_script_extension_uuid)
            return context.ptr();
    }
    return nullptr;
}

extern "C" {
// Defined in Bindings/Rust/src/web_extensions/extension_api.rs.
void web_extensions_run_surface_script(HTML::ClassicScript&, ExtensionContext&, FlatPtr bootstrap_json, bool is_content_script);

// Called by Bindings/Rust/src/web_extensions/extension_api.rs.
bool web_extensions_send_request(ExtensionContext&, FlatPtr namespace_name, FlatPtr function_name, FlatPtr arguments_json, WebIDL::CallbackType& callback);
void web_extensions_reply(ExtensionContext&, double token, bool has_listeners, bool has_response, FlatPtr response_json, FlatPtr error);
void web_extensions_set_handler(ExtensionContext&, WebIDL::CallbackType&);
void web_extensions_control_response_filter(ExtensionContext&, u8 command, double filter_id, double argument, ReadonlyBytes data);
u8 web_extensions_public_suffix(u8 query, FlatPtr hostname, u8 options, FlatPtr* result);
i64 web_extensions_frame_id(ExtensionContext&, HTML::WindowProxy&);
FlatPtr web_extensions_document_id(ExtensionContext&, HTML::WindowProxy&);
u64 web_extensions_current_window_id(ExtensionContext&);
void web_extensions_views(ExtensionContext&, u8 type, i64 tab_id, i64 window_id, void* ctx, void (*on_view)(void*, HTML::WindowProxy*, u8 type, i64 tab_id, i64 window_id, ReadonlyBytes document_id));
}

bool web_extensions_send_request(ExtensionContext& context, FlatPtr namespace_name, FlatPtr function_name, FlatPtr arguments_json, WebIDL::CallbackType& callback)
{
    auto string = [](FlatPtr raw) { return Utf16String::adopt_raw(raw).to_utf8(); };
    return context.send_request(string(namespace_name), string(function_name), string(arguments_json), callback);
}

void web_extensions_reply(ExtensionContext& context, double token, bool has_listeners, bool has_response, FlatPtr response_json, FlatPtr error)
{
    auto string = [](FlatPtr raw) -> Optional<String> {
        if (!raw)
            return {};
        return Utf16String::adopt_raw(raw).to_utf8();
    };
    auto response = string(response_json);
    auto message = string(error);
    if (!(token >= 0 && token <= static_cast<double>(1ull << 53)) || token != static_cast<double>(static_cast<u64>(token)))
        return;
    context.reply(static_cast<u64>(token), has_listeners, has_response, move(response), move(message));
}

void web_extensions_set_handler(ExtensionContext& context, WebIDL::CallbackType& handler)
{
    context.set_handler(handler);
}

// NB: The caller checked that the command, the filter ID and the argument are integers in range.
void web_extensions_control_response_filter(ExtensionContext& context, u8 command, double filter_id, double argument, ReadonlyBytes data)
{
    context.control_response_filter(command, static_cast<u64>(filter_id), static_cast<u64>(argument), data);
}

// The publicSuffix API, which tells of the Public Suffix List without the Hub: isKnownSuffix(), getKnownSuffix() and
// getDomain(), with the options of getDomain() as bits. A known suffix is one that the list names, without its default
// rule that any top-level domain is a suffix.
// NB: The query, the options and the answer are as Bindings/Rust/src/web_extensions/extension_api.rs gives them.
enum class PublicSuffixQuery : u8 {
    IsKnownSuffix,
    GetKnownSuffix,
    GetDomain,
};

enum class PublicSuffixAnswer : u8 {
    InvalidHostname,
    Null,
    False,
    True,
    Text,
};

static constexpr u8 public_suffix_allow_ip_address = 1 << 0;
static constexpr u8 public_suffix_allow_plain_suffix = 1 << 1;
static constexpr u8 public_suffix_allow_unknown_suffix = 1 << 2;
static constexpr u8 public_suffix_display_encoding = 1 << 3;

u8 web_extensions_public_suffix(u8 raw_query, FlatPtr raw_hostname, u8 options, FlatPtr* result)
{
    using enum PublicSuffixAnswer;
    auto answer = [](PublicSuffixAnswer answer) { return to_underlying(answer); };
    auto answer_string = [&](String const& string) {
        *result = Utf16String::from_utf8(string).into_raw();
        return answer(Text);
    };
    auto query = static_cast<PublicSuffixQuery>(raw_query);
    auto hostname = Utf16String::adopt_raw(raw_hostname).to_utf8();
    if (hostname.is_empty())
        return answer(InvalidHostname);
    auto host = URL::Parser::parse_host(hostname);
    if (!host.has_value())
        return answer(InvalidHostname);
    if (host->has<IPv4Address>() || host->has<IPv6Address>()) {
        if (query == PublicSuffixQuery::IsKnownSuffix)
            return answer(False);
        if (query == PublicSuffixQuery::GetDomain && (options & public_suffix_allow_ip_address))
            return answer_string(hostname);
        return answer(Null);
    }
    if (!host->is_domain())
        return answer(InvalidHostname);
    // NB: A wildcard is no host, though the host parser takes it, also percent-encoded. A domain is at most 253 bytes
    //     long, as DNS has it, less the dot of the root that it may end with, which also bounds the work of the lookups
    //     below.
    if (auto domain = host->serialize(); domain.bytes().size() - (domain.ends_with('.') ? 1 : 0) > 253 || domain.contains('*'))
        return answer(InvalidHostname);

    using URL::PublicSuffixData;
    using enum PublicSuffixData::IncludeStarRule;
    switch (query) {
    case PublicSuffixQuery::IsKnownSuffix:
        return answer(PublicSuffixData::is_matching_public_suffix(*host, No) ? True : False);
    case PublicSuffixQuery::GetKnownSuffix:
        if (auto suffix = PublicSuffixData::find_matching_public_suffix(*host, No); suffix.has_value())
            return answer_string(*suffix);
        return answer(Null);
    case PublicSuffixQuery::GetDomain: {
        auto answer_domain = [&](String domain) {
            if (options & public_suffix_display_encoding)
                return answer_string(WebView::host_for_display(URL::Host { move(domain) }));
            return answer_string(domain);
        };
        if (auto domain = PublicSuffixData::find_matching_registrable_domain(*host, No); domain.has_value())
            return answer_domain(domain.release_value());
        if (PublicSuffixData::is_matching_public_suffix(*host, No))
            return (options & public_suffix_allow_plain_suffix) ? answer_domain(host->serialize()) : answer(Null);
        if (!(options & public_suffix_allow_unknown_suffix))
            return answer(Null);
        // NB: The suffix of a host without a known one is its last label, as by the default rule of the list.
        if (auto domain = PublicSuffixData::find_matching_registrable_domain(*host, Yes); domain.has_value())
            return answer_domain(domain.release_value());
        return (options & public_suffix_allow_plain_suffix) ? answer_domain(host->serialize()) : answer(Null);
    }
    }
    return answer(InvalidHostname);
}

i64 web_extensions_frame_id(ExtensionContext& context, HTML::WindowProxy& target)
{
    return context.frame_id(target);
}

FlatPtr web_extensions_document_id(ExtensionContext& context, HTML::WindowProxy& target)
{
    if (context.is_torn_down())
        return 0;
    auto navigable = target.navigable();
    if (!navigable || navigable->is_in_a_destroyed_subtree())
        return 0;

    // A content script can run at document_start, before the Hub has committed the new document.
    // Take its ID from the target window itself whenever the document is local to this process.
    Optional<HTML::CrossProcessId> document_id;
    if (navigable->is_local_navigable()) {
        if (auto window = target.window())
            document_id = window->associated_document().optional_id();
    } else if (auto frame = navigable->page().client().page_did_request_extension_frame_info(navigable->id()); frame.has_value()) {
        document_id = frame->document_id;
    }
    if (!document_id.has_value())
        return 0;
    return Utf16String::from_utf8(document_id_for_api(*document_id)).into_raw();
}

u64 web_extensions_current_window_id(ExtensionContext& context)
{
    return context.document().page().extension_window_id().value_or(0);
}

// https://developer.chrome.com/docs/extensions/reference/api/extension#method-getViews
// The Windows of the top-level pages of the extension in this process that are of the type, in the tab, if it is not
// negative, and in the window, if it is not -1, where -2 is the window of the context's page, which the context's
// document can reach. A type of None is any. Each comes with its type, its tab and its window, or -1 if it is not in
// one, and the ID of its document.
void web_extensions_views(ExtensionContext& context, u8 raw_type, i64 tab_id, i64 window_id, void* ctx, void (*on_view)(void*, HTML::WindowProxy*, u8 type, i64 tab_id, i64 window_id, ReadonlyBytes document_id))
{
    using enum ExtensionViewType;
    auto type = static_cast<ExtensionViewType>(raw_type);
    VERIFY(type == None || type == Tab || type == Popup || type == BackgroundPage || type == Sidebar);
    if (context.content_script_extension_uuid().has_value())
        return;
    auto const& origin = context.document().origin();
    // NB: The window of a background page is the one that it acts from, which the browser keeps up to date, and a page
    //     that acts from no window, as when there is none, has none whose views it could ask for.
    Optional<u64> wanted_window;
    if (window_id == -2)
        wanted_window = web_extensions_current_window_id(context);
    else if (window_id >= 0)
        wanted_window = static_cast<u64>(window_id);
    // NB: The WindowProxy of each view is at the same index of the rooted list, which keeps it alive while the callbacks
    //     run script.
    struct View {
        ExtensionViewType type;
        i64 tab_id;
        i64 window_id;
        HTML::CrossProcessId document_id;
    };
    Vector<View> views;
    GC::RootVector<GC::Ref<HTML::WindowProxy>> window_proxies;
    for (auto const& it : contexts()) {
        for (auto const& weak_context : it.value) {
            auto view_context = weak_context.ptr();
            if (!view_context || view_context->content_script_extension_uuid().has_value())
                continue;
            auto& document = view_context->document();
            auto navigable = document.navigable();
            if (!document.is_fully_active() || !navigable || !navigable->is_top_level_traversable() || !document.browsing_context())
                continue;
            auto& page = document.page();
            auto view_type = page.extension_view_type();
            if (view_type == None || (type != None && view_type != type))
                continue;
            if (tab_id >= 0 && page.extension_tab_id() != static_cast<u64>(tab_id))
                continue;
            // NB: A background page acts from a window, but is in none.
            auto view_window_id = view_type == BackgroundPage ? Optional<u64> {} : page.extension_window_id();
            if (wanted_window.has_value() && view_window_id != wanted_window)
                continue;
            if (!document.origin().is_same_origin(origin))
                continue;
            auto* window_proxy = document.browsing_context()->window_proxy();
            if (!window_proxy)
                continue;
            window_proxies.append(*window_proxy);
            auto view_tab_id = view_type == Tab && page.extension_tab_id().has_value() ? static_cast<i64>(*page.extension_tab_id()) : -1;
            views.append({ view_type, view_tab_id, view_window_id.has_value() ? static_cast<i64>(*view_window_id) : -1, document.optional_id().value_or({}) });
        }
    }
    for (size_t i = 0; i < views.size(); ++i) {
        auto const& view = views[i];
        auto document_id = document_id_for_api(view.document_id);
        on_view(ctx, window_proxies[i].ptr(), to_underlying(view.type), view.tab_id, view.window_id, document_id.bytes());
    }
}

// The URLs of the hosts that the extension has permissions for, whose responses its pages read without CORS.
class URLsOfHostPermissions final : public Fetch::Fetching::URLSet {
public:
    explicit URLsOfHostPermissions(NonnullRefPtr<MatchPatternSet const> patterns)
        : m_patterns(move(patterns))
    {
    }

    virtual bool contains(URL::URL const& url) const override { return m_patterns->grants_host_of(url); }

private:
    NonnullRefPtr<MatchPatternSet const> m_patterns;
};

void set_hosted_extension(String uuid, String bootstrap_json)
{
    // https://developer.chrome.com/docs/extensions/develop/concepts/network-requests
    // INTEROP: A page of the extension reads the responses of the hosts that the extension has permissions for, with
    //          no CORS. Content scripts, which run with the origin of their page, do not.
    // NB: The Hub sends the extension's own processes only, never a process of web pages, what the extension may read.
    DOM::Document::ClipboardAccessGrantedByEmbedder clipboard_access;
    auto bootstrap = JsonValue::from_string(bootstrap_json);
    if (!bootstrap.is_error() && bootstrap.value().is_object()) {
        auto const& object = bootstrap.value().as_object();
        auto base_url = object.get_string("baseURL"sv).map([](auto const& url) { return URL::Parser::basic_parse(url); });
        auto permissions = object.get_object("permissions"sv);
        // NB: As in other browsers, the pages of the extension read the clipboard with clipboardRead, and write it
        //     with clipboardWrite, without the user's activation. The Hub checks the permissions again.
        if (auto api = permissions.has_value() ? permissions->get_array("api"sv) : Optional<JsonArray const&> {}; api.has_value()) {
            api->for_each([&](JsonValue const& permission) {
                if (!permission.is_string())
                    return;
                if (permission.as_string() == "clipboardRead"sv)
                    clipboard_access.read = true;
                else if (permission.as_string() == "clipboardWrite"sv)
                    clipboard_access.write = true;
            });
        }
        auto hosts = permissions.has_value() ? permissions->get_array("hosts"sv) : Optional<JsonArray const&> {};
        if (base_url.has_value() && base_url->has_value() && hosts.has_value()) {
            Vector<String> patterns;
            hosts->for_each([&](JsonValue const& host) {
                if (host.is_string())
                    patterns.append(host.as_string());
            });
            // NB: Patterns that are not valid let the extension's pages read no URL without CORS.
            RefPtr<Fetch::Fetching::URLSet const> urls;
            if (auto set = MatchPatternSet::create(patterns))
                urls = adopt_ref(*new URLsOfHostPermissions(set.release_nonnull()));
            Fetch::Fetching::set_urls_readable_by_origin((*base_url)->origin(), move(urls));
        }
    }
    hosted_extension() = HostedExtension { move(uuid), move(bootstrap_json), clipboard_access };
}

void revoke_content_script_page_access(u64 extension_load_serial)
{
    unloaded_load_serials().set(extension_load_serial);
    for (auto const& [_, document_contexts] : contexts()) {
        for (auto const& context : document_contexts) {
            if (context && context->content_script_extension_uuid().has_value() && context->extension_load_serial() == extension_load_serial && context->handler())
                web_extensions_revoke_page_access(*context->handler());
        }
    }
}

void hosted_extension_did_unload()
{
    // NB: The origin does not matter, as no URL is readable.
    Fetch::Fetching::set_urls_readable_by_origin(URL::Origin::create_opaque(), nullptr);

    // NB: Pages that outlive the extension lose its clipboard permissions, so that their calls fail as on other pages
    //     rather than pass here for the Hub to drop.
    if (auto& extension = hosted_extension(); extension.has_value())
        extension->clipboard_access = {};
    for (auto const& [document_id, document_contexts] : contexts()) {
        for (auto const& context : document_contexts) {
            if (context && !context->content_script_extension_uuid().has_value())
                context->document().set_clipboard_access_granted_by_embedder({});
        }
    }
}

// Called by Bindings/Rust/src/html/environments.rs.
extern "C" bool web_extensions_process_hosts_extension_pages();

bool web_extensions_process_hosts_extension_pages()
{
    return hosted_extension().has_value();
}

// The document has its Window and its ID, and no script of it ran yet.
static void document_was_created(DOM::Document& document)
{
    auto const& extension = hosted_extension();
    if (!extension.has_value())
        return;
    // Only the documents of the extension's own origin are its pages. A web page that one of them embeds is not.
    auto const& origin = document.origin();
    if (origin.is_opaque() || !URL::is_extension_scheme(origin.scheme().value_or({})) || origin.host().serialize() != extension->uuid)
        return;
    auto window = document.window();
    if (!window || &window->associated_document() != &document)
        return;

    // NB: The page that the Hub generates from background.scripts runs them in order, and a script that one of them
    //     inserts runs after them all, as in other browsers.
    auto is_generated_background_page = document.url().serialize_path() == "/_generated_background_page.html"sv;
    if (is_generated_background_page)
        DOM::RustFFI::rust_html_document_make_script_inserted_scripts_wait_for_parsing(&document);

    // NB: A document that takes over the Window of the initial about:blank document replaces that document's context,
    //     as the surface script replaces its API objects.
    for (auto& [document_id, document_contexts] : contexts()) {
        document_contexts.remove_all_matching([&](auto const& context) {
            if (!context)
                return true;
            if (context->content_script_extension_uuid().has_value() || context->document().window() != window)
                return false;
            context->tear_down(PendingRequests::Drop);
            return true;
        });
    }
    contexts().remove_all_matching([](auto const&, auto const& document_contexts) { return document_contexts.is_empty(); });

    document.set_clipboard_access_granted_by_embedder(extension->clipboard_access);

    auto context = document.heap().allocate<ExtensionContext>(document, OptionalNone {});
    if (is_generated_background_page)
        context->hold_deliveries();
    document.web_extension_contexts().append(context);
    contexts().ensure(document.id()).append(context);

    auto& settings = document.relevant_settings_object();
    HTML::TemporaryExecutionContext execution_context { settings };
    auto script = HTML::ClassicScript::create("ladybird-extension-api.js", Utf16String::from_utf8(extension_api_surface_script_source), settings, settings.api_base_url());
    web_extensions_run_surface_script(script, context, Utf16String::from_utf8(extension->bootstrap_json).into_raw(), false);
}

// Called by Bindings/Rust/src/dom/document.rs.
extern "C" {
void web_extensions_document_was_created(DOM::Document&, HTML::NavigationParams const&);
void web_extensions_initial_document_was_created(DOM::Document&);
}

void web_extensions_document_was_created(DOM::Document& document, HTML::NavigationParams const& navigation_params)
{
    document_was_created(document);
    document_has_content_scripts(document, navigation_params.initialization.content_scripts);
}

void web_extensions_initial_document_was_created(DOM::Document& document)
{
    // NB: The surface script runs in the middle of creating a navigable, where script of the page must not run. So, the
    //     microtasks that the page has queued wait for the next checkpoint.
    auto& event_loop = HTML::main_thread_event_loop();
    event_loop.defer_microtask_checkpoints();
    document_was_created(document);
    event_loop.resume_microtask_checkpoints();
}

void load_reached_document(DOM::Document& document, String const& extension_uuid, u64 extension_load_serial)
{
    auto& latest = latest_load_serials().ensure(document.id()).ensure(extension_uuid, [&] { return extension_load_serial; });
    latest = max(latest, extension_load_serial);
    auto existing = find_context(document.id(), extension_uuid);
    if (!existing || existing->extension_load_serial() >= latest)
        return;
    // NB: The extension loaded again, so the API of its scripts of the load before stops working at once, even if the
    //     scripts of the new load wait for their time to run. Until then, what the new load sends to the document's
    //     content scripts of the extension finds no API there, rather than that of the load before.
    contexts().get(document.id())->remove_all_matching([&](auto const& context) { return context.ptr() == existing; });
    existing->tear_down(PendingRequests::Reject);
}

bool content_script_load_is_current(DOM::Document& document, String const& extension_uuid, u64 extension_load_serial)
{
    if (unloaded_load_serials().contains(extension_load_serial))
        return false;
    load_reached_document(document, extension_uuid, extension_load_serial);
    return extension_load_serial >= latest_load_serials().get(document.id())->get(extension_uuid).value();
}

bool create_content_script_context(DOM::Document& document, String const& extension_uuid, u64 extension_load_serial, String const& bootstrap_json, GC::Cell& world_realm)
{
    if (!content_script_load_is_current(document, extension_uuid, extension_load_serial))
        return false;
    if (auto existing = find_context(document.id(), extension_uuid))
        return true;
    auto context = document.heap().allocate<ExtensionContext>(document, extension_uuid, extension_load_serial);
    document.web_extension_contexts().append(context);
    contexts().ensure(document.id()).append(context);

    auto& settings = document.relevant_settings_object();
    HTML::TemporaryExecutionContext execution_context { settings };
    // OPTIMIZATION: The surface script runs in every document with content scripts, so it is compiled once.
    // NB: Its text is not kept here, as LibJS could not free it then once it parks the text.
    auto script = HTML::ClassicScript::create_cached("ladybird-extension-api.js", Utf16String::from_utf8(extension_api_surface_script_source), settings, settings.api_base_url(), "extension surface script"_utf16, world_realm);
    web_extensions_run_surface_script(script, context, Utf16String::from_utf8(bootstrap_json).into_raw(), true);
    return true;
}

void document_is_going_away(DOM::Document& document)
{
    if (contexts().is_empty() && latest_load_serials().is_empty())
        return;
    latest_load_serials().remove(document.id());
    auto document_contexts = contexts().take(document.id());
    if (!document_contexts.has_value())
        return;
    for (auto const& context : *document_contexts) {
        if (context)
            context->tear_down(PendingRequests::Drop);
    }
}

bool take_user_script_api_script_turn(DOM::Document& document, String const& extension_uuid)
{
    auto context = find_context(document.id(), extension_uuid);
    return context && context->take_user_script_api_script_turn();
}

bool user_script_api_script_ran(DOM::Document& document, String const& extension_uuid)
{
    auto context = find_context(document.id(), extension_uuid);
    return context && context->ran_user_script_api_script();
}

void fire_before_user_script(DOM::Document& document, String const& extension_uuid, GC::Cell& user_script_realm, String const& metadata_json)
{
    auto context = find_context(document.id(), extension_uuid);
    if (!context || !context->handler())
        return;
    web_extensions_call_handler_before_user_script(*context->handler(), user_script_realm, Utf16String::from_utf8(metadata_json).into_raw());
}

// Whether the details of the webRequest event, its second argument after the IDs of the listeners, tell of a request that
// a synchronous send() of this process waits for. The documents of an extension share one event loop, so the pause stops
// the listeners of each of them.
static bool is_synchronous_request_of_this_process(String const& arguments_json)
{
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() < 2)
        return false;
    auto const& details = arguments.value().as_array().at(1);
    if (!details.is_object())
        return false;
    auto url = details.as_object().get_string("url"sv);
    auto method = details.as_object().get_string("method"sv);
    if (!url.has_value() || !method.has_value())
        return false;
    auto parsed_url = URL::Parser::basic_parse(*url);
    if (!parsed_url.has_value())
        return false;
    struct {
        URL::URL const& url;
        StringView method;
    } wanted { *parsed_url, *method };
    return web_xhr_waits_for_a_synchronous_request(&wanted, [](void const* context, Fetch::Infrastructure::Request const& request) {
        auto const& wanted_request = *static_cast<decltype(wanted) const*>(context);
        return request.current_url() == wanted_request.url && request.method() == wanted_request.method;
    });
}

bool deliver_event(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 token, String event_name, String arguments_json, RequestOfThisProcess request_of_this_process)
{
    auto context = find_context(document_id, content_script_extension_uuid);
    if (!context || !context->handler())
        return false;
    if (token != 0)
        context->did_receive_event(token);
    // NB: A synchronous request pauses the event loop of the process, so no blocking listener in it can answer for the
    //     request until it ends, which it never would. That request goes on without them. Every other event waits for
    //     the pause to end, as the answers of the listeners do. Only the Hub can tell that the request is of this process,
    //     so that a request of a page elsewhere with the same URL and method never goes without them.
    // FIXME: An asynchronous request of this process with the same URL and method, made during the pause, also goes on
    //        without them.
    if (token != 0 && request_of_this_process == RequestOfThisProcess::Yes && event_name.starts_with_bytes("webRequest."sv) && HTML::main_thread_event_loop().execution_paused() && is_synchronous_request_of_this_process(arguments_json)) {
        context->reply(token, false, false, {}, {});
        return true;
    }
    HeldDelivery delivery { nullptr, token, move(event_name), move(arguments_json) };
    // NB: A blocking webRequest event holds a request until it is answered, and that request may be one that the
    //     background scripts wait for, so it is never held.
    if (token != 0 && delivery.error_or_event_name->starts_with_bytes("webRequest."sv))
        context->deliver_now(delivery);
    else
        context->deliver(move(delivery));
    return true;
}

void retire_event(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 token)
{
    if (auto context = find_context(document_id, content_script_extension_uuid))
        context->did_retire_event(token);
}

void deliver_response_filter_data(HTML::CrossProcessId document_id, u64 filter_id, ReadonlyBytes data)
{
    if (auto context = find_context(document_id, {}))
        context->deliver_response_filter_data(filter_id, data);
}

void end_response_filter(HTML::CrossProcessId document_id, u64 filter_id, Optional<String> const& error)
{
    if (auto context = find_context(document_id, {}))
        context->end_response_filter(filter_id, error);
}

}

namespace Web::DOM {

// NB: The parser of the page that the Hub generates from background.scripts is done with them, or will not finish.
void RustFFI::web_html_document_parser_scripts_are_done(Node* node)
{
    auto document_contexts = WebExtensions::contexts().get(as<Document>(*node).id());
    if (!document_contexts.has_value())
        return;
    for (auto const& context : *document_contexts) {
        if (context)
            context->release_held_deliveries();
    }
}

}
