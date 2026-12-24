/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/WebDriver/ElementReference.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::WebDriver {

extern "C" {
// Defined in Bindings/Rust/src/webdriver/element_references.rs.
DOM::Node* web_webdriver_get_known_node(Optional<Error>&, HTML::BrowsingContext const&, ReadonlyBytes reference, bool is_shadow_root);
bool web_webdriver_append_reference_object(Optional<Error>&, JSONBuilder&, HTML::BrowsingContext const&, DOM::Node const&);
}

// https://w3c.github.io/webdriver/#dfn-web-element-identifier
static auto const& web_element_identifier = *new String("element-6066-11e4-a52e-4f735466cecf"_string);

// https://w3c.github.io/webdriver/#dfn-web-element-reference-object
// https://w3c.github.io/webdriver/#dfn-shadow-root-reference-object
ErrorOr<JsonObject, Error> node_reference_object(HTML::BrowsingContext const& browsing_context, DOM::Node const& node)
{
    struct Context {
        GC::Ref<HTML::BrowsingContext const> browsing_context;
        GC::Ref<DOM::Node const> node;
    } context { browsing_context, node };
    auto reference = TRY(json_clone(&context, [](void* context, JSONBuilder& builder, Optional<Error>& error) {
        auto const& [browsing_context, node] = *static_cast<Context*>(context);
        return web_webdriver_append_reference_object(error, builder, *browsing_context, *node);
    }));
    return move(reference.as_object());
}

// https://w3c.github.io/webdriver/#dfn-represents-a-web-element
bool represents_a_web_element(JsonValue const& value)
{
    // An ECMAScript Object represents a web element if it has a web element identifier own property.
    if (!value.is_object())
        return false;

    return value.as_object().has(web_element_identifier);
}

String extract_web_element_reference(JsonObject const& object)
{
    return object.get_string(web_element_identifier).release_value();
}

// https://w3c.github.io/webdriver/#dfn-get-a-known-element
ErrorOr<GC::Ref<DOM::Element>, Error> get_known_element(HTML::BrowsingContext const& browsing_context, StringView reference)
{
    Optional<Error> error;
    if (auto* element = web_webdriver_get_known_node(error, browsing_context, reference.bytes(), false))
        return as<DOM::Element>(*element);
    return error.release_value();
}

// https://w3c.github.io/webdriver/#dfn-get-a-known-shadow-root
ErrorOr<GC::Ref<DOM::ShadowRoot>, Error> get_known_shadow_root(HTML::BrowsingContext const& browsing_context, StringView reference)
{
    Optional<Error> error;
    if (auto* shadow_root = web_webdriver_get_known_node(error, browsing_context, reference.bytes(), true))
        return as<DOM::ShadowRoot>(*shadow_root);
    return error.release_value();
}

// https://w3c.github.io/webdriver/#dfn-interactable
bool is_element_interactable(Web::HTML::BrowsingContext const& browsing_context, Web::DOM::Element const& element)
{
    // An interactable element is an element which is either pointer-interactable or keyboard-interactable.
    return is_element_keyboard_interactable(element) || is_element_pointer_interactable(browsing_context, element);
}

// https://w3c.github.io/webdriver/#dfn-pointer-interactable
bool is_element_pointer_interactable(Web::HTML::BrowsingContext const& browsing_context, Web::DOM::Element const& element)
{
    // A pointer-interactable element is defined to be the first element, defined by the paint order found at the center
    // point of its rectangle that is inside the viewport, excluding the size of any rendered scrollbars.
    auto const* document = browsing_context.active_document();
    if (!document)
        return false;

    // The WebDriver command's read of the render state of the document it hit tests.
    Layout::ForcedReadScope read { *document };
    auto const* layout_root = document->layout_node(read);
    if (!layout_root || !Painting::has_committed_box(*layout_root))
        return false;

    auto center_point_or_error = in_view_center_point(element);
    if (center_point_or_error.is_error())
        return false;
    auto center_point = center_point_or_error.release_value();

    return Web::DOM::RustFFI::rust_dom_node_at_point(document, center_point) == &element;
}

// https://w3c.github.io/webdriver/#dfn-keyboard-interactable
bool is_element_keyboard_interactable(Web::DOM::Element const& element)
{
    // A keyboard-interactable element is any element that has a focusable area, is a body element, or is the document element.
    return element.is_focusable() || is<HTML::HTMLBodyElement>(element) || element.is_document_element();
}

// https://w3c.github.io/webdriver/#dfn-editable
bool is_element_editable(Web::DOM::Element const& element)
{
    // Editable elements are those that can be used for typing and clearing, and they fall into two subcategories:
    // "Mutable form control elements" and "Mutable elements".
    return is_element_mutable_form_control(element) || is_element_mutable(element);
}

// https://w3c.github.io/webdriver/#dfn-mutable-element
bool is_element_mutable(Web::DOM::Element const& element)
{
    // Denotes elements that are editing hosts or content editable.
    return element.is_editable_or_editing_host();
}

// https://w3c.github.io/webdriver/#dfn-mutable-form-control-element
bool is_element_mutable_form_control(Web::DOM::Element const& element)
{
    // Denotes input elements that are mutable (e.g. that are not read only or disabled) and whose type attribute is
    // in one of the following states:
    if (is<HTML::HTMLInputElement>(element)) {
        auto const& input_element = static_cast<HTML::HTMLInputElement const&>(element);
        if (!HTML::is_mutable(input_element) || HTML::is_disabled_form_control(input_element))
            return false;

        // Text and Search, URL, Telephone, Email, Password, Date, Month, Week, Time, Local Date and Time, Number,
        // Range, Color, File Upload
        switch (HTML::input_type_state(input_element)) {
        case HTML::InputTypeState::Text:
        case HTML::InputTypeState::Search:
        case HTML::InputTypeState::URL:
        case HTML::InputTypeState::Telephone:
        case HTML::InputTypeState::Email:
        case HTML::InputTypeState::Password:
        case HTML::InputTypeState::Date:
        case HTML::InputTypeState::Month:
        case HTML::InputTypeState::Week:
        case HTML::InputTypeState::Time:
        case HTML::InputTypeState::LocalDateAndTime:
        case HTML::InputTypeState::Number:
        case HTML::InputTypeState::Range:
        case HTML::InputTypeState::Color:
        case HTML::InputTypeState::FileUpload:
            return true;
        default:
            return false;
        }
    }

    // And the textarea element.
    if (is<HTML::HTMLTextAreaElement>(element)) {
        auto const& text_area = static_cast<HTML::HTMLTextAreaElement const&>(element);
        return !HTML::is_disabled_form_control(text_area);
    }

    return false;
}

// https://w3c.github.io/webdriver/#dfn-non-typeable-form-control
bool is_element_non_typeable_form_control(Web::DOM::Element const& element)
{
    // A non-typeable form control is an input element whose type attribute state causes the primary input mechanism not
    // to be through means of a keyboard, whether virtual or physical.
    if (!is<HTML::HTMLInputElement>(element))
        return false;

    auto const& input_element = static_cast<HTML::HTMLInputElement const&>(element);

    switch (HTML::input_type_state(input_element)) {
    case HTML::InputTypeState::Hidden:
    case HTML::InputTypeState::Range:
    case HTML::InputTypeState::Color:
    case HTML::InputTypeState::Checkbox:
    case HTML::InputTypeState::RadioButton:
    case HTML::InputTypeState::FileUpload:
    case HTML::InputTypeState::SubmitButton:
    case HTML::InputTypeState::ImageButton:
    case HTML::InputTypeState::ResetButton:
    case HTML::InputTypeState::Button:
        return true;
    default:
        return false;
    }
}

// https://w3c.github.io/webdriver/#dfn-in-view
bool is_element_in_view(ReadonlySpan<GC::Ref<Web::DOM::Element>> paint_tree, Web::DOM::Element& element)
{
    Layout::ForcedReadScope read { element.document() };
    // An element is in view if it is a member of its own pointer-interactable paint tree, given the pretense that its
    // pointer events are not disabled.
    auto const* layout_node = element.layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node) || !Painting::is_visible(*layout_node) || !Painting::visible_for_hit_testing(*layout_node))
        return false;

    return paint_tree.contains_slow(GC::Ref { element });
}

