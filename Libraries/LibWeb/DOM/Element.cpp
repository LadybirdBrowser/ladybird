/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/Assertions.h>
#include <AK/Debug.h>
#include <AK/HashMap.h>
#include <AK/IterationDecision.h>
#include <AK/JsonObjectSerializer.h>
#include <AK/NumericLimits.h>
#include <AK/QuickSort.h>
#include <AK/SaturatingMath.h>
#include <AK/Utf16StringBuilder.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakHashMap.h>
#include <LibGfx/Bitmap.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibURL/RustIntegration.h>
#include <LibUnicode/Locale.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/CountersSet.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/Invalidation/AttributeInvalidator.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleInvalidation.h>
#include <LibWeb/CSS/StyleValues/ColorStyleValue.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/NumberStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/DOMTokenList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/ElementRareData.h>
#include <LibWeb/DOM/MutationType.h>
#include <LibWeb/DOM/NamedNodeMap.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLAreaElement.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLDialogElement.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMenuElement.h>
#include <LibWeb/HTML/HTMLOptGroupElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/HTMLUListElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/XMLSerializer.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/TreeBuilderRustFFI.h>
#include <LibWeb/MathML/MathMLAnchorElement.h>
#include <LibWeb/MathML/MathMLElement.h>
#include <LibWeb/MathML/TagNames.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/PageState.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/ScrollSnap.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/PointerLock/PointerLock.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGAElement.h>
#include <LibWeb/SVG/SVGMaskElement.h>
#include <LibWeb/SVG/SVGPatternElement.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/SVG/SVGTextPositioningElement.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/Bindings/CSS.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::DOM {

#if ARCH(X86_64) && !defined(AK_OS_WINDOWS)
static_assert(sizeof(Element) == 184);
#endif

Element::RareData::~RareData() = default;

void Element::RareData::visit_edges(Cell::Visitor& visitor)
{
    Node::RareData::visit_edges(visitor);
    visitor.visit(core.class_list);
    visitor.visit(core.attribute_style_map);
    visitor.visit(core.registered_intersection_observers);
    visitor.visit(core.registered_resize_observers);
}

OwnPtr<Node::RareData> Element::create_rare_data() const
{
    // NB: Many elements have rare data only for their class list, so it fits a 128-byte allocation.
#if ARCH(X86_64)
    static_assert(sizeof(RareData) <= 128);
#endif
    // NB: libweb_rust reads and writes the core directly in the element's rare data.
    static_assert(offsetof(RareData, core) == RustFFI::RARE_DATA_ELEMENT_CORE_OFFSET);
    return make<RareData>();
}

Element::RareData* Element::element_rare_data()
{
    return static_cast<RareData*>(rare_data());
}

Element::RareData const* Element::element_rare_data() const
{
    return static_cast<RareData const*>(rare_data());
}

static void invalidate_content_blocker_style_if_needed(Element& element)
{
    if (!element.is_connected())
        return;
    if (!ContentBlocker::the().has_cosmetic_rules())
        return;

    auto const& id = element.id();
    if (!element.document().content_blocker_style_sheet_may_need_refresh_for_class_or_id(id.has_value() ? &id.value() : nullptr, element.class_names()))
        return;

    element.document().page().invalidate_user_style();
}

Element::Element(VtableProbe probe)
    : ParentNode(probe)
    , m_element_core {
        .qualified_name = QualifiedName(probe),
        .data = {},
        .subtree_name_filter = 0,
        .state_flags = 0,
        .flags = 0,
        .extra_flags = 0,
        .class_state = 0,
        .shadow_root = {},
        .parent_child_index_generation = 0,
        .child_index = 0,
        .child_index_of_type = 0,
        .assigned_slot = {},
        .style_flags = 0,
        .custom_element_state = to_underlying(CustomElementState::Undefined),
        .html_element_state = RustFFI::HTML_ELEMENT_STATE_OF_NEW_ELEMENT,
        .inline_style = {},
        .lang_value = {},
        .installed_style = {},
        .animation_subtree_style_generation = 0,
    }
{
}

// NB: Leaves the core of the element as libweb_rust made it. The default member initializers give the other members the
//     values libweb_rust gave them.
Element::Element(RustMadePrefix prefix)
    : ParentNode(prefix)
{
    // NB: libweb_rust reads an element as the ElementPrefix it starts with.
    static_assert(sizeof(Element) == sizeof(RustFFI::ElementPrefix));
    static_assert(offsetof(Element, m_element_core) == offsetof(RustFFI::ElementPrefix, core));
    static_assert(sizeof(Animations::Animatable) == sizeof(void*) && offsetof(RustFFI::ElementPrefix, animations) == sizeof(ParentNode));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(Element, m_element_core) >= sizeof(ParentNode));
}

Element::~Element()
{
    m_element_core.~ElementCore();
}

void Element::finalize()
{
    Base::finalize();
    finalize_animations();
}

void Element::add_to_subtree_name_filter(u64 bits)
{
    // An element's filter holds those of its children, so the walk up ends at the first that has the bits.
    for (auto* element = this; element && (element->m_element_core.subtree_name_filter & bits) != bits; element = element->parent_element().ptr())
        element->m_element_core.subtree_name_filter |= bits;
}

void Element::synchronize_all_attributes() const
{
    synchronize_style_attribute();
}

void RustAttributeHooks::synchronize_style_attribute(Node* node)
{
    static_cast<Element&>(*node).synchronize_style_attribute();
}

// Defined in Bindings/Rust/src/trusted_types/trusted_type_policy.rs.
extern "C" u8 web_rust_trusted_types_get_trusted_types_compliant_attribute_value(Node* element, size_t attribute_name, size_t attribute_ns, size_t value, size_t* string);

bool RustAttributeHooks::trusted_types_compliant_attribute_value(RustFFI::HookException* exception, Node* node, QualifiedName::Impl* name_parts, size_t value, size_t* verified_value)
{
    // OPTIMIZATION: Where no require-trusted-types-for directive was ever made, every value is compliant.
    if (!ContentSecurityPolicy::Directives::Directive::a_require_trusted_types_for_directive_was_made()) {
        *verified_value = Utf16String::from_raw(value).into_raw();
        return true;
    }

    // NB: The result is 0 for the compliant value, 1 for a pending exception, and 2 for the message of a TypeError.
    auto result = web_rust_trusted_types_get_trusted_types_compliant_attribute_value(node, name_parts->local_name.raw_identity(), name_parts->namespace_.has_value() ? name_parts->namespace_->raw_identity() : 0, value, verified_value);
    if (result == 1)
        store_hook_exception(*exception, WebIDL::PendingJavaScriptException {});
    else if (result == 2)
        store_hook_exception(*exception, WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::adopt_raw(*verified_value) });
    return result == 0;
}

// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-name
Optional<size_t> Element::find_attribute_index(Utf16FlyString const& qualified_name) const
{
    auto index = RustFFI::rust_dom_get_an_attribute_by_name(this, qualified_name.raw_identity());
    if (index < 0)
        return {};
    return static_cast<size_t>(index);
}

// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-namespace
Optional<size_t> Element::find_attribute_index_ns(Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& local_name) const
{
    auto index = RustFFI::rust_dom_get_an_attribute_by_namespace_and_local_name(this, namespace_.has_value() ? namespace_->raw_identity() : 0, local_name.raw_identity());
    if (index < 0)
        return {};
    return static_cast<size_t>(index);
}

void Element::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    Animatable::visit_edges(visitor);
}

size_t Element::external_memory_size() const
{
    auto size = Base::external_memory_size();
    if (!m_element_core.data.memory())
        return size;

    size_t list_size = m_element_core.data.allocation_size();
    if (auto const* declarations = m_element_core.data.inline_declarations())
        list_size = JS::saturating_add_external_memory_size(list_size, CSS::Parser::ValueParserFFI::rust_declaration_block_external_memory_size(declarations));
    for (auto const& attribute : m_element_core.data.span())
        list_size = JS::saturating_add_external_memory_size(list_size, JS::utf16_string_external_memory_size(attribute.value));
    // NB: Elements that share a list each answer for their share of it.
    return JS::saturating_add_external_memory_size(size, list_size / m_element_core.data.holder_count());
}

// https://dom.spec.whatwg.org/#dom-element-getattribute
Optional<Utf16String> Element::get_attribute(Utf16FlyString const& name) const
{
    auto index = find_attribute_index(name);
    return index.has_value() ? Optional<Utf16String> { m_element_core.data.at(*index).value } : Optional<Utf16String> {};
}

// https://dom.spec.whatwg.org/#dom-element-getattributens
Optional<Utf16String> Element::get_attribute_ns(Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& name) const
{
    // 1. Let attr be the result of getting an attribute given namespace, localName, and this.
    auto index = find_attribute_index_ns(namespace_, name);

    // 2. If attr is null, return null.
    if (!index.has_value())
        return {};

    // 3. Return attr’s value.
    return m_element_core.data.at(*index).value;
}

