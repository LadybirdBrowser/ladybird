/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/HashTable.h>
#include <AK/JsonObjectSerializer.h>
#include <AK/NeverDestroyed.h>
#include <AK/Utf16StringBuilder.h>
#include <AK/Vector.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibGC/DeferGC.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapRegion.h>
#include <LibGC/RootVector.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/Bindings/Node.h>
#include <LibWeb/Bindings/Sanitizer.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/CountersSet.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Invalidation/LanguageInvalidator.h>
#include <LibWeb/CSS/Invalidation/LinkInvalidator.h>
#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/PresentationalHint.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/CSS/SelectorMatching.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/DOM/AccessibilityTreeNode.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/CDATASection.h>
#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Comment.h>
#include <LibWeb/DOM/CommitMessages.h>
#include <LibWeb/DOM/DOMTokenList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/DocumentType.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/LiveNodeList.h>
#include <LibWeb/DOM/MutationObserver.h>
#include <LibWeb/DOM/MutationType.h>
#include <LibWeb/DOM/NamedNodeMap.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NodeIdentity.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/DOM/ProcessingInstruction.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Slottable.h>
#include <LibWeb/DOM/StaticNodeList.h>
#include <LibWeb/DOM/SubtreeInsertionScope.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/DOM/UserSelect.h>
#include <LibWeb/DOM/XMLDocument.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/HTML/CommandEvent.h>
#include <LibWeb/HTML/CustomElements/CustomElementName.h>
#include <LibWeb/HTML/CustomElements/CustomElementReactionNames.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/TaskQueue.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/FormControlInfrastructure.h>
#include <LibWeb/HTML/HTMLBaseElement.h>
#include <LibWeb/HTML/HTMLButtonElement.h>
#include <LibWeb/HTML/HTMLDataListElement.h>
#include <LibWeb/HTML/HTMLDialogElement.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLFormControlsCollection.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLInsertion.h>
#include <LibWeb/HTML/HTMLLegendElement.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLMetaElement.h>
#include <LibWeb/HTML/HTMLOptGroupElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLOptionsCollection.h>
#include <LibWeb/HTML/HTMLOrSVGScriptElement.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLStyleElement.h>
#include <LibWeb/HTML/HTMLTableCaptionElement.h>
#include <LibWeb/HTML/HTMLTableElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/SubmitEvent.h>
#include <LibWeb/HTML/ToggleEvent.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/XMLSerializer.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/InvalidateDisplayList.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Layout/TreeBuilderRustFFI.h>
#include <LibWeb/MathML/MathMLElement.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/Scrolling.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGTitleElement.h>
#include <LibWeb/SVG/TagNames.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/Translation/DocumentTranslator.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/FocusEvent.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/UIEvents/UIEvent.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/XLink/AttributeNames.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/SelectTypeAhead.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::DOM {

#if ARCH(X86_64) && !defined(AK_OS_WINDOWS)
static_assert(sizeof(Node) == 96);

// NB: The C++ classes whose children changed steps are in Rust pass the kind of the change on as this cast.
static_assert(to_underlying(Node::ChildrenChangedMetadata::Type::Inserted) == to_underlying(RustFFI::ChildrenChangeKind::Inserted));
static_assert(to_underlying(Node::ChildrenChangedMetadata::Type::Removal) == to_underlying(RustFFI::ChildrenChangeKind::Removal));
static_assert(to_underlying(Node::ChildrenChangedMetadata::Type::AllChildrenRemoved) == to_underlying(RustFFI::ChildrenChangeKind::AllChildrenRemoved));
static_assert(to_underlying(Node::ChildrenChangedMetadata::Type::Mutation) == to_underlying(RustFFI::ChildrenChangeKind::Mutation));
#endif

// NB: libweb_rust follows the compressed node pointers of the cores with a copy of the heap region base of its own,
//     which LibGC fills in before any node exists. See Rust/src/dom/node.rs.
static GC::HeapRegionBaseCopyRegistration s_rust_dom_heap_region_base_registration { *reinterpret_cast<FlatPtr*>(RustFFI::rust_dom_heap_region_base_copy()) };

static bool final_direct_list_item_does_not_renumber_existing_content(Element const& list_item)
{
    auto list_owner = list_item.parent_element();
    if (!list_owner || !list_owner->is_html_ol_ul_menu_element() || list_item.next_element_sibling())
        return false;
    if (list_owner->after_pseudo_element_style_depends_on_list_item_counter())
        return false;

    return CSS::innermost_list_item_counter_is_own_forward_counter(*list_owner);
}

// The text the pseudo-element's content resolved to when its box was built: its alt text when it has one, otherwise
// every string in it.
static Utf16String generated_content_accessible_text(Element const& element, CSS::PseudoElement pseudo_element)
{
    auto* arena = element.document().layout_node_arena_if_created();
    VERIFY(arena);
    return Utf16String::adopt_raw(Layout::RustFFI::layout_script_generated_content_accessible_text(
        arena->host(), element.style_node_id().value(), Layout::Node::encode_generated_for(pseudo_element)));
}

Node* Node::from_unique_id(UniqueNodeID unique_id)
{
    // NB: libweb_rust keeps the node directory, see Rust/src/dom/node_directory.rs.
    return RustFFI::rust_dom_node_from_unique_id(unique_id.value());
}

Node::Node(VtableProbe)
    : EventTarget()
    , m_core {}
{
    // NB: libweb_rust reads a node as the NodePrefix it starts with.
    static_assert(sizeof(Node) == sizeof(RustFFI::NodePrefix));
    static_assert(offsetof(Node, m_core) == offsetof(RustFFI::NodePrefix, core));
    static_assert(offsetof(Node, m_associated_animation_count_in_subtree) == offsetof(RustFFI::NodePrefix, associated_animation_count_in_subtree));
    static_assert(offsetof(Node, m_node_directory_slot) == offsetof(RustFFI::NodePrefix, node_directory_slot));
    static_assert(offsetof(Node, m_rare_data) == offsetof(RustFFI::NodePrefix, rare_data));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(Node, m_core) >= sizeof(EventTarget));
    // NB: The fields of the cores are of the C++ types libweb_rust names its field types as, see Rust/build.rs, which
    //     are laid out as those.
    static_assert(sizeof(GC::Member<Node>) == 4 && alignof(GC::Member<Node>) == 4);
    static_assert(sizeof(NodeType) == 2 && alignof(NodeType) == 2);
    static_assert(sizeof(CSS::StyleNodeID) == 4 && alignof(CSS::StyleNodeID) == 4);
    static_assert(sizeof(CSS::TreeScopeID) == 4 && alignof(CSS::TreeScopeID) == 4);
}

Node::Node(RustMadePrefix prefix)
    : EventTarget(prefix)
{
}

// NB: libweb_rust skips this for a node whose object it defines whole, and that has neither event target data nor rare
//     data, once it has released the weak reference to the node's wrapper itself (see NodePrefix::needs_cxx_destroy()
//     in Rust/src/dom/prefix.rs). A member added to Node, or to a class it derives from, with anything to release must
//     be added to that check.
Node::~Node() = default;

// https://drafts.csswg.org/css-ui/#propdef-user-select
CSS::UserSelect Node::user_select_used_value() const
{
    // https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
    // NB: The user can't select the text of inert nodes. The inert flags of HTML elements tell inertness, which a
    //     modal dialog escapes, so it doesn't pass down to children the way user-select: none does.
    if (is_inert())
        return CSS::UserSelect::None;

    auto const* element = as_if<Element>(*this);
    if (!element) {
        if (!is_text())
            return CSS::UserSelect::Text;
        element = flat_tree_parent_element();
    }

    return element ? used_user_select_for_element(*element) : CSS::UserSelect::None;
}

CSS::UserSelect used_user_select_for_element(Element const& element, UsedUserSelect inherited)
{
    auto const* values = element.style_group<CSS::ComputedValues::MiscInteractionValues>();
    if (!values)
        return CSS::UserSelect::None;

    // The used value is the same as the computed value, except:
    auto computed_value = static_cast<CSS::UserSelect>(values->user_select);

    auto* form_control = as_if<HTML::FormAssociatedTextControlElement>(element);
    if (element.is_editing_host() || (form_control && form_control->text_control_to_html_element().is_mutable()))
        return CSS::UserSelect::Contain;

    if (computed_value != CSS::UserSelect::Auto)
        return computed_value;

    if (auto parent_element = element.element_to_inherit_style_from({})) {
        auto parent_used_value = parent_element == inherited.element ? inherited.value : used_user_select_for_element(*parent_element);
        if (parent_used_value == CSS::UserSelect::All || parent_used_value == CSS::UserSelect::None)
            return parent_used_value;
    }

    return CSS::UserSelect::Text;
}

Node::RareData::~RareData()
{
    RustFFI::rust_dom_registered_observer_list_destroy(&registered_observer_list);
    RustFFI::rust_dom_rare_extras_destroy(&rust_extras);
}

// NB: libweb_rust traces the registered observer list and the extras it keeps for the node, see
//     Rust/src/dom/mutation_observers.rs.
void Node::RareData::visit_edges(Cell::Visitor& visitor)
{
    visitor.visit(child_nodes);
    visitor.visit(children);
}

size_t Node::RareData::external_memory_size() const
{
    return static_cast<size_t>(registered_observer_list.capacity) * sizeof(RustFFI::RegisteredObserver);
}

OwnPtr<Node::RareData> Node::create_rare_data() const
{
    // NB: libweb_rust reads the registered observer list where the rare data keeps it.
    static_assert(offsetof(RareData, registered_observer_list) == RustFFI::RARE_DATA_REGISTERED_OBSERVER_LIST_OFFSET);
    static_assert(offsetof(RareData, rust_extras) == RustFFI::RARE_DATA_EXTRAS_OFFSET);
    return make<RareData>();
}

Node::RareData& Node::ensure_rare_data() const
{
    if (!m_rare_data)
        m_rare_data = create_rare_data();
    return *m_rare_data;
}

// NB: libweb_rust skips this for a node without a node directory slot, and DOM::Element::finalize() for an element
//     without one and without animations (see Rust/src/dom/node_objects.rs and Rust/src/dom/prefix.rs). Anything
//     added here must be added to those checks.
void Node::finalize()
{
    Base::finalize();
    if (m_node_directory_slot)
        RustFFI::rust_dom_free_node_directory_slot(this);
}

UniqueNodeID Node::unique_id() const
{
    // NB: libweb_rust keeps the node directory, see Rust/src/dom/node_directory.rs.
    return RustFFI::rust_dom_node_unique_id(this);
}

Optional<String> Node::webdriver_node_id() const
{
    if (!m_rare_data)
        return {};
    return m_rare_data->webdriver_node_id;
}

void Node::set_webdriver_node_id(String node_id) const
{
    ensure_rare_data().webdriver_node_id = move(node_id);
}

void Node::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    if (m_rare_data)
        m_rare_data->visit_edges(visitor);
}

void Node::visit_cxx_slot_edges(Cell::Visitor& visitor)
{
    visit_preserved_wrapper_edges(visitor);
    if (m_rare_data)
        m_rare_data->visit_edges(visitor);
}

size_t Node::external_memory_size() const
{
    auto size = Base::external_memory_size();
    if (m_rare_data)
        size = JS::saturating_add_external_memory_size(size, m_rare_data->external_memory_size());
    return size;
}

extern "C" {

// Called by the Rust bindings of Node, see Bindings/Rust/src/dom/node.rs, which own the string this returns.
WEB_API FlatPtr web_dom_node_base_uri(Node const*);
}

// https://dom.spec.whatwg.org/#dom-node-baseuri
FlatPtr web_dom_node_base_uri(Node const* node)
{
    // 1. Let baseURL be the result of running this’s node document’s get the base URL algorithm.
    auto base_url = node->document().get_the_base_url();

    // 2. If baseURL is null, then set baseURL to this’s node document’s URL.
    if (!base_url.has_value())
        base_url = node->document().url();

    // 3. Return baseURL, serialized.
    return utf16_string_from_url_ascii(base_url->serialize()).into_raw();
}

Element const* Node::enclosing_link_element() const
{
    // The walk follows the flat tree, so a link covers the content of a shadow tree inside it, and a slot's enclosing
    // link covers the content assigned to that slot — as Blink's and WebKit's Node::EnclosingLinkEventParentOrSelf()
    // do, with FlatTreeTraversal::Parent() and parentInComposedTree().
    for (auto* node = this; node; node = node->flat_tree_parent()) {
        auto const* element = as_if<Element>(*node);
        if (!element)
            continue;
        if (element->creates_a_hyperlink())
            return element;
    }
    return nullptr;
}

HTML::HTMLElement const* Node::enclosing_html_element() const
{
    return first_ancestor_of_type<HTML::HTMLElement>();
}

Optional<Utf16String> Node::alternative_text() const
{
    return {};
}

// https://dom.spec.whatwg.org/#concept-descendant-text-content
Utf16String Node::descendant_text_content() const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/queries.rs.
    return Utf16String::adopt_raw(RustFFI::rust_dom_descendant_text_content(this));
}

// https://dom.spec.whatwg.org/#dom-node-textcontent
Optional<Utf16String> Node::text_content() const
{
    // NB: libweb_rust runs the getter steps, see Rust/src/dom/node_interface.rs.
    if (auto raw = RustFFI::rust_dom_text_content(this))
        return Utf16String::adopt_raw(raw);
    return {};
}

// https://dom.spec.whatwg.org/#ref-for-dom-node-textcontent%E2%91%A0
WebIDL::ExceptionOr<void> Node::set_text_content(Optional<Utf16String> const& maybe_content)
{
    // NB: libweb_rust runs the setter steps, see Rust/src/dom/node_interface.rs, with the nodes that replacing all
    //     collects rooted by the list. Setting the value of an Attr node can throw.
    RootedNodeList nodes;
    RustFFI::HookException exception {};
    if (!RustFFI::rust_dom_set_text_content(this, maybe_content.has_value() ? maybe_content->raw_identity() : 0, &nodes.core(), &exception))
        return take_hook_exception(exception);
    return {};
}

// The version of the tree a node is in that version_of reads from its counters: those of its document while connected,
// otherwise those of its root, where that is a DocumentFragment. The trees whose root is an element share the counters
// their root's node document keeps for them, see Rust/src/dom/tree_version.rs. A lone node that cannot have children
// heads a tree nothing can be cached on, so its tree has no versions.
template<typename VersionOf>
static u64 tree_version(Node const& node, VersionOf version_of)
{
    if (node.is_connected())
        return version_of(node.document().tree_versions());
    auto const& root = node.root();
    if (auto const* fragment = as_if<DocumentFragment>(root))
        return version_of(fragment->tree_versions());
    if (is<Element>(root))
        return version_of(*RustFFI::rust_dom_element_rooted_tree_versions(&root.document()));
    return 0;
}

u64 Node::dom_tree_version() const
{
    return tree_version(*this, [](RustFFI::TreeVersions const& versions) { return versions.dom_tree_version; });
}

u64 Node::character_data_version() const
{
    return tree_version(*this, [](RustFFI::TreeVersions const& versions) { return versions.character_data_version; });
}

void Node::bump_dom_tree_version()
{
    RustFFI::rust_dom_bump_dom_tree_version(this);
}

void Node::bump_character_data_version()
{
    RustFFI::rust_dom_bump_character_data_version(this);
}

// https://dom.spec.whatwg.org/#dom-node-nodevalue
Optional<Utf16String> Node::node_value() const
{
    // NB: libweb_rust runs the getter steps, see Rust/src/dom/node_interface.rs.
    if (auto raw = RustFFI::rust_dom_node_value(this))
        return Utf16String::adopt_raw(raw);
    return {};
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
GC::Ptr<HTML::LocalNavigable> Node::navigable() const
{
    // To get the node navigable of a node node, return the navigable whose active document is node's node document,
    // or null if there is no such navigable.
    return document().navigable();
}

CSS::StyleScope& Node::style_scope()
{
    auto& root = this->root();
    if (auto* shadow_root = as_if<ShadowRoot>(root)) {
        if (shadow_root->uses_document_style_sheets())
            return document().style_scope();
        return shadow_root->style_scope();
    }
    return document().style_scope();
}

// https://dom.spec.whatwg.org/#concept-child-text-content
Utf16String Node::child_text_content() const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/queries.rs.
    return Utf16String::adopt_raw(RustFFI::rust_dom_child_text_content(this));
}

// https://dom.spec.whatwg.org/#concept-shadow-including-root
Node& Node::shadow_including_root()
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/queries.rs.
    return const_cast<Node&>(*RustFFI::rust_dom_shadow_including_root(this));
}

bool Node::is_tracked_by_style_engine() const
{
    return is_connected() && document().style_engine_tracks_tree();
}

// https://html.spec.whatwg.org/multipage/infrastructure.html#browsing-context-connected
bool Node::is_browsing_context_connected() const
{
    // A node is browsing-context connected when it is connected and its shadow-including root's browsing context is non-null.
    // NB: A connected node's shadow-including root is its node document.
    return is_connected() && document().browsing_context();
}

// NB: Rust lays out the slot, and C++ alone makes and destroys the exception in its storage.
static_assert(sizeof(WebIDL::Exception) <= sizeof(RustFFI::HookException::storage));
static_assert(alignof(WebIDL::Exception) <= alignof(RustFFI::HookException));

void store_hook_exception(RustFFI::HookException& slot, WebIDL::Exception exception)
{
    VERIFY(!slot.holds_exception);
    new (slot.storage) WebIDL::Exception(move(exception));
    slot.holds_exception = true;
}

WebIDL::Exception take_hook_exception(RustFFI::HookException& slot)
{
    VERIFY(slot.holds_exception);
    auto* stored_exception = reinterpret_cast<WebIDL::Exception*>(slot.storage);
    auto exception = move(*stored_exception);
    using StoredException = WebIDL::Exception;
    stored_exception->~StoredException();
    slot.holds_exception = false;
    return exception;
}

// The exception libweb_rust's validity checks (see Rust/src/dom/pre_insert.rs) say to throw.
WebIDL::ExceptionOr<void> throw_if_not_valid(RustFFI::PreInsertValidity validity)
{
    // FIXME: The "Invalid node type for insertion" messages could be more descriptive.
    switch (validity) {
    case RustFFI::PreInsertValidity::Valid:
        return {};
    case RustFFI::PreInsertValidity::ParentCannotHaveChildren:
        return WebIDL::HierarchyRequestError::create("Can only insert into a document, document fragment or element"_utf16);
    case RustFFI::PreInsertValidity::NodeIsAnAncestorOfParent:
        return WebIDL::HierarchyRequestError::create("New node is an ancestor of this node"_utf16);
    case RustFFI::PreInsertValidity::ChildIsNotAChildOfParent:
        return WebIDL::NotFoundError::create("This node is not the parent of the given child"_utf16);
    case RustFFI::PreInsertValidity::InvalidNodeType:
        return WebIDL::HierarchyRequestError::create("Invalid node type for insertion"_utf16);
    case RustFFI::PreInsertValidity::InvalidAdjacentPosition:
        return WebIDL::SyntaxError::create("Unknown position. Must be one of 'beforebegin', 'afterbegin', 'beforeend' or 'afterend'"_utf16);
    }
    VERIFY_NOT_REACHED();
}

// https://dom.spec.whatwg.org/#concept-node-ensure-pre-insertion-validity
WebIDL::ExceptionOr<void> Node::ensure_pre_insertion_validity(GC::Ref<Node> node, GC::Ptr<Node> child, ChildrenToExclude children_to_exclude) const
{
    // NB: libweb_rust runs the checks, see Rust/src/dom/pre_insert.rs, and says which exception to throw.
    return throw_if_not_valid(RustFFI::rust_dom_ensure_pre_insert_validity(node.ptr(), this, child.ptr(), children_to_exclude));
}

// https://dom.spec.whatwg.org/#concept-node-insert
void Node::insert_before(GC::Ref<Node> node, GC::Ptr<Node> child, bool suppress_observers)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/insert.rs, with the nodes of step 1 rooted by the list, and
    //     calls RustDOMHooks for the steps whose state C++ keeps.
    RootedNodeList nodes;
    RustFFI::rust_dom_insert(this, node.ptr(), &nodes.core(), child.ptr(), suppress_observers);
}

// https://dom.spec.whatwg.org/#concept-node-insert
void Node::parser_insert_before(GC::Ref<Node> node, GC::Ptr<Node> child)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/insert.rs, and leaves out what RustFFI::InsertionKind::Parser
    //     says, for the one node the parser has just created and inserts into a tree the style engine does not track.
    VERIFY(!is_tracked_by_style_engine());
    RustFFI::rust_dom_parser_insert(this, node.ptr(), child.ptr());
}

// https://dom.spec.whatwg.org/#concept-node-pre-insert
WebIDL::ExceptionOr<GC::Ref<Node>> Node::pre_insert(GC::Ref<Node> node, GC::Ptr<Node> child)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/pre_insert.rs, with the nodes of step 1 of inserting rooted by
    //     the list.
    RootedNodeList nodes;
    TRY(throw_if_not_valid(RustFFI::rust_dom_pre_insert(this, node.ptr(), &nodes.core(), child.ptr())));
    return node;
}

// https://dom.spec.whatwg.org/#dom-node-removechild
WebIDL::ExceptionOr<GC::Ref<Node>> Node::remove_child(GC::Ref<Node> child)
{
    // The removeChild(child) method steps are to return the result of pre-removing child from this.
    return pre_remove(child);
}

// https://dom.spec.whatwg.org/#concept-node-pre-remove
WebIDL::ExceptionOr<GC::Ref<Node>> Node::pre_remove(GC::Ref<Node> child)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/remove.rs, and says whether to throw.
    if (!RustFFI::rust_dom_pre_remove(this, child.ptr()))
        return WebIDL::NotFoundError::create("Child does not belong to this node"_utf16);
    return child;
}

// https://dom.spec.whatwg.org/#concept-node-append
WebIDL::ExceptionOr<GC::Ref<Node>> Node::append_child(GC::Ref<Node> node)
{
    // To append a node node to a node parent: pre-insert node into parent before null.
    return pre_insert(node, nullptr);
}

// NB: A node hears of a box the frame in flight built for it as the frame lands, so it may have one already. Only an
//     element or a text node can.
bool Node::may_have_layout_box() const
{
    if (has_layout_box())
        return true;
    auto const* arena = document().layout_node_arena_if_created();
    return arena && arena->render_document().waits_for_frame() && (is<Element>(*this) || is<Text>(*this));
}

static bool node_contributes_to_layout_tree(Node const& node)
{
    if (node.may_have_layout_box())
        return true;

    auto const* element = as_if<Element>(node);
    if (!element || !element->has_style())
        return false;
    return CSS::display_from_ffi_display(element->style_group<CSS::ComputedValues::BoxValues>()->display).is_contents();
}

// Pins the style record of the box `node`, or its pseudo-element of kind `pseudo_element`, is bound to, for its
// readers once the node leaves the document. The row is found by the node's StyleNodeID, so no layout node is made
// just to pin it.
static void pin_bound_box_style_record_for_detachment(Node& node, Optional<CSS::PseudoElement> pseudo_element = {})
{
    auto* arena = node.document().layout_node_arena_if_created();
    if (!arena)
        return;
    auto generated_for = pseudo_element.has_value() ? Layout::Node::encode_generated_for(*pseudo_element) : 0;
    Layout::RustFFI::render_state_pin_bound_box_style_record_for_detachment(arena->host(), Layout::Node::style_node_of(&node).value(), generated_for);
}

// The boxes of a removed subtree can outlive its removing steps, so each keeps its style record, as its layout node
// reads it, until it is detached.
static void pin_bound_box_style_records_for_detachment(Node& node)
{
    node.for_each_shadow_including_inclusive_descendant([](Node& inclusive_descendant) {
        pin_bound_box_style_record_for_detachment(inclusive_descendant);

        if (auto* element = as_if<Element>(inclusive_descendant)) {
            element->for_each_synthetic_pseudo_element([&](CSS::PseudoElement type, SyntheticPseudoElement&) {
                pin_bound_box_style_record_for_detachment(*element, type);
            });
        }

        return TraversalDecision::Continue;
    });
}

// NB: The items a list holds are those below it in the flat tree, which layout builds lists from: those in the shadow
//     tree of a host, and those assigned to a slot that has assigned nodes, in place of its own children.
static bool flat_tree_descendants_hold_list_item(Element const& parent)
{
    auto holds_list_item = [](Node const& node) {
        auto const* element = as_if<Element>(node);
        if (!element)
            return false;
        auto style = element->computed_style();
        return element->is_html_li_element() || (style && style->display().is_list_item()) || flat_tree_descendants_hold_list_item(*element);
    };
    if (auto const* slot = as_if<HTML::HTMLSlotElement>(parent); slot && !HTML::assigned_nodes_internal(*slot).is_empty())
        return any_of(HTML::assigned_nodes_internal(*slot), [&](auto const& node) { return holds_list_item(*node); });
    ParentNode const& children_parent = parent.shadow_root() ? static_cast<ParentNode const&>(*parent.shadow_root()) : parent;
    for (auto const* child = children_parent.first_child(); child; child = child->next_sibling()) {
        if (holds_list_item(*child))
            return true;
    }
    return false;
}

bool Node::schedule_list_item_renumber_for_removal()
{
    auto* element = as_if<Element>(*this);
    if (!element)
        return false;
    auto style = element->computed_style();
    // A removed list item can renumber the list-item counter for its list owner's whole list. Removing the final item
    // from a forward counter does not change any surviving counter value.
    if ((is_html_li_element() || (style && style->display().is_list_item()))
        && !final_direct_list_item_does_not_renumber_existing_content(*element)) {
        element->schedule_list_item_renumber_for_list_owner();
        return true;
    }
    // An element in a list that holds list items renumbers the list as removing each of them would.
    bool is_in_list = false;
    for (auto ancestor = flat_tree_parent_element(); ancestor && !is_in_list; ancestor = ancestor->flat_tree_parent_element())
        is_in_list = ancestor->is_html_ol_ul_menu_element();
    if (!is_in_list)
        return false;
    if (!flat_tree_descendants_hold_list_item(*element))
        return false;
    element->schedule_list_item_renumber_for_list_owner();
    return true;
}

// The layout nodes a removal leaves for the parent's rebuild stop being the removed nodes' layout nodes once the style
// engine retires their StyleNodeIDs, so anything the removal does to them has to happen before. The detach pins the
// style record of each box the rebuild still reads and frees the boxes of synthetic pseudo-elements, so a removal that
// detaches has no style records left to pin itself. `for_each_node` calls the function it is given with each node of
// the removed subtree.
template<typename ForEachNode>
static void detach_remaining_layout_nodes(Document& document, ForEachNode const& for_each_node)
{
    auto* arena = document.layout_node_arena_if_created();
    if (!arena)
        return;
    // The nodes' boxes, their pseudo-elements' and their top layer placements, are found by the nodes' StyleNodeIDs.
    // OPTIMIZATION: Most removed subtrees are small, and the render state takes a copy of their identities, so they are
    //               gathered on the stack.
    Vector<u32, 64> style_nodes;
    for_each_node([&](Node& node) {
        // OPTIMIZATION: An element or a text node holds its StyleNodeID in its core, which its node type tells without
        //               asking Layout::Node::style_node_of() for it. No other node of a subtree has a box.
        if (!node.is_element() && !node.is_text())
            return;
        if (auto style_node = node.style_node_id().value())
            style_nodes.append(style_node);
    });
    if (style_nodes.is_empty())
        return;
    // The detach is queued for the render state, and the host pays what it owes once the job that applies it is done.
    Layout::RustFFI::render_state_detach_remaining_rows_for_removal(arena->host(), style_nodes.span());
}

void Node::report_removal_to_style_engine(Node& parent)
{
    // OPTIMIZATION: Layout goes first, while the removed nodes still have the StyleNodeIDs the style engine retires,
    //               and one walk of the subtree gathers its nodes for both. Nothing that runs before the style engine
    //               hears of the last of them changes the subtree.
    GC::RootVector<GC::Ref<Node>, 64> nodes;
    for_each_shadow_including_inclusive_descendant([&](Node& node) {
        nodes.append(node);
        return TraversalDecision::Continue;
    });
    detach_remaining_layout_nodes(document(), [&](auto const& visit) {
        for (auto node : nodes)
            visit(*node);
    });

    // A text or comment node leaving connects no element to record a delta from, but it can
    // leave its parent empty, and `:empty` is about the parent.
    if (!is<Element>(*this)) {
        if (auto* parent_element = as_if<Element>(parent)) {
            auto const* text = as_if<Text>(*this);
            CSS::record_element_emptiness_changed(*parent_element, *this, text && !text->data().is_empty(), false);
        }
    }

    // NB: Recorded here rather than in removed_from(), because StyleEngine's tree delta carries
    //     the old relations and this is the last point at which they are still readable.
    CSS::record_subtree_disconnecting(*this, nodes.span());
}

void Node::update_layout_tree_for_removal(Node& parent)
{
    // A display: contents element has no principal layout node of its own, but removing it also removes
    // all of its children's boxes from the parent's layout subtree.
    if (!node_contributes_to_layout_tree(*this))
        return;

    // The box leaves the child list of the box its flat-tree parent lays it out in, which the layout tree build plans
    // again: a slotted node's is the slot's, whose own box, or that of its nearest ancestor with one, holds it.
    if (auto const* slottable = as_if<Element>(*this); slottable && slottable->has_assigned_slot())
        slottable->assigned_slot_internal()->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeRemove);
    else if (auto const* text = as_if<Text>(*this); text && text->has_assigned_slot())
        text->assigned_slot_internal()->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeRemove);
    parent.set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeRemove);
}

// Whether the removal of all children of `parent` can be reported to layout and the style engine at once, before the
// first child leaves. A child stands where it did until its own turn as long as no child is assigned to a slot, and no
// slots are assigned again as one child leaves in a way that moves where another stands: so for a parent outside any
// shadow tree that is no shadow host.
static bool removal_of_all_children_can_be_reported_at_once(Node& parent)
{
    if (is<ShadowRoot>(parent.root()))
        return false;
    auto const* parent_element = as_if<Element>(parent);
    return !parent_element || !parent_element->is_shadow_host();
}

