/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Selection/Selection.h>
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
    HasFocus,
    FullscreenEnabled,
    PictureInPictureEnabled,
};

// The objects of a document that web_dom_document_object() reads.
enum class DocumentObject : u8 {
    FontComputer,
    Selection,
};

// The steps of a document without arguments that web_dom_document_run() runs.
enum class DocumentSteps : u8 {
    WebkitExitFullscreen,
};

extern "C" {

// Called by Bindings/Rust/src/dom/document.rs.
FlatPtr web_dom_document_string(Document*, DocumentString);
bool web_dom_document_cookie(RustFFI::HookException*, Document*, FlatPtr* result);
bool web_dom_document_set_string(RustFFI::HookException*, Document*, DocumentSetString, FlatPtr value);
bool web_dom_document_boolean(Document*, DocumentBoolean);
Element* web_dom_document_scrolling_element(Document*);
void* web_dom_document_object(Document*, DocumentObject);
HTML::WindowProxy* web_dom_document_default_view(Document*);
bool web_dom_document_open_window(RustFFI::HookException*, Document*, FlatPtr url, FlatPtr name, FlatPtr features, HTML::WindowProxy** result);
void web_dom_document_run(Document*, DocumentSteps);
void web_dom_document_exit_fullscreen(Document*, WebIDL::Promise*);
void web_dom_document_exit_picture_in_picture(Document*, WebIDL::Promise*);
void web_dom_document_set_content_type(Document*, FlatPtr content_type);
void web_dom_document_set_origin(Document*, URL::FFI::FfiOrigin const*);

// Called by Bindings/Rust/src/css/font_face_set.rs.
void web_css_record_loading_fonts(Document const&, size_t count);
void web_css_update_layout_for_fonts(Document&, bool skip_if_running);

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
    case DocumentString::DesignMode:
        return document->design_mode().to_utf16_string().to_raw_leaked();
    case DocumentString::Domain:
        return document->domain().to_raw_leaked();
    }
    VERIFY_NOT_REACHED();
}

bool web_dom_document_cookie(RustFFI::HookException* exception, Document* document, FlatPtr* result)
{
    *result = 0;
    auto cookie = document->cookie();
    if (!completed_normally(*exception, cookie))
        return false;
    *result = cookie.release_value().to_raw_leaked();
    return true;
}

bool web_dom_document_set_string(RustFFI::HookException* exception, Document* document, DocumentSetString which, FlatPtr raw_value)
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
    return completed_normally(*exception, result);
}

bool web_dom_document_boolean(Document* document, DocumentBoolean which)
{
    switch (which) {
    case DocumentBoolean::HasFocus:
        return document->has_focus_for_bindings();
    case DocumentBoolean::FullscreenEnabled:
        return document->fullscreen_enabled();
    case DocumentBoolean::PictureInPictureEnabled:
        return document->picture_in_picture_enabled();
    }
    VERIFY_NOT_REACHED();
}

Element* web_dom_document_scrolling_element(Document* document)
{
    return const_cast<Element*>(document->scrolling_element().ptr());
}

void* web_dom_document_object(Document* document, DocumentObject which)
{
    switch (which) {
    case DocumentObject::FontComputer:
        return &document->font_computer();
    case DocumentObject::Selection:
        return document->get_selection().ptr();
    }
    VERIFY_NOT_REACHED();
}

void web_css_record_loading_fonts(Document const& document, size_t count)
{
    set_rendering_pending(document, RenderingPendingReason::FontLoads, count);
}

void web_css_update_layout_for_fonts(Document& document, bool skip_if_running)
{
    if (!skip_if_running || !document.is_running_update_layout())
        document.update_layout(UpdateLayoutReason::FontFaceSetReady);
}

// NB: The bindings convert the WindowProxy to the object that scripts of the realm of the call see for it.
HTML::WindowProxy* web_dom_document_default_view(Document* document)
{
    return document->default_view().ptr();
}

bool web_dom_document_open_window(RustFFI::HookException* exception, Document* document, FlatPtr url, FlatPtr name, FlatPtr features, HTML::WindowProxy** result)
{
    *result = nullptr;
    auto window_proxy = document->open(Utf16String::from_raw(url), Utf16String::from_raw(name), Utf16String::from_raw(features));
    if (!completed_normally(*exception, window_proxy))
        return false;
    *result = window_proxy.release_value().ptr();
    return true;
}

void web_dom_document_run(Document* document, DocumentSteps steps)
{
    switch (steps) {
    case DocumentSteps::WebkitExitFullscreen:
        return document->webkit_exit_fullscreen();
    }
    VERIFY_NOT_REACHED();
}

void web_dom_document_exit_fullscreen(Document* document, WebIDL::Promise* promise)
{
    document->exit_fullscreen(promise);
}

void web_dom_document_exit_picture_in_picture(Document* document, WebIDL::Promise* promise)
{
    document->exit_picture_in_picture(*promise);
}

void web_dom_document_set_content_type(Document* document, FlatPtr content_type)
{
    document->set_content_type(Utf16FlyString { Utf16String::from_raw(content_type) });
}

void web_dom_document_set_origin(Document* document, URL::FFI::FfiOrigin const* origin)
{
    document->set_origin(URL::RustIntegration::origin_from_ffi(*origin));
}
}

}