// https://dom.spec.whatwg.org/#concept-element-attributes-get-value
Utf16String Element::get_attribute_value(Utf16FlyString const& local_name, Optional<Utf16FlyString> const& namespace_) const
{
    // 1. Let attr be the result of getting an attribute given namespace, localName, and element.
    auto index = find_attribute_index_ns(namespace_, local_name);

    // 2. If attr is null, then return the empty string.
    if (!index.has_value())
        return {};

    // 3. Return attr’s value.
    return m_element_core.data.at(*index).value;
}

// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-href
Utf16String Element::hyperlink_href() const
{
    VERIFY(is_html_anchor_element() || is_html_area_element() || is_mathml_anchor_element());
    // NB: libweb_rust keeps the url of the element, see Rust/src/html/hyperlink.rs.
    return Utf16String::adopt_raw(RustFFI::rust_html_hyperlink_href(this));
}

// https://html.spec.whatwg.org/multipage/links.html#hyperlink-referrer-policy
ReferrerPolicy::ReferrerPolicy Element::hyperlink_referrer_policy() const
{
    return static_cast<ReferrerPolicy::ReferrerPolicy>(RustFFI::rust_html_hyperlink_referrer_policy(this));
}

// https://dom.spec.whatwg.org/#concept-element-attributes-append
void Element::append_attribute(QualifiedName name, Utf16String value)
{
    RustFFI::rust_dom_append_an_attribute(this, const_cast<QualifiedName::Impl*>(name.identity()), move(value).into_raw());
}

// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
void Element::set_attribute_value(Utf16FlyString const& local_name, Utf16View value, Optional<Utf16FlyString> const& prefix, Optional<Utf16FlyString> const& namespace_)
{
    set_attribute_value(local_name, Utf16String::from_utf16(value), prefix, namespace_);
}

void Element::set_attribute_value(Utf16FlyString const& local_name, Utf16String value, Optional<Utf16FlyString> const& prefix, Optional<Utf16FlyString> const& namespace_)
{
    RustFFI::rust_dom_set_an_attribute_value(this, local_name.raw_identity(), move(value).into_raw(), prefix.has_value() ? prefix->raw_identity() : 0, namespace_.has_value() ? namespace_->raw_identity() : 0);
}

// https://dom.spec.whatwg.org/#dom-element-removeattribute
void Element::remove_attribute(Utf16FlyString const& name)
{
    // The removeAttribute(qualifiedName) method steps are to remove an attribute given qualifiedName and this, and then return undefined.
    RustFFI::rust_dom_remove_an_attribute_by_name(this, name.raw_identity());
}

// https://dom.spec.whatwg.org/#dom-element-removeattributens
void Element::remove_attribute_ns(Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& name)
{
    // The removeAttributeNS(namespace, localName) method steps are to remove an attribute given namespace, localName, and this, and then return undefined.
    RustFFI::rust_dom_remove_an_attribute_by_namespace_and_local_name(this, namespace_.has_value() ? namespace_->raw_identity() : 0, name.raw_identity());
}

// https://dom.spec.whatwg.org/#dom-element-hasattribute
bool Element::has_attribute(Utf16FlyString const& name) const
{
    return find_attribute_index(name).has_value();
}

CSS::ElementBoxKind Element::box_kind() const
{
    return CSS::ElementBoxKind::FromDisplay;
}

bool Element::attribute_is_presentational_hint(Utf16FlyString const& name) const
{
    return RustFFI::rust_dom_element_is_presentational_hint(this, name.raw_identity());
}

bool Element::has_presentational_hint_attribute() const
{
    return RustFFI::rust_dom_element_has_presentational_hint_attribute(this);
}

void Element::append_presentational_hints(Vector<CSS::PresentationalHint>& hints) const
{
    auto append_link_color = [&](Color color) {
        hints.append({ CSS::PropertyID::Color, CSS::RustStyleValueHandle::retained(CSS::ColorStyleValue::create_from_color(color, CSS::ColorSyntax::Legacy)->rust_style_value_data()) });
    };

    // https://html.spec.whatwg.org/multipage/rendering.html#the-page
    // When a body element has a link attribute, its value is expected to be parsed using the rules for parsing a legacy
    // color value, and if that does not return failure, the user agent is expected to treat the attribute as a
    // presentational hint setting the 'color' property of any element in the Document matching the :link pseudo-class
    // to the resulting color.
    if (matches_link_pseudo_class()) {
        if (auto const& link_color = document().normal_link_color(); link_color.has_value())
            append_link_color(*link_color);
    }

    // When a body element has a vlink attribute, its value is expected to be parsed using the rules for parsing a
    // legacy color value, and if that does not return failure, the user agent is expected to treat the attribute as a
    // presentational hint setting the 'color' property of any element in the Document matching the :visited
    // pseudo-class to the resulting color.
    if (matches_visited_pseudo_class()) {
        if (auto const& visited_link_color = document().visited_link_color(); visited_link_color.has_value())
            append_link_color(*visited_link_color);
    }

    // When a body element has an alink attribute, its value is expected to be parsed using the rules for parsing a
    // legacy color value, and if that does not return failure, the user agent is expected to treat the attribute as a
    // presentational hint setting the 'color' property of any element in the Document matching the :active pseudo-class
    // and either the :link pseudo-class or the :visited pseudo-class to the resulting color.
    if (is_being_activated() && (matches_link_pseudo_class() || matches_visited_pseudo_class())) {
        if (auto const& active_link_color = document().active_link_color(); active_link_color.has_value())
            append_link_color(*active_link_color);
    }

    RustFFI::rust_dom_element_append_presentational_hints(this, &hints);
}

void RustFFI::web_layout_restamp_table_spans(Node* element)
{
    Layout::ForcedReadScope read { element->document() };
    if (auto* layout_node = element->unsafe_layout_node(read))
        Layout::RustFFI::render_state_restamp_table_spans(layout_node->document_host(), Layout::Node::slot_id(layout_node));
}

bool RustFFI::web_dom_content_blocker_has_cosmetic_rules()
{
    return ContentBlocker::the().has_cosmetic_rules();
}

void RustFFI::web_dom_element_invalidate_content_blocker_style_if_needed(Node* element)
{
    invalidate_content_blocker_style_if_needed(as<Element>(*element));
}

static Optional<Utf16String> optional_string_from_raw(FlatPtr raw)
{
    return raw ? Optional<Utf16String> { Utf16String::from_raw(raw) } : OptionalNone {};
}

void RustFFI::web_dom_element_tell_style_engine_of_attribute_change(Node* element, QualifiedName::Impl* name_parts, size_t old_value, size_t value)
{
    QualifiedName name { *name_parts };
    as<Element>(*element).tell_style_engine_of_attribute_change(name.local_name(), optional_string_from_raw(old_value), optional_string_from_raw(value), name.namespace_());
}

void Element::tell_style_engine_of_attribute_change(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    CSS::record_element_attribute_changed(*this, local_name, namespace_, old_value, value);
    if (!document().suppresses_attribute_style_invalidation())
        CSS::Invalidation::invalidate_style_after_attribute_change(*this, local_name, old_value, value);
}

// https://drafts.csswg.org/css-overflow-3/#overflow-propagation
// https://drafts.csswg.org/css-writing-modes-4/#principal-flow
// The root element and, for an html root, its first body child are the elements whose overflow, writing mode, and
// direction every full layout pass reads for viewport propagation.
bool Element::is_viewport_propagation_source() const
{
    auto const* document_element = document().document_element();
    if (!document_element)
        return false;
    if (this == document_element)
        return true;
    return document_element->is_html_html_element()
        && document_element->first_child_of_type<HTML::HTMLBodyElement>() == this;
}

// Repaints the box of `layout_node` as a style change with `invalidation` asks. The render side repainted a box it
// installed the record of itself, which leaves the document to record its display list again.
static void repaint_layout_node_after_style_change(Layout::NodeWithStyle const& layout_node, CSS::RequiredInvalidationAfterStyleChange const& invalidation)
{
    if (Layout::style_record_installed_by_render_state(layout_node, layout_node.style_record_identity())) {
        if (invalidation.needs_repaint())
            Painting::request_document_repaint(layout_node.document(), invalidation.invalidates_hit_test_display_list() ? InvalidateDisplayList::PaintCommandsAndHitTestList : InvalidateDisplayList::PaintCommands);
        return;
    }
    if (Painting::has_committed_box(layout_node))
        Painting::repaint_after_style_change(layout_node, invalidation);
}

