/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Badge.h>
#include <AK/Concepts.h>
#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Animations/Animatable.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/PresentationalHint.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/StyleProperty.h>
#include <LibWeb/DOM/ChildNode.h>
#include <LibWeb/DOM/ElementData.h>
#include <LibWeb/DOM/NonDocumentTypeChildNode.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/DOM/QualifiedName.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/HTML/TagNames.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::Animations {

struct AnimationUpdateContext;

}

namespace Web::DOM {

class Element;

}

namespace Web::Bindings {

enum class ScrollBehavior : u8;
enum class ScrollLogicalPosition : u8;

}

namespace Web::DOM {

enum class ScrollIntoViewMode : u8 {
    Always,
    IfNeeded,
};

// Scrolls the element into view as scrollIntoView() does, or where it is null, scrolls the target range into view, see
// Bindings/Rust/src/html/navigable_scrolling/scroll_into_view.rs.
extern "C" void web_dom_scroll_into_view(Node*, AbstractRange const*, Bindings::ScrollBehavior, Bindings::ScrollLogicalPosition block, Bindings::ScrollLogicalPosition inline_, ScrollIntoViewMode = ScrollIntoViewMode::Always);

// NB: For callers outside LibWeb, which cannot link against an export of the Rust crates directly.
WEB_API void scroll_element_into_view(Element&, Bindings::ScrollBehavior, Bindings::ScrollLogicalPosition block, Bindings::ScrollLogicalPosition inline_);

// https://dom.spec.whatwg.org/#concept-element-custom-element-state
// An element’s custom element state is one of "undefined", "failed", "uncustomized", "precustomized", or "custom".
enum class CustomElementState : u8 {
    Undefined,
    Failed,
    Uncustomized,
    Precustomized,
    Custom,
};

enum class FullscreenRequester : u8 {
    Bindings,
    WebDriver,
};

// NB: libweb_rust defines, allocates and destroys every element whose class is Element, see
//     Rust/src/dom/element_objects.rs.
class WEB_API AK_COMPACT_EMPTY_BASES Element
    : public ParentNode
    , public ChildNode<Element>
    , public NonDocumentTypeChildNode<Element>
    , public Animations::Animatable {
    GC_CELL(Element, ParentNode);

public:
    Utf16FlyString const& qualified_name() const { return m_element_core.qualified_name.as_string(); }
    QualifiedName::Impl const* qualified_name_identity() const { return m_element_core.qualified_name.identity(); }
    Utf16FlyString const& html_uppercased_qualified_name() const;

    Utf16FlyString const& local_name() const { return m_element_core.qualified_name.local_name(); }

    Utf16FlyString const& lowercased_local_name() const { return m_element_core.qualified_name.lowercased_local_name(); }

    // NOTE: This is for the JS bindings
    Utf16FlyString const& tag_name() const { return html_uppercased_qualified_name(); }

    Optional<Utf16FlyString> const& prefix() const { return m_element_core.qualified_name.prefix(); }

    // NOTE: This is for the JS bindings
    Optional<Utf16FlyString> const& namespace_uri() const { return m_element_core.qualified_name.namespace_(); }

    bool has_attribute(Utf16FlyString const& name) const;
    bool has_attributes() const;

    Optional<Utf16String> attribute(Utf16FlyString const& name) const { return get_attribute(name); }

    Optional<Utf16String> get_attribute(Utf16FlyString const& name) const;
    Optional<Utf16String> get_attribute_ns(Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& name) const;
    Utf16String get_attribute_value(Utf16FlyString const& local_name, Optional<Utf16FlyString> const& namespace_ = {}) const;

    Utf16String hyperlink_href() const;
    ReferrerPolicy::ReferrerPolicy hyperlink_referrer_policy() const;

    Optional<Utf16String> lang() const;

    void set_attribute_value(Utf16FlyString const& local_name, Utf16View value, Optional<Utf16FlyString> const& prefix = {}, Optional<Utf16FlyString> const& namespace_ = {});
    void set_attribute_value(Utf16FlyString const& local_name, Utf16String value, Optional<Utf16FlyString> const& prefix = {}, Optional<Utf16FlyString> const& namespace_ = {});

    void append_attribute(QualifiedName, Utf16String value);
    void remove_attribute(Utf16FlyString const& name);
    void remove_attribute_ns(Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& name);

    size_t attribute_list_size() const;

    using Attribute = ElementData::Attribute;

    // The element's attributes in order, borrowed until they next change.
    ReadonlySpan<Attribute> attribute_list() const;
    // The same, as they were last written: a style attribute whose declarations script changed since is as it was
    // before, or not there yet. The document knows every connected element that holds such a style attribute.
    ReadonlySpan<Attribute> attribute_list_as_last_written() const { return m_element_core.data.span(); }
    void const* attribute_list_memory() const { return m_element_core.data.memory(); }

    // A filter over the local names of the attributes and the classes of this element and its descendants: a name whose
    // bit is clear is on none of them. Bits are only ever added, so a name may keep its bit after it is last removed.
    static u64 name_filter_bit(Utf16FlyString const& name) { return 1ull << (name.hash() % 64); }
    u64 subtree_name_filter() const { return m_element_core.subtree_name_filter; }
    void add_to_subtree_name_filter(u64 bits);

    GC::Ptr<NamedNodeMap const> attributes() const;
    GC::Ptr<NamedNodeMap> attributes();

    GC::Ref<DOMTokenList> class_list();

    int client_top() const;
    int client_left() const;
    [[nodiscard]] double current_css_zoom() const;

    void for_each_attribute(Function<void(QualifiedName, Utf16String)>) const;
    void for_each_attribute(Function<void(Utf16FlyString, Utf16String)>) const;
    void synchronize_all_attributes() const;

    bool has_class(Utf16View, CaseSensitivity = CaseSensitivity::CaseSensitive) const;
    bool has_class(Utf16FlyString const&, CaseSensitivity = CaseSensitivity::CaseSensitive) const;
    ReadonlySpan<Utf16FlyString> class_names() const { return m_element_core.data.classes().span(); }

    // The element's StyleEngine identity, or 0 while it has none. Disconnected and never-styled
    // elements keep 0, which is what makes them free.
    void set_style_node_id(CSS::StyleNodeID);

    // Tells the hover of the render clock what link this element is, as its href or style node changed.
    void record_style_environment_change();

    // https://html.spec.whatwg.org/multipage/embedded-content-other.html#dimension-attributes
    virtual bool supports_dimension_attributes() const;

    // https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints
    // Whether the attribute whose qualified name is `name` is a presentational hint for this element.
    bool attribute_is_presentational_hint(Utf16FlyString const& name) const;
    bool has_presentational_hint_attribute() const;
    // Appends the hints the element's attributes map to, as its class maps them, in order.
    void append_presentational_hints(Vector<CSS::PresentationalHint>&) const;

    void set_inline_style_declarations_from_text(Utf16View text, bool text_is_value);
    void tell_style_engine_of_attribute_change(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_);

    [[nodiscard]] bool has_custom_highlight_styles() const;

    Optional<CSS::PseudoElement> associated_shadow_host_pseudo_element() const;

    Layout::NodeWithStyle* layout_node(Layout::BegunRead const& read);
    Layout::NodeWithStyle const* layout_node(Layout::BegunRead const& read) const;

    Layout::NodeWithStyle* unsafe_layout_node(Layout::BegunRead const& read);
    Layout::NodeWithStyle const* unsafe_layout_node(Layout::BegunRead const& read) const;

    [[nodiscard]] CSS::ComputedStyleRecordView computed_style(Optional<CSS::PseudoElement> = {}) const;
    // The style the element or one of its pseudo-elements installed last, which reading asks nothing of the engine.
    [[nodiscard]] CSS::InstalledStyle const& installed_style(Optional<CSS::PseudoElement> = {}) const;
    [[nodiscard]] CSS::StyleRecordID style_record_identity(Optional<CSS::PseudoElement> pseudo_element = {}) const { return installed_style(pseudo_element).record(); }
    // A stamp of the style of the element and its pseudo-elements, which a later read gives again exactly where neither
    // moved in between.
    u64 animation_style_generation() const;
    u64 animation_subtree_style_generation() const { return m_element_core.animation_subtree_style_generation; }
    [[nodiscard]] bool has_style(Optional<CSS::PseudoElement> pseudo_element = {}) const { return !!style_record_identity(pseudo_element); }
    [[nodiscard]] CSS::ComputedValuesFFI::StyleRecordGroups const* style_record_groups(Optional<CSS::PseudoElement> pseudo_element = {}) const { return installed_style(pseudo_element).groups(); }
    template<typename StyleGroup>
    StyleGroup const* style_group(Optional<CSS::PseudoElement> pseudo_element = {}) const
    {
        auto const* groups = style_record_groups(pseudo_element);
        if (!groups)
            return nullptr;
        return &CSS::style_record_group<StyleGroup>(groups);
    }
    // The properties that do not inherit the style holds as bits, where it has a style.
    Optional<CSS::ComputedValuesFFI::ResetBits> style_reset_bits(Optional<CSS::PseudoElement> pseudo_element = {}) const
    {
        auto const* groups = style_record_groups(pseudo_element);
        if (!groups)
            return {};
        return CSS::style_record_reset_bits(groups);
    }
    // The inherited longhands the style holds as bits, and its effective zoom, where it has a style.
    CSS::ComputedValuesFFI::InheritedSetValues const* style_inherited_set_values(Optional<CSS::PseudoElement> pseudo_element = {}) const
    {
        auto const* groups = style_record_groups(pseudo_element);
        if (!groups)
            return nullptr;
        return &CSS::style_record_inherited_values(groups);
    }
    void update_animated_properties(Badge<Web::Animations::EffectRef> const&, Optional<CSS::PseudoElement>, Web::Animations::EffectRef const&, Web::Animations::AnimationUpdateContext&);

    // The element that an element-reference pseudo-element of this element stands for.
    GC::Ptr<Element> referenced_element(CSS::PseudoElement) const;

    template<typename Callback>
    void for_each_synthetic_pseudo_element(Callback const& callback) const
    {
        for (auto pseudo_elements = synthetic_pseudo_elements(); pseudo_elements != 0; pseudo_elements &= pseudo_elements - 1)
            callback(static_cast<CSS::PseudoElement>(count_trailing_zeroes(pseudo_elements)));
    }

    // The CSSOM object of the element's own declarations, made on first use; null if it has none.
    GC::Ptr<CSS::CSSStyleProperties> inline_style();
    // The element's own declarations, without making their CSSOM object; null if it has none.
    CSS::Parser::ValueParserFFI::DeclarationBlock const* inline_style_declarations() const;
    bool has_inline_style_declarations() const;
    void set_inline_style(GC::Ptr<CSS::CSSStyleProperties>);
    void prepare_for_inline_style_change();
    bool can_defer_inline_style_attribute_update() const;
    void did_update_inline_style();
    void clone_inline_style_from(Element const&);

    GC::Ref<CSS::CSSStyleProperties> style();

    [[nodiscard]] GC::Ptr<Element const> element_to_inherit_style_from(Optional<CSS::PseudoElement>) const;

    // NB: Empty if the steps threw.
    Optional<Utf16String> inner_html() const;
    // NB: False if the steps threw.

    void request_fullscreen(GC::Ptr<WebIDL::Promise>, FullscreenRequester = FullscreenRequester::Bindings);

    // https://fullscreen.spec.whatwg.org/#fullscreen-flag
    bool is_fullscreen_element() const { return m_element_core.extra_flags & RustFFI::ELEMENT_EXTRA_FULLSCREEN; }

    bool is_picture_in_picture_element() const;

    // NB: Empty if the steps threw.
    Optional<Utf16String> outer_html() const;
    // NB: False if the steps threw.
    bool set_outer_html(Utf16String const& html);

    bool is_focused() const;

    bool is_being_activated() const { return has_element_state_flag(RustFFI::ELEMENT_STATE_BEING_ACTIVATED); }

    bool is_target() const;
    bool is_document_element() const;

    bool is_shadow_host() const;
    GC::Ptr<ShadowRoot> shadow_root() { return m_element_core.shadow_root; }
    GC::Ptr<ShadowRoot const> shadow_root() const { return m_element_core.shadow_root; }

    // https://dom.spec.whatwg.org/#slotable-assigned-slot, which the element keeps in its core.
    // NB: It is defined in HTML/HTMLSlotElementInlines.h.
    inline GC::Ptr<HTML::HTMLSlotElement> assigned_slot_internal() const;
    Element* assigned_slot_in_core() const { return m_element_core.assigned_slot.ptr(); }

    void replace_custom_property_data(Optional<CSS::PseudoElement>, RefPtr<CSS::CustomPropertyData const>, CSS::IsAnimationOverlay);
    [[nodiscard]] RefPtr<CSS::CustomPropertyData const> custom_property_data(Optional<CSS::PseudoElement>) const;
    // Whether the environment `custom_property_data()` answers is the overlay of what the element's or the
    // pseudo-element's own animations sample.
    [[nodiscard]] bool custom_property_data_is_animation_overlay(Optional<CSS::PseudoElement>) const;

    // Publish the environment the element's custom-property data moved to on its record, so the
    // engine reads the environment the element holds.

    bool style_uses_attr_css_function() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_USES_ATTR_CSS_FUNCTION); }
    void set_style_uses_attr_css_function() { set_element_style_flag(RustFFI::ELEMENT_STYLE_USES_ATTR_CSS_FUNCTION); }
    // A tree-counting function is answered from the element's position among its siblings, so what
    // has to be remembered is on the parent: a child list mutation there moves the answer.
    void set_style_uses_tree_counting_function()
    {
        set_element_style_flag(RustFFI::ELEMENT_STYLE_USES_TREE_COUNTING_FUNCTION);
        if (auto parent = parent_element())
            parent->set_child_style_uses_tree_counting_function();
    }
    // Whether this element's own style read its place among its siblings, which is what makes its
    // computed values its own rather than a function of what decides for it.
    bool style_uses_tree_counting_function() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_USES_TREE_COUNTING_FUNCTION); }
    // Whether this element's style resolution called a custom function. Which one is not reported by
    // the substitution machinery, so an `@function` change reaches the elements that called any.
    void set_style_uses_custom_function();
    bool style_uses_custom_function() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_USES_CUSTOM_FUNCTION); }

    bool style_uses_if_css_function() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_USES_IF_CSS_FUNCTION); }
    void set_style_uses_if_css_function();
    bool style_depends_on_viewport_metrics() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_DEPENDS_ON_VIEWPORT_METRICS); }
    bool style_depends_on_size_container_query() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_DEPENDS_ON_SIZE_CONTAINER_QUERY); }
    bool style_depends_on_style_container_query() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_DEPENDS_ON_STYLE_CONTAINER_QUERY); }
    bool is_size_query_container() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_IS_SIZE_QUERY_CONTAINER); }
    void invalidate_descendant_styles_depending_on_style_container_query();

    bool child_style_uses_tree_counting_function() const { return has_element_core_flag(RustFFI::ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION); }
    void set_child_style_uses_tree_counting_function() { set_element_core_flag(RustFFI::ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION, true); }

    HTML::TaskID queue_an_element_task(HTML::Task::Source, GC::Ref<GC::Function<void()>>, GC::Ptr<GC::Function<void()>> discard_steps = {});

    bool is_void_element() const;

    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    bool is_focusable() const;

    Layout::NodeWithStyle* pseudo_element_layout_node(Layout::BegunRead const& read, CSS::PseudoElement) const;
    Layout::NodeWithStyle* pseudo_element_unsafe_layout_node(Layout::BegunRead const& read, CSS::PseudoElement) const;

    bool has_synthetic_pseudo_elements(Layout::BegunRead const& read) const;

    void serialize_children_as_json(Layout::BegunRead const& read, JsonObjectSerializer<Utf16StringBuilder>&) const;

    bool is_viewport_propagation_source() const;

    static bool rust_stays_at_scroll_origin(Node*);

    bool is_actually_disabled() const;

    bool has_display_contents() const;

    // The name of the role of the element, a static string, if it has one.
    // https://w3c.github.io/core-aam/#roleMappingComputedRole

    GC::Ptr<HTML::CustomElementDefinition> custom_element_definition() const;
    bool has_custom_element_definition() const { return !!custom_element_definition(); }

    bool is_defined() const;
    bool is_custom() const;

    // https://dom.spec.whatwg.org/#concept-element-is-value
    Optional<Utf16FlyString> is_value() const;

    // Whether an intersection observer of any document observes the element.
    bool is_intersection_observation_target() const;
    // Whether an intersection observer was made with this element as its root.
    bool is_intersection_observer_root() const { return has_element_style_flag(RustFFI::ELEMENT_STYLE_IS_INTERSECTION_OBSERVER_ROOT); }

    CSSPixelPoint scroll_offset(Optional<CSS::PseudoElement> type) const;
    // Returns whether the offset changed.
    bool store_scroll_offset(Badge<HTML::LocalNavigable>, Optional<CSS::PseudoElement> type, CSSPixelPoint offset);

    enum class Directionality {
        Ltr,
        Rtl,
    };
    Directionality directionality() const;
    Optional<Directionality> directionality_unless_from_parent() const;

    Optional<Utf16FlyString> const& id() const { return m_element_core.data.id(); }
    Optional<Utf16FlyString> name() const;

    // https://drafts.csswg.org/css-position-4/#in-the-top-layer
    // An element el is in the top layer if el is contained in its node document’s top layer
    // but not contained in its node document’s pending top layer removals.
    // NB: libweb_rust keeps this, see Rust/src/dom/top_layer.rs.
    bool in_top_layer() const { return m_element_core.extra_flags & RustFFI::ELEMENT_EXTRA_IN_TOP_LAYER; }

    // https://drafts.csswg.org/css-position-4/#render-in-the-top-layer
    // An element el is rendered in the top layer if el is contained in its node document’s top layer,
    // FIXME: and el has overlay: auto.
    // NB: libweb_rust keeps this, see Rust/src/dom/top_layer.rs.
    bool rendered_in_top_layer() const { return m_element_core.extra_flags & RustFFI::ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER; }

    Optional<Utf16String> link_href() const;
    bool matches_link_pseudo_class() const;
    bool matches_visited_pseudo_class() const;
    bool matches_local_link_pseudo_class() const;

    bool list_item_renumber_affects_rendered_content() const;
    bool after_pseudo_element_style_depends_on_list_item_counter() const;

    // https://drafts.csswg.org/css-images-4/#element-not-rendered
    bool not_rendered(Layout::BegunRead const& read) const;

    // https://drafts.csswg.org/css-view-transitions-1/#document-scoped-view-transition-name
    Optional<Utf16FlyString> document_scoped_view_transition_name();

    virtual void initialize_element() { }

    // Whether the element holds a style node whose initial features the style engine has not been told yet.
    bool initial_style_features_pending() const { return has_element_core_flag(RustFFI::ELEMENT_INITIAL_STYLE_FEATURES_PENDING); }
    void set_initial_style_features_pending(bool value) { set_element_core_flag(RustFFI::ELEMENT_INITIAL_STYLE_FEATURES_PENDING, value); }

    // The state the element's class keeps in its core, which libweb_rust reads and writes, see
    // Rust/src/dom/element_core.rs.
    u8 class_state() const { return m_element_core.class_state; }

    // The RustFFI::HTML_ELEMENT_STATE_* bits of an HTML element.
    u8 html_element_state() const { return m_element_core.html_element_state; }

    bool has_element_core_flag(u8 flag) const { return m_element_core.flags & flag; }
    bool has_element_style_flag(u16 flag) const { return m_element_core.style_flags & flag; }
    void set_element_style_flag(u16 flag) { m_element_core.style_flags |= flag; }