// OPTIMIZATION: The removal of all children of `parent` reports what each child's removal reports, see
//               Node::update_layout_tree_for_removal() and Node::report_removal_to_style_engine(), for a run of them
//               at once, from the first child on: the parent is marked for a layout tree update once, one walk gathers
//               the nodes of every child's subtree, layout detaches them in one go, and the style engine hears of the
//               children leaving one after another in tree order, while each is still linked to the parent and to its
//               siblings. Nothing the steps between the removals of two children do reads what is reported here, see
//               removal_of_all_children_can_be_reported_at_once(). The removing steps of a navigable container can run
//               script, which could read the children after it, so the run ends with the first child whose subtree
//               holds one. Returns how many children the run has.
static size_t report_removal_of_children(Node& parent)
{
    GC::RootVector<GC::Ref<Node>, 64> nodes;
    bool a_child_contributes_to_layout_tree = false;
    size_t child_count = 0;
    for (auto* child = parent.first_child(); child; child = child->next_sibling()) {
        ++child_count;
        if (!a_child_contributes_to_layout_tree)
            a_child_contributes_to_layout_tree = node_contributes_to_layout_tree(*child);
        bool holds_a_navigable_container = false;
        child->for_each_shadow_including_inclusive_descendant([&](Node& node) {
            nodes.append(node);
            if (node.is_navigable_container())
                holds_a_navigable_container = true;
            return TraversalDecision::Continue;
        });
        if (holds_a_navigable_container)
            break;
    }

    // NB: No child is assigned to a slot, so each child's box leaves the child list of the parent's.
    if (a_child_contributes_to_layout_tree)
        parent.set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeRemove);

    // Layout goes first, while the removed nodes still have the StyleNodeIDs the style engine retires.
    detach_remaining_layout_nodes(parent.document(), [&](auto const& visit) {
        for (auto node : nodes)
            visit(*node);
    });

    CSS::record_first_children_disconnecting(parent, nodes.span());
    return child_count;
}

void Node::detach_remaining_layout_nodes_for_removal()
{
    detach_remaining_layout_nodes(document(), [&](auto const& visit) {
        for_each_shadow_including_inclusive_descendant([&](Node& node) {
            visit(node);
            return TraversalDecision::Continue;
        });
    });
}

// The chain :focus-within leaves as a subtree does starts at the slot its root was assigned to, where it was an element
// assigned to one, which nothing can tell once the root has left.
static GC::Ptr<Node> old_flat_tree_parent_for_focus_within(Node& node, Node& parent, GC::Ptr<Node> old_assigned_slot)
{
    if (old_assigned_slot && is<Element>(node))
        return old_assigned_slot;
    return parent;
}

// https://dom.spec.whatwg.org/#concept-node-remove
void Node::remove(bool suppress_observers)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/remove.rs, and calls RustDOMHooks for the steps whose state
    //     C++ keeps.
    RustFFI::rust_dom_remove(this, suppress_observers);
}

// https://dom.spec.whatwg.org/#concept-node-replace
WebIDL::ExceptionOr<GC::Ref<Node>> Node::replace_child(GC::Ref<Node> node, GC::Ref<Node> child)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/replace.rs, with the nodes of step 8 rooted by the list.
    RootedNodeList nodes;
    TRY(throw_if_not_valid(RustFFI::rust_dom_replace(this, node.ptr(), &nodes.core(), child.ptr())));
    return child;
}

// https://dom.spec.whatwg.org/#concept-node-clone
WebIDL::ExceptionOr<GC::Ref<Node>> Node::clone_node(GC::Ptr<Document> document, bool subtree, GC::Ptr<Node> parent, GC::Ptr<HTML::CustomElementRegistry> fallback_registry) const
{
    // To clone a node given a node node and an optional document document (default node’s node document),
    // boolean subtree (default false), node-or-null parent (default null), and null or a CustomElementRegistry object
    // fallbackRegistry (default null):
    if (!document)
        document = m_core.document;

    // 1. Assert: node is not a document or node is document.
    VERIFY(!is_document() || this == document.ptr());

    // NB: libweb_rust runs the rest, see Rust/src/dom/clone.rs. The list holds the nodes whose children it clones,
    //     and their copies.
    RustFFI::HookException exception {};
    RootedNodeList copies;
    GC::Ptr<Node> copy;
    TRY(throw_if_not_valid(RustFFI::rust_dom_clone_a_node(this, document.ptr(), subtree, parent.ptr(), &exception, fallback_registry.ptr(), &copies.core(), &copy)));
    if (!copy)
        return take_hook_exception(exception);
    return GC::Ref { *copy };
}

// The C++ state of moving a node, which libweb_rust's move algorithm (see Rust/src/dom/move_node.rs) hands to each of
// its callbacks. It lives in the frame of ParentNode::move_before(), below the Rust code, so the nodes it holds stay alive and
// in place for as long as the move takes.
struct MoveScope {
    struct PreviousReadWriteState {
        GC::Ptr<Element> element;
        bool value;

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(element); }
    };

    GC::RootVector<PreviousReadWriteState> previous_read_write_states;

    // A move keeps the element's identity, so nothing disconnects and nothing connects to say its relations changed.
    // Where it was is remembered before it leaves its old parent's children, after which there is nothing left to read
    // the old place off. The parent a move starts from can be a shadow root, which the style engine holds a node for:
    // taking only the element would tell it the element crossed out of the tree, and the child list it left would keep
    // naming it as its first child.
    GC::Ptr<Node> moved_from_parent;
    GC::Ptr<Element> moved_from_previous;
    GC::Ptr<Element> moved_from_next;
    GC::Ptr<Element> moved_from_slot;

    bool holds_a_propagating_state_source { false };
};

// https://dom.spec.whatwg.org/#dom-parentnode-movebefore
// NB: Defined here, next to the MoveScope it makes.
WebIDL::ExceptionOr<void> ParentNode::move_before(GC::Ref<Node> node, GC::Ptr<Node> child)
{
    // NB: libweb_rust runs the method steps, see Rust/src/dom/move_node.rs, and says which exception to throw.
    MoveScope scope;
    switch (RustFFI::rust_dom_move_before(this, node.ptr(), child.ptr(), &scope)) {
    case RustFFI::MoveValidity::Valid:
        return {};
    case RustFFI::MoveValidity::NotInTheSameShadowIncludingRoot:
        return WebIDL::HierarchyRequestError::create("New parent is not in the same shadow tree"_utf16);
    case RustFFI::MoveValidity::NodeIsAnAncestorOfNewParent:
        return WebIDL::HierarchyRequestError::create("New parent is an ancestor of this node"_utf16);
    case RustFFI::MoveValidity::ChildIsNotAChildOfNewParent:
        return WebIDL::NotFoundError::create("Child does not belong to the new parent"_utf16);
    case RustFFI::MoveValidity::InvalidNodeType:
        return WebIDL::HierarchyRequestError::create("Invalid node type for insertion"_utf16);
    }
    VERIFY_NOT_REACHED();
}

// https://dom.spec.whatwg.org/#move
void Node::begin_move(MoveScope& scope, Node& old_parent, Node& old_parent_root, Node& new_parent)
{
    auto& document = this->document();
    if (is_connected() && &old_parent != &new_parent)
        document.page().keyboard_scroll_dom_tree_changed(*this);
    document.flush_deferred_style_change_event();

    if (old_parent.in_editable_subtree() != new_parent.in_editable_subtree()) {
        for_each_in_inclusive_subtree_of_type<Element>([&](Element& element) {
            scope.previous_read_write_states.append({ element, SelectorMatching::element_matches_state(element, CSS::PseudoClass::ReadWrite) });
            return TraversalDecision::Continue;
        });
    }

    // NB: libweb_rust runs steps 9 and 10 after this, see Rust/src/dom/move_node.rs.

    // A move keeps the identities in the style engine's tree, so every node on either side of it is named before the
    // move is recorded against them.
    if (is_connected())
        CSS::take_in_pending_style_arrivals(document);

    if (auto* moved_element = as_if<Element>(*this)) {
        scope.moved_from_parent = moved_element->parent();
        scope.moved_from_previous = moved_element->previous_element_sibling();
        scope.moved_from_next = moved_element->next_element_sibling();
        scope.moved_from_slot = moved_element->assigned_slot_internal();
    }
    scope.holds_a_propagating_state_source = CSS::Invalidation::holds_a_propagating_state_source(*this);

    // NOTE: If we did not contribute to the layout tree before, rebuilding it will not create a box after we have been
    //       removed from the DOM.
    // NB: Called during DOM node move, layout is not up to date.
    if (old_parent.is_connected() && node_contributes_to_layout_tree(*this))
        old_parent.set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeRemove);

    // A move into another tree scope keeps the style of the elements it takes along, so nothing unregisters the anchor
    // names they registered in the old scope. The elements of shadow trees inside the moved subtree stay in their own
    // scope. The moving steps register the names in the new scope.
    if (is_connected() && &old_parent_root != &new_parent.root()) {
        for_each_in_inclusive_subtree_of_type<Element>([&](Element& element) {
            element.unregister_anchor_names_before_leaving_tree_scope({}, old_parent_root);
            return TraversalDecision::Continue;
        });
    }
}

// https://dom.spec.whatwg.org/#move
void Node::after_move_link(MoveScope& scope, Node& old_parent, Node& old_parent_root, Node& new_parent)
{
    CSS::record_node_moved_in_dom_order(*this, old_parent);
    if (auto* moved_element = as_if<Element>(*this)) {
        CSS::record_element_moved(*moved_element, scope.moved_from_parent.ptr(), scope.moved_from_previous.ptr(), scope.moved_from_next.ptr(), scope.moved_from_slot.ptr());
    } else if (is<CharacterData>(*this)) {
        auto const* text = as_if<Text>(*this);
        auto counts_for_emptiness = text && !text->data().is_empty();
        if (auto* old_parent_element = as_if<Element>(old_parent); old_parent_element && old_parent_element->is_connected())
            CSS::record_element_emptiness_changed(*old_parent_element, *this, counts_for_emptiness, false);
        if (auto* new_parent_element = as_if<Element>(new_parent); new_parent_element && new_parent_element->is_connected())
            CSS::record_element_emptiness_changed(*new_parent_element, *this, false, counts_for_emptiness);
        if (text) {
            if (auto* old_parent_element = as_if<Element>(old_parent); old_parent_element && old_parent_element->is_connected())
                CSS::Invalidation::invalidate_style_after_text_change_under(*old_parent_element);
            if (auto* new_parent_element = as_if<Element>(new_parent); new_parent_element && new_parent_element != &old_parent)
                CSS::Invalidation::invalidate_style_after_text_change_under(*new_parent_element);
        }
    }
    if (is_connected()) {
        set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeInsertBefore);
        new_parent.set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeInsertBefore);
    }

    // NB: libweb_rust runs steps 22 to 24 after this, see Rust/src/dom/move_node.rs.

    // NB: Refresh lookup caches before moving steps can query the completed tree change.
    document().subtree_was_moved({}, *this, old_parent_root);

    if (scope.holds_a_propagating_state_source)
        CSS::Invalidation::invalidate_style_after_subtree_holding_a_state_source_left(*this, scope.moved_from_slot ? GC::Ptr<Node> { scope.moved_from_slot } : scope.moved_from_parent);
}

// https://dom.spec.whatwg.org/#move
void Node::end_move(MoveScope& scope, Node& old_parent, Node& new_parent, GC::Ptr<Node> old_previous_sibling)
{
    for (auto const& state : scope.previous_read_write_states)
        CSS::Invalidation::invalidate_style_after_read_write_state_change(*state.element, state.value);
    if (!scope.previous_read_write_states.is_empty())
        CSS::Invalidation::invalidate_style_after_focused_element_keyboard_input_change(document());

    // NB: A move runs no children changed steps, which is where an <html> element publishes which child is the body,
    //     and where a media element keeps its resource selection pointer in place and resumes a selection that waits
    //     for a new source.
    for (auto* parent : { &old_parent, &new_parent }) {
        if (auto* html_element = as_if<HTML::HTMLHtmlElement>(*parent))
            html_element->publish_body_construction_facts();
    }
    if (auto* media_element = as_if<HTML::HTMLMediaElement>(old_parent))
        media_element->child_moved_out(*this, old_previous_sibling.ptr());
    if (auto* media_element = as_if<HTML::HTMLMediaElement>(new_parent))
        media_element->child_moved_in();
}

// https://dom.spec.whatwg.org/#clone-a-single-node
// NB: This leaves out the attributes of an element, which libweb_rust copies, see Rust/src/dom/clone.rs, and the nodes
//     whose objects libweb_rust defines, which it copies itself, see Rust/src/dom/node_objects.rs.
WebIDL::ExceptionOr<GC::Ref<Node>> Node::clone_single_node(Document& document, GC::Ptr<HTML::CustomElementRegistry> fallback_registry) const
{
    // To clone a single node given a node node, document document, and null or a CustomElementRegistry object fallbackRegistry:

    // 1. Let copy be null.
    GC::Ptr<Node> copy = nullptr;

    // 2. If node is an element:
    if (auto* element = as_if<Element>(this)) {
        // 1. Let registry be node’s custom element registry.
        auto registry = element->custom_element_registry();

        // 2. If registry is null, then set registry to fallbackRegistry.
        if (!registry)
            registry = fallback_registry;

        // 3. If registry is a global custom element registry, then set registry to document’s effective global custom
        //    element registry.
        if (is_a_global_custom_element_registry(registry))
            registry = document.effective_global_custom_element_registry();

        // 4. Set copy to the result of creating an element, given document, node’s local name, node’s namespace,
        //    node’s namespace prefix, node’s is value, false, and registry.
        auto element_copy = TRY(DOM::create_element(document, element->local_name(), element->namespace_uri(), element->prefix(), element->is_value(), false, registry));

        // 5. For each attribute of node’s attribute list:
        //    1. Let copyAttribute be the result of cloning a single node given attribute, document, and null.
        //    2. Append copyAttribute to copy.
        // NB: libweb_rust copies the attributes after this, see Rust/src/dom/clone.rs, and
        //     run_element_cloning_steps() then takes the inline style declarations.

        copy = move(element_copy);
    }

    // 3. Otherwise, set copy to a node that implements the same interfaces as node, and fulfills these additional
    //    requirements, switching on the interface node implements:
    else {
        if (is_document()) {
            // -> Document
            auto& document_ = as<Document>(*this);
            auto document_copy = [&] -> GC::Ref<Document> {
                switch (document_.document_type()) {
                case Document::Type::XML:
                    return XMLDocument::create(document.page(), document.relevant_global_event_target(), document_.url());
                case Document::Type::HTML:
                    return HTML::HTMLDocument::create(document.page(), document.relevant_global_event_target(), document_.url());
                default:
                    return Document::create(document.page(), document.relevant_global_event_target(), document_.url());
                }
            }();

            // 1. Set copy’s encoding, content type, URL, origin, type, mode, and allow declarative shadow roots to
            //    those of node.
            document_copy->set_encoding(document_.encoding());
            document_copy->set_content_type(document_.content_type());
            document_copy->set_url(document_.url());
            document_copy->set_origin(document_.origin());
            document_copy->set_document_type(document_.document_type());
            document_copy->set_quirks_mode(document_.mode());
            document_copy->set_allow_declarative_shadow_roots(document_.allow_declarative_shadow_roots());

            // 2. Set copy’s base URL override to the result of running node’s get the base URL.
            document_copy->set_base_url_override(document_.get_the_base_url());

            // 3. If node’s custom element registry’s is scoped is true, then set copy’s custom element registry to
            //    node’s custom element registry.
            if (auto registry = document_.custom_element_registry(); registry && registry->is_scoped())
                document_copy->set_custom_element_registry(registry);

            copy = move(document_copy);
        }
        // -> Otherwise
        //    Do nothing.
        else if (is<DocumentFragment>(this)) {
            auto document_fragment_copy = DocumentFragment::create(document);
            copy = move(document_fragment_copy);
        } else {
            dbgln("Missing code for cloning a '{}' node. Please add it to Node::clone_single_node()", class_name());
            VERIFY_NOT_REACHED();
        }
    }

    // 4. Assert: copy is a node.
    VERIFY(copy);

    // 5. If node is a document, then set document to copy.
    Document& document_to_use = is_document()
        ? static_cast<Document&>(*copy)
        : document;

    // 6. Set copy’s node document to document.
    copy->set_document(document_to_use);

    // 7. Return copy.
    return GC::Ref { *copy };
}

void Node::set_document(Badge<Document, NamedNodeMap>, Document& document)
{
    // https://dom.spec.whatwg.org/#create-a-node
    // NB: A node keeps the realm it was created in when it moves to a document of another realm.
    if (&this->document().relevant_settings_object() != &document.relevant_settings_object())
        Bindings::web_bindings_preserve_main_world_wrapper_of_node(this);

    set_document(document);
}

void Node::set_document(Document& document)
{
    if (m_core.document.ptr() == &document)
        return;

    // A layout node belongs to its document's layout node arena, so the node let go of any before it moves.
    VERIFY(!has_layout_box() && !is_rendered());

    auto& old_document = *m_core.document;
    m_core.document = &document;

    if (auto* element = as_if<Element>(*this)) {
        // NB: The note is settled against the style engine of the document the element is in, and it has left that one.
        old_document.forget_assigned_slot_change_note(*element);
        if (element->style_uses_if_css_function() || element->style_uses_custom_function() || element->style_depends_on_viewport_metrics())
            document.add_element_with_viewport_dependent_style(*element);
        element->on_document_changed(old_document, document);

        // NB: The set of elements with rendered text is the old document's, and the element is not in the new
        //     document's.
        element->remove_from_set_of_elements_with_rendered_text();
    }
}

bool Node::recompute_editable_subtree_flag()
{
    bool new_value;
    if (is_document()) {
        new_value = as<Document>(*this).design_mode_enabled_state();
    } else if (auto const* html_element = as_if<HTML::HTMLElement>(*this)) {
        auto state = html_element->content_editable_state();
        if (state == HTML::ContentEditableState::True || state == HTML::ContentEditableState::PlaintextOnly)
            new_value = true;
        else if (state == HTML::ContentEditableState::False)
            new_value = false;
        else
            new_value = parent() && parent()->in_editable_subtree();

        // INTEROP: Browsers do not let editing modify the content of select, optgroup and option elements, even if
        //          they are in an editing host or have a contenteditable attribute. Their descendants are not editable.
        if (new_value && (is<HTML::HTMLSelectElement>(*this) || is<HTML::HTMLOptGroupElement>(*this) || is<HTML::HTMLOptionElement>(*this)))
            new_value = false;
    } else {
        new_value = parent() && parent()->in_editable_subtree();
    }
    bool const changed = new_value != in_editable_subtree();
    set_core_flag(RustFFI::NODE_IN_EDITABLE_SUBTREE, new_value);
    return changed;
}

// Whether the text node's box produces a zero-width fragment even when the text is empty: text controls and editing
// hosts rely on it to keep the line box alive with real font metrics, giving the caret an anchor to paint at and the
// control its baseline.
static bool produces_line_box_fragment_when_empty(Node const& node)
{
    if (!node.is_text())
        return false;
    if (auto const* shadow_root = as_if<ShadowRoot>(node.root()); shadow_root && as_if<HTML::FormAssociatedTextControlElement>(shadow_root->host()))
        return true;
    return node.parent() && node.parent()->is_editing_host();
}

void Node::recompute_editable_subtree_flags_and_repaint()
{
    for_each_in_inclusive_subtree([](Node& node) {
        // Editability determines each node's empty-editable caret target in the hit-test
        // display list, so a flip must invalidate the recorded output.
        if (node.recompute_editable_subtree_flag())
            node.set_needs_repaint();
        // Whether an element is an editing host is one of the facts a layout row is built with, which the style
        // mirror holds for the tree build. Only contenteditable and designMode move it, and both reach here.
        if (auto* element = as_if<Element>(node))
            CSS::record_element_construction_facts(*element);
        node.publish_dom_paint_facts();
        // The build stamps the boxes with these, and contenteditable and designMode move them without a rebuild. A
        // node's stamps can flip even where its own editable-subtree flag did not, so every node's are marked.
        Layout::RustFFI::FfiBoxMarks marks {};
        marks.has_editing_facts = true;
        marks.is_editing_host = node.is_editing_host();
        marks.produces_line_box_fragment_when_empty = produces_line_box_fragment_when_empty(node);
        node.mark_box(marks);
        // White space that renders nothing has no box, except where the caret anchors in it: an editing host's text.
        if (auto* text = as_if<Text>(node); text && text->is_connected() && text->data().is_ascii_whitespace()) {
            if (marks.produces_line_box_fragment_when_empty != text->has_layout_box()) {
                if (!text->has_layout_box())
                    text->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::WhitespaceTextBoxChange);
                if (auto* parent = text->parent())
                    parent->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::WhitespaceTextBoxChange);
            }
        }
        return TraversalDecision::Continue;
    });
    document().page().keyboard_scroll_editability_changed(document());
    CSS::Invalidation::invalidate_style_after_focused_element_keyboard_input_change(document());
}

bool Node::may_be_editable_or_editing_host() const
{
    if (in_editable_subtree())
        return true;
    auto const* parent = this->parent();
    return parent && (parent->in_editable_subtree() || parent->is_document());
}

// https://w3c.github.io/editing/docs/execCommand/#editable
bool Node::is_editable() const
{
    // OPTIMIZATION: Nothing below an unedited parent is editable, which answers for nearly every node without asking
    //               what kind of node it is.
    if (!parent() || !parent()->in_editable_subtree())
        return false;

    // Something is editable if it is a node; it is not an editing host;
    if (is_editing_host())
        return false;

    // it does not have a contenteditable attribute set to the false state;
    auto const* html_element = as_if<HTML::HTMLElement>(*this);
    if (html_element && html_element->content_editable_state() == HTML::ContentEditableState::False)
        return false;

    // its parent is an editing host or editable;
    // NB: Checked first, above.

    // https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
    // When a node is inert:
    // - If it is editable, the node behaves as if it were non-editable.
    if (is_inert())
        return false;

    // and either it is an HTML element,
    if (html_element)
        return true;

    // or it is an svg or math element,
    if (is<SVG::SVGElement>(this) || is<MathML::MathMLElement>(this))
        return true;

    // or it is not an Element and its parent is an HTML element.
    return !is<Element>(this) && is<HTML::HTMLElement>(parent());
}

// https://html.spec.whatwg.org/multipage/interaction.html#editing-host
bool Node::is_editing_host() const
{
    // NOTE: Both conditions below require this to be an HTML element.
    auto const* html_element = as_if<HTML::HTMLElement>(*this);
    if (!html_element)
        return false;

    // An editing host is either an HTML element with its contenteditable attribute in the true state or
    // plaintext-only state,
    // AD-HOC: Only return true here if this node is not the child of another editable node or an editing host,
    //         effectively merging this potential editing host with its editing host ancestor. This causes a call to
    //         `::editing_host()` to automatically traverse to the top-most editing host.
    auto state = html_element->content_editable_state();
    bool const hosts_by_attribute = (state == HTML::ContentEditableState::True || state == HTML::ContentEditableState::PlaintextOnly)
        && (!parent() || !parent()->in_editable_subtree());

    // or a child HTML element of a Document whose design mode enabled is true.
    auto* doc = as_if<Document>(parent());
    if (!hosts_by_attribute && !(doc && doc->design_mode_enabled_state()))
        return false;

    // INTEROP: See recompute_editable_subtree_flag(). Select, optgroup and option elements are not editing hosts
    //          either.
    return !is<HTML::HTMLSelectElement>(*this) && !is<HTML::HTMLOptGroupElement>(*this) && !is<HTML::HTMLOptionElement>(*this);
}

// https://w3c.github.io/editing/docs/execCommand/#editing-host-of
GC::Ptr<Node> Node::editing_host()
{
    // node itself, if node is an editing host;
    if (is_editing_host())
        return *this;

    // or the nearest ancestor of node that is an editing host, if node is editable.
    if (is_editable()) {
        GC::Ptr<Node> result;
        for_each_ancestor([&result](GC::Ref<Node> ancestor) {
            if (ancestor->is_editing_host()) {
                result = ancestor;
                return IterationDecision::Break;
            }
            return IterationDecision::Continue;
        });
        VERIFY(result);
        return result;
    }

    // The editing host of node is null if node is neither editable nor an editing host;
    return {};
}

// The identity the layout arena files this node's layout tree update marks under. Only an element, a text node, the
// document and a shadow root ever reach the build as something that keeps or gets a box, and the style mirror names
// each of them once it tracks the tree; a comment, a doctype or a processing instruction it never names.
static CSS::StyleNodeID mirror_identity_of(Node const& node)
{
    if (auto const* element = as_if<Element>(node))
        return element->style_node_id();
    if (auto const* text = as_if<Text>(node))
        return text->style_node_id();
    if (auto const* shadow_root = as_if<ShadowRoot>(node))
        return shadow_root->style_node_id();
    if (auto const* document = as_if<Document>(node))
        return document->style_node_id();
    return {};
}

// A document that has made no layout arena has made no layout tree update mark either.
static Layout::RustFFI::DocumentHost* layout_tree_update_marks_of(Document const& document)
{
    auto* arena = document.layout_node_arena_if_created();
    return arena ? arena->host() : nullptr;
}

bool Node::needs_layout_tree_update() const
{
    auto identity = mirror_identity_of(*this);
    auto* marks = layout_tree_update_marks_of(document());
    return identity != 0 && marks && Layout::RustFFI::render_state_needs_layout_tree_update(marks, identity.value());
}

u8 Node::layout_tree_update_reuse_reasons() const
{
    auto identity = mirror_identity_of(*this);
    auto* marks = layout_tree_update_marks_of(document());
    if (identity == 0 || !marks)
        return 0;
    return Layout::RustFFI::render_state_layout_tree_update_reuse_reasons(marks, identity.value());
}

// Whether the reason describes a mutation that only affects the node's children and can never
// change the node's own box kind, so a rebuild on a partial relayout boundary stays confined
// to its subtree. Reasons not classified here forfeit partial relayout for their mutations.
static bool is_structural_boundary_self_rebuild_reason(SetNeedsLayoutTreeUpdateReason reason)
{
    switch (reason) {
    case SetNeedsLayoutTreeUpdateReason::NodeInsertBefore:
    case SetNeedsLayoutTreeUpdateReason::WhitespaceTextBoxChange:
    case SetNeedsLayoutTreeUpdateReason::CharacterDataReplaceData:
    case SetNeedsLayoutTreeUpdateReason::SlotAssignmentChange:
    // The box of an element that entered the top layer leaves the parent's subtree,
    // which is a child-list change.
    case SetNeedsLayoutTreeUpdateReason::TopLayerMembershipChange:
        return true;
    default:
        return false;
    }
}

void Node::set_needs_layout_tree_update(bool value, SetNeedsLayoutTreeUpdateReason reason)
{
    // A layout tree update mark names a node by its identity in the style mirror, so a node the mirror has not named
    // has nowhere to hold one. That is every node a build can produce nothing for, whose mutation has already dirtied
    // its parent, and of the rest only a node in a document whose tree the style engine does not track, or one whose
    // subtree is still arriving, which the arrival that names it marks.
    auto identity = mirror_identity_of(*this);
    if (identity == 0)
        return;

    u8 reuse_reason = value ? layout_tree_update_reuse_reason(reason) : 0;
    // NB: Every pending reason must permit reuse. Once a full rebuild is requested, later
    //     incremental changes cannot narrow it again. The arena folds both, and answers whether
    //     this mark was a transition, which is what the widenings below hang off.
    auto* marks = value ? document().layout_node_arena().host() : layout_tree_update_marks_of(document());
    if (!marks)
        return;
    if (!Layout::RustFFI::render_state_merge_layout_tree_update_mark(marks, identity.value(), value, reuse_reason))
        return;

    if constexpr (UPDATE_LAYOUT_DEBUG) {
        if (value) {
            // NOTE: We check some conditions here to avoid debug spam in documents that don't do layout.
            auto navigable = this->navigable();
            bool any_ancestor_needs_layout_tree_update = false;
            for (auto* ancestor = flat_tree_parent(); ancestor; ancestor = ancestor->flat_tree_parent()) {
                if (ancestor->needs_layout_tree_update()) {
                    any_ancestor_needs_layout_tree_update = true;
                    break;
                }
            }
            if (!any_ancestor_needs_layout_tree_update && navigable && navigable->active_document().ptr() == &document()) {
                dbgln("Need tree update ({}): {}", to_string(reason), debug_description());
            }
        }
    }

    // NOTE: If this is a shadow root, we need to propagate the layout tree update to the host.
    if (is_shadow_root()) {
        auto& shadow_root = static_cast<ShadowRoot&>(*this);
        if (auto host = shadow_root.host())
            host->set_needs_layout_tree_update(value, reason);
    }

    if (value) {
        document().set_needs_repaint(Badge<Node> {}, InvalidateDisplayList::No);

        // A <mask>, <clipPath>, or <pattern> is laid out as a resource box under each element that references it,
        // not at its own DOM position. So a layout tree change inside one must rebuild those referencing subtrees.
        for (auto* node = is_svg_element() ? this : parent(); node && node->is_svg_element(); node = node->parent())
            static_cast<SVG::SVGElement&>(*node).mark_resource_box_referencing_elements_for_content_change();

        // If this is an element with display: contents, we need to propagate the layout tree update to the parent.
        if (auto* element = as_if<Element>(*this)) {
            if (element->has_style() && CSS::display_from_ffi_display(element->style_group<CSS::ComputedValues::BoxValues>()->display).is_contents()) {
                if (auto parent_element = element->parent_or_shadow_host_element()) {
                    // NB: The texts of the element render in the parent's box, which is built again for them.
                    parent_element->set_needs_layout_tree_update(true, reason == SetNeedsLayoutTreeUpdateReason::StyleRebuild ? SetNeedsLayoutTreeUpdateReason::StyleChange : reason);
                }
            }
        }

        // The render state finds the node's box as it applies the mark: it marks the element whose box lays out a box
        // built again, notes what a style change does to the counters and list items after the box, and decides
        // whether the box relays out alone, defers to the insertion, or dirties its ancestors. The document is named
        // by 0.
        if (auto box_owner = NodeIdentity::of(*this)) {
            Layout::RustFFI::render_state_apply_layout_tree_update_mark(marks, box_owner.style_node().value(),
                {
                    .reuse_reason = reuse_reason,
                    .is_child_list_insertion = reason == SetNeedsLayoutTreeUpdateReason::NodeInsertBefore
                        || reason == SetNeedsLayoutTreeUpdateReason::WhitespaceTextBoxChange
                        || reason == SetNeedsLayoutTreeUpdateReason::NodeRemove,
                    .is_structural_boundary_self_rebuild = is_structural_boundary_self_rebuild_reason(reason),
                });
        }
        // NB: A dirty node with no layout node has no box to classify: the list a box of it goes in is planned again
        //     from the mark of the element whose box lays it out, which apply_layout_tree_update_mark() made, or the
        //     DOM made with this one.
    }
}