// https://w3c.github.io/webdriver/#dfn-in-view
bool is_element_obscured(ReadonlySpan<GC::Ref<Web::DOM::Element>> paint_tree, Web::DOM::Element& element)
{
    // An element is obscured if the pointer-interactable paint tree at its center point is empty, or the first element
    // in this tree is not an inclusive descendant of itself.
    return paint_tree.is_empty() || !paint_tree.first()->is_shadow_including_inclusive_descendant_of(element);
}

CSSPixelRect bounding_client_rect(DOM::Element const& element)
{
    CSSPixelRect rect;
    DOM::RustFFI::rust_dom_element_bounding_client_rect(&element, &rect);
    return rect;
}

// https://w3c.github.io/webdriver/#dfn-pointer-interactable-paint-tree
GC::RootVector<GC::Ref<Web::DOM::Element>> pointer_interactable_tree(Web::HTML::BrowsingContext& browsing_context, Web::DOM::Element& element)
{
    // 1. If element is not in the same tree as session's current browsing context's active document, return an empty sequence.
    if (!browsing_context.active_document()->contains(element))
        return GC::RootVector<GC::Ref<Web::DOM::Element>> {};

    // 2. Let rectangles be the DOMRect sequence returned by calling getClientRects().
    Vector<CSSPixelRect> rectangles;
    Web::DOM::RustFFI::rust_dom_element_client_rects(&element, &rectangles, [](void* rects, CSSPixelRect rect) { static_cast<Vector<CSSPixelRect>*>(rects)->append(rect); });

    // 3. If rectangles has the length of 0, return an empty sequence.
    if (rectangles.is_empty())
        return GC::RootVector<GC::Ref<Web::DOM::Element>> {};

    // 4. Let center point be the in-view center point of the first indexed element in rectangles.
    auto center_point_or_error = Web::WebDriver::in_view_center_point(element);
    if (center_point_or_error.is_error())
        return GC::RootVector<GC::Ref<Web::DOM::Element>> {};
    auto center_point = center_point_or_error.release_value();

    // 5. Return the elements from point given the coordinates center point.
    GC::RootVector<GC::Ref<Web::DOM::Element>> elements;
    Web::DOM::RustFFI::rust_dom_elements_from_point(browsing_context.active_document(), center_point.x().to_double(), center_point.y().to_double(), &elements, [](void* elements, Web::DOM::Node const* element) {
        static_cast<GC::RootVector<GC::Ref<Web::DOM::Element>>*>(elements)->append(const_cast<Web::DOM::Element&>(as<Web::DOM::Element>(*element)));
    });
    return elements;
}

