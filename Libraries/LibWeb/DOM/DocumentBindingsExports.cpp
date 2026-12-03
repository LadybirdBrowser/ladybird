/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/RustSerialization.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/FontFaceSet.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/DOMImplementation.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/FragmentDirective.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/HTMLAllCollection.h>
#include <LibWeb/HTML/HTMLHeadElement.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/SVG/SVGScriptElement.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/TrustedTypes/TrustedHTML.h>
#include <LibWeb/WebIDL/Promise.h>

// NB: The engine functions that the Rust bindings of the members of Document that read or change the state of the
//     document that C++ keeps call, see Bindings/Rust/src/dom/document.rs.

namespace Web::DOM {

// The strings of a document that web_dom_document_string() reads.
enum class DocumentString : u8 {
    URL,
    CharacterSet,
    ContentType,
    Referrer,
    LastModified,
    CompatMode,
    DesignMode,
    Domain,
};

// The strings of a document that web_dom_document_set_string() sets.
enum class DocumentSetString : u8 {
    Domain,
    Cookie,
    DesignMode,
};

// The booleans of a document that web_dom_document_boolean() reads.
enum class DocumentBoolean : u8 {
    Hidden,
    HasFocus,
    Fullscreen,
    FullscreenEnabled,
    PictureInPictureEnabled,
};

// The elements of a document that web_dom_document_element() reads.
enum class DocumentElement : u8 {
    Head,
    ScrollingElement,
    RootElement,
};

// The objects of a document that web_dom_document_object() reads.
enum class DocumentObject : u8 {
    Implementation,
    FragmentDirective,
    All,
    Fonts,
    Selection,
    Range,
};

// The steps of a document without arguments that web_dom_document_run() runs.
enum class DocumentSteps : u8 {
    ExitPointerLock,
    WebkitExitFullscreen,
};

// The queries of the editing commands that web_dom_document_query_command() runs.
enum class QueryCommand : u8 {
    Enabled,
    Indeterm,
    State,
    Supported,
    Value,
};

static JSCompletion completion_of(JS::VM& vm, WebIDL::ExceptionOr<JS::Value> result)
{
    return Bindings::completion_to_abi(*vm.current_realm(), move(result));
}

// NB: A WindowProxy as the bindings convert it to a JS value, in the wrapper world of the realm of the this value.
static JS::Value window_proxy_value(JS::Realm& realm, GC::Ptr<HTML::WindowProxy> window_proxy)
{
    if (!window_proxy)
        return JS::js_null();
    if (auto browsing_context = window_proxy->associated_browsing_context())
        return &browsing_context->window_proxy_for(Bindings::host_defined_wrapper_world(realm), realm)->object();
    return &window_proxy->object();
}

static TrustedTypes::TrustedHTMLOrString trusted_html_or_string(TrustedTypes::TrustedHTML* trusted_html, FlatPtr string)
{
    if (trusted_html)
        return GC::Ref { *trusted_html };
    return Utf16String::from_raw(string);
}

extern "C" {

// Called by Bindings/Rust/src/dom/document.rs.
FlatPtr web_dom_document_string(Document*, DocumentString);
JSCompletion web_dom_document_cookie(Document*, FlatPtr* result);
JSCompletion web_dom_document_set_string(Document*, DocumentSetString, FlatPtr value);
bool web_dom_document_boolean(Document*, DocumentBoolean);
u8 web_dom_document_ready_state(Document*);
Element* web_dom_document_element(Document*, DocumentElement);
void* web_dom_document_object(Document*, DocumentObject);
JSValue web_dom_document_default_view(Document*, JS::Realm*);
JSCompletion web_dom_document_create_element(Document*, bool is_namespaced, bool has_namespace, FlatPtr namespace_, FlatPtr name, bool options_is_string, bool has_is, FlatPtr is, bool has_registry, JSObject* registry, Element** result);
JSCompletion web_dom_document_import_node(Document*, Node*, bool self_only, JSObject* registry, Node** result);
JSCompletion web_dom_document_create_event(Document*, FlatPtr interface, Event** result);
Element* web_dom_document_element_from_point(Document*, double x, double y);
void web_dom_document_elements_from_point(Document*, double x, double y, void* context, void (*append)(void*, Element*));
JSCompletion web_dom_document_open(Document*);
JSCompletion web_dom_document_open_window(Document*, JS::Realm*, FlatPtr url, FlatPtr name, FlatPtr features);
JSCompletion web_dom_document_close(Document*);
JSCompletion web_dom_document_write(Document*, bool is_writeln, TrustedTypes::TrustedHTML* const* trusted_html, FlatPtr const* strings, size_t count);
JSCompletion web_dom_document_exec_command(Document*, FlatPtr command, bool show_ui, TrustedTypes::TrustedHTML* trusted_html, FlatPtr value, bool* result);
JSCompletion web_dom_document_query_command(Document*, QueryCommand, FlatPtr command, bool* boolean_result, FlatPtr* string_result);
void web_dom_document_run(Document*, DocumentSteps);
void web_dom_document_exit_fullscreen(Document*, WebIDL::Promise*);
WebIDL::Promise* web_dom_document_exit_picture_in_picture(Document*);

FlatPtr web_dom_document_string(Document* document, DocumentString which)
{
    switch (which) {
    case DocumentString::URL:
        return document->url_string_for_bindings().to_raw_leaked();
    case DocumentString::CharacterSet:
        return document->character_set().to_raw_leaked();
    case DocumentString::ContentType:
        return document->content_type().to_utf16_string().to_raw_leaked();
    case DocumentString::Referrer:
        return Utf16String { document->referrer() }.to_raw_leaked();
    case DocumentString::LastModified:
        return document->last_modified().to_raw_leaked();
    case DocumentString::CompatMode:
        // NB: The Rust bindings take this one as a fly string.
        return document->compat_mode().to_raw_leaked();
    case DocumentString::DesignMode:
        return document->design_mode().to_utf16_string().to_raw_leaked();
    case DocumentString::Domain:
        return document->domain().to_raw_leaked();
    }
    VERIFY_NOT_REACHED();
}

JSCompletion web_dom_document_cookie(Document* document, FlatPtr* result)
{
    *result = 0;
    auto cookie = document->cookie();
    if (cookie.is_exception())
        return completion_of(document->vm(), cookie.release_error());
    *result = cookie.release_value().to_raw_leaked();
    return completion_of(document->vm(), JS::js_undefined());
}

JSCompletion web_dom_document_set_string(Document* document, DocumentSetString which, FlatPtr raw_value)
{
    auto value = Utf16String::from_raw(raw_value);
    auto result = [&]() -> WebIDL::ExceptionOr<void> {
        switch (which) {
        case DocumentSetString::Domain:
            return document->set_domain(value);
        case DocumentSetString::Cookie:
            return document->set_cookie(value);
        case DocumentSetString::DesignMode:
            return document->set_design_mode(value);
        }
        VERIFY_NOT_REACHED();
    }();
    if (result.is_exception())
        return completion_of(document->vm(), result.release_error());
    return completion_of(document->vm(), JS::js_undefined());
}

bool web_dom_document_boolean(Document* document, DocumentBoolean which)
{
    switch (which) {
    case DocumentBoolean::Hidden:
        return document->hidden();
    case DocumentBoolean::HasFocus:
        return document->has_focus_for_bindings();
    case DocumentBoolean::Fullscreen:
        return document->fullscreen();
    case DocumentBoolean::FullscreenEnabled:
        return document->fullscreen_enabled();
    case DocumentBoolean::PictureInPictureEnabled:
        return document->picture_in_picture_enabled();
    }
    VERIFY_NOT_REACHED();
}

u8 web_dom_document_ready_state(Document* document)
{
    return to_underlying(document->readiness());
}

Element* web_dom_document_element(Document* document, DocumentElement which)
{
    switch (which) {
    case DocumentElement::Head:
        return const_cast<HTML::HTMLHeadElement*>(document->head());
    case DocumentElement::ScrollingElement:
        return const_cast<Element*>(document->scrolling_element().ptr());
    case DocumentElement::RootElement:
        return document->root_element().ptr();
    }
    VERIFY_NOT_REACHED();
}

void* web_dom_document_object(Document* document, DocumentObject which)
{
    switch (which) {
    case DocumentObject::Implementation:
        return document->implementation();
    case DocumentObject::FragmentDirective:
        return document->fragment_directive().ptr();
    case DocumentObject::All:
        return document->all().ptr();
    case DocumentObject::Fonts:
        return document->fonts().ptr();
    case DocumentObject::Selection:
        return document->get_selection().ptr();
    case DocumentObject::Range:
        return document->create_range().ptr();
    }
    VERIFY_NOT_REACHED();
}

JSValue web_dom_document_default_view(Document* document, JS::Realm* realm)
{
    return JS::HostABI::value_to_abi(window_proxy_value(*realm, document->default_view()));
}

JSCompletion web_dom_document_create_element(Document* document, bool is_namespaced, bool has_namespace, FlatPtr namespace_, FlatPtr name, bool options_is_string, bool has_is, FlatPtr is, bool has_registry, JSObject* registry, Element** result)
{
    *result = nullptr;
    Document::ElementCreationOptions options;
    if (options_is_string) {
        options.is = Utf16FlyString { Utf16String::from_raw(is) };
    } else {
        if (has_is)
            options.is = Utf16FlyString { Utf16String::from_raw(is) };
        if (has_registry) {
            GC::Ptr<HTML::CustomElementRegistry> custom_element_registry;
            if (registry)
                custom_element_registry = &Bindings::impl_from<HTML::CustomElementRegistry>(*JS::HostABI::object_from_abi(registry));
            options.custom_element_registry = custom_element_registry;
        }
    }

    auto element = [&] {
        if (!is_namespaced)
            return document->create_element(Utf16FlyString { Utf16String::from_raw(name) }, options);
        Optional<Utf16String> element_namespace;
        if (has_namespace)
            element_namespace = Utf16String::from_raw(namespace_);
        return document->create_element_ns(element_namespace, Utf16String::from_raw(name), options);
    }();
    if (element.is_exception())
        return completion_of(document->vm(), element.release_error());
    *result = element.release_value().ptr();
    return completion_of(document->vm(), JS::js_undefined());
}

JSCompletion web_dom_document_import_node(Document* document, Node* node, bool self_only, JSObject* registry, Node** result)
{
    *result = nullptr;
    Document::ImportNodeOptions options;
    options.self_only = self_only;
    if (registry)
        options.custom_element_registry = &Bindings::impl_from<HTML::CustomElementRegistry>(*JS::HostABI::object_from_abi(registry));
    auto imported_node = document->import_node(*node, options);
    if (imported_node.is_exception())
        return completion_of(document->vm(), imported_node.release_error());
    *result = imported_node.release_value().ptr();
    return completion_of(document->vm(), JS::js_undefined());
}

JSCompletion web_dom_document_create_event(Document* document, FlatPtr interface, Event** result)
{
    *result = nullptr;
    auto event = document->create_event(Utf16FlyString { Utf16String::from_raw(interface) });
    if (event.is_exception())
        return completion_of(document->vm(), event.release_error());
    *result = event.release_value().ptr();
    return completion_of(document->vm(), JS::js_undefined());
}

Element* web_dom_document_element_from_point(Document* document, double x, double y)
{
    return const_cast<Element*>(document->element_from_point(x, y));
}

void web_dom_document_elements_from_point(Document* document, double x, double y, void* context, void (*append)(void*, Element*))
{
    for (auto& element : document->elements_from_point(x, y))
        append(context, element.ptr());
}

JSCompletion web_dom_document_open(Document* document)
{
    auto result = document->open();
    if (result.is_exception())
        return completion_of(document->vm(), result.release_error());
    return completion_of(document->vm(), JS::js_undefined());
}

JSCompletion web_dom_document_open_window(Document* document, JS::Realm* realm, FlatPtr url, FlatPtr name, FlatPtr features)
{
    auto result = document->open(Utf16String::from_raw(url), Utf16String::from_raw(name), Utf16String::from_raw(features));
    if (result.is_exception())
        return completion_of(document->vm(), result.release_error());
    return completion_of(document->vm(), window_proxy_value(*realm, result.release_value()));
}

JSCompletion web_dom_document_close(Document* document)
{
    auto result = document->close();
    if (result.is_exception())
        return completion_of(document->vm(), result.release_error());
    return completion_of(document->vm(), JS::js_undefined());
}

JSCompletion web_dom_document_write(Document* document, bool is_writeln, TrustedTypes::TrustedHTML* const* trusted_html, FlatPtr const* strings, size_t count)
{
    // NB: The TrustedHTML objects are arguments of the running function, which keeps them alive.
    ReadonlySpan<TrustedTypes::TrustedHTML*> trusted_html_span { trusted_html, count };
    Vector<Utf16String> text;
    text.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i)
        text.unchecked_append(trusted_html[i] ? Utf16String {} : Utf16String::from_raw(strings[i]));
    auto result = is_writeln ? Bindings::writeln(*document, trusted_html_span, text) : Bindings::write(*document, trusted_html_span, text);
    if (result.is_exception())
        return completion_of(document->vm(), result.release_error());
    return completion_of(document->vm(), JS::js_undefined());
}

JSCompletion web_dom_document_exec_command(Document* document, FlatPtr command, bool show_ui, TrustedTypes::TrustedHTML* trusted_html, FlatPtr value, bool* result)
{
    *result = false;
    auto executed = document->exec_command(Utf16FlyString { Utf16String::from_raw(command) }, show_ui, trusted_html_or_string(trusted_html, value));
    if (executed.is_exception())
        return completion_of(document->vm(), executed.release_error());
    *result = executed.release_value();
    return completion_of(document->vm(), JS::js_undefined());
}

JSCompletion web_dom_document_query_command(Document* document, QueryCommand which, FlatPtr raw_command, bool* boolean_result, FlatPtr* string_result)
{
    *boolean_result = false;
    *string_result = 0;
    auto command = Utf16FlyString { Utf16String::from_raw(raw_command) };
    if (which == QueryCommand::Value) {
        auto value = document->query_command_value(command);
        if (value.is_exception())
            return completion_of(document->vm(), value.release_error());
        *string_result = value.release_value().to_raw_leaked();
        return completion_of(document->vm(), JS::js_undefined());
    }
    auto answer = [&] {
        switch (which) {
        case QueryCommand::Enabled:
            return document->query_command_enabled(command);
        case QueryCommand::Indeterm:
            return document->query_command_indeterm(command);
        case QueryCommand::State:
            return document->query_command_state(command);
        case QueryCommand::Supported:
            return document->query_command_supported(command);
        case QueryCommand::Value:
            break;
        }
        VERIFY_NOT_REACHED();
    }();
    if (answer.is_exception())
        return completion_of(document->vm(), answer.release_error());
    *boolean_result = answer.release_value();
    return completion_of(document->vm(), JS::js_undefined());
}

void web_dom_document_run(Document* document, DocumentSteps steps)
{
    switch (steps) {
    case DocumentSteps::ExitPointerLock:
        return document->exit_pointer_lock();
    case DocumentSteps::WebkitExitFullscreen:
        return document->webkit_exit_fullscreen();
    }
    VERIFY_NOT_REACHED();
}

void web_dom_document_exit_fullscreen(Document* document, WebIDL::Promise* promise)
{
    document->exit_fullscreen(promise);
}

WebIDL::Promise* web_dom_document_exit_picture_in_picture(Document* document)
{
    return document->exit_picture_in_picture().ptr();
}
}

}