u8 Node::layout_tree_update_reuse_reason(SetNeedsLayoutTreeUpdateReason reason)
{
    // A white space text that gains or loses its box changes its parent's child list as an insertion does.
    if (reason == SetNeedsLayoutTreeUpdateReason::NodeInsertBefore || reason == SetNeedsLayoutTreeUpdateReason::WhitespaceTextBoxChange)
        return ChildListInsertion;
    if (reason == SetNeedsLayoutTreeUpdateReason::NodeRemove)
        return ChildListRemoval;
    if (reason == SetNeedsLayoutTreeUpdateReason::PseudoElementChange)
        return PseudoElementChange;
    if (reason == SetNeedsLayoutTreeUpdateReason::StyleRebuild)
        return Restyle;
    return 0;
}

void Node::post_connection()
{
}

// Whether a node sits inside a blocking wheel event handler is inherited from its parents, so a
// node that arrives somewhere new has to derive it again. Both walks that bring a node somewhere
// new visit shadow-including inclusive descendants in tree order, so each node's parent has
// already settled by the time this runs for it, and one step per node is enough.
static void derive_inside_blocking_wheel_event_handler_state_after_tree_change(Node& node)
{
    if (!node.document().may_have_blocking_wheel_event_listener())
        return;
    if (is<HTML::HTMLSlotElement>(node))
        node.update_inside_blocking_wheel_event_handler_state_for_subtree();
    else
        (void)node.update_inside_blocking_wheel_event_handler_state();
}

void Node::inserted()
{
    // NB: libweb_rust sets the connected flag of a whole subtree before its insertion steps run, see
    //     Rust/src/dom/insert.rs. It leaves out the call for a Text node below the root of a subtree whose insertion
    //     steps a SubtreeInsertionScope serves where these steps have nothing to do for it, as
    //     connecting_text_insertion_steps_do_nothing() in Rust/src/dom/steps.rs works out, and likewise for a plain
    //     HTML element in such a subtree, its root among them, as connecting_element_insertion_steps_do_nothing() works
    //     out, which a change to these steps must keep in step.
    // OPTIMIZATION: The DOM's insertions into a connected parent run the insertion steps of the subtree they connect in
    //               a SubtreeInsertionScope that names its root, and the page hears of the change from the root alone,
    //               which RustDOMHooks::inserted_into_connected_children() tells it of before these steps run.
    //               What the page checks for a node below the root, it has checked for the root already:
    //               - Its scroll target is below the node only if it is below the root.
    //               - The node is not in the event path it took, which holds only nodes that were connected then, and
    //                 the shadow-including ancestors of each. The node has left the document since, and so has an
    //                 ancestor of it that was in the path, which the page heard of as it happened.
    //               - Its event target follows from the focused area and the body, and the page hears of any change
    //                 to either from the steps that make it.
    auto const* subtree_insertion_scope = is_connected() ? document().subtree_insertion_scope() : nullptr;
    auto is_subtree_insertion_root = subtree_insertion_scope && &subtree_insertion_scope->node() == this;
    if (is_connected() && !subtree_insertion_scope)
        document().page().keyboard_scroll_dom_tree_changed(*this);
    // OPTIMIZATION: A node that is not in an editable subtree stays out of one where its parent is not in one either,
    //               unless it is an HTML element whose contenteditable state can make it editable on its own. So the
    //               flag only needs computing where one of these says it can change.
    if (in_editable_subtree() || (parent() && parent()->in_editable_subtree())
        || (is_html_element() && static_cast<HTML::HTMLElement const&>(*this).content_editable_state() != HTML::ContentEditableState::Inherit))
        recompute_editable_subtree_flag();
    derive_inside_blocking_wheel_event_handler_state_after_tree_change(*this);

    // OPTIMIZATION: The root of a subtree whose insertion steps a SubtreeInsertionScope serves was recorded as waiting
    //               to arrive as it connected, see RustDOMHooks::inserted_into_connected_children(). Recording it again
    //               would note an arrival again, list the root again, and mark the path to it again, which changes
    //               nothing while it still waits to arrive, the style engine still notes arrivals and has no deferred
    //               geometry transaction to flush, and no children wait in a display:none subtree, which the root could
    //               release. Only a take-in clears the marks, and one since then has either taken the root in, which
    //               clears its own, or left children waiting.
    //               Under the same conditions of the style engine, recording a node whose parent is an element without
    //               an identity only notes an arrival again, as the node waits to arrive with its parent, and would
    //               only look further up for children waiting in a display:none subtree.
    auto arrival_is_recorded = [&] {
        auto const* parent_element = as_if<Element>(parent_node());
        auto waits_with_parent = parent_element && parent_element->style_node_id() == 0;
        if (!waits_with_parent && !(is_subtree_insertion_root && style_arrival_pending()))
            return false;
        auto* style_computer = document().style_computer_if_created();
        if (!style_computer)
            return false;
        auto const& style_engine = style_computer->style_engine();
        return style_engine.has_pending_arrivals() && !style_engine.may_have_deferred_geometry_transaction() && !style_engine.may_have_waiting_children();
    };

    // Text an element clones into its shadow tree from its own insertion steps is not covered by a
    // subtree arrival either, so it waits to arrive from here.
    auto* text = as_if<Text>(*this);
    if (text && text->style_node_id() == 0 && !arrival_is_recorded())
        CSS::record_text_connected(*text);

    if (auto* element = as_if<Element>(*this)) {
        // The content an element clones into its shadow tree from its own insertion steps lands under
        // a root that connects only when this walk reaches it, so no subtree arrival covered it.
        if (element->style_node_id() == 0 && !arrival_is_recorded())
            CSS::record_element_connected(*element);
        if (is<HTML::HTMLSlotElement>(*element)) {
            if (auto parent = element->parent_element())
                CSS::Invalidation::invalidate_style_after_text_change_under(*parent);
        }
    } else if (auto* shadow_root = as_if<ShadowRoot>(*this)) {
        // The root gave up its place in the style tree when it disconnected, and the insertion steps
        // reach it after its host, so this is where it can retake it.
        CSS::record_shadow_root_connected(*shadow_root);
    } else if (auto* parent = as_if<Element>(parent_node())) {
        // A text or comment node connects no element, so no tree delta carries it. It still decides
        // whether its parent is empty, and `:empty` is about the parent.
        // OPTIMIZATION: Only a parent with a style node records it, which a parent that has just connected with this
        //               node does not have yet.
        if (parent->style_node_id() != 0)
            CSS::record_element_emptiness_changed(*parent, *this, false, text && !text->data().is_empty());

        // A dir=auto ancestor resolves its direction from the text under it, and this text is now
        // part of that answer.
        // OPTIMIZATION: The call does nothing in a document that has never connected an element with auto
        //               directionality, which most are, so that is checked before the call.
        if (text && document().has_element_with_auto_directionality())
            CSS::Invalidation::invalidate_style_after_text_change_under(*parent);
    }

    // Inertness, editability and the wheel handler state are all inherited, so a node that arrives somewhere new
    // holds what its new place gives it.
    // NB: An element or text node takes its identity only as it arrives in the style engine, which publishes this and
    //     the focused text control state below again under that identity.
    publish_dom_paint_facts();

    // A node can also arrive in the shadow tree of a text control that is already focused, which is the one other
    // inherited state a row is built with. Only the nodes of the focused control's own shadow tree hold it.
    // OPTIMIZATION: Most nodes are in no shadow tree, which their root tells before the focused area is asked about.
    if (auto* shadow_root = as_if<ShadowRoot>(root())) {
        if (auto focused_area = document().focused_area(); focused_area && shadow_root->host() == focused_area.ptr() && is<HTML::FormAssociatedTextControlElement>(*focused_area))
            Layout::publish_is_in_focused_text_control(*this);
    }
}

void Node::removed_from(IsSubtreeRoot, Node* old_parent, Node& old_root)
{
    // The text is out of the tree now, so a dir=auto ancestor that was reading it resolves to
    // something else. This has to happen after the removal, unlike the emptiness the removal steps
    // publish, because what a direction resolves to cannot be stated without walking the text.
    // NB: The removal of a slot invalidates the same, and a Text node is never a slot.
    if (is<Text>(*this) || is<HTML::HTMLSlotElement>(*this)) {
        if (auto* parent = as_if<Element>(old_parent); parent && parent->is_connected())
            CSS::Invalidation::invalidate_style_after_text_change_under(*parent);
    }

    set_is_connected(false);
    set_core_flag(RustFFI::NODE_IN_EDITABLE_SUBTREE, false);

    // The nodes of a shadow tree count the versions of their tree on the document while they are connected, and on
    // their shadow root otherwise. The shadow root has missed every change made in the meantime, so it starts over.
    if (is_shadow_root())
        RustFFI::rust_dom_restart_tree_versions(this);

    // https://html.spec.whatwg.org/multipage/infrastructure.html#dom-trees:concept-node-remove-ext
    // 1. Let document be removedNode's node document.
    auto& document = this->document();

    // 2. If document's focused area is removedNode, then set document's focused area to document's viewport, and set
    //    document's relevant global object's navigation API's focus changed during ongoing navigation to false.
    if (document.focused_area().ptr() == this) {
        // NB: The shadow hosts that had the focus as removedNode was in their shadow trees no longer have it, which the
        //     focused area no longer tells as it has left their trees.
        if (auto* shadow_root = as_if<ShadowRoot>(old_root); shadow_root && shadow_root->host()) {
            for (auto const& host : SelectorMatching::elements_that_have_the_focus(shadow_root->host()))
                CSS::record_element_state_changed(*host, CSS::PseudoClass::Focus, false);
        }
        document.set_focused_area(nullptr);
        HTML::relevant_window(document).navigation()->set_focus_changed_during_ongoing_navigation(false);
    }
}

// https://dom.spec.whatwg.org/#concept-node-move-ext
void Node::moved_from(IsSubtreeRoot, GC::Ptr<Node>)
{
    // Reordering body elements within the same parent can change the default keyboard event target.
    if (is_html_body_element() || is_html_frameset_element())
        document().page().keyboard_scroll_dom_tree_changed(*this);
    recompute_editable_subtree_flag();
    derive_inside_blocking_wheel_event_handler_state_after_tree_change(*this);
    publish_dom_paint_facts();
}

static bool is_root_wheel_event_target(Node const& node)
{
    if (node.is_document())
        return true;
    if (!node.is_element())
        return false;
    auto& document = node.document();
    if (&node == document.document_element())
        return true;
    if (!node.is_html_body_element() && !node.is_html_frameset_element())
        return false;
    return &node == document.body();
}

bool Node::update_inside_blocking_wheel_event_handler_state()
{
    bool const was_inside_blocking_wheel_event_handler = m_core.cpp_flags.inside_blocking_wheel_event_handler;
    m_core.cpp_flags.inside_blocking_wheel_event_handler = false;
    auto assigned_slot = assigned_slot_for_node(*this);
    auto* parent = assigned_slot ? static_cast<Node*>(assigned_slot.ptr()) : parent_or_shadow_host();
    if (parent) {
        // A shadow root or assigned slot may not have derived its inherited state yet.
        if (assigned_slot || is<ShadowRoot>(*parent))
            parent->update_inside_blocking_wheel_event_handler_state();
        m_core.cpp_flags.inside_blocking_wheel_event_handler = parent->inside_blocking_wheel_event_handler();
    }

    if (!m_core.cpp_flags.inside_blocking_wheel_event_handler && !is_root_wheel_event_target(*this) && has_blocking_wheel_event_listener())
        m_core.cpp_flags.inside_blocking_wheel_event_handler = true;

    bool const flipped = was_inside_blocking_wheel_event_handler != m_core.cpp_flags.inside_blocking_wheel_event_handler;
    if (flipped)
        publish_dom_paint_facts();
    return flipped;
}

void Node::update_inside_blocking_wheel_event_handler_state_for_subtree()
{
    if (is_root_wheel_event_target(*this)) {
        (void)update_inside_blocking_wheel_event_handler_state();
        return;
    }

    // A top layer element's boxes are outside the subtree's box.
    auto marks_subtree = may_have_layout_box();
    Layout::RustFFI::FfiBoxMarks subtree_marks {};
    subtree_marks.repaint_subtree = true;
    auto top_layer_marks = subtree_marks;
    top_layer_marks.repaint_backdrop = true;
    bool any_descendant_flipped_blocking_wheel_state = false;
    for_each_shadow_including_inclusive_descendant([&](Node& node) {
        auto flipped = node.update_inside_blocking_wheel_event_handler_state();
        // Assigned nodes are outside the slot's DOM subtree, but their wheel events pass through it.
        if (auto* slot = as_if<HTML::HTMLSlotElement>(node); slot && flipped) {
            HTML::assign_slottables_if_needed(*slot);
            for (auto const& assigned : HTML::assigned_nodes_internal(*slot))
                assigned->update_inside_blocking_wheel_event_handler_state_for_subtree();
        }
        if (!flipped)
            return TraversalDecision::Continue;
        any_descendant_flipped_blocking_wheel_state = true;
        if (auto* element = as_if<Element>(node); element && element->rendered_in_top_layer())
            element->mark_box(top_layer_marks);
        else if (!marks_subtree)
            node.set_needs_repaint();
        return TraversalDecision::Continue;
    });
    if (any_descendant_flipped_blocking_wheel_state && marks_subtree)
        mark_box(subtree_marks);
}

ParentNode* Node::parent_or_shadow_host()
{
    if (is<ShadowRoot>(*this))
        return static_cast<ShadowRoot&>(*this).host();
    // OPTIMIZATION: A node's parent is always a ParentNode, an element, a document or a DocumentFragment, so it is cast
    //               without reading its class.
    return static_cast<ParentNode*>(parent());
}

Element* Node::parent_or_shadow_host_element()
{
    if (is<ShadowRoot>(*this))
        return static_cast<ShadowRoot&>(*this).host();
    if (!parent())
        return nullptr;
    if (is<Element>(*parent()))
        return static_cast<Element*>(parent());
    if (is<ShadowRoot>(*parent()))
        return static_cast<ShadowRoot&>(*parent()).host();
    return nullptr;
}

// https://drafts.csswg.org/css-shadow-1/#flat-tree
ParentNode* Node::flat_tree_parent()
{
    // NB: The flat tree is built top-down from the steps below. This finds the pending node that appends this node.

    // AD-HOC: A shadow root is not part of the flat tree, but some walks start at one, such as those from a range's
    //         common ancestor container or boundary point, or from the parent of removed children. Continue them at the
    //         host, as its shadow-including parent. Scrolling a text fragment inside a shadow tree into view relies on
    //         this, which the spec leaves open: https://github.com/WICG/scroll-to-text-fragment/issues/190
    if (auto* shadow_root = as_if<ShadowRoot>(*this))
        return shadow_root->host();

    // pending node is a slot
    //     Find slottables for pending node, and append them to pending nodes, with pending node as their associated
    //     parent.
    if (auto slot = assigned_slot_for_node(*this))
        return slot.ptr();

    //     If no slottables were found for pending node, instead append its children to pending nodes, with pending
    //     node as their associated parent.
    if (auto* slot = as_if<HTML::HTMLSlotElement>(parent()))
        return RustFFI::rust_dom_slot_finds_slottables(slot) ? nullptr : slot;

    // pending node is a shadow host
    //     Append the child nodes of the shadow root of the shadow tree it hosts to pending nodes, with pending node as
    //     their associated parent.
    auto* parent = as<ParentNode>(this->parent());
    if (auto* shadow_root = as_if<ShadowRoot>(parent))
        return shadow_root->host();

    // NB: Only the first matching step applies, so a shadow host does not append its own children: a child of one that
    //     no slot found above is not part of the flat tree.
    if (auto* element = as_if<Element>(parent); element && element->is_shadow_host())
        return nullptr;

    // Otherwise,
    //     Append the child nodes of pending node’s light tree to pending nodes, with pending node as their associated
    //     parent.
    return parent;
}

Element* Node::flat_tree_parent_element()
{
    for (auto* parent = flat_tree_parent(); parent; parent = parent->flat_tree_parent()) {
        if (auto* element = as_if<Element>(parent))
            return element;
    }
    return nullptr;
}

Node const* Node::parent_or_shadow_host_node() const
{
    if (is<ShadowRoot>(*this))
        return static_cast<ShadowRoot const&>(*this).host();
    return parent();
}

GC::Ref<NodeList> Node::child_nodes()
{
    auto& child_nodes = ensure_rare_data().child_nodes;
    if (!child_nodes) {
        child_nodes = LiveNodeList::create_child_nodes(*this);
    }
    return *child_nodes;
}

GC::RootVector<GC::Ref<Node>> Node::children_as_vector() const
{
    GC::RootVector<GC::Ref<Node>> nodes;

    for_each_child([&](auto& child) {
        nodes.append(child);
        return IterationDecision::Continue;
    });

    return nodes;
}

// https://dom.spec.whatwg.org/#concept-node-remove
void Node::remove_all_children(bool suppress_observers)
{
    // NB: libweb_rust runs the remove algorithm for each child, see Rust/src/dom/remove.rs, and calls RustDOMHooks for the
    //     steps whose state C++ keeps.
    RustFFI::rust_dom_remove_all_children(this, suppress_observers);
}

// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
u16 Node::compare_document_position(GC::Ptr<Node> other)
{
    // NB: libweb_rust runs the method steps, see Rust/src/dom/queries.rs.
    VERIFY(other);
    return RustFFI::rust_dom_compare_document_position(this, other.ptr());
}

// https://dom.spec.whatwg.org/#dom-node-ownerdocument
GC::Ptr<Document> Node::owner_document() const
{
    // NB: libweb_rust runs the getter steps, see Rust/src/dom/node_interface.rs.
    return static_cast<Document*>(const_cast<Node*>(RustFFI::rust_dom_owner_document(this)));
}

// This function tells us whether a node is interesting enough to show up
// in the DOM inspector. This hides two things:
// - Non-rendered whitespace
// - Rendered whitespace between block-level elements
bool Node::is_uninteresting_whitespace_node() const
{
    Layout::ForcedReadScope read { document() };
    if (!is<Text>(*this))
        return false;
    if (!static_cast<Text const&>(*this).data().is_ascii_whitespace())
        return false;
    if (!layout_node(read))
        return true;
    if (auto parent = layout_node(read)->parent(); parent && parent->is_anonymous())
        return true;
    return false;
}

IterationDecision Node::serialize_child_as_json(JsonArraySerializer<Utf16StringBuilder>& children_array, Node const& child) const
{
    // In a document whose layout is stale, no box says if whitespace renders, so it's left out, as the whitespace of a
    // text node without a box is.
    auto is_uninteresting_whitespace = !child.document().layout_is_up_to_date()
        ? is<Text>(child) && static_cast<Text const&>(child).data().is_ascii_whitespace()
        : child.is_uninteresting_whitespace_node();
    if (is_uninteresting_whitespace)
        return IterationDecision::Continue;
    JsonObjectSerializer<Utf16StringBuilder> child_object = MUST(children_array.add_object());
    child.serialize_tree_as_json(child_object);
    MUST(child_object.finish());
    return IterationDecision::Continue;
}

void Node::serialize_tree_as_json(JsonObjectSerializer<Utf16StringBuilder>& object) const
{
    Layout::ForcedReadScope read { document() };
    // A document whose layout is stale, as that of a display: none iframe is (no rendering update lays it out), is
    // serialized without what its boxes say: They aren't the boxes its nodes would get.
    // NB: Whether layout is known to be stale isn't enough here: Writes the host has yet to apply leave it unknown, and
    //     the read of a layout node applies them, after which it can be known.
    auto const* box = document().layout_is_up_to_date() ? this->layout_node(read) : nullptr;
    MUST(object.add("name"sv, node_name().view()));
    MUST(object.add("id"sv, unique_id().value()));
    bool serialized_content_document = false;
    if (is_document()) {
        MUST(object.add("type"sv, "document"));
    } else if (is_element()) {
        MUST(object.add("type"sv, "element"));

        auto const* element = static_cast<DOM::Element const*>(this);
        if (element->namespace_uri().has_value()) {
            MUST(object.add("namespace"sv, element->namespace_uri()->view()));
        }

        if (element->has_attributes()) {
            auto attributes = MUST(object.add_object("attributes"sv));
            element->for_each_attribute([&attributes](Utf16FlyString const& name, Utf16View value) {
                MUST(attributes.add(name.view(), value));
            });
            MUST(attributes.finish());
        }

        // DevTools shows the document of a nested navigable in this process whatever its origin, as the only child of its
        // container: The container's own child nodes are fallback content that isn't rendered.
        if (element->is_navigable_container()) {
            auto const* container = static_cast<HTML::NavigableContainer const*>(element);
            if (auto const* content_document = container->content_document_without_origin_check()) {
                auto children = MUST(object.add_array("children"sv));
                JsonObjectSerializer<Utf16StringBuilder> content_document_object = MUST(children.add_object());
                content_document->serialize_tree_as_json(content_document_object);
                MUST(content_document_object.finish());
                MUST(children.finish());
                serialized_content_document = true;
            }
        }

        if (box && Painting::has_committed_box(*box)) {
            MUST(object.add("display"sv, Painting::display(*box).to_string()));
            if (Painting::could_be_scrolled_by_wheel_event(*box)) {
                MUST(object.add("scrollable"sv, true));
            }
            if (!Painting::is_visible(*box)) {
                MUST(object.add("invisible"sv, true));
            }
            if (Painting::has_stacking_context(*box)) {
                MUST(object.add("stackingContext"sv, true));
            }
        }
    } else if (is_text()) {
        MUST(object.add("type"sv, "text"));

        auto text_node = static_cast<DOM::Text const*>(this);
        MUST(object.add("text"sv, text_node->data().utf16_view()));
    } else if (is_comment()) {
        MUST(object.add("type"sv, "comment"sv));
        MUST(object.add("data"sv, static_cast<DOM::Comment const&>(*this).data().utf16_view()));
    } else if (is_shadow_root()) {
        MUST(object.add("type"sv, "shadow-root"));
        MUST(object.add("mode"sv, static_cast<DOM::ShadowRoot const&>(*this).mode() == ShadowRootMode::Open ? "open"sv : "closed"sv));
    }

    MUST((object.add("visible"sv, box != nullptr)));

    if (auto const* element = as_if<Element>(this)) {
        if (!serialized_content_document)
            element->serialize_children_as_json(read, object);
    } else if (has_child_nodes()) {
        auto children = MUST(object.add_array("children"sv));
        auto add_child = [this, &children](Node const& child) {
            return serialize_child_as_json(children, child);
        };

        for_each_child(add_child);
        MUST(children.finish());
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-n-script
bool Node::is_scripting_enabled() const
{
    // Scripting is enabled for a platform object object, when object's scripting is not disabled.
    return !is_scripting_disabled();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-n-noscript
bool Node::is_scripting_disabled() const
{
    // Scripting is disabled for a node when scripting is not enabled, i.e., when its node document's browsing context is null or when scripting is disabled for its relevant settings object.
    return !document().browsing_context() || HTML::is_scripting_disabled(HTML::relevant_settings_object(*this));
}

// https://dom.spec.whatwg.org/#concept-tree-preceding
bool Node::is_before(Node const& other) const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/queries.rs.
    return RustFFI::rust_dom_is_before(this, &other);
}

// https://dom.spec.whatwg.org/#concept-tree-following
bool Node::is_following(Node const& other) const
{
    // An object A is following an object B if A and B are in the same tree and A comes after B in tree order.
    return other.is_before(*this);
}

// https://dom.spec.whatwg.org/#concept-shadow-including-descendant
bool Node::is_shadow_including_descendant_of(Node const& other) const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/queries.rs.
    return RustFFI::rust_dom_is_shadow_including_descendant_of(this, &other, false);
}

// https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-descendant
bool Node::is_shadow_including_inclusive_descendant_of(Node const& other) const
{
    // A shadow-including inclusive descendant is an object or one of its shadow-including descendants.
    return RustFFI::rust_dom_is_shadow_including_descendant_of(this, &other, true);
}

// https://dom.spec.whatwg.org/#concept-shadow-including-ancestor
bool Node::is_shadow_including_ancestor_of(Node const& other) const
{
    // An object A is a shadow-including ancestor of an object B, if and only if B is a shadow-including descendant of A.
    return other.is_shadow_including_descendant_of(*this);
}

// https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-ancestor
bool Node::is_shadow_including_inclusive_ancestor_of(Node const& other) const
{
    // A shadow-including inclusive ancestor is an object or one of its shadow-including ancestors.
    return other.is_shadow_including_inclusive_descendant_of(*this);
}

// https://dom.spec.whatwg.org/#concept-node-replace-all
void Node::replace_all(GC::Ptr<Node> node)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/replace.rs, with the lists of steps 1 to 4 rooted by the list.
    RootedNodeList nodes;
    RustFFI::rust_dom_replace_all(this, node.ptr(), &nodes.core());
}

// Replaces all of this node's children with `added_nodes`, which have no parent and are no DocumentFragment, as
// replacing all with a DocumentFragment that holds them would, without making one no one can observe.
void Node::replace_all(GC::RootVector<GC::Ref<Node>> added_nodes)
{
    RootedNodeList removed_nodes;
    RustFFI::rust_dom_replace_all_with_nodes(this, added_nodes.span(), &removed_nodes.core());
}

void Node::string_replace_all(Utf16View string)
{
    string_replace_all(Utf16String::from_utf16(string));
}