// https://w3c.github.io/webdriver/#dfn-bot-dom-getvisibletext
String element_rendered_text(DOM::Node& node)
{
    // FIXME: The spec does not define how to get the element's rendered text, other than to do exactly as Selenium does.
    //        This implementation is not sufficient, as we must also at least consider the shadow DOM.
    if (!is<HTML::HTMLElement>(node))
        return node.text_content().value_or({}).to_utf8_but_should_be_ported_to_utf16();

    auto& element = static_cast<HTML::HTMLElement&>(node);
    return HTML::get_the_text_steps(element).to_utf8_but_should_be_ported_to_utf16();
}

// https://w3c.github.io/webdriver/#dfn-center-point
ErrorOr<CSSPixelPoint, WebDriver::Error> in_view_center_point(DOM::Element const& element)
{
    auto viewport = element.document().viewport_rect();

    // 1. Let rectangle be the first element of the DOMRect sequence returned by calling getClientRects() on element.
    Vector<CSSPixelRect> rects;
    DOM::RustFFI::rust_dom_element_client_rects(&element, &rects, [](void* rects, CSSPixelRect rect) { static_cast<Vector<CSSPixelRect>*>(rects)->append(rect); });
    if (rects.is_empty())
        return WebDriver::Error::from_code(WebDriver::ErrorCode::ElementNotInteractable, "Element has no client rects"_string);
    auto rectangle = rects.first();

    // 2. Let left be max(0, min(x coordinate, x coordinate + width dimension)).
    auto left = max(CSSPixels(0), min(rectangle.x(), rectangle.x() + rectangle.width()));

    // 3. Let right be min(innerWidth, max(x coordinate, x coordinate + width dimension)).
    auto right = min(viewport.width(), max(rectangle.x(), rectangle.x() + rectangle.width()));

    // 4. Let top be max(0, min(y coordinate, y coordinate + height dimension)).
    auto top = max(CSSPixels(0), min(rectangle.y(), rectangle.y() + rectangle.height()));

    // 5. Let bottom be min(innerHeight, max(y coordinate, y coordinate + height dimension)).
    auto bottom = min(viewport.height(), max(rectangle.y(), rectangle.y() + rectangle.height()));

    // 6. Let x be floor((left + right) ÷ 2.0).
    auto x = floor((left + right) / 2.0);

    // 7. Let y be floor((top + bottom) ÷ 2.0).
    auto y = floor((top + bottom) / 2.0);

    // 8. Return the pair of (x, y).
    return CSSPixelPoint { x, y };
}

}
