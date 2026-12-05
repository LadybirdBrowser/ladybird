/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/Location.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CrossOrigin/AbstractOperations.h>
#include <LibWeb/HTML/DOMStringList.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Location.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(Location);

// https://html.spec.whatwg.org/multipage/history.html#the-location-interface
Location::Location(Window& window)
    : m_window(GC::Ref<Window> { window })
{
}

Location::Location(RemoteWindow& window)
    : m_window(GC::Ref<RemoteWindow> { window })
{
}

GC::Ptr<Window> Location::window() const
{
    if (auto const* window = m_window.get_pointer<GC::Ref<Window>>())
        return *window;
    return nullptr;
}

GC::Ptr<RemoteWindow> Location::remote_window() const
{
    if (auto const* window = m_window.get_pointer<GC::Ref<RemoteWindow>>())
        return *window;
    return nullptr;
}

GC::Ptr<Bindings::Wrappable> Location::relevant_global_impl() const
{
    return window();
}

Location::~Location() = default;

void Location::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_window.visit([&](auto const& window) { visitor.visit(window); });
    visitor.visit(m_empty_dom_string_list);
}

}

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/history.html#relevant-document
GC::Ptr<DOM::Document> Location::relevant_document() const
{
    // A Location object has an associated relevant Document, which is this Location object's
    // relevant global object's browsing context's active document, if this Location object's
    // relevant global object's browsing context is non-null, and null otherwise.
    auto browsing_context = window()->browsing_context();
    return browsing_context ? browsing_context->active_document() : nullptr;
}