// https://dom.spec.whatwg.org/#string-replace-all
void Node::string_replace_all(Utf16String string)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/node_interface.rs, with the nodes that replacing all collects
    //     rooted by the list.
    RootedNodeList nodes;
    RustFFI::rust_dom_string_replace_all(this, string.raw_identity(), &nodes.core());
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-serializing-algorithm-steps
WebIDL::ExceptionOr<Utf16String> Node::serialize_fragment(HTML::RequireWellFormed require_well_formed, FragmentSerializationMode fragment_serialization_mode) const
{
    // 1. Let context document be the value of node's node document.
    auto const& context_document = document();

    // 2. If context document is an HTML document, return the result of HTML fragment serialization algorithm with node, false, and « ».
    if (context_document.is_html_document())
        return HTML::HTMLParser::serialize_html_fragment(*this, HTML::HTMLParser::SerializableShadowRoots::No, {}, fragment_serialization_mode);

    // 3. Return the XML serialization of node given require well-formed.
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/xml_serialization.rs, which serializes each child for inner.
    auto exception = RustFFI::XmlSerializationException::None;
    auto markup = RustFFI::rust_dom_xml_serialization(this, require_well_formed == HTML::RequireWellFormed::Yes, fragment_serialization_mode == FragmentSerializationMode::Inner, &exception);
    switch (exception) {
    case RustFFI::XmlSerializationException::None:
        return Utf16String::adopt_raw(markup);
    case RustFFI::XmlSerializationException::NotANodeOrAttribute:
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Can only serialize Nodes or Attributes."_utf16 };
    case RustFFI::XmlSerializationException::ElementLocalNameContainsColon:
        return WebIDL::InvalidStateError::create("Element's local name contains a colon"_utf16);
    case RustFFI::XmlSerializationException::DuplicateAttribute:
        return WebIDL::InvalidStateError::create("Element contains two attributes with identical namespaces and local names"_utf16);
    case RustFFI::XmlSerializationException::XmlnsNamespaceDeclared:
        return WebIDL::InvalidStateError::create("The XMLNS namespace cannot be used as an element's namespace"_utf16);
    case RustFFI::XmlSerializationException::EmptyNamespacePrefixDeclaration:
        return WebIDL::InvalidStateError::create("Attribute's value is empty"_utf16);
    case RustFFI::XmlSerializationException::AttributeLocalNameContainsColon:
        return WebIDL::InvalidStateError::create("Attribute's local name contains a colon"_utf16);
    case RustFFI::XmlSerializationException::XmlnsAttributeWithoutNamespace:
        return WebIDL::InvalidStateError::create("Attribute's local name is 'xmlns' and the attribute has no namespace"_utf16);
    case RustFFI::XmlSerializationException::ElementPrefixIsXmlns:
        return WebIDL::InvalidStateError::create("Elements prefix is 'xmlns'"_utf16);
    case RustFFI::XmlSerializationException::DocumentWithoutDocumentElement:
        return WebIDL::InvalidStateError::create("Document has no document element"_utf16);
    case RustFFI::XmlSerializationException::CommentContainsDoubleHyphen:
        return WebIDL::InvalidStateError::create("Comment data contains two adjacent hyphens"_utf16);
    case RustFFI::XmlSerializationException::CommentEndsWithHyphen:
        return WebIDL::InvalidStateError::create("Comment data ends with a hyphen"_utf16);
    case RustFFI::XmlSerializationException::TextContainsInvalidCharacter:
        return WebIDL::InvalidStateError::create("Text contains characters not allowed in XML"_utf16);
    case RustFFI::XmlSerializationException::DoctypeSystemIdContainsBothQuotes:
        return WebIDL::InvalidStateError::create("Document type system ID contains both a quotation mark and an apostrophe"_utf16);
    case RustFFI::XmlSerializationException::ProcessingInstructionTargetContainsColon:
        return WebIDL::InvalidStateError::create("Processing instruction target contains a colon"_utf16);
    case RustFFI::XmlSerializationException::ProcessingInstructionTargetIsXml:
        return WebIDL::InvalidStateError::create("Processing instruction target is equal to 'xml'"_utf16);
    case RustFFI::XmlSerializationException::ProcessingInstructionDataContainsTerminator:
        return WebIDL::InvalidStateError::create("Processing instruction data contains a terminator"_utf16);
    case RustFFI::XmlSerializationException::CDATASectionDataContainsEndDelimiter:
        return WebIDL::InvalidStateError::create("CDATA section data contains a CDATA section end delimiter"_utf16);
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-beforehtml
WebIDL::ExceptionOr<void> Node::before_html(Utf16String const& html, Bindings::SetHTMLOptions const& options)
{
    // 1. Let parent be the parent for HTML insertion given this.
    auto parent = TRY(HTML::parent_for_html_insertion(*this));

    // 2. If parent is null, then return.
    if (!parent.has_value())
        return {};

    // 3. Filter and pre-insert HTML given parent, this, html, options, and Safe.
    return HTML::filter_and_pre_insert_html(*parent, this, html.utf16_view(), &options, HTML::FragmentParserMode::Safe);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-afterhtml
WebIDL::ExceptionOr<void> Node::after_html(Utf16String const& html, Bindings::SetHTMLOptions const& options)
{
    // 1. Let parent be the parent for HTML insertion given this.
    auto parent = TRY(HTML::parent_for_html_insertion(*this));

    // 2. If parent is null, then return.
    if (!parent.has_value())
        return {};

    // 3. Filter and pre-insert HTML given parent, this's next sibling, html, options, and Safe.
    return HTML::filter_and_pre_insert_html(*parent, next_sibling(), html.utf16_view(), &options, HTML::FragmentParserMode::Safe);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-replacewithhtml
WebIDL::ExceptionOr<void> Node::replace_with_html(Utf16String const& html, Bindings::SetHTMLOptions const& options)
{
    // 1. Let parent be the parent for HTML insertion given this.
    auto parent = TRY(HTML::parent_for_html_insertion(*this));

    // 2. If parent is null, then return.
    if (!parent.has_value())
        return {};

    // 3. Filter and replace with HTML given parent, this, html, options, and Safe.
    return HTML::filter_and_replace_with_html(*parent, *this, html.utf16_view(), &options, HTML::FragmentParserMode::Safe);
}

// https://dom.spec.whatwg.org/#locate-a-namespace
static Optional<Utf16String> located_namespace(RustFFI::LocatedNamespace located)
{
    switch (located.kind) {
    case RustFFI::LocatedNamespaceKind::Null:
        return {};
    case RustFFI::LocatedNamespaceKind::Xml:
        return Web::Namespace::XML.to_utf16_string();
    case RustFFI::LocatedNamespaceKind::Xmlns:
        return Web::Namespace::XMLNS.to_utf16_string();
    case RustFFI::LocatedNamespaceKind::String:
        return Utf16String::from_raw(located.string);
    }
    VERIFY_NOT_REACHED();
}

// https://dom.spec.whatwg.org/#locate-a-namespace
Optional<Utf16String> Node::locate_a_namespace(Optional<Utf16View> prefix) const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/queries.rs.
    Optional<Utf16String> prefix_string;
    if (prefix.has_value())
        prefix_string = Utf16String::from_utf16(*prefix);
    return located_namespace(RustFFI::rust_dom_locate_a_namespace(this, prefix_string.has_value() ? prefix_string->raw_identity() : 0, !prefix_string.has_value()));
}

// https://dom.spec.whatwg.org/#dom-node-lookupnamespaceuri
Optional<Utf16String> Node::lookup_namespace_uri(Optional<Utf16View> prefix) const
{
    // 1. If prefix is the empty string, then set it to null.
    if (prefix.has_value() && prefix->is_empty())
        prefix = {};

    // 2. Return the result of running locate a namespace for this using prefix.
    return locate_a_namespace(prefix);
}

// https://dom.spec.whatwg.org/#dom-node-isdefaultnamespace
bool Node::is_default_namespace(Optional<Utf16View> namespace_) const
{
    // 1. If namespace is the empty string, then set it to null.
    if (namespace_.has_value() && namespace_->is_empty())
        namespace_ = {};

    // 2. Let defaultNamespace be the result of running locate a namespace for this using null.
    auto default_namespace = locate_a_namespace({});

    // 3. Return true if defaultNamespace is the same as namespace; otherwise false.
    return default_namespace == namespace_;
}

bool Node::is_inert() const
{
    if (auto* html_element = as_if<HTML::HTMLElement>(*this))
        return html_element->is_inert();

    // NB: Inertness passes down the flat tree, so a node that a slot shows takes the inertness of the slot.
    for (auto const* parent = flat_tree_parent(); parent; parent = parent->flat_tree_parent()) {
        if (auto const* html_element = as_if<HTML::HTMLElement>(*parent))
            return html_element->is_inert();
        // NB: A node connected to a document blocked by a modal dialog is inert, whether or not an HTML element is above
        //     it, as in a document whose document element is an svg element.
        if (auto const* document = as_if<Document>(*parent))
            return HTML::HTMLElement::blocking_modal_dialog(*document);
    }

    // NB: The flat tree of a slottable that no slot shows ends short of the document, which a modal dialog still blocks.
    return parent() && is_connected() && HTML::HTMLElement::blocking_modal_dialog(document());
}

// https://dom.spec.whatwg.org/#in-a-document-tree
bool Node::in_a_document_tree() const
{
    // An element is in a document tree if its root is a document.
    return root().is_document();
}

Utf16String Node::debug_description() const
{
    Utf16StringBuilder builder;
    builder.append(node_name().to_ascii_lowercase());
    if (is_element()) {
        auto const& element = static_cast<DOM::Element const&>(*this);
        if (element.id().has_value())
            builder.appendff("#{}", element.id().value());
        for (auto const& class_name : element.class_names())
            builder.appendff(".{}", class_name);
    }
    return builder.to_string();
}

// https://dom.spec.whatwg.org/#concept-node-length
size_t Node::length() const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/node.rs.
    return RustFFI::rust_dom_node_length(this);
}

Layout::Node const* Node::layout_node(Layout::BegunRead const& read) const
{
    auto const* layout_node = unsafe_layout_node(read);
    // Where only the render state knows whether layout is up to date, asking would make every read of a layout node
    // wait for it, so only layout the host knows is stale is caught here. Each way the host knows it has an assertion
    // of its own, so that a failure says which one it was.
    if (layout_node) {
        auto staleness = document().known_layout_staleness();
        VERIFY(staleness != KnownLayoutStaleness::FlownStyleUpdate);
        VERIFY(staleness != KnownLayoutStaleness::NoLayoutNodeArena);
        VERIFY(staleness != KnownLayoutStaleness::FrameInFlight);
        VERIFY(staleness != KnownLayoutStaleness::LayoutOutOfDate);
        VERIFY(staleness != KnownLayoutStaleness::LayoutTreeNeedsBuild);
    }
    return layout_node;
}

Layout::Node* Node::layout_node(Layout::BegunRead const& read)
{
    return const_cast<Layout::Node*>(static_cast<Node const*>(this)->layout_node(read));
}

// A node's layout node is the one the arena has bound to its StyleNodeID. The document has no StyleNodeID; it is
// bound to a viewport. Any other node without one has no layout node, which needs no question to the arena.
Layout::Node const* Node::unsafe_layout_node(Layout::BegunRead const& read) const
{
    auto* arena = m_core.document->layout_node_arena_if_created();
    if (!arena)
        return nullptr;
    return NodeIdentity::of(*this).bound_layout_node(read, *arena);
}

void Node::set_needs_repaint(InvalidateDisplayList should_invalidate_display_list)
{
    mark_box(Painting::repaint_marks(should_invalidate_display_list));
}

void Node::mark_box(Layout::RustFFI::FfiBoxMarks marks)
{
    auto& document = this->document();
    // A node the style mirror has not named, or one of a document with no boxes, has no box to mark.
    auto identity = NodeIdentity::of(*this);
    auto* arena = document.layout_node_arena_if_created();
    if (!identity || !arena)
        return;
    // The node is marked whether or not the host knows of a box for it: a frame in flight may have built one.
    Layout::RustFFI::render_state_mark_node_box(arena->host(), identity.style_node().value(), marks);
    // The frame asked for now applies the marks, and records again what a box the host knows of paints.
    document.set_needs_repaint(Badge<Node> {}, has_layout_box() ? Painting::display_list_invalidation_of(marks) : InvalidateDisplayList::No);
}

// The facts are published under the node's identity in the style mirror, for the rows the build has yet to stamp,
// and journalled for the box the node already has. Neither half needs the node to have a box: the build reads the
// published answer for a node that gains one.
void Node::publish_dom_paint_facts()
{
    // NB: A node the style mirror has not named has nowhere to publish them, and publishes them as it arrives.
    // OPTIMIZATION: Every node but the document that has an identity has a style node, which a node that has just
    //               connected, the common case here, does not have yet.
    if (!is_document() && style_node_id() == 0)
        return;
    if (!NodeIdentity::of(*this))
        return;
    auto& document = this->document();
    auto facts = Layout::Node::dom_paint_facts_of(this);
    // A document where nothing is ever inert, editable or inside a wheel handler publishes nothing, which keeps a
    // node's arrival free there. The flag is set before the first fact is published, so a later drop back to none is
    // still published.
    if (facts == 0 && !document.may_have_dom_paint_facts())
        return;
    if (facts != 0)
        document.set_may_have_dom_paint_facts();
    auto style_node = is_document() ? document.style_node_id() : Layout::Node::style_node_of(this);
    if (style_node.value() != 0)
        CSS::StyleEngineFFI::style_engine_set_node_dom_paint_facts(document.style_computer().style_engine().host(), style_node, facts);
    Layout::RustFFI::FfiBoxMarks marks {};
    marks.has_dom_paint_facts = true;
    marks.dom_paint_facts = facts;
    mark_box(marks);
}

void Node::set_needs_layout_update(SetNeedsLayoutReason reason)
{
    dbgln_if(UPDATE_LAYOUT_DEBUG, "NEED LAYOUT {}", to_string(reason));
    Layout::RustFFI::FfiBoxMarks marks {};
    marks.layout_update = true;
    mark_box(marks);
}

// Visits the assigned nodes of a slot, if it has any. Kept out of line, so that only a slot's level of the accessibility
// tree build incurs the stack space of the copy.
template<typename Callback>
NEVER_INLINE static bool for_each_assigned_node_for_accessibility(HTML::HTMLSlotElement& slot, Callback& callback)
{
    HTML::assign_slottables_if_needed(slot);
    // NB: The walk can update layout, which can assign the slottables again, so it goes over a copy.
    GC::RootVector<GC::Ref<Node>> assigned_nodes;
    for (auto const& assigned_node : HTML::assigned_nodes_internal(slot))
        assigned_nodes.append(*assigned_node);
    for (auto assigned_node : assigned_nodes)
        callback(*assigned_node);
    return !assigned_nodes.is_empty();
}

// Visits the children an accessibility subtree is built from, those of the flat tree: A shadow host's come from its
// shadow root, and a slot's are its assigned nodes when it has any. A user agent shadow root stays out, since its host
// is exposed as the one control it draws.
template<typename Callback>
static void for_each_flat_tree_child_for_accessibility(Node& node, Callback callback)
{
    if (auto* element = as_if<Element>(node)) {
        if (auto shadow_root = element->shadow_root(); shadow_root && !shadow_root->is_user_agent_internal()) {
            shadow_root->for_each_child([&](Node& child) {
                callback(child);
                return IterationDecision::Continue;
            });
            return;
        }
        if (auto* slot = as_if<HTML::HTMLSlotElement>(*element); slot && for_each_assigned_node_for_accessibility(*slot, callback))
            return;
    }
    node.for_each_child([&](Node& child) {
        callback(child);
        return IterationDecision::Continue;
    });
}

void Node::build_accessibility_tree(AccessibilityTreeNode& parent)
{
    // NB: What the walk computes for the nodes before this one, such as roles and accessible names, can leave layout
    //     out of date, and this node's checks read it. Only layout known to be stale is updated, as asking per node
    //     must stay cheap on a large tree.
    if (document().layout_is_known_stale())
        document().update_layout(UpdateLayoutReason::InspectAccessibilityTree);

    if (is_uninteresting_whitespace_node())
        return;

    // The walk reads what renders, as its own read of the render state.
    Layout::ForcedReadScope read { document() };

    if (is_document()) {
        auto* document = static_cast<DOM::Document*>(this);
        auto* document_element = document->document_element();
        if (document_element && document_element->include_in_accessibility_tree()) {
            parent.set_value(document_element);
            for_each_flat_tree_child_for_accessibility(*document_element, [&parent](DOM::Node& child) {
                child.build_accessibility_tree(parent);
            });
        }
    } else if (is_element()) {
        auto const* element = static_cast<DOM::Element const*>(this);

        if (is<HTML::HTMLScriptElement>(element) || is<HTML::HTMLStyleElement>(element))
            return;

        // A display:contents element generates no layout node of its own, but its children are still rendered. So the
        // absence of a layout node must not exclude it: it is included under the usual rules, and when it isn't (for
        // a presentational role, e.g.), its children get flattened into its parent below.
        auto is_display_contents = element->has_display_contents();
        auto const* inherited_values = element->style_inherited_set_values();
        auto is_visibility_hidden = inherited_values
            && CSS::visibility_from_inherited_bits(inherited_values->bits) != CSS::Visibility::Visible;

        if (element->include_in_accessibility_tree()) {
            auto current_node = AccessibilityTreeNode::create(this);
            parent.append_child(current_node.ptr());

            // HTMLSelectElement renders its options inside a shadow-DOM popup; the option elements themselves have no
            // layout_node when the popup is closed — so the usual exclude-from-accessibility check (which bails for
            // elements without a layout_node) would skip them. Therefore, we visit the select's children directly here,
            // applying only the exclusions that don't depend on layout. And we walk the children rather than calling
            // list_of_options(), which would flatten the options and lose the grouping an optgroup carries.
            if (is<HTML::HTMLSelectElement>(*element)) {
                auto is_excluded = [](DOM::Element const& child) {
                    return child.is_aria_hidden() || child.has_attribute(HTML::AttributeNames::hidden);
                };
                auto append_option = [&](HTML::HTMLOptionElement& option, AccessibilityTreeNode& into) {
                    if (!is_excluded(option))
                        into.append_child(AccessibilityTreeNode::create(&option).ptr());
                };

                for_each_child([&](DOM::Node& child) {
                    if (auto* option = as_if<HTML::HTMLOptionElement>(child)) {
                        append_option(*option, *current_node);
                    } else if (auto* group = as_if<HTML::HTMLOptGroupElement>(child)) {
                        if (is_excluded(*group))
                            return IterationDecision::Continue;
                        auto group_node = AccessibilityTreeNode::create(group);
                        current_node->append_child(group_node.ptr());
                        group->for_each_child([&](DOM::Node& group_child) {
                            if (auto* option = as_if<HTML::HTMLOptionElement>(group_child))
                                append_option(*option, *group_node);
                            return IterationDecision::Continue;
                        });
                    }
                    return IterationDecision::Continue;
                });
            } else {
                for_each_flat_tree_child_for_accessibility(*this, [&current_node](DOM::Node& child) {
                    child.build_accessibility_tree(*current_node);
                });
            }
        } else if ((!element->layout_node(read) && !is_display_contents) || element->is_aria_hidden()) {
            // https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
            // The following elements are not exposed via the accessibility API and user agents MUST NOT include them
            // in the accessibility tree: Elements, including their descendent elements, that have host language
            // semantics specifying that the element is not displayed, such as CSS display:none, visibility:hidden, or
            // the HTML hidden attribute.
            return;
        } else {
            // An excluded element's children are flattened into its parent, each under its own checks.
            //
            // AD-HOC: The tree-exclusion text above lists visibility:hidden with display:none, descendants
            // included. But visibility is inherited, and a descendant that sets it back to visible renders — so a
            // visibility:hidden element is excluded on its own account (Element::exclude_from_accessibility_tree())
            // while each element child gets its own check here; only its text children, which can't override it,
            // stay out. Gecko (nsAccessibilityService::CreateAccessible creates no accessible for an invisible
            // frame but doesn't mark the subtree hidden), WebKit (AccessibilityObject::defaultObjectInclusion
            // ignores the hidden object, and its ancestor walk checks display:none only, since visibility:visible
            // cancels out visibility:hidden) and Blink (AXObject::ComputeIsHiddenViaStyle judges each object by its
            // own style, with static text taking its parent's answer) all expose such a descendant.
            for_each_flat_tree_child_for_accessibility(*this, [&parent, is_visibility_hidden](DOM::Node& child) {
                if (is_visibility_hidden && !child.is_element())
                    return;
                child.build_accessibility_tree(parent);
            });
        }
    } else if (is_text()) {
        // Whitespace that renders nothing (a line's leading or trailing whitespace, the indentation between block
        // children, e.g.) has nothing to expose, so it stays out, as in Gecko (nsAccessibilityService::CreateAccessible
        // creates no accessible for a text frame with no rendered text), Blink (IsLayoutTextRelevantForAccessibility
        // drops collapsible whitespace that separates nothing) and WebKit (AccessibilityRenderObject::computeIsIgnored
        // ignores a RenderText without rendered text — and every whitespace-only one besides). Whitespace that does
        // render, the space between two inline siblings, stays: Gecko and Blink expose it, and it's what keeps the
        // siblings' text apart in an AT's text view.
        if (static_cast<Text const&>(*this).data().is_ascii_whitespace()) {
            auto const* layout_node = unsafe_layout_node(read);
            if (!layout_node || !Layout::RustFFI::render_state_text_has_rendered_text(layout_node->document_host(), Layout::Node::slot_id(layout_node)))
                return;
        }
        parent.append_child(AccessibilityTreeNode::create(this).ptr());
        if (has_child_nodes()) {
            for_each_child([&parent](DOM::Node& child) {
                child.build_accessibility_tree(parent);
                return IterationDecision::Continue;
            });
        }
    }
}

// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_te
static void for_each_ascii_whitespace_separated_token(Utf16View input, Function<IterationDecision(Utf16View)> const& callback)
{
    size_t start = 0;
    for (size_t i = 0; i <= input.length_in_code_units(); ++i) {
        if (i != input.length_in_code_units() && !Infra::is_ascii_whitespace(input.code_unit_at(i)))
            continue;

        if (i > start && callback(input.substring_view(start, i - start)) == IterationDecision::Break)
            return;
        start = i + 1;
    }
}

// The elements that the given element's aria-labelledby or aria-describedby refers to: its attr-associated elements if
// it has the attribute, and otherwise those given by its default ARIA state and property semantics.
static Optional<GC::RootVector<GC::Ref<Element>>> elements_referenced_for_name_or_description(Element const& element, Utf16FlyString const& attribute, Optional<Vector<GC::Weak<Element>> const&> explicitly_set_elements)
{
    if (element.has_attribute(attribute))
        return element.get_the_attribute_associated_elements(attribute, explicitly_set_elements);
    if (auto const* html_element = as_if<HTML::HTMLElement>(element))
        return html_element->default_aria_state_or_property_elements(attribute);
    return {};
}

// NB: What the hooks of the accessible name and description computation read, see accessible_name_step().
struct AccessibleNameContext {
    Layout::BegunRead const& read;
    GC::Ref<Document const> document;
};

// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_name
// NB: libweb_rust runs the computation, see Rust/src/html/accessible_name.rs.
ErrorOr<Utf16String> Node::accessible_name(Document const& document, ShouldComputeRole should_compute_role, bool* used_title) const
{
    Layout::ForcedReadScope read { document };
    AccessibleNameContext context { read, document };
    return Utf16String::adopt_raw(RustFFI::rust_html_accessible_name(this, &context, should_compute_role == ShouldComputeRole::Yes, used_title));
}

// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_description
// NB: libweb_rust runs the computation, see Rust/src/html/accessible_name.rs.
ErrorOr<Utf16String> Node::accessible_description(Document const& document, bool name_used_title) const
{
    Layout::ForcedReadScope read { document };
    AccessibleNameContext context { read, document };
    return Utf16String::adopt_raw(RustFFI::rust_html_accessible_description(this, &context, name_used_title));
}

Optional<Utf16View> Node::first_valid_id(Utf16View value, Document const& document)
{
    Optional<Utf16View> first_id;
    for_each_ascii_whitespace_separated_token(value, [&](auto id) {
        if (document.get_element_by_id(id)) {
            first_id = id;
            return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    });
    if (first_id.has_value())
        return first_id;
    return {};
}

bool Node::has_inclusive_ancestor_with_display_none_ignoring_animations() const
{
    // NB: Only each ancestor's display matters here, so read it out of the record's box group
    //     payload instead of materializing a full style record view.
    // NB: A slottable is below the slot it is assigned to, which is not among its ancestors in the DOM.
    for (auto const* ancestor = this; ancestor;) {
        auto const* ancestor_element = as_if<Element>(ancestor);
        if (!ancestor_element) {
            ancestor = ancestor->parent_or_shadow_host();
            continue;
        }
        if (ancestor_element->installed_style().display_is_none_ignoring_animations())
            return true;
        // NB: A child of a shadow host that no slot takes is not in the flat tree, so it generates no box, as if it
        //     were below a display:none element.
        if (auto parent = ancestor_element->parent_element(); parent && parent->shadow_root() && !ancestor_element->has_assigned_slot())
            return true;
        ancestor = ancestor_element->element_to_inherit_style_from({}).ptr();
    }
    return false;
}

GC::Ptr<ShadowRoot> Node::containing_shadow_root()
{
    // NB: libweb_rust finds it, see Rust/src/dom/queries.rs.
    return static_cast<ShadowRoot*>(const_cast<Node*>(RustFFI::rust_dom_containing_shadow_root(this)));
}

// NB: The callbacks take nodes as GC::Ref<Node> and GC::Ptr<Node>, which libweb_rust passes as pointers.
static_assert(IsTriviallyCopyable<GC::Ref<Node>> && sizeof(GC::Ref<Node>) == sizeof(void*));
static_assert(IsTriviallyCopyable<GC::Ptr<Node>> && sizeof(GC::Ptr<Node>) == sizeof(void*));

// The callbacks through which libweb_rust's DOM algorithms (see Rust/src/dom/hooks.rs) run the virtual hooks of nodes
// and the steps whose state C++ keeps.
extern "C" {
// Defined in Bindings/Rust/src/dom/mutation_observer.rs.
void web_mutation_observer_enqueue_records(size_t type, void* target, RustFFI::MutationRecordFacts const*, void* added_nodes, void* removed_nodes, void* previous_sibling, void* next_sibling, ReadonlySpan<RustFFI::InterestedObserver> interested_observers);
void web_mutation_observer_append_to_transient_node_set(MutationObserver* observer, void* node);
}

// NB: Only the focused select takes typed keys, so one type-ahead search serves every select, rather than each select
//     holding one of its own.
struct TypeAheadSearch {
    UniqueNodeID select;
    HTML::SelectTypeAhead search;
};

static TypeAheadSearch& type_ahead_search()
{
    static NeverDestroyed<TypeAheadSearch> search;
    return *search;
}

class RustDOMHooks {
public:
    // https://dom.spec.whatwg.org/#concept-node-insert
    // NB: The parser's insertions leave this out, see RustFFI::InsertionKind::Parser.
    static void begin_insertion(Node* parent, Node* node)
    {
        auto& document = parent->document();

        // OPTIMIZATION: Geometry reads defer replayable selector facts, but a tree mutation changes
        //               authoritative relationships. Consume that style-change boundary while the old
        //               tree is still intact.
        document.flush_deferred_style_change_event();
        if (node && &node->document() != &document)
            node->document().flush_deferred_style_change_event();
    }

    // https://dom.spec.whatwg.org/#concept-node-insert
    // NB: Only the DOM's insertions into a connected parent call this, once for all of the subtrees they insert, see
    //     Rust/src/dom/insert.rs. The scope lives in this frame, and serves the insertion steps of each subtree as
    //     inserted_into_connected_children() runs them.
    static void with_subtree_insertion_scope(Node* parent, void* context, void (*steps)(void* context, void* scope, bool content_blocker_has_cosmetic_rules))
    {
        SubtreeInsertionScope subtree_insertion_scope { *parent };

        // NB: libweb_rust leaves out the insertion steps of plain HTML elements in each subtree where they have
        //     nothing to do, see connecting_element_insertion_steps_do_nothing() in Rust/src/dom/steps.rs. Whether
        //     those of an element with classes do depends on the content blocker, which is read once for all of the
        //     subtrees, as the walk over each subtree reads it once for all of its elements.
        auto content_blocker_has_cosmetic_rules = ContentBlocker::the().has_cosmetic_rules();

        steps(context, &subtree_insertion_scope, content_blocker_has_cosmetic_rules);
    }

    // https://dom.spec.whatwg.org/#concept-node-insert
    // NB: Only the DOM's insertions into a connected parent call this, inside the scope that
    //     with_subtree_insertion_scope() opened, see Rust/src/dom/insert.rs.
    static void inserted_into_connected_children(void* scope, bool content_blocker_has_cosmetic_rules, Node* parent, Node* node, bool* any_node_has_post_connection_steps)
    {
        // NB: libweb_rust can leave the nodes below node with the root they had until the walk of step 7 below gives
        //     them theirs, see subtree_roots_for_insertion() in Rust/src/dom/insert.rs. The steps before the walk read
        //     none of their roots, except where the walk up from a focused area that is not connected may pass through
        //     them, and where recording the arrival flushes a style change event a geometry read deferred, which
        //     updates the style of the document. The nodes take their root before either.
        auto& document = parent->document();
        if (auto focused_area = document.focused_area(); focused_area && !focused_area->is_connected())
            RustFFI::rust_dom_settle_subtree_roots(node);

        // And a subtree holding the focused or hovered node brings `:focus-within` and `:hover` to
        // the chain it lands under.
        CSS::Invalidation::invalidate_style_after_subtree_connecting(*node);

        if (auto* style_computer = document.style_computer_if_created(); style_computer && style_computer->style_engine().may_have_deferred_geometry_transaction())
            RustFFI::rust_dom_settle_subtree_roots(node);

        CSS::record_subtree_connecting(*node);

        // NB: The page hears of the change from the root of the subtree alone, here rather than from its insertion
        //     steps, which libweb_rust can leave out, see Node::inserted(). Nothing the page reads changes before they
        //     would run. A node that the document does not allow as its child joins no tree.
        if (node->parent() == parent)
            document.page().keyboard_scroll_dom_tree_changed(*node);

        auto& subtree_insertion_scope = *static_cast<SubtreeInsertionScope*>(scope);
        VERIFY(&subtree_insertion_scope.parent() == parent);
        subtree_insertion_scope.enter(*node);

        // 7. For each shadow-including inclusive descendant inclusiveDescendant of node, in shadow-including tree order:
        // NB: libweb_rust leaves out the insertion steps of a plain HTML element at the root of the subtree where they
        //     have nothing to do, which they only have where its arrival was not recorded above, see Node::inserted()
        //     and connecting_element_insertion_steps_do_nothing() in Rust/src/dom/steps.rs.
        RustFFI::rust_dom_run_insertion_steps(node, content_blocker_has_cosmetic_rules, node->style_arrival_pending(), any_node_has_post_connection_steps);

        subtree_insertion_scope.leave();
    }

    // https://dom.spec.whatwg.org/#concept-node-insert
    template<RustFFI::InsertionKind kind>
    static void run_insertion_steps(Node* inclusive_descendant)
    {
        // 1. Run the insertion steps with inclusiveDescendant.
        inclusive_descendant->inserted();

        // 2. If inclusiveDescendant is not connected, then continue.
        // NB: The parser's insertions leave out the custom element steps below, see RustFFI::InsertionKind::Parser.
        if (kind == RustFFI::InsertionKind::Parser || !inclusive_descendant->is_connected())
            return;

        // 3. If inclusiveDescendant is an element and inclusiveDescendant’s custom element registry is non-null:
        // INTEROP: Already-custom elements still receive connectedCallback after adoption into a document with
        //          no registry, as in Chromium and Firefox. Their definition supplies the callback independently of
        //          the registry available to upgrade new elements.
        if (auto* element = as_if<Element>(*inclusive_descendant)) {
            // OPTIMIZATION: An uncustomized element is not custom and tries no upgrade, and the registry of an element
            //               that uses its document's effective global custom element registry is not scoped, so such
            //               an element, which most are, has nothing to do here, and its registry is not looked up.
            //               connecting_element_insertion_steps_do_nothing() in Rust/src/dom/steps.rs relies on this.
            auto uses_document_global_registry = element->has_element_core_flag(RustFFI::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY);
            if (uses_document_global_registry && element->custom_element_state() == CustomElementState::Uncustomized)
                return;

            auto registry = element->custom_element_registry();
            // 1. If inclusiveDescendant’s custom element registry’s is scoped is true, then append
            //    inclusiveDescendant’s node document to inclusiveDescendant’s custom element registry’s scoped
            //    document set.
            // OPTIMIZATION: The registry of an element that uses its document's effective global custom element
            //               registry is a global custom element registry, which is not scoped, so it is not asked.
            if (registry && !uses_document_global_registry && registry->is_scoped())
                registry->append_scoped_document(element->document());

            // 2. If inclusiveDescendant is custom, then enqueue a custom element callback reaction with
            //    inclusiveDescendant, callback name "connectedCallback", and « ».
            if (element->is_custom())
                element->enqueue_a_custom_element_callback_reaction(HTML::CustomElementReactionNames::connectedCallback);

            // 3. Otherwise, try to upgrade inclusiveDescendant.
            else if (registry) {
                element->try_to_upgrade();
            }
        }
        // 4. Otherwise, if inclusiveDescendant is a shadow root, inclusiveDescendant’s custom element registry is
        //    non-null, and inclusiveDescendant’s custom element registry’s is scoped is true, then append
        //    inclusiveDescendant’s node document to inclusiveDescendant’s custom element registry’s scoped
        //    document set.
        else if (auto* shadow_root = as_if<ShadowRoot>(*inclusive_descendant);
            shadow_root && shadow_root->custom_element_registry() && shadow_root->custom_element_registry()->is_scoped()) {

            shadow_root->custom_element_registry()->append_scoped_document(shadow_root->document());
        }
    }

    // https://dom.spec.whatwg.org/#concept-node-insert
    template<RustFFI::InsertionKind kind>
    static void end_insertion(Node* parent, Node* node, ReadonlySpan<GC::Ref<Node>> nodes)
    {
        // NB: libweb_rust queues the tree mutation record of step 8 before this, see Rust/src/dom/insert.rs.

        // 9. Run the children changed steps for parent.
        Node::ChildrenChangedMetadata metadata { Node::ChildrenChangedMetadata::Type::Inserted, *node };
        parent->children_changed(metadata);

        // NB: The parser inserts into a tree the layout tree does not hold yet, see RustFFI::InsertionKind::Parser.
        if constexpr (kind == RustFFI::InsertionKind::Parser)
            return;

        // NB: The marks are set before the post-connection steps, since those can run script that reads layout
        //     geometry and must find the inserted nodes waiting for their boxes.
        auto is_boxless_style_element = (parent->is_html_style_element() || parent->is_svg_style_element()) && !parent->may_have_layout_box();
        if (parent->is_connected() && !is_boxless_style_element) {
            // NB: Called during DOM insertion, layout is not up to date. The element's installed style is read.
            auto is_display_contents = [&] {
                auto* element = as_if<Element>(*parent);
                return element && element->has_style() && CSS::display_from_ffi_display(element->style_group<CSS::ComputedValues::BoxValues>()->display).is_contents();
            };
            if (parent->parent_element() && is_display_contents())
                parent->parent_element()->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeInsertBeforeWithDisplayContents);
            parent->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeInsertBefore);
            for (auto& inserted_node : nodes) {
                inserted_node->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::NodeInsertBefore);
            }
        }
    }

    // https://dom.spec.whatwg.org/#concept-node-insert
    static void run_post_connection_steps(ReadonlySpan<GC::Ref<Node>> nodes)
    {
        // NB: libweb_rust collected staticNodeList, of the nodes whose class has post-connection steps, in memory the
        //     heap does not scan, see Rust/src/dom/insert.rs.
        GC::RootVector<GC::Ref<Node>, 1> static_node_list;
        static_node_list.ensure_capacity(nodes.size());
        for (auto node : nodes)
            static_node_list.unchecked_append(node);

        // 12. For each node of staticNodeList: if node is connected, then run the post-connection steps with node.
        for (auto& node : static_node_list) {
            if (node->is_connected())
                node->post_connection();
        }
    }

    static void schedule_list_item_renumbering_for_list_owner(Node* element)
    {
        as<Element>(*element).schedule_list_item_renumber_for_list_owner();
    }

    // NB: The parser's insertions leave the list numbering alone, see RustFFI::InsertionKind::Parser.
    static void schedule_list_item_renumbering(ReadonlySpan<GC::Ref<Node>> nodes)
    {
        // AD-HOC: An inserted list item can renumber the list-item counter for its list owner's whole list.
        //         Appending to a forward counter does not change any existing counter value.
        for (auto& inserted_node : nodes) {
            if (inserted_node->is_html_li_element()) {
                auto& list_item = static_cast<Element&>(*inserted_node);
                if (!final_direct_list_item_does_not_renumber_existing_content(list_item))
                    list_item.schedule_list_item_renumber_for_list_owner();
                break;
            }
        }
    }

    // https://dom.spec.whatwg.org/#concept-node-remove
    static RustFFI::ChildrenRemoval begin_removing_all_children(Node* parent)
    {
        parent->document().flush_deferred_style_change_event();

        RustFFI::ChildrenRemoval children_removal {};
        children_removal.a_child_holds_a_propagating_state_source = CSS::Invalidation::descendants_hold_a_propagating_state_source(*parent);
        return children_removal;
    }

    // NB: The pointer may have been over a removed node.
    static void tell_event_handler_of_removal(Node& parent)
    {
        auto const* shadow_root = as_if<ShadowRoot>(parent);
        if (!(shadow_root && shadow_root->host() ? shadow_root->host()->is_connected() : parent.is_connected()))
            return;
        if (auto navigable = parent.document().navigable())
            navigable->event_handler().did_remove_nodes_from(parent);
    }

    // https://dom.spec.whatwg.org/#concept-node-remove
    static void end_removing_all_children(Node* parent)
    {
        tell_event_handler_of_removal(*parent);

        // 17. Run the children changed steps for parent.
        Node::ChildrenChangedMetadata metadata { Node::ChildrenChangedMetadata::Type::AllChildrenRemoved, *parent };
        parent->children_changed(metadata);
    }

    // https://dom.spec.whatwg.org/#concept-node-remove
    static RustFFI::RemovalFacts prepare_removal(Node* node, Node* parent, RustFFI::ChildrenRemoval* children_removal)
    {
        auto& document = node->document();

        // NB: The removal of all children did this for each of them, see begin_removing_all_children().
        if (!children_removal)
            document.flush_deferred_style_change_event();
        RustFFI::RemovalFacts facts {};
        facts.was_connected = node->is_connected();
        facts.was_tracked_by_style_engine = node->is_tracked_by_style_engine();
        if (facts.was_connected)
            document.page().keyboard_scroll_dom_tree_changed(*node);

        if (!children_removal) {
            node->schedule_list_item_renumber_for_removal();
            facts.holds_a_propagating_state_source = CSS::Invalidation::holds_a_propagating_state_source(*node);
        } else {
            // NB: Every child has the same list owner, so the first child that renumbers it answers for all of them.
            //     The children of a shadow host are in the lists of the slots they are assigned to, which can differ.
            if (!children_removal->list_owner_renumber_scheduled) {
                auto renumbered = node->schedule_list_item_renumber_for_removal();
                auto* parent_element = as_if<Element>(parent);
                children_removal->list_owner_renumber_scheduled = renumbered && !(parent_element && parent_element->is_shadow_host());
            }
            facts.holds_a_propagating_state_source = children_removal->a_child_holds_a_propagating_state_source && CSS::Invalidation::holds_a_propagating_state_source(*node);
        }

        // NB: Where all children are removed, a child's turn can report the removal of a run of children from it on,
        //     see report_removal_of_children(). No script runs before the removing steps of the last child of the run.
        if (children_removal && children_removal->children_already_reported == 0 && facts.was_tracked_by_style_engine && removal_of_all_children_can_be_reported_at_once(*parent))
            children_removal->children_already_reported = report_removal_of_children(*parent);
        if (children_removal && children_removal->children_already_reported > 0) {
            --children_removal->children_already_reported;
        } else if (facts.was_tracked_by_style_engine) {
            // Layout goes first, while the removed nodes still have the StyleNodeIDs the style engine retires.
            node->update_layout_tree_for_removal(*parent);
            node->report_removal_to_style_engine(*parent);
        }

        return facts;
    }

    // https://dom.spec.whatwg.org/#concept-node-remove
    static void after_removal_unlink(Node* node, Node* parent, Node* old_assigned_slot, RustFFI::RemovalFacts facts)
    {
        // NB: libweb_rust has run steps 8 to 10 before this, see Rust/src/dom/remove.rs.
        auto old_flat_tree_parent = old_flat_tree_parent_for_focus_within(*node, *parent, old_assigned_slot);

        if (!facts.was_connected)
            pin_bound_box_style_records_for_detachment(*node);

        // NB: A subtree holding the focused or hovered node takes :focus-within and :hover out of its old ancestor
        //     chain. Republish that chain before the removing steps clear the focused area.
        if (facts.holds_a_propagating_state_source)
            CSS::Invalidation::invalidate_style_after_subtree_holding_a_state_source_left(*node, old_flat_tree_parent);
    }

    // https://dom.spec.whatwg.org/#concept-node-remove
    static void finish_removal(Node* node, Node* parent, Node* old_previous_sibling)
    {
        // NB: libweb_rust runs steps 15 and 16 before this, see Rust/src/dom/remove.rs.
        tell_event_handler_of_removal(*parent);

        // 17. Run the children changed steps for parent.
        Node::ChildrenChangedMetadata metadata { Node::ChildrenChangedMetadata::Type::Removal, *node, old_previous_sibling };
        parent->children_changed(metadata);
    }

    static void run_removing_steps(Node* node, Node::IsSubtreeRoot is_subtree_root, Node* parent, Node* parent_root, bool was_tracked_by_style_engine, bool is_parent_connected)
    {
        auto* element = as_if<Element>(*node);
        // OPTIMIZATION: An element whose animations were never created has none to cancel.
        if (element && was_tracked_by_style_engine && element->element_animations_if_created())
            element->cancel_css_animations_and_transitions();
        node->removed_from(is_subtree_root, parent, *parent_root);
        // NB: For the root of the removed subtree, isParentConnected is read after its removing steps.
        if (is_subtree_root == Node::IsSubtreeRoot::Yes)
            is_parent_connected = parent->is_connected();
        if (element && element->is_custom() && is_parent_connected)
            element->enqueue_a_custom_element_callback_reaction(HTML::CustomElementReactionNames::disconnectedCallback);
    }

    // https://dom.spec.whatwg.org/#concept-node-adopt
    static void adopt_from_other_document(Node* node, Node* old_document, Node* document)
    {
        as<Document>(*document).adopt_node_from_other_document(*node, as<Document>(*old_document));
    }

    // https://dom.spec.whatwg.org/#move
    static void begin_move(MoveScope* scope, Node* node, Node* old_parent, Node* old_parent_root, Node* new_parent)
    {
        node->begin_move(*scope, *old_parent, *old_parent_root, *new_parent);
    }

    // https://dom.spec.whatwg.org/#move
    // https://dom.spec.whatwg.org/#move
    static void after_move_link(MoveScope* scope, Node* node, Node* old_parent, Node* old_parent_root, Node* new_parent)
    {
        node->after_move_link(*scope, *old_parent, *old_parent_root, *new_parent);
    }

    // https://dom.spec.whatwg.org/#move
    static void run_moving_steps(Node* inclusive_descendant, Node::IsSubtreeRoot is_subtree_root, Node* old_parent, Node* new_parent)
    {
        // 2. If inclusiveDescendant is custom and newParent is connected, then enqueue a custom element callback
        //    reaction with inclusiveDescendant, callback name "connectedMoveCallback", and « ».
        if (auto* element = as_if<Element>(*inclusive_descendant); element && element->is_custom() && new_parent->is_connected())
            element->enqueue_a_custom_element_callback_reaction(HTML::CustomElementReactionNames::connectedMoveCallback);

        // 3. Run the moving steps with inclusiveDescendant, isSubtreeRoot, and oldParent.
        inclusive_descendant->moved_from(is_subtree_root, old_parent);
    }

    // https://dom.spec.whatwg.org/#move
    static void end_move(MoveScope* scope, Node* node, Node* old_parent, Node* new_parent, Node* old_previous_sibling)
    {
        node->end_move(*scope, *old_parent, *new_parent, old_previous_sibling);
    }

    // https://dom.spec.whatwg.org/#clone-a-single-node
    static bool clone_single_node(RustFFI::HookException* exception, Node* document, Node* node, HTML::CustomElementRegistry* fallback_registry, bool subtree, GC::Ptr<Node>* copy)
    {
        auto result = node->clone_single_node(as<Document>(*document), fallback_registry);
        if (result.is_error()) {
            store_hook_exception(*exception, result.release_error());
            return false;
        }
        *copy = result.value();
        if (node->is_element())
            return true;

        // https://dom.spec.whatwg.org/#concept-node-clone
        // 3. Run any cloning steps defined for node in other applicable specifications and pass node, copy, and subtree
        //    as parameters.
        if (auto cloned = node->cloned(**copy, subtree); cloned.is_error()) {
            store_hook_exception(*exception, cloned.release_error());
            return false;
        }
        return true;
    }

    static bool run_element_cloning_steps(RustFFI::HookException* exception, Node* node, Node* copy, bool subtree)
    {
        // https://dom.spec.whatwg.org/#clone-a-single-node
        // INTEROP: The copy takes the inline style declarations of node instead of having Content Security Policy
        //          check the style attribute it was given again, so that styles set through CSSOM survive cloning.
        static_cast<Element&>(*copy).clone_inline_style_from(static_cast<Element const&>(*node));

        // https://dom.spec.whatwg.org/#concept-node-clone
        // 3. Run any cloning steps defined for node in other applicable specifications and pass node, copy, and subtree
        //    as parameters.
        if (auto cloned = node->cloned(*copy, subtree); cloned.is_error()) {
            store_hook_exception(*exception, cloned.release_error());
            return false;
        }
        return true;
    }

    // https://dom.spec.whatwg.org/#concept-node-clone
    static bool attach_shadow_root_copy(RustFFI::HookException* exception, Node* node, Node* copy, GC::Ptr<Node>* shadow_root_copy)
    {
        // 6. If node is an element, node is a shadow host, and node’s shadow root’s clonable is true:
        auto& node_element = static_cast<Element&>(*node);
        if (!node_element.shadow_root()->clonable())
            return true;

        // 1. Assert: copy is not a shadow host.
        auto& copy_element = as<Element>(*copy);
        VERIFY(!copy_element.is_shadow_host());

        // 2. Let shadowRootRegistry be node’s shadow root’s custom element registry.
        auto shadow_root_registry = node_element.shadow_root()->custom_element_registry();

        // 3. If shadowRootRegistry is a global custom element registry, then set shadowRootRegistry to document’s
        //    effective global custom element registry.
        // NB: The copy's node document is document.
        if (is_a_global_custom_element_registry(shadow_root_registry))
            shadow_root_registry = copy_element.document().effective_global_custom_element_registry();

        // 4. Attach a shadow root with copy, node’s shadow root’s mode, true, node’s shadow root’s serializable,
        //    node’s shadow root’s delegates focus, node’s shadow root’s slot assignment, and shadowRootRegistry.
        if (auto attached = copy_element.attach_a_shadow_root(node_element.shadow_root()->mode(), true, node_element.shadow_root()->serializable(), node_element.shadow_root()->delegates_focus(), node_element.shadow_root()->slot_assignment(), shadow_root_registry); attached.is_error()) {
            store_hook_exception(*exception, attached.release_error());
            return false;
        }

        // 5. Set copy’s shadow root’s declarative to node’s shadow root’s declarative.
        copy_element.shadow_root()->set_declarative(node_element.shadow_root()->declarative());

        // 6. Set copy’s shadow root’s keep custom element registry null to node’s shadow root’s keep custom element
        //    registry null.
        copy_element.shadow_root()->set_keep_custom_element_registry_null(node_element.shadow_root()->keep_custom_element_registry_null());

        // AD-HOC: The copy is not custom yet, so attaching its shadow root did not make it available to element
        //         internals. Other engines copy that from node's shadow root, so a cloned custom element's internals
        //         reach the shadow root it was cloned with.
        if (node_element.shadow_root()->available_to_element_internals())
            copy_element.shadow_root()->set_available_to_element_internals(true);

        // NB: libweb_rust runs step 7, see Rust/src/dom/clone.rs.
        *shadow_root_copy = copy_element.shadow_root();
        return true;
    }

    // https://dom.spec.whatwg.org/#slotable-assigned-slot
    static void assigned_slot_changed(Node* slottable, Node* old_slot, Node* new_slot)
    {
        auto* new_slot_element = static_cast<HTML::HTMLSlotElement*>(new_slot);
        if (auto* element = as_if<Element>(*slottable)) {
            SlottableMixin::set_assigned_slot(*element, new_slot_element);
            CSS::record_element_assigned_slot_changed(*element, static_cast<Element*>(old_slot));
            HTML::HTMLElement::update_inertness_after_assigned_slot_change(*element, old_slot, new_slot);
        } else {
            SlottableMixin::set_assigned_slot(*slottable, new_slot_element);
            HTML::HTMLElement::update_inertness_after_assigned_slot_change(*slottable, old_slot, new_slot);
        }

        // The roles in the slottable's subtree can take their context from the elements around its slot, so they go
        // as they would for a role change on it. And so do the names of the elements around the slot it left.
        auto& document = slottable->document();
        if (document.page().accessibility_interested()) {
            document.invalidate_cached_accessibility_data(*slottable, ARIA::AttributeNames::role);
            if (old_slot)
                document.invalidate_cached_accessibility_data(*old_slot);
        }
    }

    static void slot_changed(Node* slot, u8 steps)
    {
        auto& slot_element = static_cast<HTML::HTMLSlotElement&>(*slot);

        // https://dom.spec.whatwg.org/#signal-a-slot-change
        if (steps & RustFFI::SLOT_CHANGE_SIGNAL) {
            // 1. Append slot to slot's relevant agent's signal slots.
            // NB: signal_slots is supposed to be a set, so ensure the slot is not already there.
            auto& signal_slots = HTML::relevant_similar_origin_window_agent(slot_element).signal_slots;
            if (!signal_slots.contains_slow(GC::Ref { slot_element }))
                signal_slots.append(slot_element);

            // 2. Queue a mutation observer microtask.
            queue_mutation_observer_microtask(HTML::relevant_similar_origin_window_agent(slot_element));
        }

        // AD-HOC: The style engine is told the whole ordered list of the slot's assigned nodes.
        if (steps & RustFFI::SLOT_CHANGE_RECORD_ASSIGNED_NODES)
            CSS::record_slot_assignment_changed(slot_element);

        if (steps & RustFFI::SLOT_CHANGE_INVALIDATE) {
            slot_element.set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::SlotAssignmentChange);
            CSS::Invalidation::invalidate_style_after_slot_assignment_change(slot_element);
        }

        // AD-HOC: The accessibility tree follows the flat tree, which a slot change can change with no DOM mutation (a
        //         manual assignment, e.g.). So ask the client to rebuild the tree, as mutation_side_effects() does.
        if (auto& page = slot_element.document().page(); (steps & RustFFI::SLOT_CHANGE_INVALIDATE) && page.accessibility_interested()) {
            slot_element.document().invalidate_cached_accessibility_data(slot_element);
            page.client().page_did_change_accessibility_tree();
        }
    }

    static void shadow_root_needs_slot_assignment(Node* shadow_root)
    {
        static_cast<ShadowRoot&>(*shadow_root).did_start_needing_slot_assignment();
    }

    // https://dom.spec.whatwg.org/#live-range-pre-remove-steps
    static void live_range_boundary_points_set(Node* document)
    {
        as<Document>(*document).live_range_boundary_points_set();
    }

    // https://dom.spec.whatwg.org/#concept-collection
    static Node* collection_named_item(Bindings::GCAllocatedWrappable const* collection, size_t key)
    {
        return static_cast<HTMLCollection const*>(collection)->named_item(Utf16String::from_raw(key));
    }

    static bool collection_filter_matches(Bindings::GCAllocatedWrappable const* collection, Node* node)
    {
        // NB: Every HTMLCollection and LiveNodeList keeps its core at the same offset into its cell.
        auto const& core = *reinterpret_cast<RustFFI::CollectionCore const*>(reinterpret_cast<u8 const*>(collection) + RustFFI::COLLECTION_CORE_OFFSET);
        if (core.flags & RustFFI::COLLECTION_OF_NODES)
            return static_cast<LiveNodeList const*>(collection)->node_matches_filter(*node);
        return static_cast<HTMLCollection const*>(collection)->element_matches_filter(static_cast<Element const&>(*node));
    }

    static void ensure_rare_data(Node* node)
    {
        (void)node->ensure_rare_data();
    }

    static Bindings::GCAllocatedWrappable* create_collection(Node* root, RustFFI::CollectionScope scope, RustFFI::CollectionFilter filter)
    {
        auto attribute_invalidation_type = [&] {
            switch (filter) {
            case RustFFI::CollectionFilter::ListedElements:
                return HTMLCollection::AttributeInvalidationType::FormControls;
            case RustFFI::CollectionFilter::NamedAnchorElements:
                return HTMLCollection::AttributeInvalidationType::Name;
            case RustFFI::CollectionFilter::LinkElements:
                return HTMLCollection::AttributeInvalidationType::Href;
            default:
                return HTMLCollection::AttributeInvalidationType::None;
            }
        }();
        if (filter == RustFFI::CollectionFilter::SelectOptions)
            return HTML::HTMLOptionsCollection::create(as<HTML::HTMLSelectElement>(*root)).ptr();
        auto collection = HTMLCollection::create(as<ParentNode>(*root), static_cast<HTMLCollection::Scope>(to_underlying(scope)), HTMLCollection::BuiltinFilter { .filter = filter }, attribute_invalidation_type);
        return collection.ptr();
    }

    // https://dom.spec.whatwg.org/#concept-attach-a-shadow-root
    static bool custom_element_definition_disables_shadow(Node* node)
    {
        auto& element = static_cast<Element&>(*node);

        // 3. If element’s local name is a valid custom element name, or element’s is value is not null:
        if (!HTML::is_valid_custom_element_name(element.local_name()) && !element.is_value().has_value())
            return false;

        // 1. Let definition be the result of looking up a custom element definition given element’s custom element
        //    registry, its namespace, its local name, and its is value.
        auto definition = HTML::look_up_a_custom_element_definition(element.custom_element_registry(), element.namespace_uri(), element.local_name(), element.is_value());

        // 2. If definition is non-null and definition’s disable shadow is true, then throw a "NotSupportedError"
        //    DOMException.
        return definition && definition->disable_shadow();
    }

    static void style_engine_staged_first_input(Node* document)
    {
        static_cast<Document&>(*document).style_computer().style_engine().note_staged_first_input();
    }

    static void construct_shadow_root(Node* shadow_root)
    {
        (void)GC::CellConstructionHook<ShadowRoot>::construct_payload(*shadow_root);
    }

    static Utf16FlyString const& mutation_record_type(RustFFI::MutationRecordType type)
    {
        switch (type) {
        case RustFFI::MutationRecordType::ChildList:
            return MutationType::childList;
        case RustFFI::MutationRecordType::Attributes:
            return MutationType::attributes;
        case RustFFI::MutationRecordType::CharacterData:
            return MutationType::characterData;
        }
        VERIFY_NOT_REACHED();
    }

    static Optional<Utf16FlyString> optional_fly_string(FlatPtr raw)
    {
        if (!raw)
            return {};
        return Utf16FlyString::from_raw(raw);
    }

    // https://dom.spec.whatwg.org/#queue-a-mutation-record
    static void mutation_side_effects(Node* target, RustFFI::MutationRecordFacts const* facts, ReadonlySpan<GC::Ref<Node>> added_nodes, ReadonlySpan<GC::Ref<Node>> removed_nodes, Node* previous_sibling, Node* next_sibling)
    {
        auto& document = target->document();
        auto& page = document.page();
        auto const& type = mutation_record_type(facts->record_type);
        auto attribute_name = optional_fly_string(facts->name);

        // AD-HOC: A DOM mutation can change the accessibility tree, so ask the client to schedule a rebuild whenever an
        //         assistive technology is consuming it. This is independent of DevTools' mutation listener and of
        //         whether any MutationObserver is registered.
        if (page.accessibility_interested()) {
            document.invalidate_cached_accessibility_data(*target, attribute_name, added_nodes, removed_nodes);
            page.client().page_did_change_accessibility_tree();
        }

        // AD-HOC: A translated document translates the text the page adds or changes, which it learns of here, whether
        //         or not any MutationObserver is registered.
        if (auto* translator = document.document_translator_if_exists()) {
            Optional<Utf16String> old_value;
            if (!facts->old_value_is_null)
                old_value = Utf16String::from_raw(facts->old_value);
            translator->did_mutate(*target, type, attribute_name, old_value);
        }

        // AD-HOC: Notify the UI if it is interested in DOM mutations (i.e. for DevTools).
        if (page.listen_for_dom_mutations())
            page.client().page_did_mutate_dom(type, *target, StaticNodeList::create(added_nodes), StaticNodeList::create(removed_nodes), previous_sibling, next_sibling, attribute_name);
    }

    // https://dom.spec.whatwg.org/#queue-a-mutation-record
    static void enqueue_mutation_records(Node* target, RustFFI::MutationRecordFacts const* facts, ReadonlySpan<GC::Ref<Node>> added_nodes, ReadonlySpan<GC::Ref<Node>> removed_nodes, Node* previous_sibling, Node* next_sibling, ReadonlySpan<RustFFI::InterestedObserver> interested_observers)
    {
        // NB: The observers come as pointers from libweb_rust's memory, which a collection would not keep in place.
        GC::DeferGC defer_gc(target->heap());

        auto added_nodes_list = StaticNodeList::create(added_nodes);
        auto removed_nodes_list = StaticNodeList::create(removed_nodes);
        auto& surrounding_agent = HTML::relevant_similar_origin_window_agent(*target);

        // 5. For each observer → mappedOldValue of interestedObservers:
        //    1. Let record be a new MutationRecord object with its type set to type, target set to target, attributeName
        //       set to name, attributeNamespace set to namespace, oldValue set to mappedOldValue, addedNodes set to
        //       addedNodes, removedNodes set to removedNodes, previousSibling set to previousSibling, and nextSibling
        //       set to nextSibling.
        //    2. Enqueue record to observer’s record queue.
        // NB: Rust makes the records, see Bindings/Rust/src/dom/mutation_observer.rs.
        web_mutation_observer_enqueue_records(mutation_record_type(facts->record_type).raw_identity(), static_cast<GC::Cell*>(target), facts, static_cast<GC::Cell*>(added_nodes_list.ptr()), static_cast<GC::Cell*>(removed_nodes_list.ptr()), static_cast<GC::Cell*>(previous_sibling), static_cast<GC::Cell*>(next_sibling), interested_observers);

        for (auto const& interested_observer : interested_observers) {
            auto& observer = *static_cast<MutationObserver*>(const_cast<void*>(interested_observer.observer));

            //    3. Append observer to the surrounding agent’s pending mutation observers.
            if (!surrounding_agent.pending_mutation_observers.contains_slow(GC::Ref { observer }))
                surrounding_agent.pending_mutation_observers.append(observer);
        }

        // 6. Queue a mutation observer microtask.
        queue_mutation_observer_microtask(surrounding_agent);
    }

    // https://dom.spec.whatwg.org/#add-transient-registered-observers
    static void transient_registered_observer_added(void const* observer_pointer, Node* node)
    {
        auto& observer = *static_cast<MutationObserver*>(const_cast<void*>(observer_pointer));

        // 6. Append a weak reference to node to observer’s transient node set.
        web_mutation_observer_append_to_transient_node_set(&observer, static_cast<GC::Cell*>(node));

        // 7. Append observer to the surrounding agent’s pending mutation observers.
        auto& surrounding_agent = HTML::relevant_similar_origin_window_agent(*node);
        if (!surrounding_agent.pending_mutation_observers.contains_slow(GC::Ref { observer }))
            surrounding_agent.pending_mutation_observers.append(observer);

        // 8. Queue a mutation observer microtask.
        queue_mutation_observer_microtask(surrounding_agent);
    }

    static bool is_presentational_hint(Node* element, size_t name)
    {
        return as<Element>(*element).is_presentational_hint(Utf16FlyString::from_raw(name));
    }

    static void apply_presentational_hints(Node* element, void* list)
    {
        Vector<CSS::StyleProperty> properties;
        as<Element>(*element).apply_presentational_hints(properties);
        auto& hints = *static_cast<Vector<CSS::PresentationalHint>*>(list);
        hints.ensure_capacity(hints.size() + properties.size());
        for (auto const& property : properties)
            hints.unchecked_append({ property.property_id, CSS::RustStyleValueHandle::retained(property.value->rust_style_value_data()) });
    }

    static u8 box_kind(Node* element)
    {
        return to_underlying(as<Element>(*element).box_kind());
    }

    static void document_title_changed(Node* document_node)
    {
        auto& document = as<Document>(*document_node);
        auto navigable = document.navigable();
        if (navigable && navigable->is_traversable())
            navigable->page().client().page_did_change_title(document.title());
    }

    static void image_map_areas_need_publication(Node* document_node)
    {
        as<Document>(*document_node).set_image_map_areas_need_publication();
    }

    static void obtain_theme_color(Node* document_node)
    {
        auto& document = as<Document>(*document_node);
        Layout::ForcedReadScope read { document };
        document.obtain_theme_color(read);
    }

    static void obtain_supported_color_schemes(Node* document)
    {
        as<Document>(*document).obtain_supported_color_schemes();
    }

    // https://html.spec.whatwg.org/multipage/semantics.html#meta-referrer
    static void set_referrer_policy_from_meta_content(Node* document, size_t raw_content)
    {
        auto content = Utf16String::from_raw(raw_content);

        // 4. Let value be the value of element's content attribute, converted to ASCII lowercase.
        auto value = content.utf16_view();

        // 5. If value is one of the values given in the first column of the following table, then set value to the value given in the second column:
        ReferrerPolicy::ReferrerPolicy policy;
        if (value.equals_ignoring_ascii_case(u"never"sv))
            policy = ReferrerPolicy::ReferrerPolicy::NoReferrer;
        else if (value.equals_ignoring_ascii_case(u"default"sv))
            policy = ReferrerPolicy::DEFAULT_REFERRER_POLICY;
        else if (value.equals_ignoring_ascii_case(u"always"sv))
            policy = ReferrerPolicy::ReferrerPolicy::UnsafeURL;
        else if (value.equals_ignoring_ascii_case(u"origin-when-crossorigin"sv))
            policy = ReferrerPolicy::ReferrerPolicy::OriginWhenCrossOrigin;
        // 6. If value is a referrer policy, then...
        else if (auto parsed_policy = ReferrerPolicy::from_string(value); parsed_policy.has_value())
            policy = *parsed_policy;
        else
            return;

        // 6. ...set element's node document's policy container's referrer policy to policy.
        auto& node_document = as<Document>(*document);
        node_document.policy_container()->referrer_policy = policy;

        // NB: A process hosting a child navigable reads its container's node document's policy container from the
        //     container's state.
        node_document.report_container_state_of_child_navigables();
    }

    static bool accessible_name_step(void const* raw_context, Node* node, RustFFI::AccessibleNameStep step, size_t* string)
    {
        auto const& context = *static_cast<AccessibleNameContext const*>(raw_context);
        auto give = [&](Optional<Utf16String> value) {
            if (!value.has_value())
                return false;
            *string = move(*value).into_raw();
            return true;
        };
        auto generated_content = [&](CSS::PseudoElement pseudo_element) {
            auto const& element = as<Element>(*node);
            // NB: The generated content of a pseudo-element is only known once layout has built its box.
            const_cast<Document&>(*context.document).update_layout(UpdateLayoutReason::NodeNameOrDescription);
            if (!element.pseudo_element_layout_node(context.read, pseudo_element))
                return false;
            // NB: The build that registers this box also resolves its content — and it stays put until the box is
            //     rebuilt. So, a registered box in an up-to-date layout tree always has one.
            return give(generated_content_accessible_text(element, pseudo_element));
        };
        switch (step) {
        case RustFFI::AccessibleNameStep::AriaLabel:
            return give(as<Element>(*node).aria_label_or_default_semantics());
        case RustFFI::AccessibleNameStep::AriaDescription:
            return give(as<Element>(*node).aria_description_or_default_semantics());
        case RustFFI::AccessibleNameStep::AriaSelected:
            return give(as<Element>(*node).aria_selected_or_default_semantics());
        case RustFFI::AccessibleNameStep::AriaValueNow:
            return give(as<Element>(*node).aria_value_now_or_default_semantics());
        case RustFFI::AccessibleNameStep::AriaValueText:
            return give(as<Element>(*node).aria_value_text_or_default_semantics());
        case RustFFI::AccessibleNameStep::InputValue:
            return give(as<HTML::HTMLInputElement>(*node).value());
        case RustFFI::AccessibleNameStep::SelectFormValue:
            return give(as<HTML::HTMLSelectElement>(*node).form_value());
        case RustFFI::AccessibleNameStep::GeneratedContentBefore:
            return generated_content(CSS::PseudoElement::Before);
        case RustFFI::AccessibleNameStep::GeneratedContentAfter:
            return generated_content(CSS::PseudoElement::After);
        case RustFFI::AccessibleNameStep::ChildTakesSpace: {
            const_cast<Document&>(*context.document).update_layout(UpdateLayoutReason::NodeNameOrDescription);
            auto const* layout_node = node->layout_node(context.read);
            if (!layout_node)
                return true;
            auto const* layout_node_with_style = as_if<Layout::NodeWithStyle>(*layout_node);
            return layout_node_with_style && !(layout_node_with_style->display().is_inline_outside() && layout_node_with_style->display().is_flow_inside());
        }
        case RustFFI::AccessibleNameStep::TextAlternative: {
            auto parent = node->parent_element();
            if (parent && !(parent->is_referenced() || !parent->is_hidden(context.read) || !parent->has_hidden_ancestor(context.read) || parent->has_referenced_and_hidden_ancestor(context.read)))
                return false;
            if (auto const* text_node = as_if<Layout::TextNode>(node->layout_node(context.read))) {
                auto text = text_node->rendered_text_for_dom();
                if (!text.is_empty())
                    return give(move(text));
            }
            return give(node->text_content().value());
        }
        }
        VERIFY_NOT_REACHED();
    }

    static void accessible_name_elements(Node* node, RustFFI::AccessibleNameElements elements, void* list, void (*append)(void*, Node*))
    {
        auto& element = as<Element>(*node);
        auto append_all = [&](Optional<GC::RootVector<GC::Ref<Element>>> const& referenced_elements) {
            if (!referenced_elements.has_value())
                return;
            for (auto referenced_element : *referenced_elements)
                append(list, referenced_element.ptr());
        };
        switch (elements) {
        case RustFFI::AccessibleNameElements::LabelledBy:
            append_all(elements_referenced_for_name_or_description(element, ARIA::AttributeNames::aria_labelled_by, element.aria_labelled_by_elements()));
            return;
        case RustFFI::AccessibleNameElements::DescribedBy:
            append_all(elements_referenced_for_name_or_description(element, ARIA::AttributeNames::aria_described_by, element.aria_described_by_elements()));
            return;
        case RustFFI::AccessibleNameElements::Labels:
            if (auto labels = as<HTML::HTMLElement>(element).labels()) {
                for (u32 i = 0; i < labels->length(); ++i)
                    append(list, const_cast<Node*>(labels->item(i)));
            }
            return;
        }
        VERIFY_NOT_REACHED();
    }

    static AbstractRange* create_range(Node* start_node, u32 start_offset, Node* end_node, u32 end_offset)
    {
        return Range::create(*start_node, start_offset, *end_node, end_offset).ptr();
    }

    static void* cached_text_segmenter(Node* text, RustFFI::TextSegmenterGranularity granularity)
    {
        auto& character_data = as<CharacterData>(*text);
        switch (granularity) {
        case RustFFI::TextSegmenterGranularity::Grapheme:
            return &character_data.grapheme_segmenter();
        case RustFFI::TextSegmenterGranularity::Word:
            return &character_data.word_segmenter();
        }
        VERIFY_NOT_REACHED();
    }

    static u8 directionality_step(Node* node, RustFFI::DirectionalityStep step)
    {
        auto raw = [](Optional<Element::Directionality> directionality) -> u8 {
            return directionality.has_value() ? to_underlying(*directionality) : RustFFI::DIRECTIONALITY_NULL;
        };
        switch (step) {
        case RustFFI::DirectionalityStep::DirAttributeState: {
            auto dir = as<Element>(*node).dir();
            if (!dir.has_value())
                return RustFFI::DIR_STATE_UNDEFINED;
            switch (*dir) {
            case Element::Dir::Ltr:
                return RustFFI::DIR_STATE_LTR;
            case Element::Dir::Rtl:
                return RustFFI::DIR_STATE_RTL;
            case Element::Dir::Auto:
                return RustFFI::DIR_STATE_AUTO;
            }
            VERIFY_NOT_REACHED();
        }
        case RustFFI::DirectionalityStep::ValueDirectionality: {
            // https://html.spec.whatwg.org/multipage/dom.html#auto-directionality
            auto const& value = as<HTML::FormAssociatedElement>(*node).form_value();

            // 1. If element's value contains a character of bidirectional character type AL or R,
            //    and there is no character of bidirectional character type L anywhere before it in the element's value, then return 'rtl'.
            for (auto code_point : value) {
                auto bidi_class = Unicode::bidirectional_class(code_point);
                if (bidi_class == Unicode::BidiClass::LeftToRight)
                    break;
                if (bidi_class == Unicode::BidiClass::RightToLeftArabic || bidi_class == Unicode::BidiClass::RightToLeft)
                    return raw(Element::Directionality::Rtl);
            }

            // 2. If element's value is not the empty string, then return 'ltr'.
            if (value.is_empty())
                return raw(Element::Directionality::Ltr);

            // 3. Return null.
            return raw({});
        }
        case RustFFI::DirectionalityStep::TextNodeDirectionality:
            return raw(as<Text>(*node).directionality());
        }
        VERIFY_NOT_REACHED();
    }

    static bool html_serialization_step(Node* node, RustFFI::HtmlSerializationStep step, size_t* string)
    {
        switch (step) {
        case RustFFI::HtmlSerializationStep::IsValue: {
            auto const& is_value = as<Element>(*node).is_value();
            if (!is_value.has_value())
                return false;
            *string = is_value->raw_identity();
            return true;
        }
        case RustFFI::HtmlSerializationStep::ScriptingIsDisabled:
            return node->is_scripting_disabled();
        case RustFFI::HtmlSerializationStep::ShouldAppendRegistryAttribute: {
            auto& shadow = as<ShadowRoot>(*node);
            // 1. Let documentRegistry be shadow's node document's custom element registry.
            auto document_registry = shadow.document().custom_element_registry();

            // 2. Let shadowRegistry be shadow's custom element registry.
            auto shadow_registry = shadow.custom_element_registry();

            // 3. If documentRegistry is null and shadowRegistry is null, then return false.
            if (!document_registry && !shadow_registry)
                return false;

            // 4. If documentRegistry is a global custom element registry and shadowRegistry is a global custom
            //    element registry, then return false.
            if (HTML::is_a_global_custom_element_registry(document_registry) && HTML::is_a_global_custom_element_registry(shadow_registry))
                return false;

            // 5. Return true.
            return true;
        }
        }
        VERIFY_NOT_REACHED();
    }

    static void run_shared_declarative_refresh_steps(Node* meta_element, size_t raw_input)
    {
        auto input = Utf16String::from_raw(raw_input);
        auto& element = as<HTML::HTMLMetaElement>(*meta_element);
        element.document().shared_declarative_refresh_steps(input, &element);
    }

    static void set_pragma_set_default_language(Node* document_node, size_t raw_candidate)
    {
        auto& document = as<Document>(*document_node);
        // 9. Set the pragma-set default language to candidate.
        document.set_pragma_set_default_language(Utf16String::from_raw(raw_candidate));
        CSS::Invalidation::invalidate_style_after_language_change(*document.document_element());
    }

    // https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-content-security-policy
    static void enforce_meta_content_security_policy(Node* document_node, size_t raw_input)
    {
        auto& document = as<Document>(*document_node);
        auto input = Utf16String::from_raw(raw_input);

        // 3. Let policy be the result of executing Content Security Policy's parse a serialized Content Security
        //    Policy algorithm on the meta element's content attribute's value, with a source of "meta", and a
        //    disposition of "enforce".
        auto policy = ContentSecurityPolicy::Policy::parse_a_serialized_csp(input, ContentSecurityPolicy::Policy::Source::Meta, ContentSecurityPolicy::Policy::Disposition::Enforce);

        // 4. Remove all occurrences of the report-uri, frame-ancestors, and sandbox directives from policy.
        policy->remove_directive(ContentSecurityPolicy::Directives::Names::ReportUri);
        policy->remove_directive(ContentSecurityPolicy::Directives::Names::FrameAncestors);
        policy->remove_directive(ContentSecurityPolicy::Directives::Names::Sandbox);

        // FIXME: File spec issue stating the policy's self origin isn't set here.
        policy->set_self_origin(document.origin());

        // 5. Enforce the policy policy.
        // NB: This goes in the document's own policy container, which for a document with a browsing context is
        //     its settings object's too. A document without one, e.g. from DOMParser, shares its relevant settings
        //     object with the document that created it, which a policy in its markup must never reach.
        document.policy_container()->csp_list.enforce_policy(policy);

        // NB: A process hosting a child navigable reads its container's node document's policy container from the
        //     container's state.
        document.report_container_state_of_child_navigables();
    }

    static void first_base_elements_changed(Node* document, Node* first_base_element_with_href, Node* first_base_element_with_target, bool href_of_first_base_element_with_href_changed)
    {
        auto base_element = [](Node* node) -> HTML::HTMLBaseElement* { return node ? &as<HTML::HTMLBaseElement>(*node) : nullptr; };
        as<Document>(*document).first_base_elements_changed(base_element(first_base_element_with_href), base_element(first_base_element_with_target), href_of_first_base_element_with_href_changed);
    }

    static void disabled_state_may_have_changed(Node* element)
    {
        as<HTML::HTMLElement>(*element).disabled_state_may_have_changed();
    }

    static Node* create_html_element(Node* document, RustFFI::CreatedElementName name)
    {
        auto local_name = [&] {
            switch (name) {
            case RustFFI::CreatedElementName::Caption:
                return HTML::TagNames::caption;
            case RustFFI::CreatedElementName::THead:
                return HTML::TagNames::thead;
            case RustFFI::CreatedElementName::TBody:
                return HTML::TagNames::tbody;
            case RustFFI::CreatedElementName::TFoot:
                return HTML::TagNames::tfoot;
            case RustFFI::CreatedElementName::Tr:
                return HTML::TagNames::tr;
            case RustFFI::CreatedElementName::Td:
                return HTML::TagNames::td;
            case RustFFI::CreatedElementName::Option:
                return HTML::TagNames::option;
            case RustFFI::CreatedElementName::Br:
                return HTML::TagNames::br;
            case RustFFI::CreatedElementName::Title:
            case RustFFI::CreatedElementName::SvgTitle:
                return HTML::TagNames::title;
            case RustFFI::CreatedElementName::Div:
                return HTML::TagNames::div;
            case RustFFI::CreatedElementName::Slot:
                return HTML::TagNames::slot;
            case RustFFI::CreatedElementName::Svg:
                return SVG::TagNames::svg;
            case RustFFI::CreatedElementName::SvgPath:
                return SVG::TagNames::path;
            case RustFFI::CreatedElementName::Li:
                return HTML::TagNames::li;
            case RustFFI::CreatedElementName::Span:
                return HTML::TagNames::span;
            }
            VERIFY_NOT_REACHED();
        }();
        auto is_svg = name == RustFFI::CreatedElementName::SvgTitle || name == RustFFI::CreatedElementName::Svg || name == RustFFI::CreatedElementName::SvgPath;
        auto namespace_ = is_svg ? Namespace::SVG : Namespace::HTML;
        // NB: No custom element definition has the name of an HTML or SVG element, so creating one runs no script, and
        //     throws nothing.
        return MUST(DOM::create_element(as<Document>(*document), local_name, namespace_)).ptr();
    }

    static void svg_title_element_set_text(Node* element, size_t value)
    {
        as<SVG::SVGTitleElement>(*element).set_text(Utf16String::from_raw(value));
    }

    static bool encoding_parse_and_serialize_url(Node* node, size_t raw_url, size_t* serialized)
    {
        auto url_string = Utf16String::from_raw(raw_url);
        auto url = node->document().encoding_parse_and_serialize_url(url_string);
        if (!url.has_value())
            return false;
        *serialized = static_cast<size_t>(move(*url).into_raw());
        return true;
    }

    static bool parse_and_serialize_url_with_fallback_base_url(Node* document, size_t raw_url, size_t* serialized)
    {
        auto url_string = Utf16String::from_raw(raw_url);
        auto& node_document = as<Document>(*document);
        auto encoding = node_document.encoding_or_default();
        auto url_record = DOMURL::parse(url_string, node_document.fallback_base_url(), encoding.utf16_view());
        if (!url_record.has_value())
            return false;
        *serialized = static_cast<size_t>(utf16_string_from_url_ascii(url_record->to_string()).into_raw());
        return true;
    }

    static void set_link_color(Node* document, RustFFI::LinkColor kind, bool has_color, u32 color)
    {
        auto& node_document = as<Document>(*document);
        Optional<Color> value;
        if (has_color)
            value = Color::from_bgra(color);
        switch (kind) {
        case RustFFI::LinkColor::Normal:
            node_document.set_normal_link_color(value);
            return;
        case RustFFI::LinkColor::Active:
            node_document.set_active_link_color(value);
            return;
        case RustFFI::LinkColor::Visited:
            node_document.set_visited_link_color(value);
            return;
        }
        VERIFY_NOT_REACHED();
    }

    static void encoding_parse_url(Node* node, size_t raw_url, void* context, void (*on_url)(void*, void const*))
    {
        auto url = node->document().encoding_parse_url(Utf16String::from_raw(raw_url));
        if (!url.has_value())
            return;
        auto rust_url = url->to_rust();
        on_url(context, &rust_url);
    }

    static size_t serialize_origin_of_url(void const* rust_url)
    {
        URL::URL url;
        URL::URL::set_from_rust_callback(&url, static_cast<URL::FFI::RustUrl const*>(rust_url));
        return static_cast<size_t>(utf16_string_from_url_ascii(url.origin().serialize()).into_raw());
    }

    static void hyperlink_state_changed(Node* element, bool href_attribute_changed)
    {
        auto& link = as<Element>(*element);
        if (href_attribute_changed)
            link.update_hover_link();
        CSS::Invalidation::invalidate_style_after_hyperlink_state_change(link);
    }

    static RustFFI::HyperlinkActivationFacts hyperlink_activation_facts(Node* element, Event* event)
    {
        RustFFI::HyperlinkActivationFacts facts {};
        if (auto mouse_event = UIEvents::mouse_event_attributes(*event); mouse_event.has_value()) {
            facts.is_mouse_event = true;
            facts.platform_ctrl_key = mouse_event->platform_ctrl_key();
            facts.offset_x = CSSPixels { mouse_event->offset_x }.raw_value();
            facts.offset_y = CSSPixels { mouse_event->offset_y }.raw_value();
        }
        facts.is_editable_or_editing_host = as<Element>(*element).is_editable_or_editing_host();
        facts.user_involvement = static_cast<u8>(HTML::user_navigation_involvement(*event));
        return facts;
    }

    static void follow_the_hyperlink(Node* element, size_t hyperlink_suffix, u8 user_involvement)
    {
        Optional<Utf16String> suffix;
        if (hyperlink_suffix)
            suffix = Utf16String::from_raw(hyperlink_suffix);
        as<Element>(*element).follow_the_hyperlink(move(suffix), static_cast<HTML::UserNavigationInvolvement>(user_involvement));
    }

    static void download_the_hyperlink(Node* element, size_t hyperlink_suffix, u8 user_involvement)
    {
        Optional<Utf16String> suffix;
        if (hyperlink_suffix)
            suffix = Utf16String::from_raw(hyperlink_suffix);
        as<Element>(*element).download_the_hyperlink(move(suffix), static_cast<HTML::UserNavigationInvolvement>(user_involvement));
    }

    static void area_shape_changed(Node* area)
    {
        auto& area_element = as<HTML::HTMLElement>(*area);
        if (area_element.is_focused())
            HTML::HTMLImageElement::repaint_images_associated_with_area(area_element);
    }

    static Node* create_slider_shadow_tree(Node* host)
    {
        auto& host_element = as<Element>(*host);
        auto& document = host_element.document();
        auto shadow_root = ShadowRoot::create(document, host_element, ShadowRootMode::Closed);
        shadow_root->set_user_agent_internal(true);
        host_element.set_shadow_root(shadow_root);

        auto bar = MUST(create_element(document, HTML::TagNames::div, Namespace::HTML));
        MUST(shadow_root->append_child(*bar));
        bar->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::SliderTrack);

        auto fill = MUST(create_element(document, HTML::TagNames::div, Namespace::HTML));
        MUST(bar->append_child(*fill));
        fill->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::SliderFill);
        return bar.ptr();
    }

    static void set_slider_fill_width(Node* fill, bool has_width, double percentage)
    {
        auto& fill_element = as<Element>(*fill);
        // NB: The fill grows along the inline axis, so it follows the writing mode of its gauge.
        if (!has_width) {
            (void)MUST(fill_element.style()->remove_property(CSS::PropertyID::InlineSize));
            return;
        }
        auto width = Utf16String::formatted("{}%", percentage);
        MUST(fill_element.style()->set_property(CSS::PropertyID::InlineSize, width.utf16_view()));
    }

    static void meter_value_state_changed(Node* meter)
    {
        CSS::Invalidation::invalidate_style_after_meter_value_state_change(as<Element>(*meter));
    }

    static void invalidate_style_after_validity_change(Node* element)
    {
        CSS::Invalidation::invalidate_style_after_validity_change(as<Element>(*element));
    }

    static bool is_fully_active(Node* document)
    {
        return as<Document>(*document).is_fully_active();
    }

    static bool is_search_cancel_button(Node* button)
    {
        return as<HTML::HTMLButtonElement>(*button).associated_shadow_host_pseudo_element() == CSS::PseudoElement::WebkitSearchCancelButton;
    }

    static u16 constraint_flags(Node* element, u16 wanted)
    {
        u16 flags = 0;
        auto add = [&](u16 flag, auto suffering) {
            if ((wanted & RustFFI::VALIDITY_STOP_AT_FIRST) && flags)
                return;
            if ((wanted & flag) && suffering())
                flags |= flag;
        };
        auto& input = as<HTML::HTMLInputElement>(*element);
        add(RustFFI::VALIDITY_VALUE_MISSING, [&] { return input.suffering_from_being_missing(); });
        add(RustFFI::VALIDITY_PATTERN_MISMATCH, [&] { return input.suffering_from_a_pattern_mismatch(); });
        return flags;
    }

    static bool input_step(Node* input, RustFFI::InputStep step, bool flag)
    {
        return as<HTML::HTMLInputElement>(*input).run_input_step(step, flag);
    }

    static void input_type_changed(Node* input, u8 new_state)
    {
        as<HTML::HTMLInputElement>(*input).input_type_changed(static_cast<HTML::HTMLInputElement::TypeAttributeState>(new_state));
    }

    static void text_area_step(Node* text_area, RustFFI::TextAreaStep step)
    {
        as<HTML::HTMLTextAreaElement>(*text_area).run_text_area_step(step);
    }

    static void text_control_step(Node* text_control, RustFFI::TextControlStep step, bool flag, RustFFI::SelectionSource source)
    {
        as<HTML::FormAssociatedTextControlElement>(*text_control).run_text_control_step(step, flag, static_cast<HTML::SelectionSource>(source));
    }

    static size_t input_string(Node* input, RustFFI::InputString string, size_t value)
    {
        return as<HTML::HTMLInputElement>(*input).input_string(string, Utf16String::adopt_raw(value)).into_raw();
    }

    static bool before_stepping_by_user_interaction(Node* input, size_t value)
    {
        return as<HTML::HTMLInputElement>(*input).before_stepping_by_user_interaction(Utf16String::adopt_raw(value));
    }

    static bool form_step(Node* target, RustFFI::FormStep step, Node* other, bool flag)
    {
        switch (step) {
        case RustFFI::FormStep::FireSubmitEvent: {
            auto& form = as<HTML::HTMLFormElement>(*target);
            auto submit_event = HTML::create_submit_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(form)), HTML::EventNames::submit, { .bubbles = true, .cancelable = true }, other ? &as<HTML::HTMLElement>(*other) : nullptr);
            return form.dispatch_event(*submit_event);
        }
        case RustFFI::FormStep::FireResetEvent: {
            auto reset_event = Event::create(HTML::EventNames::reset, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*target)));
            reset_event->set_bubbles(true);
            reset_event->set_cancelable(true);
            return target->dispatch_event(reset_event);
        }
        case RustFFI::FormStep::FireInvalidEvent:
            return target->dispatch_event(Event::create(HTML::EventNames::invalid, { .cancelable = true }, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*target))));
        case RustFFI::FormStep::ShowValidationMessage:
            return as<HTML::HTMLElement>(*target).show_validation_message();
        case RustFFI::FormStep::SetUserValidity:
            // NB: Only input, select and textarea elements have a user validity flag, and libweb_rust keeps that of a
            //     select element.
            //     See https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#user-validity
            if (auto* input = as_if<HTML::HTMLInputElement>(*target))
                input->set_user_validity(flag);
            else if (auto* text_area = as_if<HTML::HTMLTextAreaElement>(*target))
                text_area->set_user_validity(flag);
            return false;
        case RustFFI::FormStep::IsSandboxedForms:
            return has_flag(as<Document>(*target).active_sandboxing_flag_set(), HTML::SandboxingFlagSet::SandboxedForms);
        case RustFFI::FormStep::HasActivationBehavior:
            return target->has_activation_behavior();
        case RustFFI::FormStep::InvalidateStyleAfterDefaultStateChange:
            CSS::Invalidation::invalidate_style_after_default_state_change(as<Element>(*target), flag);
            return false;
        case RustFFI::FormStep::Checkedness:
            return as<HTML::HTMLInputElement>(*target).checked();
        case RustFFI::FormStep::HasLtrDirectionality:
            return as<Element>(*target).directionality() == Element::Directionality::Ltr;
        case RustFFI::FormStep::IsCompletelyLoaded:
            return as<Document>(*target).is_completely_loaded();
        }
        VERIFY_NOT_REACHED();
    }

    static size_t form_string(Node* target, RustFFI::FormString string)
    {
        switch (string) {
        case RustFFI::FormString::DocumentEncoding:
            return as<Document>(*target).encoding_or_default().into_raw();
        case RustFFI::FormString::DocumentUrl:
            return as<Document>(*target).url_string_for_bindings().into_raw();
        case RustFFI::FormString::OptionalValue:
            if (auto value = as<HTML::HTMLElement>(*target).optional_value(); value.has_value())
                return move(*value).into_raw();
            return 0;
        case RustFFI::FormString::Value:
            return as<HTML::FormAssociatedElement>(*target).form_value().into_raw();
        }
        VERIFY_NOT_REACHED();
    }

    static void fire_formdata_event(Node* form, void* form_data)
    {
        HTML::fire_formdata_event(as<HTML::HTMLFormElement>(*form), *static_cast<XHR::FormData*>(form_data));
    }

    static void selected_files(Node* input, void* context, void (*on_file)(void*, void*))
    {
        auto const& files = *as<HTML::HTMLInputElement>(*input).files();
        for (size_t index = 0; index < files.length(); ++index)
            on_file(context, files.item(index).ptr());
    }

    static RustFFI::FaceSubmissionValue face_submission_value(Node* element, void* entry_list)
    {
        return HTML::face_submission_value(as<HTML::HTMLElement>(*element), entry_list);
    }

    static RustFFI::ChosenNavigable choose_a_navigable_for_form(Node* form, Node* form_document, size_t form_target, void const* rust_url)
    {
        return HTML::choose_a_navigable_for_form(as<HTML::HTMLFormElement>(*form), as<Document>(*form_document), form_target, rust_url);
    }

    static u64 plan_form_navigation(Node* form, RustFFI::FormNavigation const* navigation, Node* submitter)
    {
        return HTML::plan_form_navigation(as<HTML::HTMLFormElement>(*form), *navigation, as<HTML::HTMLElement>(*submitter));
    }

    static void* create_form_controls_collection(Node* form)
    {
        return HTML::create_form_controls_collection(as<HTML::HTMLFormElement>(*form)).ptr();
    }

    static u32 form_controls_collection_length(void* collection)
    {
        return static_cast<HTML::HTMLFormControlsCollection*>(collection)->length();
    }

    static Node* form_controls_collection_item(void* collection, u32 index)
    {
        return static_cast<HTML::HTMLFormControlsCollection*>(collection)->item(index);
    }

    static bool fire_command_event(Node* target, Node* source, size_t raw_command)
    {
        auto command = Utf16String::adopt_raw(raw_command);
        auto& source_element = as<Element>(*source);
        auto event = HTML::create_command_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(source_element)), HTML::EventNames::command, { .cancelable = true }, source_element, command);
        return target->dispatch_event(event);
    }

    static Node* popover_step(Node* node, RustFFI::PopoverStep step, Node* argument)
    {
        switch (step) {
        case RustFFI::PopoverStep::SetImplicitAnchorElement:
            as<Element>(*node).set_implicit_anchor_element(as_if<Element>(argument));
            return nullptr;
        case RustFFI::PopoverStep::VisibilityStateChangedToShowing:
        case RustFFI::PopoverStep::VisibilityStateChangedToHidden:
            CSS::record_element_state_changed(as<Element>(*node), CSS::PseudoClass::PopoverOpen, step == RustFFI::PopoverStep::VisibilityStateChangedToShowing);
            return nullptr;
        }
        VERIFY_NOT_REACHED();
    }

    static bool top_layer_step(Node* node, RustFFI::TopLayerStep step)
    {
        switch (step) {
        case RustFFI::TopLayerStep::RenderedInTopLayerChanged: {
            // NB: The top layer is one of the few element facts the tree build reads that moves during the element's
            //     lifetime, so the style mirror is told here rather than where the element arrives.
            auto& element = as<Element>(*node);
            auto rendered_in_top_layer = element.rendered_in_top_layer();
            CSS::record_element_adjustment_facts(element);
            // NB: Changing the top layer boundary moves ancestor state even when focus and the pointer stay put.
            CSS::Invalidation::invalidate_style_after_subtree_place_changed(element, element.flat_tree_parent());
            if (element.is_being_activated()) {
                for (auto* ancestor = element.flat_tree_parent(); ancestor; ancestor = ancestor->flat_tree_parent()) {
                    if (auto* ancestor_element = as_if<Element>(*ancestor)) {
                        ancestor_element->set_being_activated(!rendered_in_top_layer);
                        if (ancestor_element->rendered_in_top_layer())
                            break;
                    }
                }
            }
            return false;
        }
        case RustFFI::TopLayerStep::MembershipChanged:
            node->document().append_pending_top_layer_membership_change(as<Element>(*node));
            return false;
        case RustFFI::TopLayerStep::TopLayerChanged:
            CSS::record_top_layer_changed(as<Document>(*node));
            return false;
        case RustFFI::TopLayerStep::IsRendered:
            return node->is_rendered();
        }
        VERIFY_NOT_REACHED();
    }

    static bool fire_beforetoggle_event(Node* node, bool cancelable, bool old_state_is_open, Node* source)
    {
        auto& element = as<HTML::HTMLElement>(*node);
        auto old_state = old_state_is_open ? "open"_utf16_fly_string : "closed"_utf16_fly_string;
        auto new_state = old_state_is_open ? "closed"_utf16_fly_string : "open"_utf16_fly_string;
        return element.dispatch_event(HTML::create_toggle_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element)), HTML::EventNames::beforetoggle, { .cancelable = cancelable }, old_state, new_state, as_if<HTML::HTMLElement>(source)));
    }

    static RustFFI::CloseWatcherManagerField* close_watcher_manager(EventTarget* window)
    {
        return &as<HTML::Window>(*window).close_watcher_manager();
    }

    static bool window_step(EventTarget* target, RustFFI::WindowStep step)
    {
        auto& window = as<HTML::Window>(*target);
        switch (step) {
        case RustFFI::WindowStep::AssociatedDocumentIsFullyActive:
            return window.associated_document().is_fully_active();
        case RustFFI::WindowStep::NavigableHasBeenDestroyed: {
            auto navigable = window.navigable();
            return navigable && navigable->has_been_destroyed();
        }
        case RustFFI::WindowStep::HasHistoryActionActivation:
            return window.has_history_action_activation();
        case RustFFI::WindowStep::ConsumeHistoryActionUserActivation:
            window.consume_history_action_user_activation();
            return false;
        }
        VERIFY_NOT_REACHED();
    }

    static bool fire_cancel_event(Node* dialog, bool cancelable)
    {
        return dialog->dispatch_event(Event::create(HTML::EventNames::cancel, { .cancelable = cancelable }, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*dialog))));
    }

    static void update_layout_for_caret_navigation(Node* node)
    {
        node->document().update_layout_if_needed_for_node(*node, UpdateLayoutReason::CursorLineNavigation);
    }

    static Node* node_for_style_node(Node* document, u32 style_node)
    {
        return as<Document>(*document).style_computer().node_for_style_node(CSS::StyleNodeID { style_node }).ptr();
    }

    static void const* resolved_value(Node* element, u16 property)
    {
        auto value = Editing::resolved_value(*element, static_cast<CSS::PropertyID>(property));
        return value ? CSS::StyleValueFFI::rust_style_value_retain(value->rust_style_value_data()) : nullptr;
    }

    static void const* inline_style_declarations(Node* element)
    {
        return as<Element>(*element).inline_style_declarations();
    }

    static void fire_an_untrusted_synthetic_click_event(Node* element)
    {
        HTML::HTMLElement::fire_a_synthetic_pointer_event(HTML::EventNames::click, as<Element>(*element), HTML::HTMLElement::NotTrusted::Yes);
    }

    // The top-level traversable whose currently focused area the focus algorithms compare against.
    static GC::Ptr<HTML::Navigable> focus_root(Document& document)
    {
        if (!document.browsing_context())
            return nullptr;
        auto navigable = document.navigable();
        if (!navigable)
            return nullptr;
        return navigable->top_level_traversable();
    }

    static GC::Ptr<HTML::Navigable> navigable_of_focused_area(Node& focused_area)
    {
        if (auto* container = as_if<HTML::NavigableContainer>(focused_area)) {
            if (auto content_navigable = container->content_navigable(); content_navigable && !is<HTML::LocalNavigable>(*content_navigable))
                return content_navigable;
        }
        return focused_area.document().navigable();
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    static bool is_focusable_scroll_container(Element& element)
    {
        // The scrollable regions of elements that are being rendered and are not inert.
        if (!element.meets_focusable_area_rendering_requirements())
            return false;

        // NB: An actually disabled element is no focusable area, not even as a scrollable region. Nor is a scroller in a
        //     form control's own shadow tree, since the control takes the focus for it.
        if (RustFFI::rust_html_is_actually_disabled(&element))
            return false;
        if (auto shadow_root = element.containing_shadow_root(); shadow_root && shadow_root->is_user_agent_internal())
            return false;

        // NB: Only a box whose overflow is auto or scroll can be scrolled by the user, so no other element needs layout.
        auto reset_bits = element.style_reset_bits();
        if (!reset_bits.has_value())
            return false;
        auto is_user_scrollable = [](CSS::Overflow overflow) { return overflow == CSS::Overflow::Auto || overflow == CSS::Overflow::Scroll; };
        if (!is_user_scrollable(CSS::overflow_x_from_reset_bits(*reset_bits)) && !is_user_scrollable(CSS::overflow_y_from_reset_bits(*reset_bits)))
            return false;

        auto& document = element.document();
        Layout::ForcedReadScope read { document };
        document.update_layout(UpdateLayoutReason::ElementIsFocusableScrollContainer);
        auto const* layout_node = element.layout_node(read);
        return layout_node && Painting::has_committed_box(*layout_node) && Painting::could_be_scrolled_by_wheel_event(*layout_node);
    }

    static bool focus_step(Node* node, RustFFI::FocusStep step, Node** result)
    {
        *result = nullptr;
        switch (step) {
        case RustFFI::FocusStep::IsFocusable:
            return node->is_focusable();
        case RustFFI::FocusStep::IsFocusableScrollContainer:
            return is_focusable_scroll_container(as<Element>(*node));
        case RustFFI::FocusStep::HasFocusableViewport: {
            auto& document = as<Document>(*node);
            return document.browsing_context() && !document.is_inert();
        }
        case RustFFI::FocusStep::AllowFocus:
            return as<Document>(*node).allow_focus();
        case RustFFI::FocusStep::ContentNavigableFocusableArea:
            if (!as<HTML::NavigableContainer>(*node).meets_focusable_area_rendering_requirements())
                return false;
            return focus_step(node, RustFFI::FocusStep::ContentNavigableActiveDocument, result);
        case RustFFI::FocusStep::ContentNavigableActiveDocument: {
            auto& navigable_container = as<HTML::NavigableContainer>(*node);
            auto content_navigable = navigable_container.content_navigable();
            if (!content_navigable)
                return false;
            // NB: The active document of a navigable another process hosts is there. The focusing steps focus it
            //     through its container.
            if (auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable))
                *result = local_navigable->active_document().ptr();
            else
                *result = &navigable_container;
            return true;
        }
        case RustFFI::FocusStep::CurrentlyFocusedAreaOfFocusRoot:
            // NB: Without system focus, the area the tab's focused navigable shows: where focus would be with system
            //     focus. Starting at the focused navigable means a focused area another process took focus from
            //     doesn't count as focused.
            if (auto root = focus_root(as<Document>(*node))) {
                *result = root->page().client().has_focus()
                    ? root->currently_focused_area().ptr()
                    : root->focused_area_shown_by_focused_navigable_regardless_of_system_focus().ptr();
            }
            return false;
        case RustFFI::FocusStep::ClearAutofocusCandidatesOfTopDocument: {
            // https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-focusing-steps
            // 7. Let topDocument be control's node navigable's top-level traversable's active document.
            // NB: A focus event handler can move control into a document without a navigable.
            auto navigable = node->navigable();
            if (!navigable)
                return false;
            auto* top_level_traversable = as_if<HTML::LocalNavigable>(*navigable->top_level_traversable());
            if (!top_level_traversable)
                return false;
            auto top_document = top_level_traversable->active_document();

            // 8. If control's node document's origin is not the same as the origin of topDocument, then return.
            if (!top_document || !node->document().origin().is_same_origin(top_document->origin()))
                return false;

            // 9. Empty topDocument's autofocus candidates.
            top_document->autofocus_candidates().clear();

            // 10. Set topDocument's autofocus processed flag to true.
            top_document->set_autofocus_processed_flag(true);
            return false;
        }
        case RustFFI::FocusStep::FocusedArea:
            *result = as<Document>(*node).focused_area().ptr();
            return false;
        case RustFFI::FocusStep::CurrentlyFocusedAreaOfTopLevelTraversable: {
            auto root = focus_root(as<Document>(*node));
            if (!root)
                return false;
            *result = root->currently_focused_area().ptr();
            return true;
        }
        case RustFFI::FocusStep::ParentNavigableContainer: {
            auto navigable = node->navigable();
            if (!navigable || !navigable->parent())
                return false;
            *result = navigable->container().ptr();
            return true;
        }
        case RustFFI::FocusStep::IsTopLevelDocument: {
            auto navigable = node->navigable();
            return navigable && !navigable->parent();
        }
        case RustFFI::FocusStep::PageHasSystemFocus:
            return node->document().page().client().has_focus();
        case RustFFI::FocusStep::NavigableHasSystemFocus: {
            auto navigable = node->navigable();
            return navigable && navigable->is_focused();
        }
        case RustFFI::FocusStep::IsActiveDocumentOfFocusedNavigable: {
            auto navigable = node->document().page().hosted_focused_navigable();
            return navigable && navigable->active_document().ptr() == node;
        }
        case RustFFI::FocusStep::SetFocusedNavigable:
            if (auto navigable = navigable_of_focused_area(*node))
                navigable->page().set_focused_navigable(*navigable);
            return false;
        case RustFFI::FocusStep::FocusedContainerHasExplicitFocus:
            return as<Document>(*node).focused_container_has_explicit_focus();
        case RustFFI::FocusStep::ShouldIndicateFocus:
            return as<Element>(*node).should_indicate_focus();
        case RustFFI::FocusStep::AHandlerMayReadStyleDuringBlur: {
            auto listens = [](EventTarget const& target) {
                return target.has_event_listener(HTML::EventNames::blur) || target.has_event_listener(HTML::EventNames::focusout);
            };
            for (Node* ancestor = node; ancestor; ancestor = ancestor->flat_tree_parent()) {
                if (listens(*ancestor))
                    return true;
            }
            return listens(node->document()) || listens(HTML::relevant_window(*node));
        }
        case RustFFI::FocusStep::FocusedAreaBelowLocalRoot: {
            auto* local_navigable = as_if<HTML::LocalNavigable>(node->navigable().ptr());
            if (!local_navigable)
                return false;
            auto local_root = local_navigable->local_root();
            if (local_root.ptr() == local_navigable->top_level_traversable().ptr())
                return false;
            *result = local_root->currently_focused_area_shown_by_focused_navigable().ptr();
            return true;
        }
        case RustFFI::FocusStep::SequentialFocusNavigationStartingPoint:
            *result = as<Document>(*node).sequential_focus_navigation_starting_point().ptr();
            return true;
        }
        VERIFY_NOT_REACHED();
    }

    static void focus_action(Node* node, RustFFI::FocusAction action, Node* other, u8 value)
    {
        static_assert(to_underlying(HTML::FocusTrigger::Click) == to_underlying(RustFFI::FocusTrigger::Click));
        static_assert(to_underlying(HTML::FocusTrigger::Key) == to_underlying(RustFFI::FocusTrigger::Key));
        static_assert(to_underlying(HTML::FocusTrigger::Script) == to_underlying(RustFFI::FocusTrigger::Script));
        static_assert(to_underlying(HTML::FocusTrigger::Other) == to_underlying(RustFFI::FocusTrigger::Other));

        switch (action) {
        case RustFFI::FocusAction::FireFocusEvent:
        case RustFFI::FocusAction::FireBlurEvent:
        case RustFFI::FocusAction::FireFocusinEvent:
        case RustFFI::FocusAction::FireFocusoutEvent: {
            // https://html.spec.whatwg.org/multipage/interaction.html#fire-a-focus-event
            auto const& event_name = [&]() -> Utf16FlyString const& {
                switch (action) {
                case RustFFI::FocusAction::FireFocusEvent:
                    return HTML::EventNames::focus;
                case RustFFI::FocusAction::FireBlurEvent:
                    return HTML::EventNames::blur;
                case RustFFI::FocusAction::FireFocusinEvent:
                    return HTML::EventNames::focusin;
                default:
                    return HTML::EventNames::focusout;
                }
            }();
            UIEvents::UIEventInit focus_event_init {};
            focus_event_init.bubbles = action == RustFFI::FocusAction::FireFocusinEvent || action == RustFFI::FocusAction::FireFocusoutEvent;
            focus_event_init.composed = true;
            auto& view = HTML::relevant_window(node->document());
            focus_event_init.view = view.window();
            GC::Ref<EventTarget> target = *node;
            if (value)
                target = view;
            auto focus_event = UIEvents::create_focus_event(event_name, focus_event_init, other, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(view)));
            target->dispatch_event(focus_event);
            return;
        }
        case RustFFI::FocusAction::SetFocusedArea:
            as<Document>(*node).set_focused_area(other, value ? Document::InvalidateFocusPseudoClasses::Yes : Document::InvalidateFocusPseudoClasses::No);
            return;
        case RustFFI::FocusAction::SetFocusedContainerHasExplicitFocus:
            as<Document>(*node).set_focused_container_has_explicit_focus(true);
            return;
        case RustFFI::FocusAction::SetFocusChangedDuringOngoingNavigation:
            HTML::relevant_window(*node).navigation()->set_focus_changed_during_ongoing_navigation(value != 0);
            return;
        case RustFFI::FocusAction::RequestFocusVisibilityForFocusedElement:
            as<Document>(*node).request_focus_visibility_for_focused_element(value != 0);
            return;
        case RustFFI::FocusAction::RecordFocusTrigger: {
            auto focus_trigger = static_cast<HTML::FocusTrigger>(value & 0xf);
            auto focus_visibility = static_cast<RustFFI::RequestedFocusVisibility>(value >> 4);
            auto& document = node->document();
            document.set_last_focus_trigger(focus_trigger);
            Optional<bool> focus_visible;
            if (focus_visibility != RustFFI::RequestedFocusVisibility::Unspecified)
                focus_visible = focus_visibility == RustFFI::RequestedFocusVisibility::Visible;
            document.set_requested_focus_visibility(node, focus_visible);
            if (focus_trigger == HTML::FocusTrigger::Click || focus_trigger == HTML::FocusTrigger::Key)
                document.set_last_user_focus_was_by_pointer(focus_trigger == HTML::FocusTrigger::Click);
            return;
        }
        case RustFFI::FocusAction::ScrollIntoView: {
            HTML::ScrollIntoViewOptions scroll_options;
            auto scroll_mode = ScrollIntoViewMode::Always;
            if (value) {
                scroll_options.block = Bindings::ScrollLogicalPosition::Center;
                scroll_options.inline_ = Bindings::ScrollLogicalPosition::Center;
                scroll_mode = ScrollIntoViewMode::IfNeeded;
            } else {
                scroll_options.block = Bindings::ScrollLogicalPosition::Nearest;
                scroll_options.inline_ = Bindings::ScrollLogicalPosition::Nearest;
            }
            (void)as<Element>(*node).scroll_into_view(scroll_options, {}, scroll_mode);
            return;
        }
        case RustFFI::FocusAction::RequestFocusingStepsForRemoteNavigable: {
            auto& container = as<HTML::NavigableContainer>(*node);
            container.document().page().client().request_focusing_steps_for_remote_navigable(as<HTML::RemoteNavigable>(*container.content_navigable()), static_cast<HTML::FocusTrigger>(value));
            return;
        }
        case RustFFI::FocusAction::PublishFocusState: {
            auto& element = as<Element>(*node);
            bool focused = value & 1;
            for (auto const& focused_element : SelectorMatching::elements_that_have_the_focus(&element))
                CSS::record_element_state_changed(*focused_element, CSS::PseudoClass::Focus, focused);
            if (value & 2)
                CSS::record_element_state_changed(element, CSS::PseudoClass::FocusVisible, focused);
            return;
        }
        case RustFFI::FocusAction::InvalidateFocusPseudoClasses:
            CSS::Invalidation::invalidate_style_after_pseudo_class_state_change(CSS::PseudoClass::Focus, node, other);
            CSS::Invalidation::invalidate_style_after_pseudo_class_state_change(CSS::PseudoClass::FocusVisible, node, other);
            return;
        case RustFFI::FocusAction::UnsetSequentialFocusNavigationStartingPoint:
            as<Document>(*node).move_sequential_focus_navigation_starting_point_to(nullptr);
            return;
        }
        VERIFY_NOT_REACHED();
    }

    static void record_focus_within_state(Node const** elements, size_t count, bool matches)
    {
        for (size_t i = 0; i < count; ++i)
            CSS::record_element_state_changed(const_cast<Element&>(as<Element>(*elements[i])), CSS::PseudoClass::FocusWithin, matches);
    }

    static bool fullscreen_step(Node* node, RustFFI::FullscreenStep step, bool flag)
    {
        switch (step) {
        case RustFFI::FullscreenStep::FullscreenFlagChanged: {
            auto& element = as<Element>(*node);
            CSS::record_element_state_changed(element, CSS::PseudoClass::Fullscreen, flag);
            // NB: A fullscreen element is modal, as a dialog shown as modal is.
            auto const* dialog_element = as_if<HTML::HTMLDialogElement>(element);
            CSS::record_element_state_changed(element, CSS::PseudoClass::Modal, flag || (dialog_element && HTML::dialog_is_modal(*dialog_element)));

            // https://w3c.github.io/picture-in-picture/#fullscreen
            // It is RECOMMENDED that when a Picture-in-Picture element's fullscreen flag is set, the user agent runs
            // these steps:
            // AD-HOC: These steps are from the overhaul proposed in https://github.com/w3c/picture-in-picture/pull/260.
            if (flag && element.is_picture_in_picture_element()) {
                // 1. Let doc be the Picture-in-Picture element's node document.
                auto& document = element.document();

                // 2. Enqueue the following steps to doc's picture-in-picture parallel queue:
                //    1. Run the exit Picture-in-Picture algorithm given doc and null.
                document.page().picture_in_picture_controller().enqueue_exit(document, nullptr);
            }
            return false;
        }
        case RustFFI::FullscreenStep::UnsetIframeFullscreenFlag:
            if (auto* iframe_element = as_if<HTML::HTMLIFrameElement>(*node))
                iframe_element->set_iframe_fullscreen_flag(false);
            return false;
        case RustFFI::FullscreenStep::IframeFullscreenFlagIsSet: {
            auto* iframe_element = as_if<HTML::HTMLIFrameElement>(*node);
            return iframe_element && iframe_element->iframe_fullscreen_flag();
        }
        case RustFFI::FullscreenStep::RequestRenderingUpdate: {
            auto& document = as<Document>(*node);
            set_rendering_pending(document, RenderingPendingReason::NeedsRenderingUpdate, 1);
            document.page().client().request_frame_for(document);
            return false;
        }
        case RustFFI::FullscreenStep::FireChangeEvent:
            node->dispatch_event(Event::create_bubbling_composed(
                flag ? HTML::EventNames::webkitfullscreenchange : HTML::EventNames::fullscreenchange,
                HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(node->document()))));
            return false;
        case RustFFI::FullscreenStep::FireErrorEvent:
            node->dispatch_event(Event::create_bubbling_composed(
                flag ? HTML::EventNames::webkitfullscreenerror : HTML::EventNames::fullscreenerror,
                HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(node->document()))));
            return false;
        case RustFFI::FullscreenStep::RunRemainingExitStepsInParallel: {
            auto& document = as<Document>(*node);
            document.page().enqueue_fullscreen_exit(document, flag, nullptr, {});
            return false;
        }
        }
        VERIFY_NOT_REACHED();
    }

    static Node* fullscreen_node(Node* node, RustFFI::FullscreenNode which)
    {
        auto& document = as<Document>(*node);
        auto navigable = document.navigable();
        switch (which) {
        case RustFFI::FullscreenNode::ContainerOfNodeNavigable:
            return navigable ? navigable->container().ptr() : nullptr;
        case RustFFI::FullscreenNode::TopLevelDocument:
            if (auto* traversable = as_if<HTML::LocalTraversableNavigable>(navigable->top_level_traversable().ptr()))
                return traversable->active_document().ptr();
            return nullptr;
        }
        VERIFY_NOT_REACHED();
    }

    static void dialog_step(Node* dialog, RustFFI::DialogStep step, bool flag)
    {
        auto& element = as<HTML::HTMLElement>(*dialog);
        switch (step) {
        case RustFFI::DialogStep::ModalStateChanged:
            // NB: A fullscreen element is modal whether or not it is a dialog shown as modal.
            CSS::Invalidation::invalidate_style_after_modal_state_change(element, flag || element.is_fullscreen_element());
            return;
        case RustFFI::DialogStep::BlockingChanged:
            HTML::HTMLElement::update_inertness_after_modal_blocking_change(element);
            return;
        case RustFFI::DialogStep::OpenStateChanged:
            CSS::Invalidation::invalidate_style_after_open_state_change(element, flag);
            return;
        case RustFFI::DialogStep::QueueCloseEventTask:
            element.queue_an_element_task(HTML::Task::Source::UserInteraction, GC::create_function(GC::Heap::the(), GC::captures(element), [](auto& self) {
                auto close_event = Event::create(HTML::EventNames::close, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self)));
                self.dispatch_event(close_event);
            }));
            return;
        }
        VERIFY_NOT_REACHED();
    }

    static bool source_step(Node* element, RustFFI::SourceStep step, Node* source)
    {
        switch (step) {
        case RustFFI::SourceStep::CountRelevantMutationForImage:
            as<HTML::HTMLImageElement>(*element).update_the_image_data(true);
            return false;
        case RustFFI::SourceStep::RepublishImageDimensionsFromSource: {
            auto& image = as<HTML::HTMLImageElement>(*element);
            if (&image.dimension_attribute_source() == source)
                CSS::republish_presentational_hints(image);
            return false;
        }
        }
        VERIFY_NOT_REACHED();
    }

    static double marquee_step(Node* marquee, RustFFI::MarqueeStep step, double value, u64 generation)
    {
        auto& element = as<HTML::HTMLElement>(*marquee);
        auto& document = element.document();
        // The internal shadow tree holds its style, then the container, which holds the mover.
        auto container = [&] -> Element& { return as<Element>(*element.shadow_root()->first_child()->next_sibling()); };
        auto mover = [&] -> Element& { return as<Element>(*container().first_child()); };
        switch (step) {
        case RustFFI::MarqueeStep::CreateShadowTree: {
            auto shadow_root = ShadowRoot::create(document, element, ShadowRootMode::Closed);
            shadow_root->set_user_agent_internal(true);
            element.set_shadow_root(shadow_root);

            // The container fills the content area, and a mover that runs horizontally is as wide as its contents
            // laid out on one line.
            auto style = MUST(create_element(document, HTML::TagNames::style, Namespace::HTML));
            MUST(style->append_child(Text::create(document, R"~~~(
        :host > div {
            width: 100%;
            height: 100%;
        }
        :host(:not([direction="up" i], [direction="down" i])) > div > div {
            width: max-content;
        }
    )~~~"_utf16)));
            MUST(shadow_root->append_child(style));

            auto container = MUST(create_element(document, HTML::TagNames::div, Namespace::HTML));
            auto mover = MUST(create_element(document, HTML::TagNames::div, Namespace::HTML));
            MUST(mover->append_child(MUST(create_element(document, HTML::TagNames::slot, Namespace::HTML))));
            MUST(container->append_child(mover));
            MUST(shadow_root->append_child(container));
            return 0;
        }
        // The sizes leave out transforms, as the translation of the mover does.
        case RustFFI::MarqueeStep::ContainerWidth:
            return RustFFI::rust_dom_element_layout_metric(&container(), RustFFI::LayoutMetric::OffsetWidth);
        case RustFFI::MarqueeStep::ContainerHeight:
            return RustFFI::rust_dom_element_layout_metric(&container(), RustFFI::LayoutMetric::OffsetHeight);
        case RustFFI::MarqueeStep::MoverWidth:
            return RustFFI::rust_dom_element_layout_metric(&mover(), RustFFI::LayoutMetric::OffsetWidth);
        case RustFFI::MarqueeStep::MoverHeight:
            return RustFFI::rust_dom_element_layout_metric(&mover(), RustFFI::LayoutMetric::OffsetHeight);
        case RustFFI::MarqueeStep::MoveHorizontally:
            mover().set_attribute_value(HTML::AttributeNames::style, Utf16String::formatted("translate: {}px", value));
            return 0;
        case RustFFI::MarqueeStep::MoveVertically:
            mover().set_attribute_value(HTML::AttributeNames::style, Utf16String::formatted("translate: 0 {}px", value));
            return 0;
        case RustFFI::MarqueeStep::ResetPosition:
            if (element.shadow_root())
                mover().remove_attribute(HTML::AttributeNames::style);
            return 0;
        case RustFFI::MarqueeStep::ScheduleFrame:
            document.schedule_marquee_frame(element, generation);
            return 0;
        case RustFFI::MarqueeStep::CancelFrame:
            document.cancel_marquee_frame(element);
            return 0;
        }
        VERIFY_NOT_REACHED();
    }

    static Node* details_step(Node* details, RustFFI::DetailsStep step, bool flag)
    {
        auto& element = as<HTML::HTMLElement>(*details);
        auto& document = element.document();
        switch (step) {
        case RustFFI::DetailsStep::CreateShadowTree: {
            // https://html.spec.whatwg.org/multipage/rendering.html#the-details-and-summary-elements
            // The details element is expected to have an internal shadow tree with three child elements:
            auto shadow_root = ShadowRoot::create(document, element, ShadowRootMode::Closed);
            shadow_root->set_user_agent_internal(true);
            shadow_root->set_slot_assignment(SlotAssignmentMode::Manual);
            element.set_shadow_root(shadow_root);

            // - The first child element is a slot that is expected to take the details element's first summary
            //   element child, if any. This element has a single child summary element called the default summary
            //   which has text content that is implementation-defined (and probably locale-specific).
            // OPTIMIZATION: Nearly every details element has a summary element child, which takes the place of the
            //               default summary. So the default summary and the style element that styles it are made
            //               only for an element that has no summary element child as it is prepared for style
            //               computation, see CreateDefaultSummary below.
            auto summary_slot = MUST(create_element(document, HTML::TagNames::slot, Namespace::HTML));
            MUST(shadow_root->append_child(summary_slot));

            // - The second child element is a slot that is expected to take the details element's remaining
            //   descendants, if any. This element has no contents.
            //   This element is expected to match the '::details-content' pseudo-element.
            auto descendants_slot = MUST(create_element(document, HTML::TagNames::slot, Namespace::HTML));
            MUST(shadow_root->append_child(descendants_slot));
            descendants_slot->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::DetailsContent);
            return summary_slot.ptr();
        }
        case RustFFI::DetailsStep::CreateDefaultSummary: {
            // NB: The default summary is the child of the first child element of the internal shadow tree, the slot
            //     that takes the summary.
            auto shadow_root = element.shadow_root();
            auto& summary_slot = as<Element>(*shadow_root->first_child());
            auto default_summary = MUST(create_element(document, HTML::TagNames::summary, Namespace::HTML));
            MUST(default_summary->append_child(Text::create(document, "Details"_utf16)));
            MUST(summary_slot.append_child(default_summary));

            // - The third child element is either a link or style element with the following styles for the default
            //   summary:
            auto style = MUST(create_element(document, HTML::TagNames::style, Namespace::HTML));
            auto style_text = Text::create(document, R"~~~(
        :host summary {
            display: list-item;
            counter-increment: list-item 0;
            list-style: disclosure-closed inside;
        }
        :host([open]) summary {
            list-style-type: disclosure-open;
        }
    )~~~"_utf16);
            MUST(style->append_child(style_text));
            MUST(shadow_root->append_child(style));
            return nullptr;
        }
        case RustFFI::DetailsStep::DefaultSummaryMayBeNeeded:
            // NB: An element that has not arrived in the style engine yet is prepared for style computation as it
            //     arrives, see HTMLElement::prepare_for_style_computation().
            if (element.is_connected() && element.style_node_id() != 0)
                document.style_computer().style_engine().note_element_awaiting_preparation_for_style_computation(element);
            return nullptr;
        case RustFFI::DetailsStep::UpdateShadowTreeStyle: {
            // https://html.spec.whatwg.org/multipage/rendering.html#the-details-and-summary-elements:the-details-element-6
            // This element is expected to have its style attribute set to "display: block; content-visibility: hidden;"
            // when the details element does not have an open attribute. When it does have the open attribute, the style
            // attribute is expected to be set to "display: block;".
            auto shadow_root = element.shadow_root();
            auto& descendants_slot = as<Element>(*shadow_root->first_child()->next_sibling());
            if (flag) {
                descendants_slot.set_attribute_value(HTML::AttributeNames::style, R"~~~(
            display: block;
        )~~~"_utf16);
            } else {
                descendants_slot.set_attribute_value(HTML::AttributeNames::style, R"~~~(
            display: block;
            content-visibility: hidden;
        )~~~"_utf16);
            }
            shadow_root->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::DetailsElementOpenedOrClosed);
            return nullptr;
        }
        case RustFFI::DetailsStep::OpenStateChanged:
            CSS::Invalidation::invalidate_style_after_open_state_change(element, flag);
            return nullptr;
        }
        VERIFY_NOT_REACHED();
    }

    static u64 queue_toggle_event_task(Node* node, RustFFI::ToggleTaskTracker tracker, bool old_state_is_open, bool new_state_is_open, Node* source)
    {
        auto& element = as<HTML::HTMLElement>(*node);
        auto old_state = old_state_is_open ? "open"_utf16_fly_string : "closed"_utf16_fly_string;
        auto new_state = new_state_is_open ? "open"_utf16_fly_string : "closed"_utf16_fly_string;
        GC::Ptr<HTML::HTMLElement> source_element = as_if<HTML::HTMLElement>(source);
        auto task_id = element.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(element, old_state, new_state, source_element, tracker), [](auto& self, auto& old_state, auto& new_state, auto& source, auto tracker) {
            // NB: These are the steps of the task that queuing a details toggle event task and queuing a popover
            //     toggle event task queue. The source is null for a details element.
            // 1. Fire an event named toggle at element, using ToggleEvent, with the oldState attribute initialized to
            //    oldState, the newState attribute initialized to newState, and the source attribute initialized to
            //    source.
            self.dispatch_event(HTML::create_toggle_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self)), HTML::EventNames::toggle, {}, old_state, new_state, source));

            // 2. Set element's popover toggle task tracker to null.
            // NB: libweb_rust sets the details or popover toggle task tracker that `tracker` names to null.
            RustFFI::rust_html_toggle_task_ran(&self, tracker);
        }));
        return task_id.value();
    }

    static void option_step(Node* option, RustFFI::OptionStep step)
    {
        auto& element = as<HTML::HTMLOptionElement>(*option);
        auto selected = step == RustFFI::OptionStep::SelectednessChangedToTrue;
        CSS::Invalidation::invalidate_style_after_option_selected_state_change(element, selected);
        // The accessibility tree reports this state, with nothing else about the element changing.
        auto& document = element.document();
        if (document.page().accessibility_interested())
            document.invalidate_cached_accessibility_data(element);
        document.bump_option_selectedness_version();
    }

    static bool select_step(Node* select, RustFFI::SelectStep step, Node* other, bool flag)
    {
        // NB: An option leaves the list box of its old select element where it has no new one, see
        //     Rust/src/html/select_rendering.rs, which passes the option for the select element then.
        if (step == RustFFI::SelectStep::RemoveShadowRootOfOption) {
            as<Element>(*other).set_shadow_root(nullptr);
            return false;
        }
        auto& element = as<HTML::HTMLSelectElement>(*select);
        switch (step) {
        case RustFFI::SelectStep::FireInputAndChangeEvents: {
            // 4. Fire an event named input at element, with the bubbles and composed attributes initialized to true.
            auto input_event = Event::create(HTML::relevant_settings_object(element), HTML::EventNames::input);
            input_event->set_bubbles(true);
            input_event->set_composed(true);
            element.dispatch_event(input_event);

            // 5. Fire an event named change at element, with the bubbles attribute initialized to true.
            auto change_event = Event::create(HTML::relevant_settings_object(element), HTML::EventNames::change);
            change_event->set_bubbles(true);
            element.dispatch_event(change_event);
            return false;
        }
        case RustFFI::SelectStep::QueueListBoxUpdate:
            element.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(element), [](HTML::HTMLSelectElement& self) {
                RustFFI::rust_html_select_update_list_box(&self);
            }));
            return false;
        case RustFFI::SelectStep::QueuePickerUpdate:
            element.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(element), [](HTML::HTMLSelectElement& self) {
                RustFFI::rust_html_select_update_picker(&self);
            }));
            return false;
        case RustFFI::SelectStep::IsInShownDocument:
            return element.document().navigable() && element.document().is_fully_active();
        case RustFFI::SelectStep::ClosePicker:
            element.document().page().close_select_dropdown_of(element);
            return false;
        case RustFFI::SelectStep::ListenForListBoxMousedown: {
            auto mousedown_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(element), GC::create_function(GC::Heap::the(), GC::captures(element), [](HTML::HTMLSelectElement& self, Event* event) {
                if (!event)
                    return;
                auto mouse_event = UIEvents::mouse_event_attributes(*event);
                if (!mouse_event.has_value())
                    return;
                RustFFI::ListBoxModifiers modifiers { mouse_event->ctrl_key(), mouse_event->meta_key(), mouse_event->shift_key() };
                RustFFI::rust_html_select_list_box_mousedown(&self, as_if<Node>(event->target().ptr()), mouse_event->button, modifiers);
            }));
            as<Element>(*other).add_event_listener(UIEvents::EventNames::mousedown, IDLEventListener::create(mousedown_callback), {});
            return false;
        }
        case RustFFI::SelectStep::OpenStateChanged:
            CSS::Invalidation::invalidate_style_after_select_open_state_change(element, flag);
            return false;
        case RustFFI::SelectStep::ScrollOptionIntoView: {
            HTML::ScrollIntoViewOptions scroll_options;
            scroll_options.block = Bindings::ScrollLogicalPosition::Nearest;
            scroll_options.inline_ = Bindings::ScrollLogicalPosition::Nearest;
            as<Element>(*other).scroll_into_view(scroll_options, nullptr);
            return false;
        }
        case RustFFI::SelectStep::ForgetTypeAhead:
            HTML::forget_select_type_ahead(element);
            return false;
        case RustFFI::SelectStep::TypeAheadIsSearching:
            return type_ahead_search().select == element.unique_id() && type_ahead_search().search.is_searching();
        case RustFFI::SelectStep::RemoveShadowRootOfOption:
            VERIFY_NOT_REACHED();
        case RustFFI::SelectStep::HasTransientActivation: {
            auto* window = as_if<HTML::Window>(*element.document().relevant_global_event_target());
            return window && window->has_transient_activation();
        }
        case RustFFI::SelectStep::ConsumeUserActivation:
            HTML::relevant_window(element).consume_user_activation();
            return false;
        case RustFFI::SelectStep::IsSameOriginWithTopLevelOrigin: {
            auto& settings = HTML::relevant_settings_object(element);
            return settings.origin().is_same_origin(settings.top_level_origin.value());
        }
        case RustFFI::SelectStep::MeetsFocusableAreaRenderingRequirements:
            return element.meets_focusable_area_rendering_requirements();
        }
        VERIFY_NOT_REACHED();
    }

    static bool request_select_dropdown(Node* select, ReadonlySpan<RustFFI::SelectPickerItem> picker_items)
    {
        auto& element = as<HTML::HTMLSelectElement>(*select);
        Vector<HTML::SelectItem> items;
        Optional<HTML::SelectItemOptionGroup> group;
        for (auto const& item : picker_items) {
            auto label = Utf16String::adopt_raw(item.label);
            auto value = Utf16String::adopt_raw(item.value);
            switch (item.kind) {
            case RustFFI::SelectPickerItemKind::Option: {
                HTML::SelectItemOption option { item.id, item.selected, item.disabled, move(label), move(value) };
                if (group.has_value())
                    group->items.append(move(option));
                else
                    items.append(move(option));
                break;
            }
            case RustFFI::SelectPickerItemKind::GroupStart:
                group = HTML::SelectItemOptionGroup { move(label), {} };
                break;
            case RustFFI::SelectPickerItemKind::GroupEnd:
                items.append(group.release_value());
                break;
            case RustFFI::SelectPickerItemKind::Separator:
                items.append(HTML::SelectItemSeparator {});
                break;
            }
        }

        auto navigable = element.document().navigable();
        if (!navigable)
            return false;
        auto weak_element = GC::Weak<HTML::HTMLSelectElement> { element };
        CSSPixelRect rect;
        RustFFI::rust_dom_element_bounding_client_rect(&element, &rect);
        auto position = navigable->to_page_position(CSSPixelPoint { rect.x(), rect.bottom() });
        return element.document().page().did_request_select_dropdown(weak_element, navigable->local_root()->id(), position, rect.width(), move(items));
    }

    static i64 select_type_ahead(Node* select, u32 code_point, size_t count, i64 current, RustFFI::TypeAheadLabelAt label_at, void const* context)
    {
        auto& search = type_ahead_search();
        if (search.select != select->unique_id())
            search = { select->unique_id(), {} };
        auto found = search.search.find(Utf16String::from_code_point(code_point), count, current < 0 ? Optional<size_t> {} : static_cast<size_t>(current), [&](size_t index) {
            return Utf16String::adopt_raw(label_at(context, index));
        });
        return found.has_value() ? static_cast<i64>(*found) : -1;
    }

    static Node* create_user_agent_shadow_root(Node* host, bool manual_slot_assignment)
    {
        auto& element = as<Element>(*host);
        auto shadow_root = ShadowRoot::create(element.document(), element, ShadowRootMode::Closed);
        shadow_root->set_user_agent_internal(true);
        if (manual_slot_assignment)
            shadow_root->set_slot_assignment(SlotAssignmentMode::Manual);
        element.set_shadow_root(shadow_root);
        return shadow_root.ptr();
    }

    static void data_list_step(Node* data_list, RustFFI::DataListStep step, Node* root)
    {
        auto& element = as<HTML::HTMLDataListElement>(*data_list);
        switch (step) {
        case RustFFI::DataListStep::QueueInputNotification:
            element.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(element), [](HTML::HTMLDataListElement& self) {
                RustFFI::rust_html_data_list_input_notification_ran(&self);
                self.root().for_each_in_inclusive_subtree_of_type<HTML::HTMLInputElement>([&](HTML::HTMLInputElement& input) {
                    if (auto list = input.get_attribute(HTML::AttributeNames::list); list.has_value() && self.id() == *list)
                        input.suggestions_source_element_did_change();
                    return TraversalDecision::Continue;
                });
            }));
            return;
        case RustFFI::DataListStep::QueueInputNotificationInTree:
            element.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *root }), [](GC::Ref<Node>& root) {
                root->for_each_in_inclusive_subtree_of_type<HTML::HTMLInputElement>([](HTML::HTMLInputElement& input) {
                    if (input.has_attribute(HTML::AttributeNames::list))
                        input.suggestions_source_element_did_change();
                    return TraversalDecision::Continue;
                });
            }));
            return;
        }
        VERIFY_NOT_REACHED();
    }

    static void remove_task(u64 task_id)
    {
        HTML::main_thread_event_loop().task_queue().remove_tasks_matching([&](auto const& task) {
            return task.id() == HTML::TaskID { task_id };
        });
    }

    static Node* navigable_container(Node* node)
    {
        auto navigable = node->document().navigable();
        if (!navigable)
            return nullptr;
        return navigable->container().ptr();
    }

    static Node* appropriate_template_contents_owner_document(Node* document)
    {
        return as<Document>(*document).appropriate_template_contents_owner_document().ptr();
    }

    static Node* manual_slot_assignment(Node* slottable)
    {
        return SlottableMixin::manual_slot_assignment(*slottable).ptr();
    }

    static void set_manual_slot_assignment(Node* slottable, Node* slot)
    {
        SlottableMixin::set_manual_slot_assignment(*slottable, slot ? &as<HTML::HTMLSlotElement>(*slot) : nullptr);
    }

    static void invalidate_cached_accessibility_data(Node* node)
    {
        if (node->document().page().accessibility_interested())
            node->document().invalidate_cached_accessibility_data(*node);
    }

    static void form_owner_changed(Node* element, Node*)
    {
        auto& html_element = as<HTML::HTMLElement>(*element);
        html_element.document().bump_form_controls_version();
        if (auto* input = as_if<HTML::HTMLInputElement>(html_element))
            input->form_owner_changed();
    }

    static void enqueue_form_associated_callback_reaction(Node* element, Node* form)
    {
        as<HTML::HTMLElement>(*element).enqueue_a_form_associated_callback_reaction(form ? &as<HTML::HTMLFormElement>(*form) : nullptr);
    }

    static void set_has_form_or_fieldset_element(Node* document)
    {
        as<Document>(*document).set_has_form_or_fieldset_element();
    }

    static bool click_labeled_control(Node* label, Event* event, Node* control)
    {
        auto& document = label->document();
        auto const& mouse_event = as<UIEvents::UIEvent>(*event);
        auto mouse_event_attributes = UIEvents::mouse_event_attributes(mouse_event);
        VERIFY(mouse_event_attributes.has_value());

        // NB: If a click was fired after a drag selection was made on the label element, do not propagate the click
        //     event to the input element. This allows the user to e.g. copy the label's text.
        if (event->type() == HTML::EventNames::click) {
            auto selection = document.get_selection();
            if (mouse_event.detail() == 1 && selection && !selection->is_collapsed())
                return false;
        }

        auto& control_element = as<HTML::HTMLElement>(*control);
        auto click_event = UIEvents::create_mouse_event_from_mouse_event(mouse_event, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*label)));

        // NB: Ensure layout is up to date before accessing the control's committed box.
        Layout::ForcedReadScope read { document };
        document.update_layout(UpdateLayoutReason::HTMLLabelElementActivationBehavior);

        // Recompute offsetX/offsetY relative to the control element, since the original values are relative to the label.
        auto const* layout_node = control_element.layout_node(read);
        if (layout_node && Painting::has_committed_box(*layout_node)) {
            auto offset = Painting::mouse_event_offset(*layout_node, { CSSPixels::nearest_value_for(mouse_event_attributes->client_x), CSSPixels::nearest_value_for(mouse_event_attributes->client_y) });
            UIEvents::set_mouse_event_offset(click_event, AK::round(offset.x().to_double()), AK::round(offset.y().to_double()));
        }

        click_event->set_bubbles(true);
        click_event->set_cancelable(true);
        click_event->set_composed(true);
        click_event->set_is_trusted(event->is_trusted());
        control_element.dispatch_event(click_event);
        return true;
    }

    static void* create_dom_token_list(Node* element, RustFFI::TokenListAttribute attribute)
    {
        switch (attribute) {
        case RustFFI::TokenListAttribute::For:
            return DOMTokenList::create(as<Element>(*element), HTML::AttributeNames::for_).ptr();
        case RustFFI::TokenListAttribute::Rel:
            return DOMTokenList::create(as<Element>(*element), HTML::AttributeNames::rel).ptr();
        case RustFFI::TokenListAttribute::Sizes:
            return DOMTokenList::create(as<Element>(*element), HTML::AttributeNames::sizes).ptr();
        case RustFFI::TokenListAttribute::Blocking:
            return DOMTokenList::create(as<Element>(*element), HTML::AttributeNames::blocking).ptr();
        case RustFFI::TokenListAttribute::Sandbox:
            return DOMTokenList::create(as<Element>(*element), HTML::AttributeNames::sandbox).ptr();
        }
        VERIFY_NOT_REACHED();
    }

    static void dom_token_list_attribute_changed(void* list)
    {
        static_cast<DOMTokenList*>(list)->associated_attribute_changed();
    }

    static void enqueue_form_disabled_callback_reaction(Node* element, bool is_disabled)
    {
        as<HTML::HTMLElement>(*element).enqueue_a_form_disabled_callback_reaction(is_disabled);
    }

    static void enqueue_form_reset_callback_reaction(Node* element)
    {
        as<HTML::HTMLElement>(*element).enqueue_a_custom_element_callback_reaction(HTML::CustomElementReactionNames::formResetCallback);
    }

    static void run_reset_algorithm(Node* element)
    {
        as<HTML::HTMLElement>(*element).reset_algorithm();
    }

    static void append_presentational_hints(void* list, ReadonlySpan<RustFFI::FfiPresentationalHint> hints)
    {
        auto& list_hints = *static_cast<Vector<CSS::PresentationalHint>*>(list);
        list_hints.ensure_capacity(list_hints.size() + hints.size());
        for (auto const& hint : hints)
            list_hints.unchecked_append({ static_cast<CSS::PropertyID>(hint.property_id), CSS::RustStyleValueHandle { static_cast<CSS::StyleValueFFI::StyleValueData const*>(hint.value) } });
    }
};

