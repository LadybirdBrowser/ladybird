/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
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
#include <LibWeb/DOM/Slottable.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/Geometry/DOMRectList.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLInsertion.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Layout/Viewport.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/DocumentPaintState.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(Range);

GC::Ref<Range> Range::create(Document& document)
{
    return GC::Heap::the().allocate<Range>(document);
}

WebIDL::ExceptionOr<GC::Ref<Range>> Range::create_for_constructor(JS::Object& relevant_global_object)
{
    return Range::create(HTML::relevant_window(relevant_global_object).associated_document());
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
    : AbstractRange(start_container, start_offset, end_container, end_offset)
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

void Range::set_associated_selection(Badge<Selection::Selection>, GC::Ptr<Selection::Selection> selection)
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

static bool children_are_outside_flat_tree(Node const& node)
{
    if (auto const* element = as_if<Element>(node); element && element->is_shadow_host())
        return true;
    auto const* slot = as_if<HTML::HTMLSlotElement>(node);
    return slot && !slot->assigned_nodes_internal().is_empty();
}

static size_t flat_tree_child_count_of_host_or_slot(Node const& node)
{
    if (auto const* slot = as_if<HTML::HTMLSlotElement>(node))
        return slot->assigned_nodes_internal().size();
    return as<Element>(node).shadow_root()->child_count();
}

static Optional<size_t> index_in_flat_tree(Node& node)
{
    if (auto slot = assigned_slot_for_node(node)) {
        auto assigned_nodes = slot->assigned_nodes_internal();
        for (size_t index = 0; index < assigned_nodes.size(); ++index) {
            if (assigned_nodes[index] == &node)
                return index;
        }
        return {};
    }
    if (auto const* parent = node.parent(); parent && children_are_outside_flat_tree(*parent))
        return {};
    return node.index();
}

struct FlatTreePosition {
    GC::Ref<Node> root;
    Vector<size_t, 32> indices;
};

static Optional<FlatTreePosition> flat_tree_position(BoundaryPoint point)
{
    Vector<size_t, 32> indices;
    auto node = point.node;
    if (!children_are_outside_flat_tree(*node)) {
        indices.append(point.offset);
    } else if (point.offset == 0) {
        indices.append(0);
    } else if (auto* child = node->child_at_index(point.offset); child && index_in_flat_tree(*child).has_value()) {
        node = *child;
    } else {
        indices.append(flat_tree_child_count_of_host_or_slot(*node));
    }

    while (auto* parent = node->flat_tree_parent()) {
        if (!is<ShadowRoot>(*node)) {
            auto index = index_in_flat_tree(*node);
            if (!index.has_value())
                return {};
            indices.append(*index);
        }
        node = *parent;
    }
    indices.reverse();
    return FlatTreePosition { node, move(indices) };
}

Optional<RelativeBoundaryPointPosition> position_of_boundary_point_relative_to_other_boundary_point_in_flat_tree(BoundaryPoint a, BoundaryPoint b)
{
    a.node->document().assign_slottables_if_needed();
    auto a_position = flat_tree_position(a);
    auto b_position = flat_tree_position(b);
    if (!a_position.has_value() || !b_position.has_value() || a_position->root != b_position->root)
        return {};

    auto const& a_indices = a_position->indices;
    auto const& b_indices = b_position->indices;
    for (size_t i = 0; i < min(a_indices.size(), b_indices.size()); ++i) {
        if (a_indices[i] != b_indices[i])
            return a_indices[i] < b_indices[i] ? RelativeBoundaryPointPosition::Before : RelativeBoundaryPointPosition::After;
    }
    if (a_indices.size() == b_indices.size())
        return RelativeBoundaryPointPosition::Equal;
    return a_indices.size() < b_indices.size() ? RelativeBoundaryPointPosition::Before : RelativeBoundaryPointPosition::After;
}

// The DOMException a range method throws, as libweb_rust answers it, given the argument that caused it.
static WebIDL::ExceptionOr<void> throw_range_exception(RustFFI::RangeException exception, u32 argument)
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

// https://dom.spec.whatwg.org/#dom-range-setstartbefore
// https://dom.spec.whatwg.org/#dom-range-setstartafter
// https://dom.spec.whatwg.org/#dom-range-setendbefore
// https://dom.spec.whatwg.org/#dom-range-setendafter
WebIDL::ExceptionOr<void> Range::set_boundary_point_beside_node(GC::Ref<Node> node, RustFFI::BoundaryPointBesideNode which)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    TRY(throw_range_exception(RustFFI::rust_dom_range_set_boundary_point_beside_node(this, node.ptr(), which), 0));
    boundary_points_set();
    return {};
}