void Element::set_style_uses_if_css_function()
{
    if (has_element_style_flag(RustFFI::ELEMENT_STYLE_USES_IF_CSS_FUNCTION))
        return;
    set_element_style_flag(RustFFI::ELEMENT_STYLE_USES_IF_CSS_FUNCTION);
    document().add_element_with_viewport_dependent_style(*this);
}

// A custom function's declarations may be gated by @media conditions, which a viewport change
// moves, as it moves an if() condition.
void Element::set_style_uses_custom_function()
{
    if (has_element_style_flag(RustFFI::ELEMENT_STYLE_USES_CUSTOM_FUNCTION))
        return;
    set_element_style_flag(RustFFI::ELEMENT_STYLE_USES_CUSTOM_FUNCTION);
    document().add_element_with_viewport_dependent_style(*this);
}

u64 Element::animation_style_generation() const
{
    return RustFFI::rust_dom_element_animation_style_generation(this);
}

bool Element::has_custom_highlight_styles() const
{
    return rare_data() && RustFFI::rust_dom_element_has_custom_highlight_styles(this);
}

void Element::invalidate_descendant_styles_depending_on_style_container_query()
{
    // Only an element some style container query resolved against can be what a dependent under it
    // was asking about, and most documents have no style container queries at all.
    if (!has_element_style_flag(RustFFI::ELEMENT_STYLE_IS_STYLE_QUERY_CONTAINER))
        return;

    for_each_shadow_including_descendant([](auto& node) {
        auto* element = as_if<Element>(node);
        if (!element || !element->style_depends_on_style_container_query())
            return TraversalDecision::Continue;
        element->document().style_computer().style_engine().record_container_query_input_change(element->style_node_id());
        return TraversalDecision::Continue;
    });
}

GC::Ref<DOMTokenList> Element::class_list()
{
    return *static_cast<DOMTokenList*>(RustFFI::rust_dom_element_class_list(this));
}