template<RustFFI::InsertionKind kind>
static constexpr RustFFI::InsertionHooks s_rust_insertion_hooks {
    .run_insertion_steps = RustDOMHooks::run_insertion_steps<kind>,
    .end_insertion = RustDOMHooks::end_insertion<kind>,
};

static constexpr RustFFI::DomHooks s_rust_dom_hooks {
    .insertion = s_rust_insertion_hooks<RustFFI::InsertionKind::Dom>,
    .parser_insertion = s_rust_insertion_hooks<RustFFI::InsertionKind::Parser>,
    .begin_insertion = RustDOMHooks::begin_insertion,
    .with_subtree_insertion_scope = RustDOMHooks::with_subtree_insertion_scope,
    .inserted_into_connected_children = RustDOMHooks::inserted_into_connected_children,
    .run_post_connection_steps = RustDOMHooks::run_post_connection_steps,
    .schedule_list_item_renumbering = RustDOMHooks::schedule_list_item_renumbering,
    .schedule_list_item_renumbering_for_list_owner = RustDOMHooks::schedule_list_item_renumbering_for_list_owner,
    .begin_removing_all_children = RustDOMHooks::begin_removing_all_children,
    .end_removing_all_children = RustDOMHooks::end_removing_all_children,
    .prepare_removal = RustDOMHooks::prepare_removal,
    .after_removal_unlink = RustDOMHooks::after_removal_unlink,
    .finish_removal = RustDOMHooks::finish_removal,
    .run_removing_steps = RustDOMHooks::run_removing_steps,
    .adopt_from_other_document = RustDOMHooks::adopt_from_other_document,
    .moving = {
        .begin_move = RustDOMHooks::begin_move,
        .after_link = RustDOMHooks::after_move_link,
        .run_moving_steps = RustDOMHooks::run_moving_steps,
        .end_move = RustDOMHooks::end_move,
    },
    .cloning = {
        .clone_single_node = RustDOMHooks::clone_single_node,
        .run_element_cloning_steps = RustDOMHooks::run_element_cloning_steps,
        .attach_shadow_root_copy = RustDOMHooks::attach_shadow_root_copy,
    },
    .slots = {
        .assigned_slot_changed = RustDOMHooks::assigned_slot_changed,
        .slot_changed = RustDOMHooks::slot_changed,
        .shadow_root_needs_slot_assignment = RustDOMHooks::shadow_root_needs_slot_assignment,
    },
    .live_range_boundary_points_set = RustDOMHooks::live_range_boundary_points_set,
    .range_boundary_points_set = RustRangeHooks::range_boundary_points_set,
    .range_collapsed = RustRangeHooks::range_collapsed,
    .create_range = RustDOMHooks::create_range,
    .collection_filter_matches = RustDOMHooks::collection_filter_matches,
    .collection_named_item = RustDOMHooks::collection_named_item,
    .ensure_rare_data = RustDOMHooks::ensure_rare_data,
    .create_collection = RustDOMHooks::create_collection,
    .mutation_side_effects = RustDOMHooks::mutation_side_effects,
    .enqueue_mutation_records = RustDOMHooks::enqueue_mutation_records,
    .transient_registered_observer_added = RustDOMHooks::transient_registered_observer_added,
    .attribute_changed = RustAttributeHooks::attribute_changed,
    .synchronize_style_attribute = RustAttributeHooks::synchronize_style_attribute,
    .ensure_attribute_map = [](Node* element) { (void)static_cast<Element&>(*element).attributes(); },
    .trusted_types_compliant_attribute_value = RustAttributeHooks::trusted_types_compliant_attribute_value,
    .character_data_replaced = RustCharacterDataHooks::character_data_replaced,
    .selection_range_changed = Selection::RustSelectionHooks::selection_range_changed,
    .selection_moved_by_user = Selection::RustSelectionHooks::selection_moved_by_user,
    .window_inner_height = Selection::RustSelectionHooks::window_inner_height,
    .style_engine_staged_first_input = RustDOMHooks::style_engine_staged_first_input,
    .custom_element_definition_disables_shadow = RustDOMHooks::custom_element_definition_disables_shadow,
    .construct_shadow_root = RustDOMHooks::construct_shadow_root,
    .drop_hook_exception = [](RustFFI::HookException* exception) { WebIDL::discard_exception(take_hook_exception(*exception)); },
    .presentational_hints = {
        .is_presentational_hint = RustDOMHooks::is_presentational_hint,
        .apply_presentational_hints = RustDOMHooks::apply_presentational_hints,
        .append_presentational_hints = RustDOMHooks::append_presentational_hints,
    },
    .box_kind = RustDOMHooks::box_kind,
    .element_steps = {
        .document_title_changed = RustDOMHooks::document_title_changed,
        .image_map_areas_need_publication = RustDOMHooks::image_map_areas_need_publication,
        .disabled_state_may_have_changed = RustDOMHooks::disabled_state_may_have_changed,
        .form_owner_changed = RustDOMHooks::form_owner_changed,
        .enqueue_form_associated_callback_reaction = RustDOMHooks::enqueue_form_associated_callback_reaction,
        .set_has_form_or_fieldset_element = RustDOMHooks::set_has_form_or_fieldset_element,
        .click_labeled_control = RustDOMHooks::click_labeled_control,
        .create_dom_token_list = RustDOMHooks::create_dom_token_list,
        .dom_token_list_attribute_changed = RustDOMHooks::dom_token_list_attribute_changed,
        .enqueue_form_disabled_callback_reaction = RustDOMHooks::enqueue_form_disabled_callback_reaction,
        .enqueue_form_reset_callback_reaction = RustDOMHooks::enqueue_form_reset_callback_reaction,
        .run_reset_algorithm = RustDOMHooks::run_reset_algorithm,
        .create_html_element = RustDOMHooks::create_html_element,
        .create_user_agent_shadow_root = RustDOMHooks::create_user_agent_shadow_root,
        .svg_title_element_set_text = RustDOMHooks::svg_title_element_set_text,
        .obtain_theme_color = RustDOMHooks::obtain_theme_color,
        .obtain_supported_color_schemes = RustDOMHooks::obtain_supported_color_schemes,
        .set_referrer_policy_from_meta_content = RustDOMHooks::set_referrer_policy_from_meta_content,
        .run_shared_declarative_refresh_steps = RustDOMHooks::run_shared_declarative_refresh_steps,
        .set_pragma_set_default_language = RustDOMHooks::set_pragma_set_default_language,
        .enforce_meta_content_security_policy = RustDOMHooks::enforce_meta_content_security_policy,
        .first_base_elements_changed = RustDOMHooks::first_base_elements_changed,
        .encoding_parse_and_serialize_url = RustDOMHooks::encoding_parse_and_serialize_url,
        .parse_and_serialize_url_with_fallback_base_url = RustDOMHooks::parse_and_serialize_url_with_fallback_base_url,
        .navigable_container = RustDOMHooks::navigable_container,
        .appropriate_template_contents_owner_document = RustDOMHooks::appropriate_template_contents_owner_document,
        .manual_slot_assignment = RustDOMHooks::manual_slot_assignment,
        .set_manual_slot_assignment = RustDOMHooks::set_manual_slot_assignment,
        .invalidate_cached_accessibility_data = RustDOMHooks::invalidate_cached_accessibility_data,
        .set_link_color = RustDOMHooks::set_link_color,
        .encoding_parse_url = RustDOMHooks::encoding_parse_url,
        .serialize_origin_of_url = RustDOMHooks::serialize_origin_of_url,
        .hyperlink_state_changed = RustDOMHooks::hyperlink_state_changed,
        .hyperlink_activation_facts = RustDOMHooks::hyperlink_activation_facts,
        .follow_the_hyperlink = RustDOMHooks::follow_the_hyperlink,
        .download_the_hyperlink = RustDOMHooks::download_the_hyperlink,
        .area_shape_changed = RustDOMHooks::area_shape_changed,
        .create_slider_shadow_tree = RustDOMHooks::create_slider_shadow_tree,
        .set_slider_fill_width = RustDOMHooks::set_slider_fill_width,
        .meter_value_state_changed = RustDOMHooks::meter_value_state_changed,
        .invalidate_style_after_validity_change = RustDOMHooks::invalidate_style_after_validity_change,
        .is_fully_active = RustDOMHooks::is_fully_active,
        .is_search_cancel_button = RustDOMHooks::is_search_cancel_button,
        .constraint_flags = RustDOMHooks::constraint_flags,
        .input_step = RustDOMHooks::input_step,
        .input_type_changed = RustDOMHooks::input_type_changed,
        .format_date_time_parts = HTML::HTMLInputElement::format_date_time_parts,
        .text_area_step = RustDOMHooks::text_area_step,
        .text_control_step = RustDOMHooks::text_control_step,
        .input_string = RustDOMHooks::input_string,
        .before_stepping_by_user_interaction = RustDOMHooks::before_stepping_by_user_interaction,
        .form_step = RustDOMHooks::form_step,
        .form_string = RustDOMHooks::form_string,
        .fire_formdata_event = RustDOMHooks::fire_formdata_event,
        .selected_files = RustDOMHooks::selected_files,
        .face_submission_value = RustDOMHooks::face_submission_value,
        .choose_a_navigable_for_form = RustDOMHooks::choose_a_navigable_for_form,
        .plan_form_navigation = RustDOMHooks::plan_form_navigation,
        .create_form_controls_collection = RustDOMHooks::create_form_controls_collection,
        .form_controls_collection_length = RustDOMHooks::form_controls_collection_length,
        .form_controls_collection_item = RustDOMHooks::form_controls_collection_item,
        .fire_command_event = RustDOMHooks::fire_command_event,
        .popover_step = RustDOMHooks::popover_step,
        .fire_beforetoggle_event = RustDOMHooks::fire_beforetoggle_event,
        .close_watcher_manager = RustDOMHooks::close_watcher_manager,
        .window_step = RustDOMHooks::window_step,
        .fire_cancel_event = RustDOMHooks::fire_cancel_event,
        .update_layout_for_caret_navigation = RustDOMHooks::update_layout_for_caret_navigation,
        .node_for_style_node = RustDOMHooks::node_for_style_node,
        .resolved_value = RustDOMHooks::resolved_value,
        .inline_style_declarations = RustDOMHooks::inline_style_declarations,
        .fire_an_untrusted_synthetic_click_event = RustDOMHooks::fire_an_untrusted_synthetic_click_event,
        .focus_step = RustDOMHooks::focus_step,
        .focus_action = RustDOMHooks::focus_action,
        .record_focus_within_state = RustDOMHooks::record_focus_within_state,
        .fullscreen_step = RustDOMHooks::fullscreen_step,
        .fullscreen_node = RustDOMHooks::fullscreen_node,
        .dialog_step = RustDOMHooks::dialog_step,
        .top_layer_step = RustDOMHooks::top_layer_step,
        .details_step = RustDOMHooks::details_step,
        .marquee_step = RustDOMHooks::marquee_step,
        .queue_toggle_event_task = RustDOMHooks::queue_toggle_event_task,
        .remove_task = RustDOMHooks::remove_task,
        .option_step = RustDOMHooks::option_step,
        .select_step = RustDOMHooks::select_step,
        .request_select_dropdown = RustDOMHooks::request_select_dropdown,
        .select_type_ahead = RustDOMHooks::select_type_ahead,
        .data_list_step = RustDOMHooks::data_list_step,
        .source_step = RustDOMHooks::source_step,
        .media_step = HTML::HTMLMediaElement::rust_media_step,
        .media_position = HTML::HTMLMediaElement::rust_media_position,
        .queue_media_element_task = HTML::HTMLMediaElement::rust_queue_media_element_task,
        .media_buffered_ahead = HTML::HTMLMediaElement::rust_media_buffered_ahead,
        .set_media_error = HTML::HTMLMediaElement::rust_set_media_error,
        .script_step = HTML::HTMLOrSVGScriptElement::rust_script_step,
        .image_step = HTML::HTMLImageElement::rust_image_step,
        .image_request_step = HTML::HTMLImageElement::rust_image_request_step,
        .queue_image_continuation = HTML::web_rust_html_image_queue_continuation,
        .link_step = HTML::HTMLLinkElement::rust_link_step,
        .rendered_text_box = HTML::HTMLElement::rust_rendered_text_box,
        .aria_step = HTML::HTMLElement::rust_aria_step,
        .offset_parent_step = HTML::HTMLElement::rust_offset_parent_step,
        .prepare_geometry_read = Element::rust_prepare_geometry_read,
        .scroll_step = Element::rust_scroll_step,
        .html_serialization_step = RustDOMHooks::html_serialization_step,
        .accessible_name_step = RustDOMHooks::accessible_name_step,
        .accessible_name_elements = RustDOMHooks::accessible_name_elements,
        .directionality_step = RustDOMHooks::directionality_step,
        .cached_text_segmenter = RustDOMHooks::cached_text_segmenter,
    },
    .editing = {
        .dispatch_history_input_event = Editing::RustEditingHooks::dispatch_history_input_event,
        .editing_history_state_changed = Editing::RustEditingHooks::editing_history_state_changed,
        .create_element_named = Editing::RustEditingHooks::create_element_named,
        .set_inline_style_property = Editing::RustEditingHooks::set_inline_style_property,
        .parse_a_css_color = Editing::RustEditingHooks::parse_a_css_color,
        .author_style_sheet_sets_white_space = Editing::RustEditingHooks::author_style_sheet_sets_white_space,
        .create_contextual_fragment = Editing::RustEditingHooks::create_contextual_fragment,
        .inline_style_without_redundant_declarations = Editing::RustEditingHooks::inline_style_without_redundant_declarations,
        .materialized_legacy_font_color = Editing::RustEditingHooks::materialized_legacy_font_color,
        .script_edits_for_the_user = Editing::RustEditingHooks::script_edits_for_the_user,
        .did_make_user_edit = Editing::RustEditingHooks::did_make_user_edit,
        .perform_clipboard_action = Editing::RustEditingHooks::perform_clipboard_action,
        .text_content_of_html_fragment = Editing::RustEditingHooks::text_content_of_html_fragment,
        .text_control_did_user_edit = HTML::FormAssociatedTextControlElement::did_user_edit,
        .finish_editing_command = Editing::RustEditingHooks::finish_editing_command,
        .request_spell_check = Editing::RustEditingHooks::request_spell_check,
        .is_accepted_spelling_word = Editing::RustEditingHooks::is_accepted_spelling_word,
        .spelling_markers_changed = Editing::RustEditingHooks::spelling_markers_changed,
        .request_writing_suggestion = Editing::RustEditingHooks::request_writing_suggestion,
        .writing_suggestion_changed = Editing::RustEditingHooks::writing_suggestion_changed,
        .can_draw_writing_suggestion_at = Editing::RustEditingHooks::can_draw_writing_suggestion_at,
    },
    .key_input = {
        .state = Web::EventHandler::key_input_state,
        .fire_key_event = Web::EventHandler::fire_key_event,
        .fire_text_input_event = Web::EventHandler::fire_text_input_event,
        .fire_beforeinput_event = Web::EventHandler::fire_beforeinput_event,
        .fire_input_event_sequence = Web::EventHandler::fire_input_event_sequence,
        .input_events_target_edit = Web::EventHandler::input_events_target_edit,
        .input_events_target_move = Web::EventHandler::input_events_target_move,
        .event_handler_step = Web::EventHandler::key_input_step,
        .content_navigable_event_handler = Web::EventHandler::content_navigable_event_handler,
        .hosted_focused_navigable_event_handler = Web::EventHandler::hosted_focused_navigable_event_handler,
        .keyboard_activation_target = Web::EventHandler::keyboard_activation_target,
        .fire_a_trusted_synthetic_click_event = Web::EventHandler::fire_a_trusted_synthetic_click_event,
        .show_the_picker_if_applicable = Web::EventHandler::show_the_picker_if_applicable,
        .scroll_for_key = Web::EventHandler::scroll_for_key,
        .script_may_access_clipboard = Web::EventHandler::script_may_access_clipboard,
        .fire_clipboard_event = Web::EventHandler::fire_clipboard_event,
        .copy_selected_contents = Web::EventHandler::copy_selected_contents,
    },
};