bool Location::has_relevant_document() const
{
    // NB: A relevant global object hosted by another process has a browsing context, and so a relevant Document,
    //     exactly while it has a navigable.
    if (auto remote_window = this->remote_window())
        return remote_window->navigable() != nullptr;
    return relevant_document() != nullptr;
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#location-object-navigate
WebIDL::ExceptionOr<void> Location::navigate(URL::URL url, NavigationHistoryBehavior history_handling)
{
    // 1. Let navigable be location's relevant global object's navigable.
    // INTEROP: Other browsers keep a window reused from an initial about:blank with the about:blank until the new
    //          document commits, so its Location navigates the about:blank's navigable. Take the relevant Document's.
    // FIXME: Associate a reused window with the new document when it is made active, not when it is created, which
    //        leaves the window without a navigable meanwhile.
    auto navigable = m_window.visit(
        [&](GC::Ref<Window> const&) -> GC::Ptr<Navigable> { return relevant_document()->navigable(); },
        [](GC::Ref<RemoteWindow> const& window) -> GC::Ptr<Navigable> { return window->navigable(); });
    if (!navigable)
        return {};

    // 2. Let sourceDocument be the incumbent global object's associated Document.
    auto& source_document = incumbent_window().associated_document();

    // 3. If location's relevant Document is not yet completely loaded, and the incumbent global object does not have transient activation, then set historyHandling to "replace".
    // NB: The relevant Document is navigable's active document.
    if (!navigable->active_document_is_completely_loaded() && !incumbent_window().has_transient_activation()) {
        history_handling = NavigationHistoryBehavior::Replace;
    }

    // 4. Navigate navigable to url using sourceDocument, with exceptionsEnabled set to true and historyHandling set to historyHandling.
    TRY(navigable->navigate({ .url = move(url),
        .source_document = source_document,
        .exceptions_enabled = true,
        .history_handling = history_handling }));

    return {};
}

// https://html.spec.whatwg.org/multipage/history.html#concept-location-url
URL::URL Location::url() const
{
    // A Location object has an associated url, which is this Location object's relevant Document's URL,
    // if this Location object's relevant Document is non-null, and about:blank otherwise.
    auto const relevant_document = this->relevant_document();
    return relevant_document ? relevant_document->url() : URL::about_blank();
}

// https://html.spec.whatwg.org/multipage/history.html#dom-location-href
WebIDL::ExceptionOr<Utf16String> Location::href() const
{
    // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings object's origin, then throw a "SecurityError" DOMException.
    auto const relevant_document = this->relevant_document();
    if (relevant_document && !relevant_document->origin().is_same_origin_domain(entry_settings_object().origin()))
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    // 2. Return this's url, serialized.
    return utf16_string_from_url_ascii(url().serialize());
}

// https://html.spec.whatwg.org/multipage/history.html#the-location-interface:dom-location-href-2
WebIDL::ExceptionOr<void> Location::set_href(Utf16String const& new_href)
{
    // 1. If this's relevant Document is null, then return.
    if (!has_relevant_document())
        return {};

    // 2. Let url be the result of encoding-parsing a URL given the given value, relative to the entry settings object.
    auto url = entry_settings_object().encoding_parse_url(new_href.utf16_view());

    // 3. If url is failure, then throw a "SyntaxError" DOMException.
    if (!url.has_value())
        return WebIDL::SyntaxError::create(Utf16String::formatted("Invalid URL '{}'", new_href));

    // 4. Location-object navigate this to url.
    TRY(navigate(url.release_value()));

    return {};
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-origin
WebIDL::ExceptionOr<Utf16String> Location::origin() const
{
    // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings object's origin, then throw a "SecurityError" DOMException.
    auto const relevant_document = this->relevant_document();
    if (relevant_document && !relevant_document->origin().is_same_origin_domain(entry_settings_object().origin()))
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    // 2. Return the serialization of this's url's origin.
    return utf16_string_from_url_ascii(url().origin().serialize());
}

// NB: libweb_rust runs the steps after the security check, see Rust/src/html/location.rs.
WebIDL::ExceptionOr<Utf16String> Location::member(DOM::RustFFI::LocationMember member) const
{
    // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings object's origin, then throw a "SecurityError" DOMException.
    auto const relevant_document = this->relevant_document();
    if (relevant_document && !relevant_document->origin().is_same_origin_domain(entry_settings_object().origin()))
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    auto url = this->url();
    auto rust_url = url.to_rust();
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_location_member(&rust_url, member));
}

// NB: libweb_rust runs the steps that change copyURL, see Rust/src/html/location.rs.
WebIDL::ExceptionOr<void> Location::set_member(DOM::RustFFI::LocationMember member, Utf16String const& value)
{
    // 1. If this's relevant Document is null, then return.
    auto const relevant_document = this->relevant_document();
    if (!relevant_document)
        return {};

    // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then throw a "SecurityError" DOMException.
    if (!relevant_document->origin().is_same_origin_domain(entry_settings_object().origin()))
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    // 3. Let copyURL be a copy of this's url.
    auto url = this->url();
    auto rust_url = url.to_rust();
    URL::URL copy_url;
    auto result = DOM::RustFFI::rust_html_location_set_member(&rust_url, member, value.raw_identity(), &copy_url, [](void* copy_url, void const* rust_url) {
        URL::URL::set_from_rust_callback(copy_url, static_cast<URL::FFI::RustUrl const*>(rust_url));
    });
    switch (result) {
    case DOM::RustFFI::LocationSetterResult::Return:
        return {};
    case DOM::RustFFI::LocationSetterResult::SyntaxError:
        return WebIDL::SyntaxError::create(Utf16String::formatted("Failed to set protocol. '{}' is an invalid protocol", value));
    case DOM::RustFFI::LocationSetterResult::Navigate:
        // Location-object navigate this to copyURL.
        return navigate(move(copy_url));
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-ancestororigins
WebIDL::ExceptionOr<GC::Ref<DOMStringList>> Location::ancestor_origins() const
{
    // NB: A window hosted by another process is always cross-origin, so step 2 would throw for it.
    if (remote_window())
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    // 1. If this's relevant Document is null, then return this's empty DOMStringList.
    // INTEROP: Browsers discard the navigables of a removed navigable container right away, while the spec only
    //          destroys their documents in a later task. So we treat the relevant Document of a navigable in a
    //          destroyed subtree as null, except while it is being unloaded, as Window's top and parent getters do.
    auto const relevant_document = this->relevant_document();
    auto const has_been_discarded = [&] {
        auto navigable = relevant_document->navigable();
        return navigable && navigable->is_in_a_destroyed_subtree() && relevant_document->unload_counter() == 0;
    };
    if (!relevant_document || has_been_discarded()) {
        if (!m_empty_dom_string_list)
            m_empty_dom_string_list = DOMStringList::create({});
        return GC::Ref { *m_empty_dom_string_list };
    }

    // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
    //    throw a "SecurityError" DOMException.
    if (!relevant_document->origin().is_same_origin_domain(entry_settings_object().origin()))
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    // 3. Assert: this's relevant Document's ancestor origins list is not null.
    auto ancestor_origins_list = relevant_document->ancestor_origins_list();
    VERIFY(ancestor_origins_list);

    // 4. Otherwise, return this's relevant Document's ancestor origins list.
    return GC::Ref { *ancestor_origins_list };
}

// https://html.spec.whatwg.org/multipage/history.html#dom-location-protocol
WebIDL::ExceptionOr<Utf16String> Location::protocol() const
{
    return member(DOM::RustFFI::LocationMember::Protocol);
}

WebIDL::ExceptionOr<void> Location::set_protocol(Utf16String const& value)
{
    return set_member(DOM::RustFFI::LocationMember::Protocol, value);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
WebIDL::ExceptionOr<Utf16String> Location::host() const
{
    return member(DOM::RustFFI::LocationMember::Host);
}

WebIDL::ExceptionOr<void> Location::set_host(Utf16String const& value)
{
    return set_member(DOM::RustFFI::LocationMember::Host, value);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
WebIDL::ExceptionOr<Utf16String> Location::hostname() const
{
    return member(DOM::RustFFI::LocationMember::Hostname);
}

WebIDL::ExceptionOr<void> Location::set_hostname(Utf16String const& value)
{
    return set_member(DOM::RustFFI::LocationMember::Hostname, value);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
WebIDL::ExceptionOr<Utf16String> Location::port() const
{
    return member(DOM::RustFFI::LocationMember::Port);
}

WebIDL::ExceptionOr<void> Location::set_port(Utf16String const& value)
{
    return set_member(DOM::RustFFI::LocationMember::Port, value);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
WebIDL::ExceptionOr<Utf16String> Location::pathname() const
{
    return member(DOM::RustFFI::LocationMember::Pathname);
}

WebIDL::ExceptionOr<void> Location::set_pathname(Utf16String const& value)
{
    return set_member(DOM::RustFFI::LocationMember::Pathname, value);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
WebIDL::ExceptionOr<Utf16String> Location::search() const
{
    return member(DOM::RustFFI::LocationMember::Search);
}

WebIDL::ExceptionOr<void> Location::set_search(Utf16String const& value)
{
    return set_member(DOM::RustFFI::LocationMember::Search, value);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
WebIDL::ExceptionOr<Utf16String> Location::hash() const
{
    return member(DOM::RustFFI::LocationMember::Hash);
}

WebIDL::ExceptionOr<void> Location::set_hash(Utf16String const& value)
{
    return set_member(DOM::RustFFI::LocationMember::Hash, value);
}

// https://html.spec.whatwg.org/multipage/history.html#dom-location-reload
WebIDL::ExceptionOr<void> Location::reload() const
{
    // 1. Let document be this's relevant Document.
    auto document = relevant_document();

    // 2. If document is null, then return.
    if (!document)
        return {};

    // 3. If document's origin is not same origin-domain with the entry settings object's origin, then throw a "SecurityError" DOMException.
    if (!document->origin().is_same_origin_domain(entry_settings_object().origin()))
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    // 4. Reload document's node navigable.
    if (auto navigable = document->navigable())
        navigable->reload();

    return {};
}

// https://html.spec.whatwg.org/multipage/history.html#dom-location-replace
WebIDL::ExceptionOr<void> Location::replace(Utf16String const& url)
{
    // 1. If this's relevant Document is null, then return.
    if (!has_relevant_document())
        return {};

    // 2. Let urlRecord be the result of encoding-parsing a URL given url, relative to the entry settings object.
    auto replace_url = entry_settings_object().encoding_parse_url(url.utf16_view());

    // 3. If urlRecord is failure, then throw a "SyntaxError" DOMException.
    if (!replace_url.has_value())
        return WebIDL::SyntaxError::create(Utf16String::formatted("Invalid URL '{}'", url));

    // 4. Location-object navigate this to urlRecord given "replace".
    TRY(navigate(replace_url.release_value(), NavigationHistoryBehavior::Replace));

    return {};
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-assign
WebIDL::ExceptionOr<void> Location::assign(Utf16String const& url)
{
    // 1. If this's relevant Document is null, then return.
    auto const relevant_document = this->relevant_document();
    if (!relevant_document)
        return {};

    // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then throw a "SecurityError" DOMException.
    if (!relevant_document->origin().is_same_origin_domain(entry_settings_object().origin()))
        return WebIDL::SecurityError::create("Location's relevant document is not same origin-domain with the entry settings object's origin"_utf16);

    // 3. Let urlRecord be the result of encoding-parsing a URL given url, relative to the entry settings object.
    auto assign_url = entry_settings_object().encoding_parse_url(url.utf16_view());

    // 4. If urlRecord is failure, then throw a "SyntaxError" DOMException.
    if (!assign_url.has_value())
        return WebIDL::SyntaxError::create(Utf16String::formatted("Invalid URL '{}'", url));

    // 5. Location-object navigate this to urlRecord.
    TRY(navigate(assign_url.release_value()));

    return {};
}

}

// NB: The exports for the Rust bindings of Location, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/bindings/location.rs and Libraries/LibWeb/Bindings/Rust/src/html/location.rs.
namespace Web::HTML {

enum class LocationString : u8 {
    Href,
    Origin,
    Protocol,
    Host,
    Hostname,
    Port,
    Pathname,
    Search,
    Hash,
};

enum class LocationSteps : u8 {
    SetHref,
    SetProtocol,
    SetHost,
    SetHostname,
    SetPort,
    SetPathname,
    SetSearch,
    SetHash,
    Assign,
    Replace,
    Reload,
};

// What the steps of a member did, for the Rust bindings.
enum class LocationStepsResult : u8 {
    Completed,
    Threw,
    // NB: The Location is not same origin-domain with the current settings object, so the Rust bindings perform the
    //     rest of the security check that they deferred to the steps, and call them again if it passes.
    NeedsCrossOriginSecurityCheck,
};

extern "C" {
u8 web_html_location_string(DOM::RustFFI::HookException*, Bindings::Wrappable*, bool security_check_deferred, LocationString, FlatPtr* result);
u8 web_html_location_steps(DOM::RustFFI::HookException*, Bindings::Wrappable*, bool security_check_deferred, LocationSteps, FlatPtr value);
u8 web_html_location_ancestor_origins(DOM::RustFFI::HookException*, Bindings::Wrappable*, bool security_check_deferred, DOMStringList** result);

bool web_html_location_is_same_origin(Bindings::Wrappable*);
}

// IsPlatformObjectSameOrigin(O) for the Location object that a wrapper wraps, which the internal methods of Location
// objects that the Rust bindings implement ask first.
bool web_html_location_is_same_origin(Bindings::Wrappable* location)
{
    return is_platform_object_same_origin(static_cast<Location&>(*location));
}

// NB: Performing a security check on a Location object that is same origin-domain with the current settings object
//     returns before anything else. The Rust bindings perform the rest of the check on any other one.
static bool needs_cross_origin_security_check(Location const& location, bool security_check_deferred)
{
    return security_check_deferred && !is_platform_object_same_origin(location);
}

template<typename T>
static u8 result_of(DOM::RustFFI::HookException& exception, WebIDL::ExceptionOr<T>& result)
{
    if (!result.is_exception())
        return to_underlying(LocationStepsResult::Completed);
    DOM::store_hook_exception(exception, result.release_error());
    return to_underlying(LocationStepsResult::Threw);
}

u8 web_html_location_string(DOM::RustFFI::HookException* exception, Bindings::Wrappable* wrappable, bool security_check_deferred, LocationString which, FlatPtr* result)
{
    *result = 0;
    auto& location = static_cast<Location&>(*wrappable);
    if (needs_cross_origin_security_check(location, security_check_deferred))
        return to_underlying(LocationStepsResult::NeedsCrossOriginSecurityCheck);
    auto string = [&]() -> WebIDL::ExceptionOr<Utf16String> {
        switch (which) {
        case LocationString::Href:
            return location.href();
        case LocationString::Origin:
            return location.origin();
        case LocationString::Protocol:
            return location.protocol();
        case LocationString::Host:
            return location.host();
        case LocationString::Hostname:
            return location.hostname();
        case LocationString::Port:
            return location.port();
        case LocationString::Pathname:
            return location.pathname();
        case LocationString::Search:
            return location.search();
        case LocationString::Hash:
            return location.hash();
        }
        VERIFY_NOT_REACHED();
    }();
    auto status = result_of(*exception, string);
    if (!string.is_error())
        *result = string.release_value().to_raw_leaked();
    return status;
}

u8 web_html_location_steps(DOM::RustFFI::HookException* exception, Bindings::Wrappable* wrappable, bool security_check_deferred, LocationSteps which, FlatPtr value)
{
    auto& location = static_cast<Location&>(*wrappable);
    if (needs_cross_origin_security_check(location, security_check_deferred))
        return to_underlying(LocationStepsResult::NeedsCrossOriginSecurityCheck);
    auto string = [&] { return Utf16String::from_raw(value); };
    auto result = [&]() -> WebIDL::ExceptionOr<void> {
        switch (which) {
        case LocationSteps::SetHref:
            return location.set_href(string());
        case LocationSteps::SetProtocol:
            return location.set_protocol(string());
        case LocationSteps::SetHost:
            return location.set_host(string());
        case LocationSteps::SetHostname:
            return location.set_hostname(string());
        case LocationSteps::SetPort:
            return location.set_port(string());
        case LocationSteps::SetPathname:
            return location.set_pathname(string());
        case LocationSteps::SetSearch:
            return location.set_search(string());
        case LocationSteps::SetHash:
            return location.set_hash(string());
        case LocationSteps::Assign:
            return location.assign(string());
        case LocationSteps::Replace:
            return location.replace(string());
        case LocationSteps::Reload:
            return location.reload();
        }
        VERIFY_NOT_REACHED();
    }();
    return result_of(*exception, result);
}

u8 web_html_location_ancestor_origins(DOM::RustFFI::HookException* exception, Bindings::Wrappable* wrappable, bool security_check_deferred, DOMStringList** result)
{
    *result = nullptr;
    auto& location = static_cast<Location&>(*wrappable);
    if (needs_cross_origin_security_check(location, security_check_deferred))
        return to_underlying(LocationStepsResult::NeedsCrossOriginSecurityCheck);
    auto ancestor_origins = location.ancestor_origins();
    auto status = result_of(*exception, ancestor_origins);
    if (!ancestor_origins.is_error())
        *result = ancestor_origins.release_value().ptr();
    return status;
}

}
