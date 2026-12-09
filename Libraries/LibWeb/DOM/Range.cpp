/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/HighlightRegistry.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/DOM/SelectionchangeEventDispatching.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLInsertion.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(Range);

GC::Ref<Range> Range::create(Document& document)
{
    return GC::Heap::the().allocate<Range>(document);
}

GC::Ref<Range> Range::create(GC::Ref<Node> start_container, WebIDL::UnsignedLong start_offset, GC::Ref<Node> end_container, WebIDL::UnsignedLong end_offset)
{
    return GC::Heap::the().allocate<Range>(start_container, start_offset, end_container, end_offset);
}

Range::Range(Document& document)
    : Range(document, 0, document, 0)
{
}

Range::Range(GC::Ref<Node> start_container, WebIDL::UnsignedLong start_offset, GC::Ref<Node> end_container, WebIDL::UnsignedLong end_offset)
    : AbstractRange(RustFFI::RANGE_TYPE_ID, start_container, start_offset, end_container, end_offset)
{
    VERIFY(start_offset <= start_container->length());
    VERIFY(end_offset <= end_container->length());

    update_owner_document();
}

Range::~Range() = default;

void Range::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_associated_selection);
    visitor.visit(m_owner_document);
}

void Range::update_owner_document()
{
    auto& document = start_container()->document();
    if (&document == m_owner_document.ptr())
        return;
    if (m_owner_document)
        m_owner_document->detach_range({}, *this);
    m_owner_document = document;
    document.attach_range({}, *this);
}

void Range::update_associated_highlights(GC::Ptr<Document> previous_owner_document)
{
    auto invalidate_if_registered_in = [&](GC::Ptr<Document> document) {
        auto* registry = document ? document->highlight_registry_if_exists() : nullptr;
        if (registry && registry->contains_range(*this))
            document->invalidate_custom_highlights();
    };
    invalidate_if_registered_in(previous_owner_document);
    if (m_owner_document != previous_owner_document)
        invalidate_if_registered_in(m_owner_document);
}

// Tells the owner document, the selection and the highlights of the range that its start or end was set.
void Range::boundary_points_set()
{
    GC::Ptr<Document> previous_owner_document = m_owner_document;
    update_owner_document();
    update_associated_selection();
    update_associated_highlights(previous_owner_document);
}

void RustRangeHooks::range_boundary_points_set(AbstractRange* range)
{
    static_cast<Range&>(*range).boundary_points_set();
}

// Tells the selection and the highlights of the range that collapse() set its start or end.
void Range::boundary_points_collapsed()
{
    update_associated_selection();
    update_associated_highlights(m_owner_document);
}

void RustRangeHooks::range_collapsed(AbstractRange* range)
{
    static_cast<Range&>(*range).boundary_points_collapsed();
}

void Range::set_associated_selection(GC::Ptr<Selection::Selection> selection)
{
    auto had_selection = m_associated_selection != nullptr;
    m_associated_selection = selection;
    if (m_associated_selection) {
        update_associated_selection();
    } else if (had_selection) {
        // The range this selection painted through is no longer its range; take the highlight back.
        auto& document = start_container()->document();
        document.note_selection_changed();

        // https://w3c.github.io/selection-api/#selectionchange-event
        // When the selection is dissociated with its range, the user agent must schedule a selectionchange event on
        // document. Association with a new range schedules it through that range's update.
        schedule_a_selectionchange_event(document, document);
    }
}

void Range::update_associated_selection()
{
    // A range no selection paints through must not touch the viewport's selection states:
    // mutating a free-standing range would wipe the highlight the real selection owns.
    if (!m_associated_selection)
        return;

    auto& document = start_container()->document();

    document.note_selection_changed();

    document.reset_cursor_blink_cycle();
    document.set_cursor_position_needs_repaint();

    // https://w3c.github.io/selection-api/#selectionchange-event
    // When the selection is dissociated with its range, associated with a new range, or the associated range's boundary
    // point is mutated either by the user or the content script, the user agent must schedule a selectionchange event
    // on document.
    schedule_a_selectionchange_event(document, document);

    // NB: A selection change ends typing coalescence in the editing history, like Blink closing its open typing
    //     command whenever the frame selection is set.
    if (auto history = document.editing_history_if_exists())
        history->selection_changed();
}

// https://dom.spec.whatwg.org/#concept-range-root
GC::Ref<Node> Range::root() const
{
    // The root of a live range is the root of its start node.
    return start_container()->root();
}

// NB: libweb_rust compares the boundary points, see Rust/src/dom/range.rs.
Optional<RelativeBoundaryPointPosition> position_of_boundary_point_relative_to_other_boundary_point_in_flat_tree(BoundaryPoint a, BoundaryPoint b)
{
    a.node->document().assign_slottables_if_needed();
    RelativeBoundaryPointPosition position {};
    if (!RustFFI::rust_dom_position_of_boundary_point_in_flat_tree(a.node.ptr(), a.offset, b.node.ptr(), b.offset, &position))
        return {};
    return position;
}