static struct RustDOMHooksRegistration {
    RustDOMHooksRegistration()
    {
        RustFFI::rust_dom_register_hooks(&s_rust_dom_hooks);
        HTML::web_html_register_entry_list_ops();
    }
} s_rust_dom_hooks_registration;

}

namespace Web::HTML {

void forget_select_type_ahead(HTMLSelectElement const& select)
{
    if (DOM::type_ahead_search().select == select.unique_id())
        DOM::type_ahead_search() = {};
}

}

namespace Web::Bindings {

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-beforehtmlunsafe
WebIDL::ExceptionOr<void> before_html_unsafe(DOM::Node& node, Variant<GC::Ref<TrustedTypes::TrustedHTML>, Utf16String> const& html, Variant<SetHTMLUnsafeOptions, GC::Ref<TrustedTypes::TrustedHTMLParserOptions>> const& options)
{
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Node beforeHTMLUnsafe".
    auto const [compliant_html, compliant_options] = TRY(TrustedTypes::get_trusted_type_compliant_input(
        HTML::relevant_settings_object(node),
        html,
        options,
        TrustedTypes::InjectionSink::Node_beforeHTMLUnsafe));

    // 2. Let parent be the parent for HTML insertion given this.
    auto parent = TRY(HTML::parent_for_html_insertion(node));

    // 3. If parent is null, then return.
    if (!parent.has_value())
        return {};

    // 4. Filter and pre-insert HTML given parent, this, compliantHTML, compliantOptions, and Unsafe.
    return HTML::filter_and_pre_insert_html(*parent, node, compliant_html.utf16_view(), HTML::to_sanitizer_options(compliant_options), HTML::FragmentParserMode::Unsafe);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-afterhtmlunsafe
WebIDL::ExceptionOr<void> after_html_unsafe(DOM::Node& node, Variant<GC::Ref<TrustedTypes::TrustedHTML>, Utf16String> const& html, Variant<SetHTMLUnsafeOptions, GC::Ref<TrustedTypes::TrustedHTMLParserOptions>> const& options)
{
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Node afterHTMLUnsafe".
    auto const [compliant_html, compliant_options] = TRY(TrustedTypes::get_trusted_type_compliant_input(
        HTML::relevant_settings_object(node),
        html,
        options,
        TrustedTypes::InjectionSink::Node_afterHTMLUnsafe));

    // 2. Let parent be the parent for HTML insertion given this.
    auto parent = TRY(HTML::parent_for_html_insertion(node));

    // 3. If parent is null, then return.
    if (!parent.has_value())
        return {};

    // 4. Filter and pre-insert HTML given parent, this's next sibling, compliantHTML, compliantOptions, and Unsafe.
    return HTML::filter_and_pre_insert_html(*parent, node.next_sibling(), compliant_html.utf16_view(), HTML::to_sanitizer_options(compliant_options), HTML::FragmentParserMode::Unsafe);
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-replacewithhtmlunsafe
WebIDL::ExceptionOr<void> replace_with_html_unsafe(DOM::Node& node, Variant<GC::Ref<TrustedTypes::TrustedHTML>, Utf16String> const& html, Variant<SetHTMLUnsafeOptions, GC::Ref<TrustedTypes::TrustedHTMLParserOptions>> const& options)
{
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Node replaceWithHTMLUnsafe".
    auto const [compliant_html, compliant_options] = TRY(TrustedTypes::get_trusted_type_compliant_input(
        HTML::relevant_settings_object(node),
        html,
        options,
        TrustedTypes::InjectionSink::Node_replaceWithHTMLUnsafe));

    // 2. Let parent be the parent for HTML insertion given this.
    auto parent = TRY(HTML::parent_for_html_insertion(node));

    // 3. If parent is null, then return.
    if (!parent.has_value())
        return {};

    // 4. Filter and replace with HTML given parent, this, compliantHTML, compliantOptions, and Unsafe.
    return HTML::filter_and_replace_with_html(*parent, node, compliant_html.utf16_view(), HTML::to_sanitizer_options(compliant_options), HTML::FragmentParserMode::Unsafe);
}

}