extern "C" {
// Defined in Bindings/Rust/src/dom/element.rs.
bool web_rust_dom_element_set_outer_html(Node*, FlatPtr html);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-innerhtml
Optional<Utf16String> Element::inner_html() const
{
    return serialize_fragment(HTML::RequireWellFormed::Yes);
}

bool Element::is_focused() const
{
    return document().focused_area().ptr() == this;
}

bool Element::is_target() const
{
    return document().target_element().ptr() == this;
}

// https://dom.spec.whatwg.org/#document-element
bool Element::is_document_element() const
{
    // The document element of a document is the element whose parent is that document, if it exists; otherwise null.
    return parent() == &document();
}

// https://dom.spec.whatwg.org/#element-shadow-host
bool Element::is_shadow_host() const
{
    // An element is a shadow host if its shadow root is non-null.
    return m_element_core.shadow_root != nullptr;
}

GC::Ptr<CSS::CSSStyleProperties> Element::inline_style()
{
    return static_cast<CSS::CSSStyleProperties*>(RustFFI::rust_dom_element_inline_style(this));
}

CSS::Parser::ValueParserFFI::DeclarationBlock const* Element::inline_style_declarations() const
{
    if (m_element_core.inline_style)
        return m_element_core.inline_style->declarations();
    return m_element_core.data.inline_declarations();
}

bool Element::has_inline_style_declarations() const
{
    auto const* declarations = inline_style_declarations();
    return declarations && !CSS::Parser::ValueParserFFI::rust_declaration_block_is_empty(declarations);
}

GC::Ref<CSS::CSSStyleProperties> Element::style()
{
    return *static_cast<CSS::CSSStyleProperties*>(RustFFI::rust_dom_element_style(this));
}

void Element::set_inline_style(GC::Ptr<CSS::CSSStyleProperties> style)
{
    if (m_element_core.inline_style == style)
        return;
    auto had_declarations = has_inline_style_declarations();
    RustFFI::rust_dom_element_set_inline_declarations(this, nullptr, false);
    m_element_core.inline_style = style;
    if (auto* rare_data = element_rare_data())
        rare_data->core.attribute_style_map = nullptr;

    // The element's own declarations moved without an attribute moving: a user-agent shadow tree
    // hands its inner elements a style object directly, and an `<input>`'s placeholder swaps
    // between two of them as it becomes shown or hidden. That is the same input as writing a style
    // attribute, and nothing else tells the engine about it.
    CSS::record_element_declarations_changed(
        *this,
        CSS::ElementDeclarationKind::InlineStyle,
        had_declarations,
        style && !CSS::Parser::ValueParserFFI::rust_declaration_block_is_empty(style->declarations()));
}

// Whether each change to the element's inline style has to show in its style attribute as it is made: a custom
// element whose definition observes the attribute is told of each one, as whoever listens for DOM mutations is.
bool Element::style_attribute_is_watched_as_it_changes() const
{
    if (document().page().listen_for_dom_mutations())
        return true;
    if (!is_custom())
        return false;
    auto definition = custom_element_definition();
    return definition && definition->observes_attribute(HTML::AttributeNames::style);
}

void Element::prepare_for_inline_style_change()
{
    if (style_attribute_is_watched_as_it_changes()) {
        synchronize_style_attribute();
        return;
    }

    if (RustFFI::rust_dom_attribute_mutation_reaches_an_observer(this, HTML::AttributeNames::style.raw_identity()))
        synchronize_style_attribute();
}

bool Element::can_defer_inline_style_attribute_update() const
{
    return !style_attribute_is_watched_as_it_changes();
}

void Element::did_update_inline_style()
{
    VERIFY(can_defer_inline_style_attribute_update());
    VERIFY(m_element_core.inline_style);

    bool had_style_attribute = has_element_state_flag(RustFFI::ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY);
    Optional<Utf16String> old_value;
    for (auto const& attribute : m_element_core.data.span()) {
        if (!attribute.name.namespace_().has_value() && attribute.name.local_name() == HTML::AttributeNames::style) {
            had_style_attribute = true;
            old_value = attribute.value;
            break;
        }
    }

    if (document().has_editing_history())
        RustFFI::rust_editing_history_notify_dom_mutation(&document());

    if (!has_element_state_flag(RustFFI::ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY))
        document().mark_style_attribute_dirty(*this);
    set_element_state_flag(RustFFI::ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY, true);
    // The style attribute is appended when it is next synchronized, but a selector query may skip this subtree before.
    add_to_subtree_name_filter(name_filter_bit(HTML::AttributeNames::style));
    RustFFI::MutationRecordFacts facts {
        .name = HTML::AttributeNames::style.raw_identity(),
        .namespace_uri = 0,
        .old_value = old_value.has_value() ? old_value->raw_identity() : 0,
        .record_type = RustFFI::MutationRecordType::Attributes,
        .old_value_is_null = !old_value.has_value(),
    };
    RustFFI::rust_dom_queue_an_attribute_mutation_record(this, &facts);

    if (!document().suppresses_attribute_style_invalidation())
        CSS::record_element_declarations_changed(*this, CSS::ElementDeclarationKind::InlineStyle, had_style_attribute, true);
    bump_dom_tree_version();
}

void Element::synchronize_style_attribute() const
{
    if (!has_element_state_flag(RustFFI::ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY))
        return;

    auto& element = const_cast<Element&>(*this);
    element.set_element_state_flag(RustFFI::ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY, false);

    Optional<Utf16String> old_value;
    for (auto const& attribute : element.m_element_core.data.span()) {
        if (!attribute.name.namespace_().has_value() && attribute.name.local_name() == HTML::AttributeNames::style) {
            old_value = attribute.value;
            break;
        }
    }

    auto new_value = Utf16String::adopt_raw(CSS::Parser::ValueParserFFI::rust_declaration_block_serialize(element.m_element_core.inline_style->declarations()));
    RustFFI::rust_dom_write_attribute_value_without_change_steps(&element, HTML::AttributeNames::style.raw_identity(), Utf16String { new_value }.into_raw());

    CSS::record_element_attribute_changed(element, HTML::AttributeNames::style, {}, old_value, new_value);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#queue-an-element-task
HTML::TaskID Element::queue_an_element_task(HTML::Task::Source source, GC::Ref<GC::Function<void()>> steps, GC::Ptr<GC::Function<void()>> discard_steps)
{
    // 1. Let global be element's relevant global object.
    // NB: queue_global_task() takes the relevant settings object of global.
    auto& global_settings_object = HTML::relevant_settings_object(*this);

    // 2. Queue a global task given source, global, and steps.
    return HTML::queue_global_task(source, global_settings_object, steps, HTML::Task::Priority::Normal, discard_steps);
}

// https://html.spec.whatwg.org/multipage/syntax.html#void-elements
bool Element::is_void_element() const
{
    switch (local_name().raw_identity()) {
    case HTML::TagNames::area.raw_identity():
    case HTML::TagNames::base.raw_identity():
    case HTML::TagNames::br.raw_identity():
    case HTML::TagNames::col.raw_identity():
    case HTML::TagNames::embed.raw_identity():
    case HTML::TagNames::hr.raw_identity():
    case HTML::TagNames::img.raw_identity():
    case HTML::TagNames::input.raw_identity():
    case HTML::TagNames::link.raw_identity():
    case HTML::TagNames::meta.raw_identity():
    case HTML::TagNames::param.raw_identity():
    case HTML::TagNames::source.raw_identity():
    case HTML::TagNames::track.raw_identity():
    case HTML::TagNames::wbr.raw_identity():
        return true;
    default:
        return false;
    }
}

int Element::client_top() const
{
    // NOTE: We only need style information here, not layout metrics.
    const_cast<Document&>(document()).update_style_for_element(AbstractElement { const_cast<Element&>(*this) }, Document::StyleUpdateMode::OnlyIfNeeded);

    // 1. If the element has no associated CSS layout box or if the CSS layout box is inline, return zero.
    auto const* box_values = style_group<CSS::ComputedValues::BoxValues>();
    if (!box_values)
        return 0;
    auto display = CSS::display_from_ffi_display(box_values->display);
    if (display.is_none() || display.is_contents())
        return 0;
    if (display.is_inline_outside() && display.is_flow_inside())
        return 0;

    // 2. Return the computed value of the border-top-width property
    //    plus the height of any scrollbar rendered between the top padding edge and the top border edge,
    //    ignoring any transforms that apply to the element and its ancestors.
    // NB: Only the side's style and width are read, so its color resolves against nothing.
    auto const border_top = style_group<CSS::ComputedValues::BorderValues>()->border_top_value(Color::Transparent);
    if (border_top.width == 0 || border_top.line_style == CSS::LineStyle::None || border_top.line_style == CSS::LineStyle::Hidden)
        return 0;
    // NB: The element has no box either where a display: none ancestor hides it, which its own style does not tell.
    if (CSS::StyleEngineFFI::rust_css_has_inclusive_ancestor_hidden_by_display_none(this))
        return 0;
    return CSS::unscaled(border_top.width, CSS::effective_zoom(*this)).to_int();
}

// https://drafts.csswg.org/cssom-view/#dom-element-clientleft
int Element::client_left() const
{
    // NOTE: We only need style information here, not layout metrics.
    const_cast<Document&>(document()).update_style_for_element(AbstractElement { const_cast<Element&>(*this) }, Document::StyleUpdateMode::OnlyIfNeeded);

    // 1. If the element has no associated CSS layout box or if the CSS layout box is inline, return zero.
    auto const* box_values = style_group<CSS::ComputedValues::BoxValues>();
    if (!box_values)
        return 0;
    auto display = CSS::display_from_ffi_display(box_values->display);
    if (display.is_none() || display.is_contents())
        return 0;
    if (display.is_inline_outside() && display.is_flow_inside())
        return 0;

    // 2. Return the computed value of the border-left-width property
    //    plus the width of any scrollbar rendered between the left padding edge and the left border edge,
    //    ignoring any transforms that apply to the element and its ancestors.
    // NB: Only the side's style and width are read, so its color resolves against nothing.
    auto const border_left = style_group<CSS::ComputedValues::BorderValues>()->border_left_value(Color::Transparent);
    if (border_left.width == 0 || border_left.line_style == CSS::LineStyle::None || border_left.line_style == CSS::LineStyle::Hidden)
        return 0;
    // NB: The element has no box either where a display: none ancestor hides it, which its own style does not tell.
    if (CSS::StyleEngineFFI::rust_css_has_inclusive_ancestor_hidden_by_display_none(this))
        return 0;
    return CSS::unscaled(border_left.width, CSS::effective_zoom(*this)).to_int();
}

// https://drafts.csswg.org/cssom-view/#dom-element-currentcsszoom
double Element::current_css_zoom() const
{
    // The currentCSSZoom attribute must return the effective zoom of the element, or 1.0 if the element isn't being
    // rendered.
    const_cast<Document&>(document()).update_style_for_element(AbstractElement { const_cast<Element&>(*this) }, Document::StyleUpdateMode::OnlyIfNeeded);
    auto const* box_values = style_group<CSS::ComputedValues::BoxValues>();
    if (!box_values || CSS::display_from_ffi_display(box_values->display).is_none())
        return 1.0;
    // NB: Nor is it rendered where a display: none ancestor hides it, which its own style does not tell.
    if (CSS::StyleEngineFFI::rust_css_has_inclusive_ancestor_hidden_by_display_none(this))
        return 1.0;
    return CSS::effective_zoom(*this);
}

// Defined in Bindings/Rust/src/content_security_policy/blocking_algorithms.rs.
extern "C" bool web_rust_content_security_policy_inline_behavior_is_blocked(Node* element, RustFFI::InlineType, size_t source);

bool RustFFI::web_dom_element_style_attribute_is_blocked_by_content_security_policy(Node* element, size_t value)
{
    // OPTIMIZATION: Without a policy, nothing blocks the attribute.
    if (element->document().relevant_settings_object().policy_container()->csp_list.policies().is_empty())
        return false;
    return web_rust_content_security_policy_inline_behavior_is_blocked(element, RustFFI::InlineType::StyleAttribute, value);
}

void Element::clone_inline_style_from(Element const& source)
{
    // NB: A source whose style attribute still awaits its check leaves the copy to make that check once connected. So
    //     does a source in another document, whose declarations were checked against another policy.
    auto const* source_declarations = source.inline_style_declarations();
    if ((!m_element_core.inline_style && !m_element_core.data.inline_declarations()) || !source_declarations || source.has_element_state_flag(RustFFI::ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK) || &source.document() != &document())
        return;
    if (m_element_core.inline_style)
        m_element_core.inline_style->set_declarations(*source_declarations);
    else
        RustFFI::rust_dom_element_replace_inline_declarations(this, source_declarations);
    set_element_state_flag(RustFFI::ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK, false);
}

void RustFFI::web_dom_element_clone_inline_style(Node* node, Node* copy)
{
    as<Element>(*copy).clone_inline_style_from(as<Element>(*node));
}

void RustFFI::web_dom_element_mark_style_attribute_dirty(Node* element)
{
    element->document().mark_style_attribute_dirty(as<Element>(*element));
}

void RustFFI::web_dom_element_require_namespace_style_sheet(Node* node)
{
    auto& element = as<Element>(*node);
    if (element.namespace_uri() == Namespace::SVG)
        element.document().require_namespace_style_sheet(CSS::NamespaceStyleSheets::SVG);
    else if (element.namespace_uri() == Namespace::MathML)
        element.document().require_namespace_style_sheet(CSS::NamespaceStyleSheets::MathML);
}

void RustFFI::web_dom_element_cancel_css_animations_and_transitions(Node* element)
{
    as<Element>(*element).cancel_css_animations_and_transitions();
}

void RustFFI::web_dom_element_cancel_css_animations_and_transitions_of(Node* element, u8 pseudo_element)
{
    as<Element>(*element).cancel_css_animations_and_transitions_of(static_cast<CSS::PseudoElement>(pseudo_element));
}

void RustFFI::web_dom_element_play_or_pause_css_animations(Node* element)
{
    as<Element>(*element).play_or_pause_css_animations_as_their_play_state_asks();
}

static Optional<CSS::PseudoElement> pseudo_element_from_rust(u8 pseudo_element)
{
    if (pseudo_element == NumericLimits<u8>::max())
        return {};
    return static_cast<CSS::PseudoElement>(pseudo_element);
}

static Layout::NodeWithStyle* unsafe_layout_node_from_rust(Node& node, u8 pseudo_element, Layout::BegunRead const& read)
{
    auto& element = as<Element>(node);
    if (auto pseudo_element_type = pseudo_element_from_rust(pseudo_element); pseudo_element_type.has_value())
        return element.pseudo_element_unsafe_layout_node(read, *pseudo_element_type);
    return element.unsafe_layout_node(read);
}

void RustFFI::web_dom_layout_node_take_installed_style(Node* node, u8 pseudo_element, Layout::BegunRead const* read)
{
    auto& element = as<Element>(*node);
    if (auto* layout_node = unsafe_layout_node_from_rust(element, pseudo_element, *read))
        layout_node->set_style_record_identity(element.installed_style(pseudo_element_from_rust(pseudo_element)), element);
}

void RustFFI::web_dom_layout_node_pin_style_record(Node* node, u8 pseudo_element, Layout::BegunRead const* read)
{
    if (auto* layout_node = unsafe_layout_node_from_rust(*node, pseudo_element, *read))
        layout_node->pin_style_record_for_cxx_consumers();
}

void RustFFI::web_dom_layout_node_apply_style(Node* node, u8 pseudo_element, Layout::BegunRead const* read, u32 damage)
{
    auto& element = as<Element>(*node);
    if (auto* layout_node = unsafe_layout_node_from_rust(element, pseudo_element, *read)) {
        layout_node->apply_style(element.installed_style(pseudo_element_from_rust(pseudo_element)));
        repaint_layout_node_after_style_change(*layout_node, CSS::decode_style_invalidation(damage));
    }
}

void RustFFI::web_dom_layout_node_attach_style_resources(Node* node, u8 pseudo_element, Layout::BegunRead const* read)
{
    if (auto* layout_node = unsafe_layout_node_from_rust(*node, pseudo_element, *read))
        layout_node->attach_style_resources();
}

bool RustFFI::web_dom_repaint_committed_box_subtree(Node* node, Layout::BegunRead const* read)
{
    auto* layout_node = node->unsafe_layout_node(*read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return false;
    Painting::set_needs_repaint_in_subtree(*layout_node);
    return true;
}

void RustFFI::web_dom_document_add_element_with_viewport_dependent_style(Node* element)
{
    element->document().add_element_with_viewport_dependent_style(as<Element>(*element));
}

void RustFFI::web_dom_document_did_change_timeline_declarations(Node* document)
{
    as<Document>(*document).did_change_timeline_declarations();
}

void RustFFI::web_dom_document_schedule_scroll_container_resnap(Node* document)
{
    as<Document>(*document).schedule_scroll_container_resnap();
}

void RustFFI::web_dom_element_invalidate_style_after_children_changed(Node* node)
{
    auto& element = as<Element>(*node);
    auto& style_engine = element.document().style_computer().style_engine();

    // NB: The style update that flew counted the children as they were when it was sealed, and a child whose
    //     style it found to read its place among them is known to only once its drain installs that style.
    if (element.document().has_flown_style_update()) [[unlikely]]
        style_engine.note_children_changed_beside_flown_transaction(element.style_node_id());
    if (element.child_style_uses_tree_counting_function())
        style_engine.restyle_children_reading_sibling_position(element);
}

void Element::record_style_environment_change()
{
    document().bump_style_environment_version();

    // An element names its own environment input; StyleEngine routes any consequences of its changed facts
    // separately. The environment version this bumped is a published document input, so what the element's row
    // needs is a drive against the new one, which the engine can do for itself. What the host knows that the engine
    // does not is only WHICH nodes to drive, and that is what the reaction carries.
    document().style_computer().style_engine().record_derived_element_style_input_change(style_node_id(), CSS::StyleEngine::PublishedStyle | CSS::StyleEngine::RecomputeStyle);
}

void Element::set_style_node_id(CSS::StyleNodeID style_node_id)
{
    if (m_core.style_node_id == style_node_id)
        return;
    // An element gives its identity up as it leaves the document, before it can take another one.
    VERIFY(m_core.style_node_id == 0 || style_node_id == 0);
    forget_published_effect_descriptions();
    m_core.style_node_id = style_node_id;
    // NB: A newly minted identity holds no style on the render side, whatever the element and its pseudo-elements
    //     still hold: the render side styles the element as it arrives, and swaps in what it computed.
}

Layout::NodeWithStyle* Element::pseudo_element_layout_node(Layout::BegunRead const& read, CSS::PseudoElement pseudo_element) const
{
    if (CSS::is_synthetic_pseudo_element(pseudo_element))
        return pseudo_element_unsafe_layout_node(read, pseudo_element);
    if (auto referenced_element = this->referenced_element(pseudo_element))
        return referenced_element->layout_node(read);
    return nullptr;
}

Layout::NodeWithStyle* Element::pseudo_element_unsafe_layout_node(Layout::BegunRead const& read, CSS::PseudoElement pseudo_element) const
{
    // A synthetic pseudo-element has no StyleNodeID of its own: its box is the row the arena binds to this element's
    // StyleNodeID and the pseudo-element's type. The generated content inside the box carries the same pair, so only
    // this binding tells the box from its content. An element-reference pseudo-element has no box of its own and
    // still has to be asked for the element it stands in for.
    if (CSS::is_synthetic_pseudo_element(pseudo_element)) {
        auto* arena = const_cast<Document&>(document()).layout_node_arena_if_created();
        if (!arena)
            return nullptr;
        return static_cast<Layout::NodeWithStyle*>(Layout::RustFFI::layout_row_bound_pseudo_element_shell(arena->host(), &read, style_node_id().value(), Layout::Node::encode_generated_for(pseudo_element)));
    }
    if (auto referenced_element = this->referenced_element(pseudo_element))
        return referenced_element->unsafe_layout_node(read);
    return nullptr;
}

// The href of the link that the element is, or none if it is no link.
Optional<Utf16String> Element::link_href() const
{
    if (!is<HTML::HTMLAnchorElement>(*this) && !is<HTML::HTMLAreaElement>(*this) && !is<SVG::SVGAElement>(*this) && !is<MathML::MathMLAnchorElement>(*this))
        return {};

    auto href = get_attribute_ns({}, HTML::AttributeNames::href);
    // https://svgwg.org/svg2-draft/linking.html#XLinkRefAttrs
    // NB: SVG links use xlink:href when the unnamespaced href attribute is absent.
    if (!href.has_value() && is<SVG::SVGAElement>(*this))
        href = get_attribute_ns(Namespace::XLink, HTML::AttributeNames::href);
    return href;
}

// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-link
bool Element::matches_link_pseudo_class() const
{
    // All a elements that have an href attribute, and all area elements that have an href attribute, must match one of :link and :visited.
    return link_href().has_value();
}

// https://drafts.csswg.org/selectors/#visited-pseudo
bool Element::matches_visited_pseudo_class() const
{
    // The :visited pseudo-class comes with obvious privacy implications—​letting random websites know what other
    // websites you’ve visited can be problematic for a number of reasons—​and so user agents must preserve user
    // privacy in their implementation of :visited.

    // NOTE: This specification intentionally does not specify exactly how to preserve user privacy in this regard, to
    //       allow for user agents to innovate in this space. The following methods are suggested, however:
    //       - Have :visited never match, so all links match :link instead.
    //       - Carefully track what history entries could have been observed by a given origin on their own, and only
    //         have links match :visited if that visit would have been observable from the site’s origin. A possible
    //         specific approach for this is described in Appendix C: Example Privacy-Preserving :visited Restrictions.
    //       - Allow links to match :visited on any origin, but carefully restrict what styles they can apply and what
    //         information is returned by style-querying APIs like getComputedStyle(), to prevent sites from observing
    //         whether a link is styled with :link or :visited. (This is documented at MDN, and was the historical
    //         approach browsers took, but is not perfect; there are several ways for a hostile page to still extract
    //         history information.)

    // FIXME: For simplicity we currently take the first approach and have :visited never match. We may want to rethink
    //        this in the future.
    return false;
}

bool Element::matches_local_link_pseudo_class() const
{
    // The :local-link pseudo-class allows authors to style hyperlinks based on the users current location
    // within a site. It represents an element that is the source anchor of a hyperlink whose target’s
    // absolute URL matches the element’s own document URL. If the hyperlink’s target includes a fragment
    // URL, then the fragment URL of the current URL must also match; if it does not, then the fragment
    // URL portion of the current URL is not taken into account in the comparison.
    auto document_url = document().url();
    auto maybe_href = link_href();
    if (!maybe_href.has_value())
        return false;
    auto target_url = document().encoding_parse_url(*maybe_href);
    if (!target_url.has_value())
        return false;
    if (target_url->fragment().has_value())
        return document_url.equals(*target_url, URL::ExcludeFragment::No);
    return document_url.equals(*target_url, URL::ExcludeFragment::Yes);
}

bool Element::has_synthetic_pseudo_elements(Layout::BegunRead const& read) const
{
    bool has_any_synthetic_pseudo_elements = false;
    for_each_synthetic_pseudo_element([&](CSS::PseudoElement pseudo_element) {
        has_any_synthetic_pseudo_elements |= pseudo_element_layout_node(read, pseudo_element) != nullptr;
    });
    return has_any_synthetic_pseudo_elements;
}

void Element::serialize_children_as_json(Layout::BegunRead const& read, JsonObjectSerializer<Utf16StringBuilder>& element_object) const
{
    // Pseudo-elements are known only by their boxes, which a document whose layout is stale doesn't have.
    bool has_pseudo_elements = document().layout_is_up_to_date() && this->has_synthetic_pseudo_elements(read);
    if (!is_shadow_host() && !has_child_nodes() && !has_pseudo_elements)
        return;

    auto children = MUST(element_object.add_array("children"sv));

    auto serialize_pseudo_element = [&](CSS::PseudoElement pseudo_element_type) {
        // FIXME: Find a way to make these still inspectable? (eg, `::before { display: none }`)
        if (!pseudo_element_layout_node(read, pseudo_element_type))
            return;
        auto object = MUST(children.add_object());
        auto pseudo_element_name = Utf16String::formatted("::{}", CSS::pseudo_element_name(pseudo_element_type));
        MUST(object.add("name"sv, pseudo_element_name.utf16_view()));
        MUST(object.add("type"sv, "pseudo-element"));
        MUST(object.add("parent-id"sv, unique_id().value()));
        MUST(object.add("pseudo-element"sv, to_underlying(pseudo_element_type)));
        MUST(object.finish());
    };

    if (has_pseudo_elements) {
        serialize_pseudo_element(CSS::PseudoElement::Backdrop);
        serialize_pseudo_element(CSS::PseudoElement::Marker);
        serialize_pseudo_element(CSS::PseudoElement::Before);
    }

    if (is_shadow_host())
        serialize_child_as_json(children, *shadow_root());

    auto add_child = [this, &children](Node const& child) {
        return serialize_child_as_json(children, child);
    };
    for_each_child(add_child);

    if (has_pseudo_elements) {
        serialize_pseudo_element(CSS::PseudoElement::After);

        // Any other pseudo-elements, as a catch-all.
        for_each_synthetic_pseudo_element([&](CSS::PseudoElement type) {
            if (first_is_one_of(type, CSS::PseudoElement::After, CSS::PseudoElement::Backdrop, CSS::PseudoElement::Before, CSS::PseudoElement::Marker))
                return;

            serialize_pseudo_element(type);
        });
    }

    MUST(children.finish());
}

bool Element::rust_stays_at_scroll_origin(Node* node)
{
    auto& element = as<Element>(*node);
    if (auto navigable = element.document().navigable();
        navigable && HTML::web_navigable_scrolling_box_may_leave_its_offset(navigable->scrolling(), { .node_id = element.unique_id(), .kind = AsyncScrollNodeKind::Element }))
        return false;
    element.document().update_style();
    auto const* misc_interaction_values = element.style_group<CSS::ComputedValues::MiscInteractionValues>();
    return !misc_interaction_values || misc_interaction_values->scroll_snap_strictness_value() == CSS::ScrollSnapStrictness::None;
}

// https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
// NB: libweb_rust works out whether the element is actually disabled, see Rust/src/html/form_controls.rs.
bool Element::is_actually_disabled() const
{
    return RustFFI::rust_html_is_actually_disabled(this);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-outerhtml
Optional<Utf16String> Element::outer_html() const
{
    return serialize_fragment(HTML::RequireWellFormed::Yes, FragmentSerializationMode::Outer);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-outerhtml
bool Element::set_outer_html(Utf16String const& html)
{
    // NB: Bindings/Rust/src/dom/element.rs runs the steps.
    return web_rust_dom_element_set_outer_html(this, Utf16String { html }.into_raw());
}

// NB: The bindings run the steps, see Bindings/Rust/src/page/fullscreen.rs.
// https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen
void Element::request_fullscreen(GC::Ptr<WebIDL::Promise> promise, FullscreenRequester fullscreen_requester)
{
    web_page_request_fullscreen(*this, promise.ptr(), fullscreen_requester);
}

// Whether the computed display is contents: the element then has no layout node of its own while its children are laid
// out as its parent's — which tells it apart from an element that isn't displayed at all.
bool Element::has_display_contents() const
{
    auto const* box_values = style_group<CSS::ComputedValues::BoxValues>();
    return box_values && CSS::display_from_ffi_display(box_values->display).is_contents();
}

GC::Ptr<HTML::CustomElementDefinition> Element::custom_element_definition() const
{
    return RustFFI::rust_html_custom_element_definition(this);
}

// https://dom.spec.whatwg.org/#concept-element-defined
bool Element::is_defined() const
{
    // An element whose custom element state is "uncustomized" or "custom" is said to be defined.
    return custom_element_state() == CustomElementState::Uncustomized || custom_element_state() == CustomElementState::Custom;
}

// https://dom.spec.whatwg.org/#concept-element-custom
bool Element::is_custom() const
{
    // An element whose custom element state is "custom" is said to be custom.
    return custom_element_state() == CustomElementState::Custom;
}

void Element::for_each_attribute(Function<void(Utf16FlyString, Utf16String)> callback) const
{
    synchronize_all_attributes();
    for (size_t index = 0; index < m_element_core.data.size(); ++index) {
        auto name = m_element_core.data.at(index).name.as_string();
        auto value = m_element_core.data.at(index).value;
        callback(move(name), move(value));
    }
}

void Element::for_each_attribute(Function<void(QualifiedName, Utf16String)> callback) const
{
    synchronize_all_attributes();
    for (size_t index = 0; index < m_element_core.data.size(); ++index) {
        auto name = m_element_core.data.at(index).name;
        auto value = m_element_core.data.at(index).value;
        callback(move(name), move(value));
    }
}

Layout::NodeWithStyle* Element::layout_node(Layout::BegunRead const& read)
{
    return static_cast<Layout::NodeWithStyle*>(Node::layout_node(read));
}

Layout::NodeWithStyle const* Element::layout_node(Layout::BegunRead const& read) const
{
    return static_cast<Layout::NodeWithStyle const*>(Node::layout_node(read));
}

Layout::NodeWithStyle* Element::unsafe_layout_node(Layout::BegunRead const& read)
{
    return static_cast<Layout::NodeWithStyle*>(Node::unsafe_layout_node(read));
}

Layout::NodeWithStyle const* Element::unsafe_layout_node(Layout::BegunRead const& read) const
{
    return static_cast<Layout::NodeWithStyle const*>(Node::unsafe_layout_node(read));
}

bool Element::has_attributes() const
{
    synchronize_all_attributes();
    return !m_element_core.data.is_empty();
}

size_t Element::attribute_list_size() const
{
    synchronize_all_attributes();
    return m_element_core.data.size();
}

ReadonlySpan<Element::Attribute> Element::attribute_list() const
{
    synchronize_all_attributes();
    return m_element_core.data.span();
}

CSS::ComputedStyleRecordView Element::computed_style(Optional<CSS::PseudoElement> pseudo_element_type) const
{
    // NB: An element that was never styled has no record to view, which keeps a document that styles nothing from
    //     needing a style computer.
    auto const& style = installed_style(pseudo_element_type);
    if (!style)
        return {};
    return document().style_computer().computed_style_record_view(style);
}

CSS::InstalledStyle const& Element::installed_style(Optional<CSS::PseudoElement> pseudo_element_type) const
{
    if (pseudo_element_type.has_value()) {
        static NeverDestroyed<CSS::InstalledStyle const> none;
        if (auto const* style = pseudo_element_style(*pseudo_element_type))
            return *style;
        return *none;
    }
    return m_element_core.installed_style;
}

void Element::update_animated_properties(Badge<Web::Animations::EffectRef> const&, Optional<CSS::PseudoElement> pseudo_element_type, Web::Animations::EffectRef const& effect, Web::Animations::AnimationUpdateContext& context)
{
    if (!has_style(pseudo_element_type))
        return;
    context.add_effect({ *this, pseudo_element_type }, effect);
}

Optional<CSS::PseudoElement> Element::associated_shadow_host_pseudo_element() const
{
    auto pseudo_element_plus_one = rare_data() ? RustFFI::rust_dom_element_associated_shadow_host_pseudo_element_plus_one(this) : 0;
    if (pseudo_element_plus_one == 0)
        return {};
    return static_cast<CSS::PseudoElement>(pseudo_element_plus_one - 1);
}

u32 Element::synthetic_pseudo_elements() const
{
    return rare_data() ? RustFFI::rust_dom_element_synthetic_pseudo_elements(this) : 0;
}

CSS::InstalledStyle* Element::pseudo_element_style(CSS::PseudoElement type) const
{
    return rare_data() ? RustFFI::rust_dom_element_pseudo_element_style(this, to_underlying(type)) : nullptr;
}

GC::Ptr<Element> Element::referenced_element(CSS::PseudoElement type) const
{
    return rare_data() ? as_if<Element>(RustFFI::rust_dom_element_referenced_element(this, to_underlying(type))) : nullptr;
}

bool Element::supports_dimension_attributes() const
{
    // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):dimension-attributes
    if (auto const* input = as_if<HTML::HTMLInputElement>(*this))
        return HTML::input_type_state(*input) == HTML::InputTypeState::ImageButton;
    // https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:dimension-attributes
    // https://html.spec.whatwg.org/multipage/media.html#the-video-element:dimension-attributes
    return is<HTML::HTMLImageElement>(*this) || is<HTML::HTMLVideoElement>(*this) || is_html_iframe_element();
}

static u8 pseudo_element_for_rust(Optional<CSS::PseudoElement> pseudo_element)
{
    return pseudo_element.has_value() ? to_underlying(*pseudo_element) : NumericLimits<u8>::max();
}

void Element::replace_custom_property_data(Optional<CSS::PseudoElement> pseudo_element, RefPtr<CSS::CustomPropertyData const> data, CSS::IsAnimationOverlay is_animation_overlay)
{
    Layout::ForcedReadScope read { document() };
    RustFFI::rust_dom_element_replace_custom_property_data(this, pseudo_element_for_rust(pseudo_element), read, data.ptr(), is_animation_overlay == CSS::IsAnimationOverlay::Yes);
}

RefPtr<CSS::CustomPropertyData const> Element::custom_property_data(Optional<CSS::PseudoElement> pseudo_element) const
{
    auto const* data = RustFFI::rust_dom_element_custom_property_data(this, pseudo_element_for_rust(pseudo_element));
    if (!data)
        return nullptr;
    return CSS::CustomPropertyData::adopt(data);
}

bool Element::custom_property_data_is_animation_overlay(Optional<CSS::PseudoElement> pseudo_element) const
{
    return RustFFI::rust_dom_element_custom_property_data_is_animation_overlay(this, pseudo_element_for_rust(pseudo_element));
}

bool Element::after_pseudo_element_style_depends_on_list_item_counter() const
{
    auto const* groups = style_record_groups(CSS::PseudoElement::After);
    if (!groups)
        return false;
    auto display = CSS::display_from_ffi_display(CSS::style_record_group<CSS::ComputedValues::BoxValues>(groups).display);
    if (display.is_list_item())
        return true;
    auto facts = CSS::ComputedValuesFFI::rust_content_group_generated_content_facts(&CSS::style_record_group<CSS::ComputedValues::ContentValues>(groups));
    return (facts & (CSS::ComputedValuesFFI::GENERATED_CONTENT_SHOWS_LIST_ITEM_COUNTER | CSS::ComputedValuesFFI::GENERATED_CONTENT_DEFINES_LIST_ITEM_COUNTER)) != 0;
}

bool RustFFI::web_dom_element_numbers_list_items_forward_for_themselves(Node* list_owner)
{
    auto const& element = as<Element>(*list_owner);
    return !element.after_pseudo_element_style_depends_on_list_item_counter() && CSS::innermost_list_item_counter_is_own_forward_counter(element);
}

static bool style_record_groups_content_uses_list_item_counter(CSS::ComputedValuesFFI::StyleRecordGroups const* groups)
{
    auto facts = CSS::ComputedValuesFFI::rust_content_group_generated_content_facts(&CSS::style_record_group<CSS::ComputedValues::ContentValues>(groups));
    return (facts & CSS::ComputedValuesFFI::GENERATED_CONTENT_SHOWS_LIST_ITEM_COUNTER) != 0;
}

// Visits the element children of `parent` in the flat tree, which layout builds lists from: those of its shadow root for
// a shadow host, the assigned elements for a slot that has assigned nodes, and its own element children otherwise.
template<typename Callback>
static IterationDecision for_each_flat_tree_child_element(Element const& parent, Callback callback)
{
    auto visit_children_of = [&](ParentNode const& node) {
        for (auto* child = node.first_child(); child; child = child->next_sibling()) {
            if (auto const* element = as_if<Element>(*child); element && callback(*element) == IterationDecision::Break)
                return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    };
    if (auto shadow_root = parent.shadow_root())
        return visit_children_of(*shadow_root);
    if (auto const* slot = as_if<HTML::HTMLSlotElement>(parent); slot && !HTML::assigned_nodes_internal(*slot).is_empty()) {
        for (auto const& assigned_node : HTML::assigned_nodes_internal(*slot)) {
            if (auto const* element = as_if<Element>(*assigned_node); element && callback(*element) == IterationDecision::Break)
                return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    }
    return visit_children_of(parent);
}

static bool subtree_renders_list_item_counters(Element const& ancestor, bool items_renumber_with_walked_owner)
{
    auto decision = for_each_flat_tree_child_element(ancestor, [&](Element const& element) {
        auto const* groups = element.style_record_groups();
        if (!groups)
            return IterationDecision::Continue;
        auto display = CSS::display_from_ffi_display(CSS::style_record_group<CSS::ComputedValues::BoxValues>(groups).display);
        if (display.is_none())
            return IterationDecision::Continue;
        if (style_record_groups_content_uses_list_item_counter(groups))
            return IterationDecision::Break;
        CSS::ComputedValuesFFI::StyleRecordGroups const* marker_groups = nullptr;
        for (auto pseudo_element : { CSS::PseudoElement::Before, CSS::PseudoElement::After }) {
            if (auto const* pseudo_groups = element.style_record_groups(pseudo_element); pseudo_groups && style_record_groups_content_uses_list_item_counter(pseudo_groups))
                return IterationDecision::Break;
        }
        marker_groups = element.style_record_groups(CSS::PseudoElement::Marker);
        if (marker_groups && style_record_groups_content_uses_list_item_counter(marker_groups))
            return IterationDecision::Break;
        if (items_renumber_with_walked_owner
            && display.is_list_item()
            && (!marker_groups || CSS::style_record_group<CSS::ComputedValues::ContentValues>(marker_groups).content_is_normal())) {
            auto const& list_table = CSS::style_record_group<CSS::ComputedValues::InheritedListTableValues>(groups);
            if (!list_table.has_list_style_image()
                && element.style_scope().list_style_type_depends_on_counter_value(static_cast<CSS::StyleValueFFI::StyleValueData const*>(list_table.list_style_type.pointer)))
                return IterationDecision::Break;
        }
        if (subtree_renders_list_item_counters(element, items_renumber_with_walked_owner && !element.is_html_ol_ul_menu_element()))
            return IterationDecision::Break;
        return IterationDecision::Continue;
    });
    return decision == IterationDecision::Break;
}

bool Element::list_item_renumber_affects_rendered_content() const
{
    if (after_pseudo_element_style_depends_on_list_item_counter())
        return true;
    return subtree_renders_list_item_counters(*this, true);
}

extern "C" {
// Defined in Bindings/Rust/src/intersection_observer/element_registrations.rs.
bool web_rust_element_intersection_observer_registrations_is_empty(GC::ForeignCell*);
}

bool Element::is_intersection_observation_target() const
{
    auto const* rare_data = element_rare_data();
    return rare_data && rare_data->core.registered_intersection_observers && !web_rust_element_intersection_observer_registrations_is_empty(rare_data->core.registered_intersection_observers.ptr());
}

CSSPixelPoint Element::scroll_offset(Optional<CSS::PseudoElement> pseudo_element_type) const
{
    CSSPixelPoint offset;
    if (pseudo_element_type.has_value())
        RustFFI::rust_dom_element_pseudo_element_scroll_offset(this, to_underlying(*pseudo_element_type), &offset);
    else
        RustFFI::rust_dom_element_scroll_offset(this, &offset);
    return offset;
}

bool Element::store_scroll_offset(Badge<HTML::LocalNavigable>, Optional<CSS::PseudoElement> pseudo_element_type, CSSPixelPoint offset)
{
    if (!pseudo_element_type.has_value())
        return RustFFI::rust_dom_element_store_scroll_offset(this, offset);
    return RustFFI::rust_dom_element_store_pseudo_element_scroll_offset(this, to_underlying(*pseudo_element_type), offset);
}

// https://html.spec.whatwg.org/multipage/dom.html#the-directionality
// NB: libweb_rust computes the directionality, see Rust/src/html/directionality.rs.
Element::Directionality Element::directionality() const
{
    return static_cast<Directionality>(RustFFI::rust_html_directionality(this));
}

// NB: Every case of the directionality of an element but the last, which reads the parent's. A caller that has the
//     parent's at hand spares the walk up.
Optional<Element::Directionality> Element::directionality_unless_from_parent() const
{
    auto directionality = RustFFI::rust_html_directionality_unless_from_parent(this);
    if (directionality == RustFFI::DIRECTIONALITY_NULL)
        return {};
    return static_cast<Directionality>(directionality);
}

void RustFFI::web_dom_element_set_inline_style_from_attribute(Node* element, size_t raw_value)
{
    // NB: The empty text stands in for a value the element takes no declarations from.
    bool text_is_value = raw_value != 0;
    auto value = text_is_value ? Utf16String::from_raw(raw_value) : Utf16String {};
    as<Element>(*element).set_inline_style_declarations_from_text(value.utf16_view(), text_is_value);
}

void Element::set_inline_style_declarations_from_text(Utf16View text, bool text_is_value)
{
    if (m_element_core.inline_style) {
        m_element_core.inline_style->set_declarations_from_text(text);
        return;
    }
    // NB: Elements that write the same text share its block, which an edit through CSSOM replaces rather than changes.
    auto& inline_style_blocks = document().inline_style_blocks();
    bool quirks = document().in_quirks_mode();
    if (!text.is_empty()) {
        if (auto* shared = inline_style_blocks.find(text, quirks)) {
            RustFFI::rust_dom_element_set_inline_declarations(this, shared, text_is_value);
            return;
        }
    }
    CSS::Parser::ParsingParams parsing_params { document() };
    parsing_params.rule_context.append(CSS::Parser::RuleContext::Style);
    // NB: Only a block whose parse reported nothing is shared, so that a hit never hides a report.
    bool parsed_cleanly = false;
    auto* declarations = parse_css_property_declaration_block(parsing_params, text, &parsed_cleanly).leak_handle();
    bool is_shared = false;
    if (parsed_cleanly)
        is_shared = text.is_empty() || inline_style_blocks.insert(text, quirks, *declarations);
    RustFFI::rust_dom_element_set_inline_declarations(this, declarations, text_is_value && is_shared);
}

Optional<Utf16FlyString> Element::name() const
{
    auto name = get_attribute_ns({}, HTML::AttributeNames::name);
    if (!name.has_value() || name->is_empty())
        return {};
    return Utf16FlyString::from_utf16(name->utf16_view());
}

Optional<Utf16FlyString> Element::is_value() const
{
    auto is = RustFFI::rust_html_is_value(this);
    return is ? Optional<Utf16FlyString> { Utf16FlyString::from_raw(is) } : OptionalNone {};
}

// https://html.spec.whatwg.org/multipage/dom.html#the-lang-and-xml:lang-attributes
// NB: libweb_rust works out the language, see Rust/src/dom/language.rs.
Optional<Utf16String> Element::lang() const
{
    auto language = RustFFI::rust_dom_element_language(this);
    return language ? Optional<Utf16String> { Utf16String::from_raw(language) } : OptionalNone {};
}

// https://drafts.csswg.org/css-images-4/#element-not-rendered
bool Element::not_rendered(Layout::BegunRead const& read) const
{
    // An element is not rendered if it does not have an associated box.
    auto const* layout_node = this->layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return true;

    return false;
}

// https://drafts.csswg.org/css-view-transitions-1/#document-scoped-view-transition-name
Optional<Utf16FlyString> Element::document_scoped_view_transition_name()
{
    // To get the document-scoped view transition name for an Element element:

    // 1. Let scopedViewTransitionName be the computed value of view-transition-name for element.
    auto const* values = style_group<CSS::ComputedValues::MiscInteractionValues>();
    VERIFY(values);

    // https://drafts.csswg.org/css-view-transitions-2/#additions-to-vt-name
    // Return a unique string starting with "-ua-". The string should remain consistent and unique for this element and
    // Document, at least for the lifetime of element's node document's active view transition.
    // NB: This is the used value of match-element.
    if (values->view_transition_name_is_match_element())
        return Utf16FlyString { Utf16String::formatted("-ua-match-element-{}", unique_id().value()) };

    auto scoped_view_transition_name = values->view_transition_name_value();

    // 2. If scopedViewTransitionName is associated with element’s node document, then return
    //    scopedViewTransitionName.
    // FIXME: Properly handle tree-scoping of the name here.
    //        (see https://drafts.csswg.org/css-view-transitions-1/#propdef-view-transition-name , "Each view transition name is a tree-scoped name.")
    if (true) {
        return scoped_view_transition_name;
    }

    // 3. Otherwise, return none.
    return {};
}

GC::Ptr<NamedNodeMap> Element::attributes()
{
    if (auto* attribute_map = m_element_core.data.attribute_map_slot())
        return *attribute_map;
    auto attribute_map = NamedNodeMap::create(*this);
    // NB: The element keeps its map in its attribute list, see Rust/src/dom/attr.rs.
    *reinterpret_cast<GC::Member<NamedNodeMap>*>(RustFFI::rust_dom_element_ensure_attribute_map_slot(this)) = attribute_map;
    return attribute_map;
}

GC::Ptr<NamedNodeMap const> Element::attributes() const
{
    return const_cast<Element&>(*this).attributes();
}

// https://dom.spec.whatwg.org/#element-html-uppercased-qualified-name
Utf16FlyString const& Element::html_uppercased_qualified_name() const
{
    // This is allowed by the spec: "User agents could optimize qualified name and HTML-uppercased qualified name by storing them in internal slots."
    if (namespace_uri() != Namespace::HTML || document().document_type() != Document::Type::HTML)
        return qualified_name();
    return m_element_core.qualified_name.ascii_uppercased_as_string();
}

bool Element::is_focusable() const
{
    return RustFFI::rust_html_is_focusable(this);
}

// The element to inherit style from.
// If a pseudo-element is specified, this will return the element itself.
// Otherwise, if this element is slotted somewhere, it will return the slot.
// Otherwise, it will return the parent or shadow host element of this element.
//
bool Element::is_picture_in_picture_element() const
{
    return document().picture_in_picture_element().ptr() == this;
}

// The slot case is specified in https://drafts.csswg.org/css-shadow-1/#slots-in-shadow-tree:
// NOTE: A non-obvious result of assigning elements to slots is that they inherit from the slot they're assigned to.
//       Their original light tree parent, and any deeper slots that their slot gets assigned to, don't affect
//       inheritance.
GC::Ptr<Element const> Element::element_to_inherit_style_from(Optional<CSS::PseudoElement> pseudo_element) const
{
    if (pseudo_element.has_value())
        return this;
    if (auto const slot = assigned_slot_internal())
        return slot;
    return parent_or_shadow_host_element();
}

// NB: A plain HTML element can run the rest of its removing steps in Rust, see Rust/src/dom/steps.rs.
void RustFFI::web_dom_element_run_pointer_lock_removing_steps(Node* element)
{
    PointerLock::removing_steps(as<Element>(*element));
}

void scroll_element_into_view(Element& element, Bindings::ScrollBehavior behavior, Bindings::ScrollLogicalPosition block, Bindings::ScrollLogicalPosition inline_)
{
    web_dom_scroll_into_view(&element, nullptr, behavior, block, inline_);
}

}

namespace Web::DOM::RustFFI {

// NB: What changes for an element as it is adopted into another document, see Rust/src/dom/adopt.rs.
void web_dom_element_did_change_document(DOM::Node* node, DOM::Node* old_document_node, DOM::Node* document_node)
{
    auto& element = as<DOM::Element>(*node);
    auto& old_document = as<DOM::Document>(*old_document_node);
    auto& document = as<DOM::Document>(*document_node);

    // NB: The note is settled against the style engine of the document the element is in, and it has left that one.
    old_document.forget_assigned_slot_change_note(element);
    if (element.style_uses_if_css_function() || element.style_uses_custom_function() || element.style_depends_on_viewport_metrics())
        document.add_element_with_viewport_dependent_style(element);
    element.on_document_changed(old_document, document);
}

void web_dom_element_queue_a_microtask_to_process_the_backup_element_queue(DOM::Node* node)
{
    auto& element = as<DOM::Element>(*node);
    // NOTE: `element` is protected by GC::Function
    HTML::queue_a_microtask(&element.document(), GC::create_function(GC::Heap::the(), GC::captures(element), [](DOM::Element&) {
        rust_html_process_the_backup_element_queue();
    }));
}

void web_dom_document_blob_url_entry_origin(Node* document, void const* rust_url, void* context, ReceiveLentValue receive)
{
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(rust_url));
    if (auto origin = FileAPI::blob_url_entry_origin(as<Document>(*document).page(), url); origin.has_value())
        URL::RustIntegration::lend_origin_to_ffi(*origin, [&](auto const& ffi_origin) { receive(context, &ffi_origin); });
}

bool web_html_fire_a_download_request_navigate_event(Node* source_element, void const* rust_url, UserNavigationInvolvement user_involvement, size_t filename)
{
    URL::URL destination_url;
    destination_url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(rust_url));
    auto& element = as<Element>(*source_element);
    return element.document().window()->navigation()->fire_a_download_request_navigate_event(destination_url, static_cast<HTML::UserNavigationInvolvement>(user_involvement), element, Utf16String::from_raw(filename));
}

void web_dom_document_request_hyperlink_download(Node* node, void const* rust_url, size_t raw_proposed_filename, size_t referrer_policy)
{
    auto& document = as<Document>(*node);
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(rust_url));
    Optional<ByteString> proposed_filename;
    if (raw_proposed_filename) {
        auto filename = Utf16String::from_raw(raw_proposed_filename);
        proposed_filename = filename.utf16_view().to_utf8_but_should_be_ported_to_utf16().to_byte_string();
    }
    document.page().client().page_did_request_hyperlink_download(document.relevant_settings_object().serialize(), url, proposed_filename, static_cast<ReferrerPolicy::ReferrerPolicy>(referrer_policy));
}

}