WebIDL::ExceptionOr<void> throw_range_exception(RustFFI::RangeException exception, u32 argument)
{
    switch (exception) {
    case RustFFI::RangeException::None:
        return {};
    case RustFFI::RangeException::InvalidNodeTypeError:
        return WebIDL::InvalidNodeTypeError::create("Node cannot be a DocumentType."_utf16);
    case RustFFI::RangeException::IndexSizeError:
        return WebIDL::IndexSizeError::create(Utf16String::formatted("Node does not contain a child at offset {}", argument));
    case RustFFI::RangeException::NotSupportedError:
        return WebIDL::NotSupportedError::create(Utf16String::formatted("Expected 'how' to be one of START_TO_START (0), START_TO_END (1), END_TO_END (2) or END_TO_START (3), got {}", argument));
    case RustFFI::RangeException::WrongDocumentError:
        return WebIDL::WrongDocumentError::create("Given node is not in the same tree as the range."_utf16);
    case RustFFI::RangeException::NodeHasNoParent:
        return WebIDL::InvalidNodeTypeError::create("Given node has no parent."_utf16);
    case RustFFI::RangeException::ContainedChildIsADoctype:
        return WebIDL::HierarchyRequestError::create("Contained child is a DocumentType"_utf16);
    case RustFFI::RangeException::InappropriateStartNodeForInsertion:
        return WebIDL::HierarchyRequestError::create("Range has inappropriate start node for insertion"_utf16);
    case RustFFI::RangeException::NonTextNodeIsPartiallyContained:
        return WebIDL::InvalidStateError::create("Non-Text node is partially contained in range."_utf16);
    case RustFFI::RangeException::InvalidNewParentType:
        return WebIDL::InvalidNodeTypeError::create("Invalid parent node type"_utf16);
    case RustFFI::RangeException::SubstringOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Substring offset out of range."_utf16);
    case RustFFI::RangeException::ReplacementOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Replacement offset out of range."_utf16);
    case RustFFI::RangeException::SplitOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Split offset is greater than length"_utf16);
    case RustFFI::RangeException::PreInsertValidity:
        return throw_if_not_valid(static_cast<RustFFI::PreInsertValidity>(argument));
    case RustFFI::RangeException::CloneThrew:
        // NB: The clone scope holds the exception, which the caller throws.
        break;
    }
    VERIFY_NOT_REACHED();
}

// https://dom.spec.whatwg.org/#concept-range-bp-set
WebIDL::ExceptionOr<void> Range::set_start_or_end(GC::Ref<Node> node, u32 offset, StartOrEnd start_or_end)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    TRY(throw_range_exception(RustFFI::rust_dom_range_set_start_or_end(this, node.ptr(), offset, start_or_end), offset));
    boundary_points_set();
    return {};
}

// https://dom.spec.whatwg.org/#dom-range-setstart
WebIDL::ExceptionOr<void> Range::set_start(GC::Ref<Node> node, WebIDL::UnsignedLong offset)
{
    // The setStart(node, offset) method steps are to set the start of this to boundary point (node, offset).
    return set_start_or_end(node, offset, StartOrEnd::Start);
}

// https://dom.spec.whatwg.org/#dom-range-setend
WebIDL::ExceptionOr<void> Range::set_end(GC::Ref<Node> node, WebIDL::UnsignedLong offset)
{
    // The setEnd(node, offset) method steps are to set the end of this to boundary point (node, offset).
    return set_start_or_end(node, offset, StartOrEnd::End);
}

// https://dom.spec.whatwg.org/#dom-range-collapse
void Range::collapse(bool to_start)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    RustFFI::rust_dom_range_collapse(this, to_start);
    boundary_points_collapsed();
}

GC::Ref<Range> Range::clone_range() const
{
    return Range::create(start_container(), start_offset(), end_container(), end_offset());
}

extern "C" {
// NB: The Rust bindings of Range call this, see Bindings/Rust/src/dom/range.rs.
WEB_API Range* web_dom_range_create(Node* start_container, u32 start_offset, Node* end_container, u32 end_offset);
}

Range* web_dom_range_create(Node* start_container, u32 start_offset, Node* end_container, u32 end_offset)
{
    return Range::create(*start_container, start_offset, *end_container, end_offset).ptr();
}

// https://dom.spec.whatwg.org/#dom-range-commonancestorcontainer
GC::Ref<Node> Range::common_ancestor_container() const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return const_cast<Node&>(*RustFFI::rust_dom_range_common_ancestor(this));
}

// https://dom.spec.whatwg.org/#dom-range-intersectsnode
bool Range::intersects_node(GC::Ref<Node> node) const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return RustFFI::rust_dom_range_intersects_node(this, node.ptr());
}

// https://dom.spec.whatwg.org/#dom-range-ispointinrange
WebIDL::ExceptionOr<bool> Range::is_point_in_range(GC::Ref<Node> node, WebIDL::UnsignedLong offset) const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    auto comparison = RustFFI::rust_dom_range_is_point_in_range(this, node.ptr(), offset);
    TRY(throw_range_exception(comparison.exception, offset));
    return comparison.value != 0;
}