WebIDL::ExceptionOr<void> Range::set_start_before(GC::Ref<Node> node)
{
    return set_boundary_point_beside_node(node, RustFFI::BoundaryPointBesideNode::StartBefore);
}

WebIDL::ExceptionOr<void> Range::set_start_after(GC::Ref<Node> node)
{
    return set_boundary_point_beside_node(node, RustFFI::BoundaryPointBesideNode::StartAfter);
}

WebIDL::ExceptionOr<void> Range::set_end_before(GC::Ref<Node> node)
{
    return set_boundary_point_beside_node(node, RustFFI::BoundaryPointBesideNode::EndBefore);
}

WebIDL::ExceptionOr<void> Range::set_end_after(GC::Ref<Node> node)
{
    return set_boundary_point_beside_node(node, RustFFI::BoundaryPointBesideNode::EndAfter);
}

// https://dom.spec.whatwg.org/#dom-range-compareboundarypoints
WebIDL::ExceptionOr<WebIDL::Short> Range::compare_boundary_points(WebIDL::UnsignedShort how, Range const& source_range) const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    auto comparison = RustFFI::rust_dom_range_compare_boundary_points(this, how, &source_range);
    TRY(throw_range_exception(comparison.exception, how));
    return comparison.value;
}

// https://dom.spec.whatwg.org/#concept-range-select
WebIDL::ExceptionOr<void> Range::select(GC::Ref<Node> node)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    TRY(throw_range_exception(RustFFI::rust_dom_range_select(this, node.ptr()), 0));
    boundary_points_set();
    return {};
}

// https://dom.spec.whatwg.org/#dom-range-selectnode
WebIDL::ExceptionOr<void> Range::select_node(GC::Ref<Node> node)
{
    // The selectNode(node) method steps are to select node within this.
    return select(node);
}

// https://dom.spec.whatwg.org/#dom-range-collapse
void Range::collapse(bool to_start)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    RustFFI::rust_dom_range_collapse(this, to_start);
    update_associated_selection();
    update_associated_highlights(m_owner_document);
}

// https://dom.spec.whatwg.org/#dom-range-selectnodecontents
WebIDL::ExceptionOr<void> Range::select_node_contents(GC::Ref<Node> node)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    TRY(throw_range_exception(RustFFI::rust_dom_range_select_node_contents(this, node.ptr()), 0));
    boundary_points_set();
    return {};
}

GC::Ref<Range> Range::clone_range() const
{
    return Range::create(start_container(), start_offset(), end_container(), end_offset());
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

// Runs `method`, a range method that changes the tree, with `node` as its argument, and gives back the fragment it
// returns, if it returns one.
WebIDL::ExceptionOr<GC::Ptr<DocumentFragment>> Range::change_contents(RustFFI::RangeContentsMethod method, GC::Ptr<Node> node)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range_contents.rs. The list holds the nodes they collect.
    CloneScope scope { .fallback_registry = nullptr, .exception = {} };
    RootedNodeList nodes;
    GC::Ptr<Node> fragment;
    auto outcome = RustFFI::rust_dom_range_change_contents(this, method, node.ptr(), &scope, &nodes.core(), &fragment);
    if (outcome.exception == RustFFI::RangeException::CloneThrew)
        return scope.exception.release_value();
    TRY(throw_range_exception(outcome.exception, outcome.argument));
    return as_if<DocumentFragment>(fragment.ptr());
}

