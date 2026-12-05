/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibGC/RootVector.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Completion.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/Object.h>
#include <LibJS/Runtime/PrimitiveString.h>
#include <LibJS/Runtime/PropertyDescriptor.h>
#include <LibJS/Runtime/PropertyKey.h>
#include <LibWeb/Bindings/Location.h>
#include <LibWeb/Bindings/RustSerialization.h>
#include <LibWeb/Bindings/WrapperWorld.h>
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

namespace Web::Bindings {

// NB: The Rust bindings implement the members of Location that cross-origin access allows.
GC::Ref<JS::NativeFunction> create_location_cross_origin_method(JS::Realm& realm, Utf16FlyString const& property)
{
    VERIFY(property == u"replace"sv);
    return JS::NativeFunction::create(realm, web_rust_location_cross_origin_function(LocationCrossOriginFunction::Replace), 1, property);
}

GC::Ref<JS::NativeFunction> create_location_cross_origin_setter(JS::Realm& realm, Utf16FlyString const& property)
{
    VERIFY(property == u"href"sv);
    return JS::NativeFunction::create(realm, web_rust_location_cross_origin_function(LocationCrossOriginFunction::HrefSetter), 1, property, &realm, "set"sv);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface
void initialize_location_object(JS::Realm& realm, JS::HostObject& location_wrapper)
{
    auto& vm = realm.vm();

    // 2. Let valueOf be location's relevant realm.[[Intrinsics]].[[%Object.prototype.valueOf%]].
    auto& intrinsics = realm.intrinsics();
    auto value_of_function = intrinsics.object_prototype()->get_without_side_effects(vm.names.valueOf);

    // 3. Perform ! location.[[DefineOwnProperty]]("valueOf", { [[Value]]: valueOf, [[Writable]]: false, [[Enumerable]]: false, [[Configurable]]: false }).
    auto value_of_property_descriptor = JS::PropertyDescriptor {
        .value = value_of_function,
        .writable = false,
        .enumerable = false,
        .configurable = false,
    };

    // NB: The spec initializes Location non-lazily, so this creation-time define always observes a same-origin Location.
    //     Pass the known-absent current descriptor explicitly because our lazy initialization may otherwise make
    //     OrdinaryDefineOwnProperty ask Location's custom [[GetOwnProperty]], which can take the cross-origin path.
    Optional<JS::PropertyDescriptor> no_current_property;
    MUST(location_wrapper.ordinary_define_own_property(vm.names.valueOf, value_of_property_descriptor, &no_current_property));

    // 4. Perform ! location.[[DefineOwnProperty]](%Symbol.toPrimitive%, { [[Value]]: undefined, [[Writable]]: false, [[Enumerable]]: false, [[Configurable]]: false }).
    auto to_primitive_property_descriptor = JS::PropertyDescriptor {
        .value = JS::js_undefined(),
        .writable = false,
        .enumerable = false,
        .configurable = false,
    };
    MUST(location_wrapper.ordinary_define_own_property(vm.well_known_symbol_to_primitive(), to_primitive_property_descriptor, &no_current_property));

    // 5. Set the value of the [[DefaultProperties]] internal slot of location to location.[[OwnPropertyKeys]]().
    // NB: [[DefaultProperties]] is only consulted by [[GetOwnProperty]] and [[DefineOwnProperty]] steps that we don't
    //     implement, see https://github.com/whatwg/html/issues/4157.
}

namespace {

struct LocationWrapperTraits {
    static HTML::Location const& location_of(JS::HostObject const& wrapper)
    {
        return wrapped_implementation_of<HTML::Location>(wrapper);
    }

    // 7.10.5.1 [[GetPrototypeOf]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-getprototypeof
    static JS::ThrowCompletionOr<JS::Object*> get_prototype_of(JS::HostObject const& wrapper)
    {
        // 1. If IsPlatformObjectSameOrigin(this) is true, then return ! OrdinaryGetPrototypeOf(this).
        if (HTML::is_platform_object_same_origin(location_of(wrapper)))
            return MUST(wrapper.ordinary_get_prototype_of());

        // 2. Return null.
        return nullptr;
    }

    // 7.10.5.2 [[SetPrototypeOf]] ( V ), https://html.spec.whatwg.org/multipage/history.html#location-setprototypeof
    static JS::ThrowCompletionOr<bool> set_prototype_of(JS::HostObject& wrapper, JS::Object* prototype)
    {
        // 1. Return ! SetImmutablePrototype(this, V).
        return MUST(wrapper.set_immutable_prototype(prototype));
    }

    // 7.10.5.3 [[IsExtensible]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-isextensible
    static JS::ThrowCompletionOr<bool> is_extensible(JS::HostObject const&)
    {
        // 1. Return true.
        return true;
    }

    // 7.10.5.4 [[PreventExtensions]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-preventextensions
    static JS::ThrowCompletionOr<bool> prevent_extensions(JS::HostObject&)
    {
        // 1. Return false.
        return false;
    }

    // 7.10.5.5 [[GetOwnProperty]] ( P ), https://html.spec.whatwg.org/multipage/history.html#location-getownproperty
    static JS::ThrowCompletionOr<Optional<JS::PropertyDescriptor>> get_own_property(JS::HostObject& wrapper, JS::PropertyKey const& property_key)
    {
        auto& vm = wrapper.vm();
        auto const& location = location_of(wrapper);

        // 1. If IsPlatformObjectSameOrigin(this) is true, then:
        if (HTML::is_platform_object_same_origin(location)) {
            // 1. Let desc be OrdinaryGetOwnProperty(this, P).
            auto descriptor = MUST(wrapper.ordinary_get_own_property(property_key));

            // 2. If the value of the [[DefaultProperties]] internal slot of this contains P, then set desc.[[Configurable]] to true.
            // NB: We don't do this, matching other engines and WPT, which report these properties as non-configurable.
            //     As written, this step lets OrdinaryDelete remove a default property, after which desc is undefined.
            //     Spec issue: https://github.com/whatwg/html/issues/4157

            // 3. Return desc.
            return descriptor;
        }

        // 2. Let property be CrossOriginGetOwnPropertyHelper(this, P).
        auto property = HTML::cross_origin_get_own_property_helper(wrapper, location, property_key);

        // 3. If property is not undefined, then return property.
        if (property.has_value())
            return property;

        // 4. Return ? CrossOriginPropertyFallback(P).
        return TRY(HTML::cross_origin_property_fallback(vm, property_key));
    }

    // 7.10.5.6 [[DefineOwnProperty]] ( P, Desc ), https://html.spec.whatwg.org/multipage/history.html#location-defineownproperty
    static JS::ThrowCompletionOr<bool> define_own_property(JS::HostObject& wrapper, JS::PropertyKey const& property_key, JS::PropertyDescriptor& descriptor, Optional<JS::PropertyDescriptor>* precomputed_get_own_property)
    {
        // 1. If IsPlatformObjectSameOrigin(this) is true, then:
        if (HTML::is_platform_object_same_origin(location_of(wrapper))) {
            // 1. If the value of the [[DefaultProperties]] internal slot of this contains P, then return false.
            // NB: This step only exists to compensate for [[GetOwnProperty]] reporting [[DefaultProperties]] as configurable,
            //     which we don't do. The default properties are non-configurable, so OrdinaryDefineOwnProperty already
            //     rejects any change to them. Spec issue: https://github.com/whatwg/html/issues/4157

            // 2. Return ? OrdinaryDefineOwnProperty(this, P, Desc).
            return ordinary_define_own_property_and_preserve_wrapper_if_needed(wrapper, property_key, descriptor, precomputed_get_own_property);
        }

        // 2. Throw a "SecurityError" DOMException.
        return throw_completion(*wrapper.vm().current_realm(), WebIDL::SecurityError::create(Utf16String::formatted("Can't define property '{}' on cross-origin object", property_key)));
    }

    // 7.10.5.7 [[Get]] ( P, Receiver ), https://html.spec.whatwg.org/multipage/history.html#location-get
    static JS::ThrowCompletionOr<JS::Value> get(JS::HostObject const& wrapper, JS::PropertyKey const& property_key, JS::Value receiver, JS::CacheableGetPropertyMetadata* cacheable_metadata, JS::Object::PropertyLookupPhase phase)
    {
        // 1. If IsPlatformObjectSameOrigin(this) is true, then return ? OrdinaryGet(this, P, Receiver).
        if (HTML::is_platform_object_same_origin(location_of(wrapper))) {
            auto may_cache_lookup = phase == JS::Object::PropertyLookupPhase::OwnProperty;
            return wrapper.ordinary_get(property_key, receiver, may_cache_lookup ? cacheable_metadata : nullptr, phase);
        }

        // 2. Return ? CrossOriginGet(this, P, Receiver).
        return HTML::cross_origin_get(wrapper.vm(), wrapper, property_key, receiver);
    }

    // 7.10.5.8 [[Set]] ( P, V, Receiver ), https://html.spec.whatwg.org/multipage/history.html#location-set
    static JS::ThrowCompletionOr<bool> set(JS::HostObject& wrapper, JS::PropertyKey const& property_key, JS::Value value, JS::Value receiver, JS::CacheableSetPropertyMetadata* cacheable_metadata, JS::Object::PropertyLookupPhase phase)
    {
        // 1. If IsPlatformObjectSameOrigin(this) is true, then return ? OrdinarySet(this, P, V, Receiver).
        if (HTML::is_platform_object_same_origin(location_of(wrapper))) {
            auto may_cache_lookup = phase == JS::Object::PropertyLookupPhase::OwnProperty;
            return wrapper.ordinary_set(property_key, value, receiver, may_cache_lookup ? cacheable_metadata : nullptr, phase);
        }

        // 2. Return ? CrossOriginSet(this, P, V, Receiver).
        return HTML::cross_origin_set(wrapper.vm(), wrapper, property_key, value, receiver);
    }

    // 7.10.5.9 [[Delete]] ( P ), https://html.spec.whatwg.org/multipage/history.html#location-delete
    static JS::ThrowCompletionOr<bool> delete_property(JS::HostObject& wrapper, JS::PropertyKey const& property_key)
    {
        // 1. If IsPlatformObjectSameOrigin(this) is true, then return ? OrdinaryDelete(this, P).
        if (HTML::is_platform_object_same_origin(location_of(wrapper)))
            return wrapper.ordinary_delete(property_key);

        // 2. Throw a "SecurityError" DOMException.
        return throw_completion(*wrapper.vm().current_realm(), WebIDL::SecurityError::create(Utf16String::formatted("Can't delete property '{}' on cross-origin object", property_key)));
    }

    // 7.10.5.10 [[OwnPropertyKeys]] ( ), https://html.spec.whatwg.org/multipage/history.html#location-ownpropertykeys
    static JS::ThrowCompletionOr<GC::RootVector<JS::Value>> own_property_keys(JS::HostObject const& wrapper)
    {
        auto const& location = location_of(wrapper);

        // 1. If IsPlatformObjectSameOrigin(this) is true, then return OrdinaryOwnPropertyKeys(this).
        if (HTML::is_platform_object_same_origin(location))
            return wrapper.ordinary_own_property_keys();

        // 2. Return CrossOriginOwnPropertyKeys(this).
        return HTML::cross_origin_own_property_keys(location);
    }

    static void preserve_identity(JS::HostObject& wrapper)
    {
        preserve_identity_of_platform_object(wrapper);
    }

    static void finalize(JS::HostObject& wrapper)
    {
        finalize_platform_object(wrapper);
    }
};

}

constexpr JSHostObjectHooks location_wrapper_hooks = JS::make_host_object_hooks<LocationWrapperTraits>();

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

extern "C" {
JSCompletion web_html_location_string(JSObject* wrapper, JS::Realm* realm, ReadonlyBytes identifier, u8 check_type, LocationString, FlatPtr* result);
JSCompletion web_html_location_steps(JSObject* wrapper, JS::Realm* realm, ReadonlyBytes identifier, u8 check_type, LocationSteps, FlatPtr value);
JSCompletion web_html_location_ancestor_origins(JSObject* wrapper, JS::Realm* realm, ReadonlyBytes identifier, u8 check_type);

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/cross_origin.rs.
bool web_html_perform_a_cross_origin_location_security_check(JS::VM&, ReadonlyBytes identifier, u8 check_type, JSValue* error);
}

// NB: The Location of a wrapper, once the security check that the Rust bindings deferred to the steps passes, if they
//     did: its identifier is not empty then.
// NB: Performing a security check on a Location object that is same origin-domain with the current settings object
//     returns before anything else. The Rust bindings perform the rest of the check on any other one.
static JS::ThrowCompletionOr<Location*> location_after_the_security_check(JS::VM& vm, JSObject* wrapper, ReadonlyBytes identifier, u8 check_type)
{
    auto* location = Bindings::impl_from<Location>(JS::HostABI::object_from_abi(wrapper));
    if (!identifier.is_empty() && !is_platform_object_same_origin(*location)) {
        JSValue error;
        if (!web_html_perform_a_cross_origin_location_security_check(vm, identifier, check_type, &error))
            return JS::throw_completion(JS::HostABI::value_from_abi(error));
    }
    return location;
}

// NB: The completion of a result, whose exception is thrown in the current realm, as the bindings throw it.
static JSCompletion completion_of(JS::VM& vm, WebIDL::ExceptionOr<JS::Value> result)
{
    return Bindings::completion_to_abi(*vm.current_realm(), move(result));
}

JSCompletion web_html_location_string(JSObject* wrapper, JS::Realm* realm, ReadonlyBytes identifier, u8 check_type, LocationString which, FlatPtr* result)
{
    *result = 0;
    auto& vm = realm->vm();
    auto location = location_after_the_security_check(vm, wrapper, identifier, check_type);
    if (location.is_error())
        return JS::HostABI::throw_completion_to_abi(location.error().value());
    auto string = [&]() -> WebIDL::ExceptionOr<Utf16String> {
        auto& location_object = *location.value();
        switch (which) {
        case LocationString::Href:
            return location_object.href();
        case LocationString::Origin:
            return location_object.origin();
        case LocationString::Protocol:
            return location_object.protocol();
        case LocationString::Host:
            return location_object.host();
        case LocationString::Hostname:
            return location_object.hostname();
        case LocationString::Port:
            return location_object.port();
        case LocationString::Pathname:
            return location_object.pathname();
        case LocationString::Search:
            return location_object.search();
        case LocationString::Hash:
            return location_object.hash();
        }
        VERIFY_NOT_REACHED();
    }();
    if (string.is_exception())
        return completion_of(vm, string.release_error());
    *result = string.release_value().to_raw_leaked();
    return completion_of(vm, JS::js_undefined());
}

JSCompletion web_html_location_steps(JSObject* wrapper, JS::Realm* realm, ReadonlyBytes identifier, u8 check_type, LocationSteps which, FlatPtr value)
{
    auto& vm = realm->vm();
    auto location = location_after_the_security_check(vm, wrapper, identifier, check_type);
    if (location.is_error())
        return JS::HostABI::throw_completion_to_abi(location.error().value());
    auto& location_object = *location.value();
    auto string = [&] { return Utf16String::from_raw(value); };
    auto result = [&]() -> WebIDL::ExceptionOr<void> {
        switch (which) {
        case LocationSteps::SetHref:
            return location_object.set_href(string());
        case LocationSteps::SetProtocol:
            return location_object.set_protocol(string());
        case LocationSteps::SetHost:
            return location_object.set_host(string());
        case LocationSteps::SetHostname:
            return location_object.set_hostname(string());
        case LocationSteps::SetPort:
            return location_object.set_port(string());
        case LocationSteps::SetPathname:
            return location_object.set_pathname(string());
        case LocationSteps::SetSearch:
            return location_object.set_search(string());
        case LocationSteps::SetHash:
            return location_object.set_hash(string());
        case LocationSteps::Assign:
            return location_object.assign(string());
        case LocationSteps::Replace:
            return location_object.replace(string());
        case LocationSteps::Reload:
            return location_object.reload();
        }
        VERIFY_NOT_REACHED();
    }();
    if (result.is_exception())
        return completion_of(vm, result.release_error());
    return completion_of(vm, JS::js_undefined());
}

JSCompletion web_html_location_ancestor_origins(JSObject* wrapper, JS::Realm* realm, ReadonlyBytes identifier, u8 check_type)
{
    auto& vm = realm->vm();
    auto location = location_after_the_security_check(vm, wrapper, identifier, check_type);
    if (location.is_error())
        return JS::HostABI::throw_completion_to_abi(location.error().value());
    auto ancestor_origins = location.value()->ancestor_origins();
    if (ancestor_origins.is_exception())
        return completion_of(vm, ancestor_origins.release_error());
    return completion_of(vm, JS::Value { wrap(Bindings::host_defined_wrapper_world(*realm), *realm, ancestor_origins.release_value()).ptr() });
}

}