protected:
    // Which principal box an element of a class whose box kind is in C++ asks for, before its computed style has a
    // say, see Rust/src/dom/element_steps.rs, which Rust/src/css/style/element_facts.rs asks.
    virtual CSS::ElementBoxKind box_kind() const;

    explicit Element(VtableProbe);
    explicit Element(RustMadePrefix);
    GC_ALLOW_CELL_DESTRUCTOR virtual ~Element() override;

    void set_class_state(u8 state) { m_element_core.class_state = state; }

    void set_element_core_flag(u8 flag, bool value) { m_element_core.flags = static_cast<u8>(value ? (m_element_core.flags | flag) : (m_element_core.flags & ~flag)); }
    bool has_element_state_flag(u8 flag) const { return m_element_core.state_flags & flag; }
    void set_element_state_flag(u8 flag, bool value) { m_element_core.state_flags = static_cast<u8>(value ? (m_element_core.state_flags | flag) : (m_element_core.state_flags & ~flag)); }

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;
    virtual size_t external_memory_size() const override;

    CustomElementState custom_element_state() const { return static_cast<CustomElementState>(m_element_core.custom_element_state); }

    struct RareData;

private:
    void synchronize_style_attribute() const;
    bool style_attribute_is_watched_as_it_changes() const;
    Optional<size_t> find_attribute_index(Utf16FlyString const& qualified_name) const;
    Optional<size_t> find_attribute_index_ns(Optional<Utf16FlyString> const&, Utf16FlyString const& local_name) const;

    virtual OwnPtr<Node::RareData> create_rare_data() const override;
    RareData* element_rare_data();
    RareData const* element_rare_data() const;

    void enqueue_an_element_on_the_appropriate_element_queue();

    // The state that names the element, whose layout libweb_rust defines (see Rust/src/dom/element_core.rs), which reads
    // it in place.
    // NB: In a union, so that Element(RustMadePrefix) can leave it as libweb_rust made it. ~Element() destroys it.
    union {
        RustFFI::ElementCore m_element_core;
    };

    // The synthetic pseudo-elements of the element, as a bit for each type.
    u32 synthetic_pseudo_elements() const;
    // The style of a pseudo-element, or null if the element has no such pseudo-element.
    CSS::InstalledStyle* pseudo_element_style(CSS::PseudoElement) const;

    friend struct RustAttributeHooks;
    friend struct RustElementObjectHooks;
    friend class RustDOMHooks;
};