// https://dom.spec.whatwg.org/#dom-range-comparepoint
WebIDL::ExceptionOr<WebIDL::Short> Range::compare_point(GC::Ref<Node> node, WebIDL::UnsignedLong offset) const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    auto comparison = RustFFI::rust_dom_range_compare_point(this, node.ptr(), offset);
    TRY(throw_range_exception(comparison.exception, offset));
    return comparison.value;
}

// https://dom.spec.whatwg.org/#dom-range-stringifier
Utf16String Range::to_string() const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return Utf16String::adopt_raw(RustFFI::rust_dom_range_stringify(this));
}

// https://dom.spec.whatwg.org/#contained
bool Range::contains_node(GC::Ref<Node> node) const
{
    // NB: libweb_rust answers, see Rust/src/dom/range.rs.
    return RustFFI::rust_dom_range_contains_node(this, node.ptr());
}

// https://dom.spec.whatwg.org/#dom-range-deletecontents
WebIDL::ExceptionOr<void> Range::delete_contents()
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range_contents.rs. The list holds the nodes they collect.
    RustFFI::HookException exception {};
    RootedNodeList nodes;
    GC::Ptr<Node> fragment;
    auto outcome = RustFFI::rust_dom_range_change_contents(this, RustFFI::RangeContentsMethod::DeleteContents, nullptr, &exception, &nodes.core(), &fragment);
    if (outcome.exception == RustFFI::RangeException::CloneThrew)
        return take_hook_exception(exception);
    return throw_range_exception(outcome.exception, outcome.argument);
}

Gfx::DoubleRect Range::bounding_client_rect()
{
    auto rect = RustFFI::rust_dom_range_bounding_client_rect(this);
    return { rect.x, rect.y, rect.width, rect.height };
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
// NB: The steps after node, compliantString and compliantOptions have been determined.
static WebIDL::ExceptionOr<GC::Ref<DocumentFragment>> create_contextual_fragment_for_node(GC::Ref<Node> node, StringView string, GC::Ptr<TrustedTypes::TrustedHTMLParserOptions> trusted_options, HTML::ParserScriptingMode scripting_mode)
{
    // 3. Let element be null.
    GC::Ptr<Element> element = nullptr;

    auto node_type = static_cast<NodeType>(node->node_type());
    // 4. If node implements Element, set element to node.
    if (node_type == NodeType::ELEMENT_NODE)
        element = static_cast<DOM::Element&>(*node);
    // 5. Otherwise, if node implements Text or Comment node, set element to node's parent element.
    else if (first_is_one_of(node_type, NodeType::TEXT_NODE, NodeType::COMMENT_NODE))
        element = node->parent_element();

    // 6. If either element is null or all of the following are true:
    //    - element's node document is an HTML document,
    //    - element's local name is "html"; and
    //    - element's namespace is the HTML namespace;
    if (!element || is<HTML::HTMLHtmlElement>(*element)) {
        // then set element to the result of creating an element given node's node document,
        // "body", and the HTML namespace.
        element = TRY(DOM::create_element(node->document(), HTML::TagNames::body, Namespace::HTML));
    }

    // 7. Return the result of invoking the fragment parsing algorithm steps given element, compliantString,
    //    compliantOptions, and Legacy.
    auto markup = Utf16String::from_utf8(string);
    return Element::parse_fragment(Variant<GC::Ref<Element>, GC::Ref<DocumentFragment>> { *element }, markup.utf16_view(), scripting_mode, HTML::FragmentFastPath::Allow, trusted_options);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
WebIDL::ExceptionOr<GC::Ref<DocumentFragment>> Range::create_contextual_fragment(TrustedTypes::TrustedHTMLOrString const& string)
{
    // 1. Let node be this's start node.
    GC::Ref<Node> node = *start_container();

    // 2. Let (compliantString, compliantOptions) be the result of invoking the get trusted type compliant input
    //    algorithm with this's relevant global object, string, a new SetHTMLUnsafeOptions dictionary whose runScripts
    //    member is set to true and whose other members are set to their default values, "Range
    //    createContextualFragment", node's node document's type, and false.
    // NOTE: A Trusted Types default policy can override the options, for example by setting runScripts to false to
    //       prevent scripts from executing when inserting the returned fragment.
    auto const [compliant_string, trusted_options] = TRY(HTML::get_trusted_type_compliant_input_for_legacy_sink(node, string, TrustedTypes::InjectionSink::Range_createContextualFragment, HTML::LegacySinkRunScripts::Yes));

    return create_contextual_fragment_for_node(node, compliant_string.to_utf8_but_should_be_ported_to_utf16(), trusted_options, HTML::ParserScriptingMode::Fragment);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
WebIDL::ExceptionOr<GC::Ref<DocumentFragment>> Range::create_contextual_fragment(StringView string, HTML::ParserScriptingMode scripting_mode)
{
    // 1. Let node be this's start node.
    return create_contextual_fragment_for_node(*start_container(), string, nullptr, scripting_mode);
}

}