// https://dom.spec.whatwg.org/#dom-range-extractcontents
WebIDL::ExceptionOr<GC::Ref<DocumentFragment>> Range::extract_contents()
{
    return GC::Ref { *TRY(change_contents(RustFFI::RangeContentsMethod::ExtractContents)) };
}

// https://dom.spec.whatwg.org/#contained
bool Range::contains_node(GC::Ref<Node> node) const
{
    // NB: libweb_rust answers, see Rust/src/dom/range.rs.
    return RustFFI::rust_dom_range_contains_node(this, node.ptr());
}

// https://dom.spec.whatwg.org/#dom-range-insertnode
WebIDL::ExceptionOr<void> Range::insert_node(GC::Ref<Node> node)
{
    TRY(change_contents(RustFFI::RangeContentsMethod::InsertNode, node));
    return {};
}

// https://dom.spec.whatwg.org/#dom-range-surroundcontents
WebIDL::ExceptionOr<void> Range::surround_contents(GC::Ref<Node> new_parent)
{
    TRY(change_contents(RustFFI::RangeContentsMethod::SurroundContents, new_parent));
    return {};
}

// https://dom.spec.whatwg.org/#dom-range-clonecontents
WebIDL::ExceptionOr<GC::Ref<DocumentFragment>> Range::clone_contents()
{
    return GC::Ref { *TRY(change_contents(RustFFI::RangeContentsMethod::CloneContents)) };
}

// https://dom.spec.whatwg.org/#dom-range-deletecontents
WebIDL::ExceptionOr<void> Range::delete_contents()
{
    TRY(change_contents(RustFFI::RangeContentsMethod::DeleteContents));
    return {};
}

// https://drafts.csswg.org/cssom-view/#dom-element-getclientrects
// https://drafts.csswg.org/cssom-view/#extensions-to-the-range-interface
GC::Ref<Geometry::DOMRectList> Range::get_client_rects()
{
    return Geometry::DOMRectList::create(client_rects());
}

