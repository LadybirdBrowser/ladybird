/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <AK/kmalloc.h>
#include <LibGC/Cell.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleEngineIdentifiers.h>
#include <LibWeb/DOM/NodeIdentity.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/TreeBuilderRustFFI.h>
#include <LibWeb/TreeTraversal.h>

namespace Web::Layout {

static_assert(sizeof(Compositing::RustFFI::NodeSlotId) == sizeof(u32));
static_assert(offsetof(Compositing::RustFFI::NodeSlotId, index) == 0);

static_assert(sizeof(RustFFI::NodeKind) == sizeof(u8));
static_assert(sizeof(RustFFI::NodeFlag) == sizeof(u32));

enum class BindToPreparedArenaSlot {
    Yes,
};

class WEB_API Node : public Weakable<Node> {
public:
    AK_ALLOC_WITH_KMALLOC_PARTITION(HeapPartition::Layout);

    virtual ~Node();
    static void delete_arena_owned_shell(Node&);

    static Compositing::RustFFI::NodeSlotId slot_id(Node const*);
    RustFFI::NodeKind kind() const { return RustFFI::layout_row_kind(document_host(), m_slot); }
    NodeArena& node_arena() const { return *m_arena; }
    RustFFI::DocumentHost* document_host() const;
    // The read this node was reached in, which it lends the calls the host makes about its document: a layout node is
    // reached only through an entry that takes a read, which took the document's frame in.
    BegunRead const& held_read() const { return *RustFFI::layout_row_read_of_held_node(document_host()); }

    Node* parent_ptr() { return linked_node(RustFFI::FfiNodeLink::Parent); }
    Node const* parent_ptr() const { return linked_node(RustFFI::FfiNodeLink::Parent); }
    Node* first_child_ptr() { return linked_node(RustFFI::FfiNodeLink::FirstChild); }
    Node const* first_child_ptr() const { return linked_node(RustFFI::FfiNodeLink::FirstChild); }
    Node* next_sibling_ptr() { return linked_node(RustFFI::FfiNodeLink::NextSibling); }
    Node const* next_sibling_ptr() const { return linked_node(RustFFI::FfiNodeLink::NextSibling); }
    bool has_children() const { return first_child_ptr() != nullptr; }

    Node* first_child() { return first_child_ptr(); }
    Node const* first_child() const { return first_child_ptr(); }
    Node* next_sibling() { return next_sibling_ptr(); }
    Node const* next_sibling() const { return next_sibling_ptr(); }

    template<typename Callback>
    TraversalDecision for_each_in_inclusive_subtree(Callback callback) const
    {
        return traverse_preorder(*this, IncludeTraversalRoot::Yes, callback);
    }

    template<typename Callback>
    TraversalDecision for_each_in_inclusive_subtree(Callback callback)
    {
        return traverse_preorder(*this, IncludeTraversalRoot::Yes, callback);
    }

    template<typename U, typename Callback>
    TraversalDecision for_each_in_inclusive_subtree_of_type(Callback callback)
    {
        return for_each_in_inclusive_subtree([callback = move(callback)](Node& node) {
            if (auto* node_of_type = as_if<U>(node))
                return callback(*node_of_type);
            return TraversalDecision::Continue;
        });
    }

    template<typename U, typename Callback>
    TraversalDecision for_each_in_inclusive_subtree_of_type(Callback callback) const
    {
        return for_each_in_inclusive_subtree([callback = move(callback)](Node const& node) {
            if (auto const* node_of_type = as_if<U>(node))
                return callback(*node_of_type);
            return TraversalDecision::Continue;
        });
    }

    bool is_anonymous() const { return has_identity_flag<RustFFI::NodeFlag::Anonymous>(); }
    DOM::Node const* dom_node() const;
    DOM::Node* dom_node();
    // The identity of the DOM node this row belongs to, which names nothing for an anonymous row
    // and for a row whose node has left the tree.
    DOM::NodeIdentity dom_node_identity() const;

    bool is_generated_for_pseudo_element() const { return generated_for() != 0; }
    static constexpr u8 encode_generated_for(CSS::PseudoElement pseudo_element)
    {
        static_assert(static_cast<u8>(CSS::PseudoElement::UnknownWebKit) < 0xff);
        return static_cast<u8>(pseudo_element) + 1;
    }

    // The StyleNodeID of the element or text node this row is bound to, or of the element it is
    // generated for, or 0.
    CSS::StyleNodeID style_node_id() const;

    DOM::Document& document();
    DOM::Document const& document() const;

    bool has_style() const { return has_flag(RustFFI::NodeFlag::HasStyle); }
    bool has_style_or_parent_with_style() const;

