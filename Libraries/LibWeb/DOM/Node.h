/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/DistinctNumeric.h>
#include <AK/Function.h>
#include <AK/GenericShorthands.h>
#include <AK/HashMap.h>
#include <AK/NumericLimits.h>
#include <AK/RefPtr.h>
#include <AK/TypeCasts.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16StringBuilder.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <LibGC/DeferGC.h>
#include <LibGC/Weak.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/FragmentSerializationMode.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/TraversalDecision.h>
#include <LibWeb/TreeNode.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/DOM/NodeType.h>

namespace Web::DOM {

class Document;

}

namespace Web::Bindings {

struct SetHTMLOptions;

}

namespace Web::DOM {

// What the constructors of the classes of nodes take, which construct a node over the prefix libweb_rust made for it
// (see Rust/src/dom/node_objects.rs): they leave what libweb_rust owns as it is, and give C++'s own members in the
// prefix the values libweb_rust gave them. C++ only constructs the payload of a document this way.
struct RustMadePrefix { };

struct RustNodeObjectHooks;

// Registers the hooks of the nodes, for Node.cpp to call at startup. A static object in NodeObjects.cpp can't do it:
// Nothing else refers to that file, so the linker would leave it out of a program that links LibWeb statically.
void register_rust_node_object_hooks();

// The DOMException that libweb_rust's answer `validity` says to throw, if any.
WebIDL::ExceptionOr<void> throw_if_not_valid(RustFFI::PreInsertValidity validity);

// Puts the exception that a step of a DOM algorithm in libweb_rust threw into the slot that the caller of the algorithm
// handed it, which holds none, see HookException in Rust/src/dom/hooks.rs.
void store_hook_exception(RustFFI::HookException&, WebIDL::Exception);

// Takes the exception out of the slot, which holds one.
WEB_API WebIDL::Exception take_hook_exception(RustFFI::HookException&);

// Whether the steps of a DOM algorithm completed normally. Otherwise, puts what they threw into the slot, for the Rust
// bindings to throw in the current realm.
template<typename T>
bool completed_normally(RustFFI::HookException& exception, WebIDL::ExceptionOr<T>& result)
{
    if (!result.is_exception())
        return true;
    store_hook_exception(exception, result.release_error());
    return false;
}

template<typename T>
bool completed_normally(RustFFI::HookException& exception, WebIDL::ExceptionOr<T>&& result)
{
    return completed_normally(exception, result);
}

class WEB_API Node : public EventTarget
    , public TreeNode<Node> {
    GC_CELL(Node, EventTarget);

public:
    ParentNode* parent_or_shadow_host();
    ParentNode const* parent_or_shadow_host() const { return const_cast<Node*>(this)->parent_or_shadow_host(); }
    ParentNode* flat_tree_parent();
    ParentNode const* flat_tree_parent() const { return const_cast<Node*>(this)->flat_tree_parent(); }
    Element* flat_tree_parent_element();
    Element const* flat_tree_parent_element() const { return const_cast<Node*>(this)->flat_tree_parent_element(); }

    virtual ~Node();

    NodeType type() const { return m_core.node_type; }
    bool is_element() const { return type() == NodeType::ELEMENT_NODE; }
    bool is_text() const { return type() == NodeType::TEXT_NODE || type() == NodeType::CDATA_SECTION_NODE; }
    bool is_document() const { return type() == NodeType::DOCUMENT_NODE; }
    bool is_comment() const { return type() == NodeType::COMMENT_NODE; }
    bool is_attribute() const { return type() == NodeType::ATTRIBUTE_NODE; }
    bool is_shadow_root() const { return fast_is<ShadowRoot>(); }

    bool is_svg_element() const { return fast_is<SVG::SVGElement>(); }
    bool is_mathml_anchor_element() const { return fast_is<MathML::MathMLAnchorElement>(); }

    // NOTE: This is intended for the JS bindings.
    u16 node_type() const { return (u16)m_core.node_type; }

    bool is_editable_or_editing_host() const;

    bool has_spelling_markers() const { return m_core.flags & RustFFI::NODE_HAS_SPELLING_MARKERS; }

    bool is_html_html_element() const { return fast_is<HTML::HTMLHtmlElement>(); }
    bool is_html_anchor_element() const { return fast_is<HTML::HTMLAnchorElement>(); }
    bool is_html_area_element() const { return fast_is<HTML::HTMLAreaElement>(); }
    bool is_html_body_element() const { return fast_is<HTML::HTMLBodyElement>(); }
    bool is_html_input_element() const { return fast_is<HTML::HTMLInputElement>(); }
    bool is_html_iframe_element() const { return fast_is<HTML::HTMLIFrameElement>(); }

    WebIDL::ExceptionOr<GC::Ref<Node>> pre_insert(GC::Ref<Node>, GC::Ptr<Node>);
    WebIDL::ExceptionOr<GC::Ref<Node>> pre_remove(GC::Ref<Node>);

    WebIDL::ExceptionOr<GC::Ref<Node>> append_child(GC::Ref<Node>);
    WebIDL::ExceptionOr<GC::Ref<Node>> remove_child(GC::Ref<Node>);

    void insert_before(GC::Ref<Node> node, GC::Ptr<Node> child, bool suppress_observers = false);
    void remove(bool suppress_observers = false);
    void remove_all_children(bool suppress_observers = false);

    enum DocumentPosition : u16 {
        DOCUMENT_POSITION_EQUAL = 0,
        DOCUMENT_POSITION_DISCONNECTED = 1,
        DOCUMENT_POSITION_PRECEDING = 2,
        DOCUMENT_POSITION_FOLLOWING = 4,
        DOCUMENT_POSITION_CONTAINS = 8,
        DOCUMENT_POSITION_CONTAINED_BY = 16,
        DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC = 32,
    };

    bool is_before(Node const&) const;

    WebIDL::ExceptionOr<GC::Ref<Node>> replace_child(GC::Ref<Node> node, GC::Ref<Node> child);

    WebIDL::ExceptionOr<GC::Ref<Node>> clone_node(GC::Ptr<Document> document = nullptr, bool subtree = false, GC::Ptr<Node> parent = nullptr, GC::Ptr<HTML::CustomElementRegistry> fallback_registry = nullptr) const;

    // NOTE: This is intended for the JS bindings.
    bool has_child_nodes() const { return has_children(); }

    Utf16String node_name() const;

    Utf16String descendant_text_content() const;
    Optional<Utf16String> text_content() const;
    WebIDL::ExceptionOr<void> set_text_content(Optional<Utf16String> const&);

    Optional<Utf16String> node_value() const;

    GC::Ptr<HTML::LocalNavigable> navigable() const;

    Document& document() { return *m_core.document; }
    Document const& document() const { return *m_core.document; }

    // AD-HOC: Version counters of the tree this node is in, for caches that depend on tree structure or contents.
    //         The DOM tree version moves whenever a node is inserted into or removed from the tree, or an element
    //         attribute in it changes; the character data version whenever CharacterData in it is modified.
    //         A connected node's tree is its document; a disconnected node's is the tree under its root. Counting
    //         per tree keeps a document's churn from invalidating caches keyed on disconnected trees, and vice versa.
    //         Every bump takes a stamp no other tree has had, so a version remembered from one tree is never
    //         mistaken for the version of another.
    u64 dom_tree_version() const;
    void bump_dom_tree_version();

    GC::Ptr<Document> owner_document() const;

    Element const* enclosing_link_element() const;

    Node& shadow_including_root();
    Node const& shadow_including_root() const
    {
        return const_cast<Node*>(this)->shadow_including_root();
    }

    Node& root() { return *m_core.root; }
    Node const& root() const { return *m_core.root; }

    bool is_connected() const { return m_core.flags & RustFFI::NODE_IS_CONNECTED; }

    // The node's identity in its document's style engine, which only an element, a text node, a shadow root or a
    // document takes.
    [[nodiscard]] CSS::StyleNodeID style_node_id() const { return m_core.style_node_id; }

    // Whether this subtree waits to take its place in the style engine's tree, and whether a shadow-including
    // descendant's subtree does. See CSS::take_in_pending_style_arrivals().
    bool style_arrival_pending() const { return m_core.cpp_flags.style_arrival_pending; }
    bool descendant_style_arrival_pending() const { return m_core.cpp_flags.descendant_style_arrival_pending; }
    // OPTIMIZATION: Ancestor walks and removals ask this of every node they pass, and almost none are assigned to a slot,
    //               so a node of any kind answers it without finding the core that holds its assigned slot.
    bool has_assigned_slot() const { return m_core.cpp_flags.has_assigned_slot; }

    bool inside_blocking_wheel_event_handler() const { return m_core.cpp_flags.inside_blocking_wheel_event_handler; }

    Node* parent_node() { return parent(); }
    Node const* parent_node() const { return parent(); }

    static constexpr GC::MemberOffset parent_node_offset() { return GC_FIELD_OFFSET(Node, m_core.parent); }

    GC::Ptr<Element> parent_element();
    GC::Ptr<Element const> parent_element() const;

    // Whether the last layout tree build gave this node a box, and whether layout committed geometry for it. Code
    // that only needs to know whether there is a box should ask these instead of reaching for the box. libweb_rust
    // writes both after it changed the boxes they describe, so asking reads the node, not the layout arena.
    [[nodiscard]] bool has_layout_box() const { return m_core.cpp_flags.has_layout_box; }
    [[nodiscard]] bool may_have_layout_box() const;
    [[nodiscard]] bool is_rendered() const { return m_core.cpp_flags.has_committed_box; }
    void set_needs_layout_update(RustFFI::LayoutUpdateReason);

    // Does what a removal does to the layout nodes of this subtree that stay until the parent's layout is rebuilt,
    // while the StyleNodeIDs they are found through are still current.

    // The layout tree update marks live in the layout arena, keyed by the node's identity in the style mirror. A node
    // the style mirror has not named holds none.
    [[nodiscard]] bool needs_layout_tree_update() const;

    // The number of animations associated with this node's shadow-including inclusive subtree. A
    // synchronous read of layout geometry has to catch up the style of a throttled animation that
    // could change what it sees, and this count answers "there is none in here" for a whole subtree
    // at once, so a read far away from the page's animations never looks at an animation.
    [[nodiscard]] u32 associated_animation_count_in_subtree() const { return m_associated_animation_count_in_subtree; }

    // Whether the node is of class T, or of a class that descends from it, which its class id tells. See
    // DOM/NodeClassId.h.
    template<typename T>
    requires(HasNodeClassId<T>)
    bool fast_is() const
    {
        return node_class_id_is_a<T>(node_class_id());
    }
    // NB: A class of nodes that is no class of its own, such as a mixin, specializes this.
    template<typename T>
    requires(!HasNodeClassId<T>)
    bool fast_is() const = delete;

    template<typename T>
    T* fast_as() = delete;
    template<typename T>
    T const* fast_as() const = delete;

    // https://dom.spec.whatwg.org/#concept-tree-host-including-inclusive-ancestor
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/tree.rs.

    bool is_scripting_enabled() const;
    bool is_scripting_disabled() const;

    bool is_shadow_including_inclusive_descendant_of(Node const&) const;
    bool is_shadow_including_inclusive_ancestor_of(Node const&) const;

    [[nodiscard]] UniqueNodeID unique_id() const;
    static Node* from_unique_id(UniqueNodeID);

    // NB: Empty if the steps threw.
    Optional<Utf16String> serialize_fragment(HTML::RequireWellFormed, FragmentSerializationMode = FragmentSerializationMode::Inner) const;

    Utf16String debug_description() const;

    size_t length() const;

    // https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-descendant
    template<typename Callback>
    TraversalDecision for_each_shadow_including_inclusive_descendant(Callback);

    // https://dom.spec.whatwg.org/#concept-shadow-including-descendant
    template<typename Callback>
    TraversalDecision for_each_shadow_including_descendant(Callback);

    // https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_name

    Optional<Utf16String> locate_a_namespace(Optional<Utf16View> prefix) const;
    bool is_default_namespace(Optional<Utf16View> namespace_) const;

    GC::Ptr<ShadowRoot> containing_shadow_root();
    GC::Ptr<ShadowRoot const> containing_shadow_root() const
    {
        return const_cast<Node*>(this)->containing_shadow_root();
    }

protected:
    struct RareData {
        AK_ALLOC_WITH_KMALLOC;

        virtual ~RareData();
        virtual void visit_edges(Cell::Visitor&);
        virtual size_t external_memory_size() const;

        // https://dom.spec.whatwg.org/#registered-observer-list
        // NB: libweb_rust owns and traces the list, at RustFFI::RARE_DATA_REGISTERED_OBSERVER_LIST_OFFSET, see
        //     Rust/src/dom/mutation_observers.rs.
        RustFFI::RegisteredObserverList registered_observer_list {};

        // The state Rust keeps for the node, such as the collections it keeps and its form owner.
        // NB: libweb_rust owns and traces the extras, at RustFFI::RARE_DATA_EXTRAS_OFFSET, see
        //     Rust/src/dom/rare_extras.rs.
        RustFFI::RareExtrasField rust_extras {};

        GC::Member<Bindings::RustInterfaceCell> child_nodes;
        GC::Member<Bindings::RustInterfaceCell> children;
    };

    explicit Node(RustMadePrefix);

    virtual OwnPtr<RareData> create_rare_data() const;
    RareData& ensure_rare_data() const;
    RareData* rare_data() { return m_rare_data; }
    RareData const* rare_data() const { return m_rare_data; }

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;
    virtual size_t external_memory_size() const override;

    // The tree state of the node, whose layout libweb_rust defines (see Rust/src/dom/node_core.rs), which reads it in
    // place.
    // NB: In a union, so that Node(RustMadePrefix) can leave it as libweb_rust made it.
    union {
        RustFFI::NodeCore m_core;
    };

    // NB: libweb_rust keeps the count, see Rust/src/dom/links.rs.
    u32 m_associated_animation_count_in_subtree { 0 };
    // The slot of the node directory that names the node by its unique id, or 0 before anything asked for the id.
    // NB: libweb_rust keeps the directory and the slot, see Rust/src/dom/node_directory.rs.
    u32 m_node_directory_slot { 0 };

private:
    friend class TreeNode<Node>;
    friend class RustDOMHooks;
    friend struct RustNodeObjectHooks;

    // Visits the cells the members in the opaque slots of the node's prefixes hold (see Rust/src/dom/prefix.rs), for
    // libweb_rust, which traces the rest of the nodes whose objects it defines.
    void visit_cxx_slot_edges(Cell::Visitor&);

    RustFFI::NodeCore& tree_node_links() { return m_core; }
    RustFFI::NodeCore const& tree_node_links() const { return m_core; }

    mutable OwnPtr<RareData> m_rare_data;
};

WEB_API Utf16String document_type_public_id(DocumentType const&);
WEB_API Utf16String document_type_system_id(DocumentType const&);

static_assert(Node::parent_node_offset().value == offsetof(RustFFI::NodePrefix, core) + offsetof(RustFFI::NodeCore, parent));
// NB: libweb_rust reads the class id and the wrapper preservation flags of an event target from the WrappablePrefix the
//     target starts with, where they are the embedder type id and flags of the cell.
static_assert(sizeof(Bindings::Wrappable) == sizeof(RustFFI::WrappablePrefix));
static_assert(GC::Cell::embedder_flags_offset() == offsetof(RustFFI::WrappablePrefix, preservation_flags));
static_assert(GC::Cell::embedder_type_id_offset() == offsetof(RustFFI::WrappablePrefix, class_id));
static_assert(Bindings::Wrappable::main_world_wrapper_offset() == offsetof(RustFFI::WrappablePrefix, main_world_wrapper));
static_assert(Bindings::Wrappable::main_world_wrapper_offset() >= sizeof(GC::Cell));

}