Vector<Gfx::DoubleRect> Range::client_rects()
{
    // 1. return an empty DOMRectList object if the range is not in the document
    if (!start_container()->document().navigable())
        return {};

    auto& document = start_container()->document();
    document.update_layout(DOM::UpdateLayoutReason::RangeGetClientRects);
    Layout::ForcedReadScope read { document };
    Vector<Gfx::DoubleRect> rects;
    Optional<Layout::RustFFI::FfiViewportMapping> viewport_mapping;

    // 2. Iterate the node included in Range
    auto next_after_subtree = [](Node& node) -> GC::Ptr<Node> {
        for (auto* current = &node; current; current = current->parent_node()) {
            if (auto* next = current->next_sibling())
                return next;
        }
        return nullptr;
    };

    GC::Ptr<Node> start_node = start_container();
    if (!is<DOM::Text>(*start_node)) {
        auto* start_child = start_node->child_at_index(start_offset());
        if (start_child) {
            start_node = *start_child;
        } else if (start_node->last_child()) {
            start_node = next_after_subtree(*start_node);
        } else {
            start_node = start_node->next_in_pre_order();
        }
    }

    // The first node in tree order that follows the range. An element end offset counts children, so every
    // descendant of the children before it is inside the range.
    GC::Ptr<Node> stop_node;
    if (is<CharacterData>(*end_container())) {
        stop_node = end_container()->next_in_pre_order();
    } else if (auto* end_child = end_container()->child_at_index(end_offset())) {
        stop_node = end_child;
    } else {
        stop_node = next_after_subtree(*end_container());
    }

    for (GC::Ptr<Node> node = start_node; node && node != stop_node; node = node->next_in_pre_order()) {
        // NB: Only a boundary point's own container is partially selected. The offsets of an element container
        //     count children, so the child nodes they select are selected in full.
        auto const is_start_container = node.ptr() == start_container().ptr();
        auto const is_end_container = node.ptr() == end_container().ptr();
        auto selection_state = Painting::SelectionState::Full;
        if (is_start_container && is_end_container) {
            selection_state = Painting::SelectionState::StartAndEnd;
        } else if (is_start_container) {
            selection_state = Painting::SelectionState::Start;
        } else if (is_end_container) {
            selection_state = Painting::SelectionState::End;
        }

        auto node_type = static_cast<NodeType>(node->node_type());
        if (node_type == NodeType::ELEMENT_NODE) {
            // 1. For each element selected by the range, whose parent is not selected by the range, include the border
            // areas returned by invoking getClientRects() on the element.
            if (contains_node(*node) && (!node->parent() || !contains_node(*node->parent()))) {
                auto const& element = static_cast<DOM::Element const&>(*node);
                auto const element_rects = element.get_client_rects();
                for (auto& rect : element_rects)
                    rects.append(rect.to_type<double>());
            }
        } else if (node_type == NodeType::TEXT_NODE) {
            // 2. For each Text node selected or partially selected by the range (including when the boundary-points
            // are identical), include scaled DOMRect object (for the part that is selected, not the whole line box).
            auto const& text = static_cast<DOM::Text const&>(*node);

            // A text node without a box renders nothing, so it has no rects.
            auto const* layout_node = text.layout_node(read);
            if (!layout_node)
                continue;

            if (!viewport_mapping.has_value() && !document.can_compute_client_rects_without_accumulated_visual_contexts_update(*layout_node))
                viewport_mapping = Painting::viewport_mapping(document);

            size_t filter_dom_start = 0;
            size_t filter_dom_end = NumericLimits<size_t>::max();
            switch (selection_state) {
            case Painting::SelectionState::Full:
                break;
            case Painting::SelectionState::StartAndEnd:
                filter_dom_start = start_offset();
                filter_dom_end = end_offset();
                break;
            case Painting::SelectionState::Start:
                filter_dom_start = start_offset();
                break;
            case Painting::SelectionState::End:
                filter_dom_end = end_offset();
                break;
            case Painting::SelectionState::None:
                VERIFY_NOT_REACHED();
            }

            Layout::RustFFI::layout_script_text_range_rects(
                layout_node->document_host(), Layout::Node::slot_id(layout_node),
                to_underlying(selection_state), start_offset(), end_offset(), filter_dom_start, filter_dom_end,
                viewport_mapping.value_or(Layout::RustFFI::FfiViewportMapping {}), &rects, [](void* context, CSSPixelRect rect) {
                    static_cast<Vector<Gfx::DoubleRect>*>(context)->append(rect.to_type<float>().to_type<double>());
                });
        }
    }
    return rects;
}

// https://w3c.github.io/csswg-drafts/cssom-view/#dom-range-getboundingclientrect
GC::Ref<Geometry::DOMRect> Range::get_bounding_client_rect()
{
    auto rect = bounding_client_rect();
    return Geometry::DOMRect::create(rect.x(), rect.y(), rect.width(), rect.height());
}

Gfx::DoubleRect Range::bounding_client_rect()
{
    // 1. Let list be the result of invoking getClientRects() on element.
    auto list = client_rects();

    // 2. If the list is empty return a DOMRect object whose x, y, width and height members are zero.
    if (list.is_empty())
        return {};

    // 3. If all rectangles in list have zero width or height, return the first rectangle in list.
    auto all_rectangle_has_zero_width_or_height = all_of(list, [](auto const& rect) { return rect.width() == 0 || rect.height() == 0; });
    if (all_rectangle_has_zero_width_or_height)
        return list[0];

    // 4. Otherwise, return a DOMRect object describing the smallest rectangle that includes all of the rectangles in
    //    list of which the height or width is not zero.
    auto bounding_rect = list[0];
    for (auto const& rect : list.span().slice(1)) {
        if (rect.width() == 0 || rect.height() == 0)
            continue;
        bounding_rect.unite(rect);
    }
    return bounding_rect.to_type<float>().to_type<double>();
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