inline GC::Ptr<Element> Node::parent_element()
{
    return as_if<Element>(this->parent());
}

inline GC::Ptr<Element const> Node::parent_element() const
{
    return as_if<Element>(this->parent());
}

inline bool Element::has_class(Utf16View class_name, CaseSensitivity case_sensitivity) const
{
    if (case_sensitivity == CaseSensitivity::CaseSensitive) {
        return any_of(m_element_core.data.classes().span(), [&](auto& it) {
            return it == class_name;
        });
    }
    return any_of(m_element_core.data.classes().span(), [&](auto& it) {
        return it.equals_ignoring_ascii_case(class_name);
    });
}

inline bool Element::has_class(Utf16FlyString const& class_name, CaseSensitivity case_sensitivity) const
{
    if (case_sensitivity == CaseSensitivity::CaseSensitive) {
        // NB: Comparing two interned strings is a pointer comparison.
        return any_of(m_element_core.data.classes().span(), [&](auto& it) {
            return it == class_name;
        });
    }
    return any_of(m_element_core.data.classes().span(), [&](auto& it) {
        return it.equals_ignoring_ascii_case(class_name);
    });
}

// The callbacks of the attribute algorithms in libweb_rust (see Rust/src/dom/attributes.rs), which DOM::Node registers
// with the other DOM hooks.
struct RustAttributeHooks {
    static void synchronize_style_attribute(Node*);
    static bool trusted_types_compliant_attribute_value(RustFFI::HookException*, Node*, QualifiedName::Impl*, size_t value, size_t* verified_value);
};

// Calls the libweb_rust predicate `predicate` with the code units of `string`.
template<bool (*predicate)(u8 const*, u16 const*, size_t)>
bool call_with_code_units(Utf16View const& string)
{
    if (string.has_latin1_storage())
        return predicate(string.latin1_span().data(), nullptr, string.length_in_code_units());
    return predicate(nullptr, reinterpret_cast<u16 const*>(string.utf16_span().data()), string.length_in_code_units());
}

// https://dom.spec.whatwg.org/#valid-element-local-name
// NB: libweb_rust runs the algorithm, see Rust/src/dom/qualified_name.rs.
inline bool is_valid_element_local_name(Utf16View const& name) { return call_with_code_units<RustFFI::rust_dom_is_valid_element_local_name>(name); }

}