    // These optimize hot is<T> variants for the surviving layout classes where dynamic_cast is too slow.
    bool is_box() const { return !(RustFFI::NON_BOX_NODE_KINDS & (1ull << to_underlying(kind()))); }
    bool is_text_node() const { return kind() == RustFFI::NodeKind::TextNode || kind() == RustFFI::NodeKind::GeneratedTextNode; }
    bool is_viewport() const { return kind() == RustFFI::NodeKind::Viewport; }
    virtual bool is_node_with_style() const { return false; }

    bool is_inline_node() const { return kind() == RustFFI::NodeKind::InlineNode; }

    template<typename T>
    bool fast_is() const = delete;

    CSS::ComputedValuesFFI::FfiFontOfStyle first_available_font() const;

    NodeWithStyle* parent();
    NodeWithStyle const* parent() const;

    Node(DOM::Document&, BindToPreparedArenaSlot, Compositing::RustFFI::NodeSlotId);

protected:
    bool has_flag(RustFFI::NodeFlag flag) const
    {
        return (RustFFI::layout_row_flags(document_host(), m_slot) & static_cast<u32>(flag)) != 0;
    }

    // A flag that says what node the row stands for, which installing a style never changes, so reading it waits for
    // no rows to be published again after one.
    template<RustFFI::NodeFlag flag>
    bool has_identity_flag() const
    {
        static_assert(flag == RustFFI::NodeFlag::Anonymous || flag == RustFFI::NodeFlag::IsReplacedElement || flag == RustFFI::NodeFlag::IsBody || flag == RustFFI::NodeFlag::IsDocumentElement);
        return (RustFFI::layout_row_identity_flags(document_host(), m_slot) & static_cast<u32>(flag)) != 0;
    }

private:
    friend class NodeWithStyle;

    Node* linked_node(RustFFI::FfiNodeLink link) const
    {
        return static_cast<Node*>(RustFFI::layout_row_link_shell(document_host(), m_slot, link));
    }

    u8 generated_for() const { return RustFFI::layout_row_generated_for(document_host(), m_slot); }

    NonnullRefPtr<NodeArena> m_arena;
    Compositing::RustFFI::NodeSlotId m_slot;
    bool m_arena_is_destroying_shell { false };
};

template<typename T, typename... Args>
T& allocate_layout_node(Args&&... args)
{
    return *new T(forward<Args>(args)...);
}

class WEB_API NodeWithStyle : public Node {
public:
    using Node::Node;

    template<typename StyleGroup>
    StyleGroup const& style_group() const
    {
        return CSS::style_record_group<StyleGroup>(style_record());
    }
    // The inherited longhands the style holds as bits, and its effective zoom.
    CSS::ComputedValuesFFI::InheritedSetValues const& inherited_set_values() const { return CSS::style_record_inherited_values(style_record()); }

    CSS::Display display() const { return CSS::Display { style_group<CSS::ComputedValues::BoxValues>().display }; }
    CSS::ComputedValuesFFI::ResetBits reset_bits() const { return CSS::style_record_reset_bits(style_record()); }
    CSS::Overflow overflow_x() const { return CSS::overflow_x_from_reset_bits(reset_bits()); }
    CSS::Visibility visibility() const { return CSS::visibility_from_inherited_bits(inherited_set_values().bits); }
    CSS::PreferredColorScheme color_scheme() const { return style_group<CSS::ComputedValues::InheritedUIValues>().color_scheme_value(); }
    // The style value of `cursor`, an image cursor that is the one at `index` of this style, kept with the bitmap its
    // image was painted into.
    NonnullRefPtr<CSS::CursorStyleValue const> cursor_style_value(size_t index, CSS::ComputedValuesFFI::ComputedCursor const& cursor) const;
    float opacity() const { return style_group<CSS::ComputedValues::EffectsValues>().opacity; }
    Color color() const { return style_group<CSS::ComputedValues::InheritedTextValues>().color_value(); }

private:
    virtual bool is_node_with_style() const final { return true; }

    CSS::ComputedValuesFFI::StyleRecordGroups const* style_record() const { return RustFFI::layout_box_style(document_host(), slot_id(this)); }

    mutable Vector<RefPtr<CSS::CursorStyleValue const>> m_cursor_style_values;
};

template<>
inline bool Node::fast_is<NodeWithStyle>() const { return is_node_with_style(); }

inline bool Node::has_style_or_parent_with_style() const
{
    return has_style() || (parent() != nullptr && parent()->has_style_or_parent_with_style());
}

inline CSS::ComputedValuesFFI::FfiFontOfStyle Node::first_available_font() const
{
    VERIFY(has_style_or_parent_with_style());
    if (has_style())
        return static_cast<NodeWithStyle const*>(this)->style_group<CSS::ComputedValues::FontValues>().first_available_font();
    return parent()->first_available_font();
}

inline NodeWithStyle const* Node::parent() const
{
    return static_cast<NodeWithStyle const*>(parent_ptr());
}

inline NodeWithStyle* Node::parent()
{
    return static_cast<NodeWithStyle*>(parent_ptr());
}

}
