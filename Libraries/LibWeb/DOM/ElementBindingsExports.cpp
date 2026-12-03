/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/RustSerialization.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/StylePropertyMap.h>
#include <LibWeb/CSS/StylePropertyMapReadOnly.h>
#include <LibWeb/DOM/DOMTokenList.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/Geometry/DOMRectList.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/ElementInternals.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/MathML/MathMLElement.h>
#include <LibWeb/SVG/SVGAnimatedString.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/WebIDL/Promise.h>

// NB: The engine functions that the Rust bindings of the members of Element and HTMLElement that query the layout
//     call, see Bindings/Rust/src/css/css.rs and Bindings/Rust/src/html/html_element.rs.

namespace Web::DOM {

// The metrics of an element that web_dom_element_metric() reads.
enum class ElementMetric : u8 {
    ScrollTop,
    ScrollLeft,
    ScrollWidth,
    ScrollHeight,
    ClientTop,
    ClientLeft,
    ClientWidth,
    ClientHeight,
    CurrentCSSZoom,
    OffsetTop,
    OffsetLeft,
    OffsetWidth,
    OffsetHeight,
};

// The objects of an element that web_dom_element_object() reads or makes.
enum class ElementObject : u8 {
    ClassList,
    Part,
    ComputedStyleMap,
    BoundingClientRect,
    ClientRects,
};

// The steps with a pointer ID that web_dom_element_pointer_capture() runs.
enum class PointerCapture : u8 {
    Set,
    Release,
    Has,
};

// The scrolling methods of an element that web_dom_element_scroll() and web_dom_element_scroll_to_coordinates() run.
enum class ElementScroll : u8 {
    Scroll,
    ScrollBy,
};

// The members of CheckVisibilityOptions as the bits that web_dom_element_check_visibility() takes.
enum class CheckVisibilityFlag : u8 {
    CheckOpacity = 1 << 0,
    CheckVisibilityCSS = 1 << 1,
    ContentVisibilityAuto = 1 << 2,
    OpacityProperty = 1 << 3,
    VisibilityProperty = 1 << 4,
};

// The objects of an HTML, SVG or MathML element that web_html_or_svg_element_object() reads.
enum class HTMLOrSVGObject : u8 {
    Dataset,
    Style,
    AttributeStyleMap,
    SVGClassName,
    OwnerSVGElement,
    ViewportElement,
};

// The focus steps of an HTML, SVG or MathML element that web_html_or_svg_element_focus() runs.
enum class FocusSteps : u8 {
    Focus,
    Blur,
};

// NB: Runs the callback with the element as the element class that includes the HTMLOrSVGOrMathMLElement mixin.
template<typename Callback>
static decltype(auto) visit_html_or_svg_or_mathml_element(Element& element, Callback callback)
{
    if (auto* html_element = as_if<HTML::HTMLElement>(element))
        return callback(*html_element);
    if (auto* svg_element = as_if<SVG::SVGElement>(element))
        return callback(*svg_element);
    return callback(as<MathML::MathMLElement>(element));
}

static JSCompletion completion_of(JS::VM& vm, WebIDL::ExceptionOr<JS::Value> result)
{
    return Bindings::completion_to_abi(*vm.current_realm(), move(result));
}

static JSCompletion void_completion_of(JS::VM& vm, WebIDL::ExceptionOr<void> result)
{
    if (result.is_exception())
        return completion_of(vm, result.release_error());
    return completion_of(vm, JS::js_undefined());
}

static GC::Ptr<HTML::CustomElementRegistry> custom_element_registry_of(JSObject* registry)
{
    if (!registry)
        return nullptr;
    return &Bindings::impl_from<HTML::CustomElementRegistry>(*JS::HostABI::object_from_abi(registry));
}

extern "C" {

// Called by Bindings/Rust/src/css/css.rs and Bindings/Rust/src/html/html_element.rs.
double web_dom_element_metric(Element*, ElementMetric);
void web_dom_element_set_scroll_position(Element*, bool is_left, double);
Element* web_html_element_layout_parent(HTML::HTMLElement*, bool is_scroll_parent);
FlatPtr web_html_element_get_the_text(HTML::HTMLElement*);
void* web_dom_element_object(Element*, ElementObject);
JSCompletion web_dom_element_matches(Element*, FlatPtr selectors, bool* result);
JSCompletion web_dom_element_closest(Element*, FlatPtr selectors, Element** result);
JSCompletion web_dom_element_insert_adjacent(Element*, FlatPtr where, Element* element, FlatPtr data, Element** result);
bool web_dom_element_check_visibility(Element*, u8 flags);
void web_dom_element_scroll(Element*, ElementScroll, u8 behavior, bool has_left, double left, bool has_top, double top, WebIDL::Promise*);
void web_dom_element_scroll_to_coordinates(Element*, ElementScroll, double x, double y, WebIDL::Promise*);
void web_dom_element_scroll_into_view(Element*, u8 behavior, u8 block, u8 inline_, u8 container, WebIDL::Promise*);
JSCompletion web_dom_element_attach_shadow(Element*, u8 mode, bool delegates_focus, u8 slot_assignment, bool clonable, bool serializable, bool has_registry, JSObject* registry, ShadowRoot** result);
JSCompletion web_dom_element_pointer_capture(Element*, PointerCapture, i32 pointer_id, bool* result);
WebIDL::Promise* web_dom_element_request_pointer_lock(Element*, bool unadjusted_movement);
void web_dom_element_request_fullscreen(Element*, WebIDL::Promise*);
void* web_html_or_svg_element_object(Element*, HTMLOrSVGObject);
FlatPtr web_html_or_svg_element_nonce(Element*);
void web_html_or_svg_element_set_nonce(Element*, FlatPtr);
i32 web_dom_element_tab_index(Element*);
void web_dom_element_set_tab_index(Element*, i32);
void web_html_or_svg_element_focus(Element*, FocusSteps, bool prevent_scroll, bool has_focus_visible, bool focus_visible);
JSCompletion web_html_element_attach_internals(HTML::HTMLElement*, HTML::ElementInternals** result);

double web_dom_element_metric(Element* element, ElementMetric metric)
{
    switch (metric) {
    case ElementMetric::ScrollTop:
        return element->scroll_top();
    case ElementMetric::ScrollLeft:
        return element->scroll_left();
    case ElementMetric::ScrollWidth:
        return element->scroll_width();
    case ElementMetric::ScrollHeight:
        return element->scroll_height();
    case ElementMetric::ClientTop:
        return element->client_top();
    case ElementMetric::ClientLeft:
        return element->client_left();
    case ElementMetric::ClientWidth:
        return element->client_width();
    case ElementMetric::ClientHeight:
        return element->client_height();
    case ElementMetric::CurrentCSSZoom:
        return element->current_css_zoom();
    case ElementMetric::OffsetTop:
        return as<HTML::HTMLElement>(*element).offset_top();
    case ElementMetric::OffsetLeft:
        return as<HTML::HTMLElement>(*element).offset_left();
    case ElementMetric::OffsetWidth:
        return as<HTML::HTMLElement>(*element).offset_width();
    case ElementMetric::OffsetHeight:
        return as<HTML::HTMLElement>(*element).offset_height();
    }
    VERIFY_NOT_REACHED();
}

void web_dom_element_set_scroll_position(Element* element, bool is_left, double value)
{
    if (is_left)
        element->set_scroll_left(value);
    else
        element->set_scroll_top(value);
}

Element* web_html_element_layout_parent(HTML::HTMLElement* element, bool is_scroll_parent)
{
    return (is_scroll_parent ? element->scroll_parent() : element->offset_parent()).ptr();
}

FlatPtr web_html_element_get_the_text(HTML::HTMLElement* element)
{
    return element->inner_text().to_raw_leaked();
}

void* web_dom_element_object(Element* element, ElementObject which)
{
    switch (which) {
    case ElementObject::ClassList:
        return element->class_list().ptr();
    case ElementObject::Part:
        return element->part_list().ptr();
    case ElementObject::ComputedStyleMap:
        return element->computed_style_map().ptr();
    case ElementObject::BoundingClientRect: {
        auto rect = element->get_bounding_client_rect();
        return Geometry::DOMRect::create(static_cast<double>(rect.x()), static_cast<double>(rect.y()), static_cast<double>(rect.width()), static_cast<double>(rect.height())).ptr();
    }
    case ElementObject::ClientRects: {
        Vector<Gfx::DoubleRect> rects;
        for (auto const& rect : element->get_client_rects())
            rects.append(rect.to_type<double>());
        return Geometry::DOMRectList::create(rects).ptr();
    }
    }
    VERIFY_NOT_REACHED();
}

JSCompletion web_dom_element_matches(Element* element, FlatPtr selectors, bool* result)
{
    *result = false;
    auto matches = element->matches(Utf16String::from_raw(selectors));
    if (matches.is_exception())
        return completion_of(element->vm(), matches.release_error());
    *result = matches.release_value();
    return completion_of(element->vm(), JS::js_undefined());
}

JSCompletion web_dom_element_closest(Element* element, FlatPtr selectors, Element** result)
{
    *result = nullptr;
    auto closest = element->closest(Utf16String::from_raw(selectors));
    if (closest.is_exception())
        return completion_of(element->vm(), closest.release_error());
    *result = const_cast<Element*>(closest.release_value());
    return completion_of(element->vm(), JS::js_undefined());
}

JSCompletion web_dom_element_insert_adjacent(Element* element, FlatPtr raw_where, Element* new_element, FlatPtr data, Element** result)
{
    *result = nullptr;
    auto where = Utf16String::from_raw(raw_where);
    if (!new_element)
        return void_completion_of(element->vm(), element->insert_adjacent_text(where, Utf16String::from_raw(data)));
    auto inserted = element->insert_adjacent_element(where, *new_element);
    if (inserted.is_exception())
        return completion_of(element->vm(), inserted.release_error());
    *result = inserted.release_value().ptr();
    return completion_of(element->vm(), JS::js_undefined());
}

bool web_dom_element_check_visibility(Element* element, u8 flags)
{
    auto has = [&](CheckVisibilityFlag flag) { return (flags & to_underlying(flag)) != 0; };
    return element->check_visibility({
        .check_opacity = has(CheckVisibilityFlag::CheckOpacity),
        .check_visibility_css = has(CheckVisibilityFlag::CheckVisibilityCSS),
        .content_visibility_auto = has(CheckVisibilityFlag::ContentVisibilityAuto),
        .opacity_property = has(CheckVisibilityFlag::OpacityProperty),
        .visibility_property = has(CheckVisibilityFlag::VisibilityProperty),
    });
}

void web_dom_element_scroll(Element* element, ElementScroll kind, u8 behavior, bool has_left, double left, bool has_top, double top, WebIDL::Promise* promise)
{
    HTML::ScrollToOptions options;
    options.behavior = static_cast<Bindings::ScrollBehavior>(behavior);
    if (has_left)
        options.left = left;
    if (has_top)
        options.top = top;
    if (kind == ElementScroll::Scroll)
        return element->scroll(options, promise);
    element->scroll_by(options, promise);
}

void web_dom_element_scroll_to_coordinates(Element* element, ElementScroll kind, double x, double y, WebIDL::Promise* promise)
{
    if (kind == ElementScroll::Scroll)
        return element->scroll(x, y, promise);
    element->scroll_by(x, y, promise);
}

void web_dom_element_scroll_into_view(Element* element, u8 behavior, u8 block, u8 inline_, u8 container, WebIDL::Promise* promise)
{
    HTML::ScrollIntoViewOptions options;
    options.behavior = static_cast<Bindings::ScrollBehavior>(behavior);
    options.block = static_cast<Bindings::ScrollLogicalPosition>(block);
    options.inline_ = static_cast<Bindings::ScrollLogicalPosition>(inline_);
    options.container = static_cast<Bindings::ScrollIntoViewContainer>(container);
    element->scroll_into_view(options, promise);
}

JSCompletion web_dom_element_attach_shadow(Element* element, u8 mode, bool delegates_focus, u8 slot_assignment, bool clonable, bool serializable, bool has_registry, JSObject* registry, ShadowRoot** result)
{
    *result = nullptr;
    Element::ShadowRootOptions init {
        .mode = static_cast<ShadowRootMode>(mode),
        .delegates_focus = delegates_focus,
        .slot_assignment = static_cast<SlotAssignmentMode>(slot_assignment),
        .clonable = clonable,
        .serializable = serializable,
        .custom_element_registry = {},
    };
    if (has_registry)
        init.custom_element_registry = custom_element_registry_of(registry);
    auto shadow_root = element->attach_shadow(init);
    if (shadow_root.is_exception())
        return completion_of(element->vm(), shadow_root.release_error());
    *result = shadow_root.release_value().ptr();
    return completion_of(element->vm(), JS::js_undefined());
}

JSCompletion web_dom_element_pointer_capture(Element* element, PointerCapture which, i32 pointer_id, bool* result)
{
    *result = false;
    switch (which) {
    case PointerCapture::Set:
        return void_completion_of(element->vm(), element->set_pointer_capture(pointer_id));
    case PointerCapture::Release:
        return void_completion_of(element->vm(), element->release_pointer_capture(pointer_id));
    case PointerCapture::Has:
        *result = element->has_pointer_capture(pointer_id);
        return completion_of(element->vm(), JS::js_undefined());
    }
    VERIFY_NOT_REACHED();
}

WebIDL::Promise* web_dom_element_request_pointer_lock(Element* element, bool unadjusted_movement)
{
    auto promise = WebIDL::create_promise_for(*element);
    auto result = element->request_pointer_lock({ .unadjusted_movement = unadjusted_movement });
    if (result.is_error())
        WebIDL::reject_promise_with_exception(promise, result.release_error());
    else
        WebIDL::resolve_promise(promise);
    return promise.ptr();
}

void web_dom_element_request_fullscreen(Element* element, WebIDL::Promise* promise)
{
    if (!promise)
        return element->webkit_request_fullscreen();
    element->request_fullscreen(promise);
}

void* web_html_or_svg_element_object(Element* element, HTMLOrSVGObject which)
{
    switch (which) {
    case HTMLOrSVGObject::Dataset:
        return visit_html_or_svg_or_mathml_element(*element, [](auto& element) { return element.dataset().ptr(); });
    case HTMLOrSVGObject::Style:
        return &element->style()->ensure_owner();
    case HTMLOrSVGObject::AttributeStyleMap:
        return element->attribute_style_map().ptr();
    case HTMLOrSVGObject::SVGClassName:
        return as<SVG::SVGElement>(*element).class_name().ptr();
    case HTMLOrSVGObject::OwnerSVGElement:
        return static_cast<Element*>(as<SVG::SVGElement>(*element).owner_svg_element().ptr());
    case HTMLOrSVGObject::ViewportElement:
        return static_cast<Element*>(as<SVG::SVGElement>(*element).viewport_element().ptr());
    }
    VERIFY_NOT_REACHED();
}

FlatPtr web_html_or_svg_element_nonce(Element* element)
{
    return visit_html_or_svg_or_mathml_element(*element, [](auto& element) { return element.nonce().to_raw_leaked(); });
}

void web_html_or_svg_element_set_nonce(Element* element, FlatPtr nonce)
{
    visit_html_or_svg_or_mathml_element(*element, [&](auto& element) { element.set_nonce(Utf16String::from_raw(nonce)); });
}

i32 web_dom_element_tab_index(Element* element)
{
    return element->tab_index();
}

void web_dom_element_set_tab_index(Element* element, i32 tab_index)
{
    element->set_tab_index(tab_index);
}

void web_html_or_svg_element_focus(Element* element, FocusSteps steps, bool prevent_scroll, bool has_focus_visible, bool focus_visible)
{
    visit_html_or_svg_or_mathml_element(*element, [&](auto& element) {
        if (steps == FocusSteps::Blur)
            return element.blur();
        HTML::FocusOptions options;
        options.prevent_scroll = prevent_scroll;
        if (has_focus_visible)
            options.focus_visible = focus_visible;
        element.focus(options);
    });
}

JSCompletion web_html_element_attach_internals(HTML::HTMLElement* element, HTML::ElementInternals** result)
{
    *result = nullptr;
    auto internals = element->attach_internals();
    if (internals.is_exception())
        return completion_of(element->vm(), internals.release_error());
    *result = internals.release_value().ptr();
    return completion_of(element->vm(), JS::js_undefined());
}
}

}
