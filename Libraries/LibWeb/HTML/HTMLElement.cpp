/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16StringBuilder.h>
#include <LibGC/RootVector.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/CSS/SelectorMatching.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/EditingHostManager.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/ElementRareData.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/LiveNodeList.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CloseWatcher.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/ElementInternals.h>
#include <LibWeb/HTML/EventHandler.h>
#include <LibWeb/HTML/Focus.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLBaseElement.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLDialogElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLFrameSetElement.h>
#include <LibWeb/HTML/HTMLHeadingElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLLabelElement.h>
#include <LibWeb/HTML/HTMLMeterElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/HTML/HTMLOptGroupElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLParagraphElement.h>
#include <LibWeb/HTML/HTMLProgressElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLSummaryElement.h>
#include <LibWeb/HTML/HTMLTableElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/ToggleEvent.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/PointerEvent.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

struct HTMLElement::RareData final
    : DOM::Element::RareData
    , FormAssociatedElement::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ptr<DOM::NodeList> labels;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#attached-internals
    GC::Ptr<ElementInternals> attached_internals;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
    OrderedHashMap<Utf16FlyString, Utf16String> internal_content_attribute_map;

    // https://html.spec.whatwg.org/multipage/popover.html#popover-trigger
    GC::Ptr<HTMLElement> popover_trigger;

    // https://html.spec.whatwg.org/multipage/popover.html#the-popover-attribute:toggle-task-tracker
    Optional<ToggleTaskTracker> popover_toggle_task_tracker;

    // https://html.spec.whatwg.org/multipage/popover.html#popover-close-watcher
    GC::Ptr<CloseWatcher> popover_close_watcher;

    // https://html.spec.whatwg.org/multipage/interactive-elements.html#previously-focused-element
    GC::Ptr<DOM::Node> previously_focused_element;

    Optional<Utf16FlyString> opened_in_popover_mode;
};

void HTMLElement::RareData::visit_edges(Cell::Visitor& visitor)
{
    DOM::Element::RareData::visit_edges(visitor);
    FormAssociatedElement::RareData::visit_edges(visitor);
    visitor.visit(labels);
    visitor.visit(attached_internals);
    visitor.visit(popover_trigger);
    visitor.visit(popover_close_watcher);
    visitor.visit(previously_focused_element);
}

OwnPtr<DOM::Node::RareData> HTMLElement::create_rare_data() const
{
    return make<RareData>();
}

HTMLElement::RareData& HTMLElement::ensure_html_element_rare_data() const
{
    return static_cast<RareData&>(ensure_rare_data());
}

HTMLElement::RareData* HTMLElement::html_element_rare_data()
{
    return static_cast<RareData*>(rare_data());
}

HTMLElement::RareData const* HTMLElement::html_element_rare_data() const
{
    return static_cast<RareData const*>(rare_data());
}

FormAssociatedElement::RareData* HTMLElement::form_associated_rare_data()
{
    return html_element_rare_data();
}

FormAssociatedElement::RareData const* HTMLElement::form_associated_rare_data() const
{
    return html_element_rare_data();
}

FormAssociatedElement::RareData& HTMLElement::ensure_form_associated_rare_data()
{
    return ensure_html_element_rare_data();
}

Optional<Utf16FlyString> HTMLElement::opened_in_popover_mode() const
{
    auto const* rare_data = html_element_rare_data();
    return rare_data ? rare_data->opened_in_popover_mode : Optional<Utf16FlyString> {};
}

static Optional<Utf16View> optional_utf16_view(Optional<Utf16String> const& string)
{
    if (!string.has_value())
        return {};
    return string->utf16_view();
}

HTMLElement::HTMLElement(DOM::VtableProbe probe)
    : Element(probe)
{
}

HTMLElement::HTMLElement(DOM::RustMadePrefix prefix)
    : Element(prefix)
{
    // NB: libweb_rust reads an HTML element as the HTMLElementPrefix it starts with.
    static_assert(sizeof(HTMLElement) == sizeof(DOM::RustFFI::HTMLElementPrefix));
    static_assert(offsetof(HTMLElement, m_content_editable_state) == offsetof(DOM::RustFFI::HTMLElementPrefix, content_editable_state));
    static_assert(offsetof(HTMLElement, m_click_in_progress) == offsetof(DOM::RustFFI::HTMLElementPrefix, click_in_progress));
    static_assert(offsetof(HTMLElement, m_popover_visibility_state) == offsetof(DOM::RustFFI::HTMLElementPrefix, popover_visibility_state));
    static_assert(offsetof(HTMLElement, m_popover_showing_or_hiding) == offsetof(DOM::RustFFI::HTMLElementPrefix, popover_showing_or_hiding));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(HTMLElement, m_content_editable_state) >= sizeof(DOM::Element));
}

HTMLElement::~HTMLElement() = default;

// `:popover-open` is a fact about the element, and the style engine is told what an element now
// holds rather than asking. The top layer marks the element for its own reasons; that says nothing
// about which selectors reach it.
void HTMLElement::set_popover_visibility_state(PopoverVisibilityState state)
{
    if (m_popover_visibility_state == state)
        return;
    m_popover_visibility_state = state;
    CSS::record_element_state_changed(*this, CSS::PseudoClass::PopoverOpen, state == PopoverVisibilityState::Showing);
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
bool HTMLElement::translate() const
{
    // The translate IDL attribute must, on getting, return true if the element's translation mode is
    // translate-enabled, and false otherwise
    return translation_mode() == TranslationMode::TranslateEnabled;
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
void HTMLElement::set_translate(bool new_value)
{
    // On setting, it must set the content attribute's value to "yes" if the new value is true, and set the content
    // attribute's value to "no" otherwise.
    if (new_value)
        set_attribute_value(HTML::AttributeNames::translate, "yes"_utf16);
    else
        set_attribute_value(HTML::AttributeNames::translate, "no"_utf16);
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-dir
Utf16FlyString HTMLElement::dir() const
{
    // FIXME: This should probably be `Reflect` in the IDL.
    // The dir IDL attribute on an element must reflect the dir content attribute of that element, limited to only known values.
    auto dir = attribute(HTML::AttributeNames::dir);

    if (dir.has_value() && dir->equals_ignoring_ascii_case(u"ltr"sv))
        return "ltr"_utf16_fly_string;
    if (dir.has_value() && dir->equals_ignoring_ascii_case(u"rtl"sv))
        return "rtl"_utf16_fly_string;
    if (dir.has_value() && dir->equals_ignoring_ascii_case(u"auto"sv))
        return "auto"_utf16_fly_string;

    return {};
}

void HTMLElement::set_dir(Utf16View dir)
{
    set_attribute_value(HTML::AttributeNames::dir, dir);
}

bool HTMLElement::is_focusable() const
{
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-button-element
    // https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
    if (is_html_button_element()) {
        return associated_shadow_host_pseudo_element() != CSS::PseudoElement::WebkitSearchCancelButton
            && !DOM::RustFFI::rust_html_is_disabled_form_control(this)
            && meets_focusable_area_rendering_requirements();
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    if (is_html_area_element()) {
        // NB: Platform conventions decide whether an area element without a tabindex attribute is a focusable area.
        //     Like other engines, only area elements that create a hyperlink are considered focusable areas.
        if (!creates_a_hyperlink() && !HTML::parse_integer(attribute(HTML::AttributeNames::tabindex).value_or({})).has_value())
            return false;

        // The shapes of area elements in an image map associated with an img element that is being rendered and is
        // not inert.
        // NB: Area elements are never rendered themselves, so the rendering and inertness requirements apply to an
        //     associated image element instead.
        return HTMLImageElement::first_associated_with_area(*this, [](HTMLImageElement& image_element) {
            return image_element.meets_focusable_area_rendering_requirements() && !image_element.is_inert();
        }) != nullptr;
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-a-element
    // a elements that have an href attribute
    auto is_anchor_with_href = [this] {
        return is_html_anchor_element() && has_attribute(HTML::AttributeNames::href);
    };
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-summary-element
    // summary elements that are the first summary element child of a details element
    auto is_summary_for_its_parent_details = [this] {
        return is<HTMLSummaryElement>(*this) && DOM::RustFFI::rust_html_summary_is_summary_for_its_parent_details(this);
    };
    return (Base::is_focusable() || is_editing_host() || is_anchor_with_href() || is_summary_for_its_parent_details())
        && meets_focusable_area_rendering_requirements();
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-iscontenteditable
bool HTMLElement::is_content_editable() const
{
    // The isContentEditable IDL attribute, on getting, must return true if the element is either an editing host or
    // editable, and false otherwise.
    return is_editable_or_editing_host();
}

Utf16FlyString HTMLElement::content_editable() const
{
    switch (m_content_editable_state) {
    case ContentEditableState::True:
        return "true"_utf16_fly_string;
    case ContentEditableState::False:
        return "false"_utf16_fly_string;
    case ContentEditableState::PlaintextOnly:
        return "plaintext-only"_utf16_fly_string;
    case ContentEditableState::Inherit:
        return "inherit"_utf16_fly_string;
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/interaction.html#contenteditable
WebIDL::ExceptionOr<void> HTMLElement::set_content_editable(Utf16FlyString const& content_editable)
{
    if (content_editable.equals_ignoring_ascii_case(u"inherit"sv)) {
        remove_attribute(HTML::AttributeNames::contenteditable);
        return {};
    }
    if (content_editable.equals_ignoring_ascii_case(u"true"sv)) {
        set_attribute_value(HTML::AttributeNames::contenteditable, "true"_utf16);
        return {};
    }
    if (content_editable.equals_ignoring_ascii_case(u"plaintext-only"sv)) {
        set_attribute_value(HTML::AttributeNames::contenteditable, "plaintext-only"_utf16);
        return {};
    }
    if (content_editable.equals_ignoring_ascii_case(u"false"sv)) {
        set_attribute_value(HTML::AttributeNames::contenteditable, "false"_utf16);
        return {};
    }
    return WebIDL::SyntaxError::create("Invalid contentEditable value, must be 'true', 'false', 'plaintext-only' or 'inherit'"_utf16);
}

// https://html.spec.whatwg.org/multipage/dom.html#set-the-inner-text-steps
void HTMLElement::set_inner_text(Utf16View const& text)
{
    // 1. Let fragment be the rendered text fragment for value given element's node document.
    auto fragment = rendered_text_fragment(text);

    // 2. Replace all with fragment within element.
    replace_all(fragment);
}

// https://html.spec.whatwg.org/multipage/dom.html#merge-with-the-next-text-node
static void merge_with_the_next_text_node(DOM::Text& node)
{
    // 1. Let next be node's next sibling.
    auto next = node.next_sibling();

    // 2. If next is not a Text node, then return.
    auto* text = as_if<DOM::Text>(next);
    if (!text)
        return;

    // 3. Replace data with node, node's data's length, 0, and next's data.
    MUST(node.replace_data(node.length_in_utf16_code_units(), 0, text->data()));

    // 4. Remove next.
    next->remove();
}

// https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute:dom-outertext-2
WebIDL::ExceptionOr<void> HTMLElement::set_outer_text(Utf16View const& value)
{
    // 1. If this's parent is null, then throw a "NoModificationAllowedError" DOMException.
    if (!parent())
        return WebIDL::NoModificationAllowedError::create("setOuterText: parent is null"_utf16);

    // 2. Let next be this's next sibling.
    auto* next = next_sibling();

    // 3. Let previous be this's previous sibling.
    auto* previous = previous_sibling();

    // 4. Let fragment be the rendered text fragment for the given value given this's node document.
    auto fragment = rendered_text_fragment(value);

    // 5. If fragment has no children, then append a new Text node whose data is the empty string and node document is this's node document to fragment.
    if (!fragment->has_children())
        MUST(fragment->append_child(document().create_text_node({})));

    // 6. Replace this with fragment within this's parent.
    TRY(parent()->replace_child(fragment, *this));

    // 7. If next is non-null and next's previous sibling is a Text node, then merge with the next text node given next's previous sibling.
    if (next && is<DOM::Text>(next->previous_sibling()))
        merge_with_the_next_text_node(static_cast<DOM::Text&>(*next->previous_sibling()));

    // 8. If previous is a Text node, then merge with the next text node given previous.
    if (auto* previous_text = as_if<DOM::Text>(previous))
        merge_with_the_next_text_node(*previous_text);

    return {};
}

// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-fragment
GC::Ref<DOM::DocumentFragment> HTMLElement::rendered_text_fragment(Utf16View const& input)
{
    // 1. Let fragment be a new DocumentFragment whose node document is document.
    auto fragment = DOM::DocumentFragment::create(document());

    // 2. Let position be a position variable for input, initially pointing at the start of input.
    size_t position = 0;

    // 3. Let text be the empty string.
    // 4. While position is not past the end of input:
    while (position < input.length_in_code_units()) {
        auto start = position;

        // 1. Collect a sequence of code points that are not U+000A LF or U+000D CR from input given position, and set
        //    text to the result.
        while (position < input.length_in_code_units() && !first_is_one_of(input.code_unit_at(position), u'\n', u'\r'))
            ++position;

        auto text = input.substring_view(start, position - start);

        // 2. If text is not the empty string, then append a new Text node whose data is text and node document is
        //    document to fragment.
        if (!text.is_empty()) {
            MUST(fragment->append_child(document().create_text_node(Utf16String::from_utf16(text))));
        }

        // 3. While position is not past the end of input, and the code point at position is either U+000A LF or U+000D CR:
        while (position < input.length_in_code_units() && first_is_one_of(input.code_unit_at(position), u'\n', u'\r')) {
            // 1. If the code point at position is U+000D CR and the next code point is U+000A LF, then advance position
            //    to the next code point in input.
            if (input.code_unit_at(position) == '\r') {
                if (position + 1 < input.length_in_code_units() && input.code_unit_at(position + 1) == '\n')
                    ++position;
            }

            // 2. Advance position to the next code point in input.
            ++position;

            // 3. Append the result of creating an element given document, "br", and the HTML namespace to fragment.
            auto br_element = MUST(DOM::create_element(document(), HTML::TagNames::br, Namespace::HTML));
            MUST(fragment->append_child(br_element));
        }
    }

    // 5. Return fragment.
    return fragment;
}

struct RequiredLineBreakCount {
    int count { 0 };
};

// NB: The text of a CSS text box produced by a Text node, before the CSS 'white-space' processing rules have been
//     applied to it. These rules collapse whitespace across the boundaries of inline boxes, so they are applied once
//     the text of a whole inline formatting context has been collected.
struct UnprocessedText {
    Utf16String text;
    CSS::WhiteSpaceCollapse white_space_collapse;
};

// NB: These mark the start and the end of the items of a box that establishes an independent formatting context
//     without being block-level, such as an inline-block. The text of such a box has the CSS 'white-space'
//     processing rules applied as its own block, and to the text around it, the box is content that whitespace does
//     not collapse across.
struct AtomicInlineStart { };
struct AtomicInlineEnd { };

using RenderedTextItem = Variant<Utf16String, RequiredLineBreakCount, UnprocessedText, AtomicInlineStart, AtomicInlineEnd>;

enum class StartsAndEndsLine : u8 {
    No,
    Yes,
};

// https://drafts.csswg.org/css-text/#white-space-processing
// NB: This applies the rules to the unprocessed text in items, as modified by the rendered text collection steps:
//     collapsible spaces at the end of lines are always collapsed, but they are only removed if the line is the last
//     line of the block, or it ends with a br element. Only forced line breaks and the start and end of blocks end
//     lines here, so collapsible spaces at soft wrap opportunities are never removed.
static void apply_white_space_processing_rules(Vector<RenderedTextItem>& items, StartsAndEndsLine starts_and_ends_line)
{
    enum class Kind : u8 {
        Other,
        CollapsibleSpace,
        CollapsibleSegmentBreak,
        PreservedSegmentBreak,
        Removed,
    };

    struct Character {
        size_t item_index { 0 };
        char16_t code_unit { 0 };
        Kind kind { Kind::Other };
    };

    // NB: An entry of the inline formatting context that is not a character of unprocessed text.
    enum class Boundary : u8 {
        LineBreak,
        AtomicInline,
    };

    Vector<Variant<Character, Boundary>> entries;
    if (starts_and_ends_line == StartsAndEndsLine::Yes)
        entries.append(Boundary::LineBreak);

    for (size_t index = 0; index < items.size(); ++index) {
        auto const& item = items[index];
        if (auto const* run = item.get_pointer<UnprocessedText>()) {
            auto mode = run->white_space_collapse;
            auto spaces_are_collapsible = first_is_one_of(mode, CSS::WhiteSpaceCollapse::Collapse, CSS::WhiteSpaceCollapse::PreserveBreaks);
            auto segment_breaks_are_collapsible = mode == CSS::WhiteSpaceCollapse::Collapse;
            auto text = run->text.utf16_view();
            for (size_t offset = 0; offset < text.length_in_code_units(); ++offset) {
                auto code_unit = text.code_unit_at(offset);
                Character character { index, code_unit, Kind::Other };
                // NB: Carriage returns are treated identically to spaces in all respects.
                if (code_unit == ' ' || code_unit == '\t' || code_unit == '\r') {
                    if (spaces_are_collapsible)
                        character.kind = Kind::CollapsibleSpace;
                } else if (code_unit == '\n') {
                    if (segment_breaks_are_collapsible)
                        character.kind = Kind::CollapsibleSegmentBreak;
                    else if (mode == CSS::WhiteSpaceCollapse::PreserveSpaces)
                        character.code_unit = ' ';
                    else
                        character.kind = Kind::PreservedSegmentBreak;
                }

                if (character.kind == Kind::PreservedSegmentBreak) {
                    entries.append(Boundary::LineBreak);
                    entries.append(character);
                    entries.append(Boundary::LineBreak);
                } else {
                    entries.append(character);
                }
            }
        } else if (auto const* string = item.get_pointer<Utf16String>()) {
            if (*string == u"\n"sv)
                entries.append(Boundary::LineBreak);
        } else if (item.has<RequiredLineBreakCount>()) {
            entries.append(Boundary::LineBreak);
        } else if (item.has<AtomicInlineStart>()) {
            // NB: The items of the box have already been processed, so skip over them.
            size_t depth = 1;
            while (depth > 0 && ++index < items.size()) {
                if (items[index].has<AtomicInlineStart>())
                    ++depth;
                else if (items[index].has<AtomicInlineEnd>())
                    --depth;
            }
            entries.append(Boundary::AtomicInline);
        }
    }

    if (starts_and_ends_line == StartsAndEndsLine::Yes)
        entries.append(Boundary::LineBreak);

    // Phase I: Collapsing and Transformation
    // 1. Any sequence of collapsible spaces and tabs immediately preceding or following a segment break is removed.
    for (size_t index = 0; index < entries.size(); ++index) {
        auto const* segment_break = entries[index].get_pointer<Character>();
        if (!segment_break || !first_is_one_of(segment_break->kind, Kind::CollapsibleSegmentBreak, Kind::PreservedSegmentBreak))
            continue;
        // NB: Returns whether the walk away from the segment break continues past the entry at other_index.
        auto remove_collapsible_space = [&](size_t other_index) {
            auto& entry = entries[other_index];
            if (auto const* boundary = entry.get_pointer<Boundary>())
                return *boundary == Boundary::LineBreak;
            auto& character = entry.get<Character>();
            if (character.kind == Kind::CollapsibleSpace)
                character.kind = Kind::Removed;
            return character.kind == Kind::Removed;
        };
        for (size_t other_index = index; other_index > 0 && remove_collapsible_space(other_index - 1); --other_index) { }
        for (size_t other_index = index + 1; other_index < entries.size() && remove_collapsible_space(other_index); ++other_index) { }
    }

    // 2. Collapsible segment breaks are transformed for rendering according to the segment break transformation
    //    rules.
    // 3. Every collapsible tab is converted to a collapsible space (U+0020).
    // NB: Any collapsible segment break that is not removed is converted to a space. A collapsible segment break that
    //     follows another one becomes a space that the next step collapses.
    for (auto& entry : entries) {
        if (auto* character = entry.get_pointer<Character>()) {
            if (character->kind == Kind::CollapsibleSegmentBreak)
                character->kind = Kind::CollapsibleSpace;
            if (character->kind == Kind::CollapsibleSpace)
                character->code_unit = ' ';
        }
    }

    // 4. Any collapsible space immediately following another collapsible space, even one outside the boundary of the
    //    inline containing that space, provided both spaces are within the same inline formatting context, is
    //    collapsed to have zero advance width.
    bool previous_is_collapsible_space = false;
    for (auto& entry : entries) {
        if (auto* character = entry.get_pointer<Character>()) {
            if (character->kind == Kind::Removed)
                continue;
            if (character->kind == Kind::CollapsibleSpace) {
                if (previous_is_collapsible_space)
                    character->kind = Kind::Removed;
                previous_is_collapsible_space = true;
                continue;
            }
        }
        previous_is_collapsible_space = false;
    }

    // Phase II: Trimming and Positioning
    // 1. A sequence of collapsible spaces at the beginning of a line is removed.
    // 3. A sequence of collapsible spaces at the end of a line is removed.
    auto remove_collapsible_spaces_at_line_edge = [&](Vector<size_t> const& indices) {
        bool at_line_edge = false;
        for (auto index : indices) {
            auto& entry = entries[index];
            if (auto* boundary = entry.get_pointer<Boundary>()) {
                at_line_edge = *boundary == Boundary::LineBreak;
                continue;
            }
            auto& character = entry.get<Character>();
            if (character.kind == Kind::Removed)
                continue;
            if (character.kind == Kind::CollapsibleSpace && at_line_edge) {
                character.kind = Kind::Removed;
                continue;
            }
            at_line_edge = false;
        }
    };
    Vector<size_t> indices;
    indices.ensure_capacity(entries.size());
    for (size_t index = 0; index < entries.size(); ++index)
        indices.append(index);
    remove_collapsible_spaces_at_line_edge(indices);
    indices.reverse();
    remove_collapsible_spaces_at_line_edge(indices);

    // NB: Replace the unprocessed text with the characters that remain.
    Vector<Vector<char16_t>> remaining_code_units;
    remaining_code_units.resize(items.size());
    for (auto const& entry : entries) {
        if (auto const* character = entry.get_pointer<Character>(); character && character->kind != Kind::Removed)
            remaining_code_units[character->item_index].append(character->code_unit);
    }
    for (size_t index = 0; index < items.size(); ++index) {
        if (items[index].has<UnprocessedText>()) {
            auto const& code_units = remaining_code_units[index];
            items[index] = code_units.is_empty() ? Utf16String {} : Utf16String::from_utf16(Utf16View { code_units.data(), code_units.size() });
        }
    }
}

// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-collection-steps
static void collect_select_rendered_text(DOM::Node const& node, Vector<RenderedTextItem>& items, bool inside_optgroup = false)
{
    // A select's light-DOM children have no layout nodes: Its shadow tree renders the control's labels instead.
    // Collect the option text separately, retaining the required line breaks for empty options and groups.
    node.for_each_child([&](auto const& child) {
        if (auto const* option = as_if<HTMLOptionElement>(child)) {
            items.append(RequiredLineBreakCount { 1 });
            // AD-HOC: The spec calls for normal block boxes in options. Use their normalized text here, since the
            //         control renders labels rather than those boxes, and the label attribute isn't part of innerText.
            items.append(HTML::option_text(*option));
            items.append(RequiredLineBreakCount { 1 });
        } else if (is<HTMLOptGroupElement>(child)) {
            if (!inside_optgroup) {
                items.append(RequiredLineBreakCount { 1 });
                collect_select_rendered_text(child, items, true);
                items.append(RequiredLineBreakCount { 1 });
            }
        } else {
            collect_select_rendered_text(child, items, inside_optgroup);
        }
        return IterationDecision::Continue;
    });
}

// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-collection-steps
static Vector<RenderedTextItem> rendered_text_collection_steps(Layout::BegunRead const& read, DOM::Node const& node)
{
    auto* layout_node = node.layout_node(read);
    if (auto const* select = as_if<HTMLSelectElement>(node); select && layout_node) {
        Vector<RenderedTextItem> items;
        auto const& style_node = as<Layout::NodeWithStyle>(*layout_node);
        if (style_node.visibility() == CSS::Visibility::Visible && style_node.content_visibility() != CSS::ContentVisibility::Hidden) {
            if (layout_node->is_atomic_inline())
                items.append(AtomicInlineStart {});
            collect_select_rendered_text(*select, items);
            if (layout_node->is_atomic_inline())
                items.append(AtomicInlineEnd {});
        }
        return items;
    }

    // 1. Let items be the result of running the rendered text collection steps with each child node of node in tree
    //    order, and then concatenating the results to a single list.
    Vector<RenderedTextItem> items;
    node.for_each_child([&](auto const& child) {
        auto child_items = rendered_text_collection_steps(read, child);
        items.extend(move(child_items));
        return IterationDecision::Continue;
    });

    // NOTE: Steps are re-ordered here a bit.

    // 3. If node is not being rendered, then return items.
    //    For the purpose of this step, the following elements must act as described
    //    if the computed value of the 'display' property is not 'none':
    //    - select elements have an associated non-replaced inline CSS box whose child boxes include only those of
    //      optgroup and option element descendant nodes;
    //    - optgroup elements have an associated non-replaced block-level CSS box whose child boxes include only those
    //      of option element descendant nodes; and
    //    - option elements have an associated non-replaced block-level CSS box whose child boxes are as normal for
    //      non-replaced block-level CSS boxes.
    if (!layout_node)
        return items;
    if (!layout_node->has_style_or_parent_with_style())
        return items;

    auto const* layout_node_with_style = as_if<Layout::NodeWithStyle>(*layout_node);
    auto const& style_node = layout_node_with_style ? *layout_node_with_style : *layout_node->parent();

    // 2. If node's computed value of 'visibility' is not 'visible', then return items.
    if (style_node.visibility() != CSS::Visibility::Visible)
        return items;

    // AD-HOC: If node's computed value of 'content-visibility' is 'hidden', then return items.
    if (style_node.content_visibility() == CSS::ContentVisibility::Hidden)
        return items;

    if (auto const* option = as_if<HTMLOptionElement>(node)) {
        items.clear();
        items.append(RequiredLineBreakCount { 1 });
        items.append(HTML::option_text(*option));
        items.append(RequiredLineBreakCount { 1 });
        return items;
    }

    // 4. If node is a Text node, then for each CSS text box produced by node, in content order, compute the text of the
    //    box after application of the CSS 'white-space' processing rules and 'text-transform' rules, set items to the
    //    list of the resulting strings, and return items. The CSS 'white-space' processing rules are slightly modified:
    //    collapsible spaces at the end of lines are always collapsed, but they are only removed if the line is the last
    //    line of the block, or it ends with a br element. Soft hyphens should be preserved. [CSSTEXT]
    // NB: The 'white-space' processing rules are applied by apply_white_space_processing_rules() once the text of the
    //     whole inline formatting context has been collected.
    if (auto const* layout_text_node = as_if<Layout::TextNode>(layout_node)) {
        items.append(UnprocessedText {
            layout_text_node->rendered_text_for_dom(),
            CSS::white_space_collapse_from_inherited_bits(style_node.inherited_set_values().bits),
        });
        return items;
    }

    // 5. If node is a br element, then append a string containing a single U+000A LF code point to items.
    if (is<HTML::HTMLBRElement>(node)) {
        items.append("\n"_utf16);
        return items;
    }

    auto display = style_node.display();

    // NB: A box that establishes an independent formatting context without being block-level has its text processed
    //     as its own block. To the text around it, the box is content that whitespace does not collapse across.
    if (layout_node->is_atomic_inline() || display.is_table_cell()) {
        apply_white_space_processing_rules(items, StartsAndEndsLine::Yes);
        items.prepend(AtomicInlineStart {});
        items.append(AtomicInlineEnd {});
    }

    // 6. If node's computed value of 'display' is 'table-cell', and node's CSS box is not the last 'table-cell' box of its enclosing 'table-row' box, then append a string containing a single U+0009 TAB code point to items.
    if (display.is_table_cell() && node.next_sibling())
        items.append("\t"_utf16);

    // 7. If node's computed value of 'display' is 'table-row', and node's CSS box is not the last 'table-row' box of the nearest ancestor 'table' box, then append a string containing a single U+000A LF code point to items.
    if (display.is_table_row() && node.next_sibling())
        items.append("\n"_utf16);

    // 8. If node is a p element, then append 2 (a required line break count) at the beginning and end of items.
    if (is<HTML::HTMLParagraphElement>(node)) {
        items.prepend(RequiredLineBreakCount { 2 });
        items.append(RequiredLineBreakCount { 2 });
    }

    // 9. If node's used value of 'display' is block-level or 'table-caption', then append 1 (a required line break count) at the beginning and end of items. [CSSDISPLAY]
    if (display.is_block_outside() || display.is_table_caption()) {
        items.prepend(RequiredLineBreakCount { 1 });
        items.append(RequiredLineBreakCount { 1 });
    }

    // 10. Return items.
    return items;
}

// https://html.spec.whatwg.org/multipage/dom.html#get-the-text-steps
Utf16String HTMLElement::get_the_text_steps()
{
    // 1. If element is not being rendered or if the user agent is a non-CSS user agent, then return element's descendant text content.
    Layout::ForcedReadScope read { document() };
    document().update_layout(DOM::UpdateLayoutReason::HTMLElementGetTheTextSteps);
    if (!has_layout_box())
        return descendant_text_content();

    if (layout_node(read)->content_visibility() == CSS::ContentVisibility::Hidden)
        return {};

    if (auto const* option = as_if<HTMLOptionElement>(*this))
        return HTML::option_text(*option);

    // 2. Let results be a new empty list.
    Vector<RenderedTextItem> results;

    if (is<HTMLSelectElement>(*this)) {
        collect_select_rendered_text(*this, results);
    } else {
        // 3. For each child node node of element:
        for_each_child([&](Node const& node) {
            // 1. Let current be the list resulting in running the rendered text collection steps with node.
            //    Each item in results will either be a string or a positive integer (a required line break count).
            auto current = rendered_text_collection_steps(read, node);

            // 2. For each item item in current, append item to results.
            results.extend(move(current));
            return IterationDecision::Continue;
        });
    }

    // NB: Apply the CSS 'white-space' processing rules to the text that remains unprocessed. The start and the end of
    //     the element only start and end lines if the element is not inline-level.
    auto const* layout_node = this->layout_node(read);
    auto element_is_inline = layout_node && layout_node->is_inline_node();
    apply_white_space_processing_rules(results, element_is_inline ? StartsAndEndsLine::No : StartsAndEndsLine::Yes);
    results.remove_all_matching([](auto const& item) {
        return item.template has<AtomicInlineStart>() || item.template has<AtomicInlineEnd>();
    });

    // 4. Remove any items from results that are the empty string.
    results.remove_all_matching([](auto const& item) {
        auto const* string = item.template get_pointer<Utf16String>();
        return string && string->is_empty();
    });

    // 5. Remove any runs of consecutive required line break count items at the start or end of results.
    while (!results.is_empty() && results.first().has<RequiredLineBreakCount>())
        results.take_first();
    while (!results.is_empty() && results.last().has<RequiredLineBreakCount>())
        results.take_last();

    // 6. Replace each remaining run of consecutive required line break count items with a string consisting of as many
    //    U+000A LF code points as the maximum of the values in the required line break count items.
    Utf16StringBuilder builder;
    for (size_t i = 0; i < results.size(); ++i) {
        if (auto const* string = results[i].get_pointer<Utf16String>()) {
            builder.append(*string);
            continue;
        }

        int max_line_breaks = results[i].get<RequiredLineBreakCount>().count;
        size_t j = i + 1;
        while (j < results.size() && results[j].has<RequiredLineBreakCount>()) {
            max_line_breaks = max(max_line_breaks, results[j].get<RequiredLineBreakCount>().count);
            ++j;
        }

        // Skip over the run of required line break counts.
        i = j - 1;

        builder.append_repeated_ascii('\n', max_line_breaks);
    }

    // 7. Return the concatenation of the string items in results.
    return builder.to_string();
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-innertext
Utf16String HTMLElement::inner_text()
{
    // The innerText and outerText getter steps are to return the result of running get the text steps with this.
    return get_the_text_steps();
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-outertext
Utf16String HTMLElement::outer_text()
{
    // The innerText and outerText getter steps are to return the result of running get the text steps with this.
    return get_the_text_steps();
}

static bool any_ancestor_establishes_a_fixed_position_containing_block(Layout::NodeWithStyle const& node)
{
    return Layout::RustFFI::layout_row_any_ancestor_establishes_a_fixed_position_containing_block(node.document_host(), Layout::Node::slot_id(&node));
}

// https://drafts.csswg.org/cssom-view/#dom-htmlelement-scrollparent
GC::Ptr<DOM::Element> HTMLElement::scroll_parent() const
{
    // NOTE: We have to ensure that the layout is up-to-date before querying the layout tree.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementScrollParent);

    // 1. If any of the following holds true, return null and terminate this algorithm:
    //    - The element does not have an associated box.
    //    - The element is the root element.
    //    - The element is the body element.
    //    - The element’s computed value of the position property is fixed and no ancestor establishes a fixed position containing block.
    if (!layout_node(read))
        return nullptr;
    if (is_document_element())
        return nullptr;
    if (is_html_body_element())
        return nullptr;
    bool const no_ancestor_establishes_a_fixed_position_containing_block = !any_ancestor_establishes_a_fixed_position_containing_block(*layout_node(read));
    if (layout_node(read)->is_fixed_position() && no_ancestor_establishes_a_fixed_position_containing_block)
        return nullptr;

    // 2. Let ancestor be the containing block of the element in the flat tree and repeat these substeps:
    auto ancestor = layout_node(read)->containing_block();
    while (ancestor) {
        // 1. If ancestor is the initial containing block, return the scrollingElement for the element’s document if it
        //    is not closed-shadow-hidden from the element, otherwise return null.
        if (ancestor->is_viewport()) {
            auto const scrolling_element = document().scrolling_element();
            if (scrolling_element && !scrolling_element->is_closed_shadow_hidden_from(*this))
                return const_cast<Element*>(scrolling_element.ptr());
            return nullptr;
        }

        // 2. If ancestor is not closed-shadow-hidden from the element, and is a scroll container, terminate this
        //    algorithm and return ancestor.
        if ((ancestor->dom_node() && !ancestor->dom_node()->is_closed_shadow_hidden_from(*this))
            && ancestor->is_scroll_container()) {
            return const_cast<Element*>(static_cast<DOM::Element const*>(ancestor->dom_node()));
        }

        // 3. If the computed value of the position property of ancestor is fixed, and no ancestor establishes a fixed
        //    position containing block, terminate this algorithm and return null.
        if (ancestor->position() == CSS::Positioning::Fixed && no_ancestor_establishes_a_fixed_position_containing_block)
            return nullptr;

        // 4. Let ancestor be the containing block of ancestor in the flat tree.
        ancestor = ancestor->containing_block();
    }

    return nullptr;
}

// https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
GC::Ptr<DOM::Element> HTMLElement::offset_parent() const
{
    // NOTE: We have to ensure that the layout is up-to-date before querying the layout tree.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetParent);

    // 1. If any of the following holds true return null and terminate this algorithm:
    //    - The element does not have an associated box.
    //    - The element is the root element.
    //    - The element is the HTML body element.
    //    - The element’s computed value of the position property is fixed and no ancestor establishes a fixed position containing block.
    if (!layout_node(read))
        return nullptr;
    if (is_document_element())
        return nullptr;
    if (is_html_body_element())
        return nullptr;
    bool const no_ancestor_establishes_a_fixed_position_containing_block = !any_ancestor_establishes_a_fixed_position_containing_block(*layout_node(read));
    if (layout_node(read)->is_fixed_position() && no_ancestor_establishes_a_fixed_position_containing_block)
        return nullptr;

    // NB: The spec does not define "the element is in a fixed position containing block".  Other engines treat it as
    //     holding only when the element itself is fixed-positioned. We also set it to true for the remainder of the
    //     walk once a fixed-positioned ancestor is crossed.
    auto element_is_in_a_fixed_position_containing_block = layout_node(read)->is_fixed_position();

    // 2. Let ancestor be the parent of the element in the flat tree and repeat these substeps:
    auto ancestor = first_flat_tree_ancestor_of_type<DOM::Element>();
    while (true) {
        // 1. If ancestor is closed-shadow-hidden from the element, its computed value of the position property is
        //    fixed, and no ancestor establishes a fixed position containing block, terminate this algorithm and return
        //    null.
        bool ancestor_is_closed_shadow_hidden = ancestor->is_closed_shadow_hidden_from(*this);
        auto ancestor_reset_bits = ancestor->style_reset_bits();
        VERIFY(ancestor_reset_bits.has_value());
        bool ancestor_is_fixed_position = CSS::position_from_reset_bits(*ancestor_reset_bits) == CSS::Positioning::Fixed;
        auto const* ancestor_layout_node = ancestor->layout_node(read);
        if (ancestor_is_closed_shadow_hidden
            && ancestor_is_fixed_position
            && no_ancestor_establishes_a_fixed_position_containing_block)
            return nullptr;

        // 2. If ancestor is not closed-shadow-hidden from the element and satisfies at least one of the following,
        //    terminate this algorithm and return ancestor.
        if (!ancestor_is_closed_shadow_hidden) {
            // NB: An ancestor in the flat tree may not have a layout node (e.g., it has display: none).
            //     Such ancestors can't be positioned or establish containing blocks, so we skip those checks.
            // - The element is in a fixed position containing block, and ancestor is a containing block for
            //   fixed-positioned descendants.
            if (element_is_in_a_fixed_position_containing_block) {
                if (ancestor_layout_node && ancestor_layout_node->establishes_a_fixed_positioning_containing_block())
                    return const_cast<Element*>(ancestor);
            }
            // - The element is not in a fixed position containing block, and:
            else {
                // - ancestor is a containing block of absolutely-positioned descendants (regardless of whether there
                //   are any absolutely-positioned descendants).
                // NB: is_positioned() covers positioned inline ancestors, which
                //     establishes_an_absolute_positioning_containing_block() excludes because they do not generate a
                //     box.
                if (ancestor_layout_node && (ancestor_layout_node->is_positioned() || ancestor_layout_node->establishes_an_absolute_positioning_containing_block()))
                    return const_cast<Element*>(ancestor);
                // - It is the body element.
                if (ancestor->is_html_body_element())
                    return const_cast<Element*>(ancestor);
                // - The computed value of the position property of the element is static and the ancestor is one of
                //   the following HTML elements: td, th, or table.
                auto style = computed_style();
                VERIFY(style);
                if (style->position() == CSS::Positioning::Static && ancestor->local_name().is_one_of(HTML::TagNames::td, HTML::TagNames::th, HTML::TagNames::table))
                    return const_cast<Element*>(ancestor);
            }
            // - FIXME: The element has a different effective zoom than ancestor.
        }

        if (ancestor_layout_node && ancestor_layout_node->is_fixed_position())
            element_is_in_a_fixed_position_containing_block = true;

        // 3. If there is no more parent of ancestor in the flat tree, terminate this algorithm and return null.
        auto parent_of_ancestor = ancestor->first_flat_tree_ancestor_of_type<DOM::Element>();
        if (!parent_of_ancestor)
            return nullptr;

        // 4. Let ancestor be the parent of ancestor in the flat tree.
        ancestor = parent_of_ancestor;
    }
}

// NB: Sticky positioning moves a box by an offset that depends on the scroll position and is resolved after layout, so
//     it is added to the box's position separately.
static CSSPixelPoint sticky_offset_of(Layout::Node const& layout_node)
{
    if (!Painting::has_sticky_positioned_inclusive_ancestor(layout_node))
        return {};
    return Painting::accumulated_sticky_offset(layout_node);
}

// https://www.w3.org/TR/cssom-view-1/#dom-htmlelement-offsettop
int HTMLElement::offset_top() const
{
    // 1. If the element is the HTML body element or does not have any associated CSS layout box
    //    return zero and terminate this algorithm.
    if (is<HTML::HTMLBodyElement>(*this))
        return 0;

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetTop);

    auto const* layout_node = principal_layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // INTEROP: The result is rounded to the nearest integer rather than truncated, as browsers do.
    CSSPixels top_border_edge_of_element = Painting::absolute_border_box_rect(*layout_node).y() + sticky_offset_of(*layout_node).y();

    // 2. If the offsetParent of the element is null
    //    return the y-coordinate of the top border edge of the first CSS layout box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors, and terminate this algorithm.
    auto offset_parent = this->offset_parent();
    auto const* offset_parent_layout_node = offset_parent ? offset_parent->layout_node(read) : nullptr;
    if (!offset_parent_layout_node || !Painting::has_committed_box(*offset_parent_layout_node)) {
        return round(CSS::unscaled(top_border_edge_of_element, CSS::effective_zoom(*layout_node))).to_int();
    }

    // 3. Return the result of subtracting the y-coordinate of the top padding edge
    //    of the first box associated with the offsetParent of the element
    //    from the y-coordinate of the top border edge of the first box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors.

    // NOTE: We give special treatment to the body element to match other browsers.
    //       Spec bug: https://github.com/w3c/csswg-drafts/issues/10549

    CSSPixels top_padding_edge_of_offset_parent;
    if (offset_parent->is_html_body_element() && !Painting::is_positioned(*offset_parent_layout_node)) {
        top_padding_edge_of_offset_parent = 0;
    } else {
        top_padding_edge_of_offset_parent = Painting::absolute_padding_box_rect(*offset_parent_layout_node).y() + sticky_offset_of(*offset_parent_layout_node).y();
    }
    return round(CSS::unscaled(top_border_edge_of_element - top_padding_edge_of_offset_parent, CSS::effective_zoom(*layout_node))).to_int();
}

// https://www.w3.org/TR/cssom-view-1/#dom-htmlelement-offsetleft
int HTMLElement::offset_left() const
{
    // 1. If the element is the HTML body element or does not have any associated CSS layout box return zero and terminate this algorithm.
    if (is<HTML::HTMLBodyElement>(*this))
        return 0;

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetLeft);

    auto const* layout_node = principal_layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // INTEROP: The result is rounded to the nearest integer rather than truncated, as browsers do.
    CSSPixels left_border_edge_of_element = Painting::absolute_border_box_rect(*layout_node).x() + sticky_offset_of(*layout_node).x();

    // 2. If the offsetParent of the element is null
    //    return the x-coordinate of the left border edge of the first CSS layout box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors, and terminate this algorithm.
    auto offset_parent = this->offset_parent();
    auto const* offset_parent_layout_node = offset_parent ? offset_parent->layout_node(read) : nullptr;
    if (!offset_parent_layout_node || !Painting::has_committed_box(*offset_parent_layout_node)) {
        return round(CSS::unscaled(left_border_edge_of_element, CSS::effective_zoom(*layout_node))).to_int();
    }

    // 3. Return the result of subtracting the x-coordinate of the left padding edge
    //    of the first CSS layout box associated with the offsetParent of the element
    //    from the x-coordinate of the left border edge of the first CSS layout box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors.

    // NOTE: We give special treatment to the body element to match other browsers.
    //       Spec bug: https://github.com/w3c/csswg-drafts/issues/10549

    CSSPixels left_padding_edge_of_offset_parent;
    if (offset_parent->is_html_body_element() && !Painting::is_positioned(*offset_parent_layout_node)) {
        left_padding_edge_of_offset_parent = 0;
    } else {
        left_padding_edge_of_offset_parent = Painting::absolute_padding_box_rect(*offset_parent_layout_node).x() + sticky_offset_of(*offset_parent_layout_node).x();
    }
    return round(CSS::unscaled(left_border_edge_of_element - left_padding_edge_of_offset_parent, CSS::effective_zoom(*layout_node))).to_int();
}

// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetwidth
int HTMLElement::offset_width() const
{
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetWidth);

    // 1. If the element does not have any associated box return zero and terminate this algorithm.
    auto const* layout_node = principal_layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // 2. Return the unscaled width of the axis-aligned bounding box of the border boxes of all fragments generated by
    //    the element’s principal box, ignoring any transforms that apply to the element and its ancestors.
    //
    //    If the element’s principal box is an inline-level box which was "split" by a block-level descendant, also
    //    include fragments generated by the block-level descendants, unless they are zero width or height.
    return round(CSS::unscaled(Painting::border_box_rect_of_fragments(*layout_node).width(), CSS::effective_zoom(*layout_node))).to_int();
}

// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetheight
int HTMLElement::offset_height() const
{
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetHeight);

    // 1. If the element does not have any associated box return zero and terminate this algorithm.
    auto const* layout_node = principal_layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // 2. Return the unscaled height of the axis-aligned bounding box of the border boxes of all fragments generated by
    //    the element’s principal box, ignoring any transforms that apply to the element and its ancestors.
    //
    //    If the element’s principal box is an inline-level box which was "split" by a block-level descendant, also
    //    include fragments generated by the block-level descendants, unless they are zero width or height.
    return round(CSS::unscaled(Painting::border_box_rect_of_fragments(*layout_node).height(), CSS::effective_zoom(*layout_node))).to_int();
}

void HTMLElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    struct PreviousReadWriteState {
        GC::Ptr<DOM::Element> element;
        bool value;

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(element); }
    };
    GC::RootVector<PreviousReadWriteState> previous_read_write_states;
    if (name == HTML::AttributeNames::contenteditable && old_value != value) {
        for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element& element) {
            previous_read_write_states.append({ element, SelectorMatching::element_matches_state(element, CSS::PseudoClass::ReadWrite) });
            return TraversalDecision::Continue;
        });
    }

    Base::attribute_changed(name, old_value, value, namespace_);
    HTMLOrSVGOrMathMLElement::attribute_changed(name, old_value, value, namespace_);

    if (name == HTML::AttributeNames::contenteditable) {
        if (!value.has_value()) {
            // No value maps to the "inherit" state.
            m_content_editable_state = ContentEditableState::Inherit;
        } else if (value->is_empty() || value->equals_ignoring_ascii_case(u"true"sv)) {
            // "true", an empty string or a missing value map to the "true" state.
            m_content_editable_state = ContentEditableState::True;
        } else if (value->equals_ignoring_ascii_case(u"false"sv)) {
            // "false" maps to the "false" state.
            m_content_editable_state = ContentEditableState::False;
        } else if (value->equals_ignoring_ascii_case(u"plaintext-only"sv)) {
            // "plaintext-only" maps to the "plaintext-only" state.
            m_content_editable_state = ContentEditableState::PlaintextOnly;
        } else {
            // Having an invalid value maps to the "inherit" state.
            m_content_editable_state = ContentEditableState::Inherit;
        }
        set_element_core_flag(DOM::RustFFI::ELEMENT_HAS_CONTENT_EDITABLE_STATE, m_content_editable_state != ContentEditableState::Inherit);
        recompute_editable_subtree_flags_and_repaint();
        for (auto const& state : previous_read_write_states)
            CSS::Invalidation::invalidate_style_after_read_write_state_change(*state.element, state.value);
    } else if (name == HTML::AttributeNames::inert) {
        // https://html.spec.whatwg.org/multipage/interaction.html#the-inert-attribute
        // The inert attribute is a boolean attribute that indicates, by its presence, that the element and all its flat tree descendants which don't otherwise escape inertness
        // (such as modal dialogs) are to be made inert by the user agent.
        auto is_inert = value.has_value();
        set_subtree_inertness(is_inert);
    }

    // 1. If namespace is not null, or localName is not the name of an event handler content attribute on element, then return.
    if (!namespace_.has_value() && name.view().starts_with(u"on"sv)) {
#undef __ENUMERATE
#define __ENUMERATE(attribute_name, event_name)               \
    if (name == HTML::AttributeNames::attribute_name) {       \
        element_event_handler_attribute_changed(name, value); \
    }
        ENUMERATE_GLOBAL_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE
    }

    [&]() {
        // https://html.spec.whatwg.org/multipage/popover.html#the-popover-attribute:concept-element-attributes-change-ext
        // https://whatpr.org/html/9457/popover.html#the-popover-attribute:concept-element-attributes-change-ext
        // The following attribute change steps, given element, localName, oldValue, value, and namespace, are used for all HTML elements:

        // 1. If namespace is not null, then return.
        if (namespace_.has_value())
            return;

        // 2. If localName is not popover, then return.
        if (name != HTML::AttributeNames::popover)
            return;

        // 3. If element's popover visibility state is in the showing state
        //    and oldValue and value are in different states,
        //    then run the hide popover algorithm given element, true, true, false, true, and null.
        if (m_popover_visibility_state == PopoverVisibilityState::Showing
            && popover_value_to_state(optional_utf16_view(old_value)) != popover_value_to_state(optional_utf16_view(value)))
            MUST(hide_popover(FocusPreviousElement::Yes, FireEvents::Yes, ThrowExceptions::No, IgnoreDomState::Yes, nullptr));
    }();

    // NB: libweb_rust runs the attribute change steps of form-associated elements, see Rust/src/html/form_controls.rs.
}

void HTMLElement::disabled_state_may_have_changed()
{
    if (auto* input = as_if<HTMLInputElement>(*this))
        Painting::push_form_control_paint_facts(*input);
    set_needs_repaint();
}

// https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
// NB: Inertness reaches into shadow trees, so this looks past a shadow root to its host.
static bool nearest_html_element_is_inert(DOM::Node const* node)
{
    for (; node; node = node->parent_or_shadow_host_node()) {
        if (auto const* html_element = as_if<HTMLElement>(*node))
            return html_element->is_inert();
    }
    return false;
}

void HTMLElement::set_subtree_inertness(bool is_inert)
{
    // NB: An inert element behaves as if it were not editable, which :read-write and :read-only tell.
    struct PreviousReadWriteState {
        GC::Ptr<DOM::Element> element;
        bool value;

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(element); }
    };
    GC::RootVector<PreviousReadWriteState> previous_read_write_states;
    for_each_shadow_including_inclusive_descendant([&](DOM::Node& node) {
        if (auto* element = as_if<DOM::Element>(node))
            previous_read_write_states.append({ *element, SelectorMatching::element_matches_state(*element, CSS::PseudoClass::ReadWrite) });
        return TraversalDecision::Continue;
    });

    auto repaint_if_inertness_reaches_painted_output = [](DOM::Node& node) {
        node.publish_dom_paint_facts();
    };
    auto update_inertness = [&](HTMLElement& element) {
        if (element.is_inert() == is_inert)
            return;
        element.set_inert(is_inert);
        repaint_if_inertness_reaches_painted_output(element);
    };

    update_inertness(*this);
    for_each_shadow_including_descendant([&](DOM::Node& node) {
        auto* html_element = as_if<HTMLElement>(node);
        if (!html_element) {
            repaint_if_inertness_reaches_painted_output(node);
            return TraversalDecision::Continue;
        }
        if (html_element->has_attribute(HTML::AttributeNames::inert))
            return TraversalDecision::SkipChildrenAndContinue;
        // FIXME: Exclude elements that should escape inertness.
        update_inertness(*html_element);
        return TraversalDecision::Continue;
    });
    for (auto const& state : previous_read_write_states)
        CSS::Invalidation::invalidate_style_after_read_write_state_change(*state.element, state.value);
    document().page().keyboard_scroll_editability_changed(document());
}

WebIDL::ExceptionOr<void> HTMLElement::cloned(Web::DOM::Node& copy, bool clone_children) const
{
    TRY(Base::cloned(copy, clone_children));
    TRY(HTMLOrSVGOrMathMLElement::cloned(copy, clone_children));
    return {};
}

void HTMLElement::inserted()
{
    Base::inserted();
    HTMLOrSVGOrMathMLElement::inserted();

    if (nearest_html_element_is_inert(parent_or_shadow_host_node()) && !has_attribute(HTML::AttributeNames::inert))
        set_subtree_inertness(true);

    if (is_form_associated_element()) {
        // NB: libweb_rust runs the insertion steps of a form-associated element, see Rust/src/html/form_owner.rs.
        DOM::RustFFI::rust_html_form_associated_element_was_inserted(this);

        // The control brought its constraints into a form and whatever fieldsets are above it, and
        // `:invalid` on either of those is a statement about the controls under it.
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fire-a-synthetic-pointer-event
bool HTMLElement::fire_a_synthetic_pointer_event(Utf16FlyString const& type, DOM::Element& target, NotTrusted not_trusted, u32 modifiers)
{
    // 1. Let event be the result of creating an event using PointerEvent.
    // 2. Initialize event's type attribute to e.
    auto event_name = FlyString { type.to_utf16_string().to_utf8() };
    // NB: Synthetic pointer events are not generated by a pointing device. Pointer Events requires their pointerId to
    //     be -1 and their pointerType to be the empty string.
    //     https://w3c.github.io/pointerevents/#click-auxclick-and-contextmenu
    UIEvents::PointerEventOptions options;
    options.pointer_id = -1;
    options.ctrl_key = modifiers & UIEvents::Mod_Ctrl;
    options.shift_key = modifiers & UIEvents::Mod_Shift;
    options.alt_key = modifiers & UIEvents::Mod_Alt;
    options.meta_key = modifiers & UIEvents::Mod_Super;
    if (auto browsing_context = target.document().browsing_context())
        options.view = browsing_context->window_proxy();
    auto event = UIEvents::PointerEvent::create(event_name, move(options), 0, 0, 0, 0, HighResolutionTime::current_high_resolution_time(HTML::relevant_global_object(target)));

    // 3. Initialize event's bubbles and cancelable attributes to true.
    event->set_bubbles(true);
    event->set_cancelable(true);

    // 4. Set event's composed flag.
    event->set_composed(true);

    // 5. If the not trusted flag is set, initialize event's isTrusted attribute to false.
    if (not_trusted == NotTrusted::Yes) {
        event->set_is_trusted(false);
    }

    // 6. Initialize event's ctrlKey, shiftKey, altKey, and metaKey attributes according to the current state
    //    of the key input device, if any (false for any keys that are not available).

    // 7. Initialize event's view attribute to target's node document's Window object, if any, and null otherwise.
    // NB: These attributes are initialized through options when creating the event above.

    // FIXME: 8. event's getModifierState() method is to return values appropriately describing the current state of the key input device.

    // 9. Return the result of dispatching event at target.
    return target.dispatch_event(event);
}

// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels-dev
GC::Ptr<DOM::NodeList> HTMLElement::labels()
{
    // Labelable elements and all input elements have a live NodeList object associated with them that represents the list of label elements, in tree order,
    // whose labeled control is the element in question. The labels IDL attribute of labelable elements that are not form-associated custom elements,
    // and the labels IDL attribute of input elements, on getting, must return that NodeList object, and that same value must always be returned,
    // unless this element is an input element whose type attribute is in the Hidden state, in which case it must instead return null.
    if (!is_labelable())
        return {};

    auto& labels = ensure_html_element_rare_data().labels;
    if (!labels) {
        auto filter = GC::create_function(heap(), GC::captures(*this), [](HTMLElement const& element, DOM::Node const& node) {
            return is<HTMLLabelElement>(node) && DOM::RustFFI::rust_html_label_control(&node) == &element;
        });
        labels = DOM::LiveNodeList::create(root(), DOM::LiveNodeList::Scope::Descendants, filter, DOM::LiveNodeList::Kind::Labels);
    }

    return labels;
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
Variant<bool, double, Utf16String, Empty> HTMLElement::hidden() const
{
    // 1. If the hidden attribute is in the hidden until found state, then return "until-found".
    auto const& hidden = get_attribute(HTML::AttributeNames::hidden);
    if (hidden.has_value() && hidden->equals_ignoring_ascii_case(u"until-found"sv))
        return "until-found"_utf16;
    // 2. If the hidden attribute is set, then return true.
    if (hidden.has_value())
        return true;
    // 3. Return false.
    return false;
}

void HTMLElement::set_hidden(Variant<bool, double, Utf16String, Empty> const& given_value)
{
    // 1. If the given value is a string that is an ASCII case-insensitive match for "until-found", then set the hidden attribute to "until-found".
    if (given_value.has<Utf16String>()) {
        auto const& string = given_value.get<Utf16String>();
        if (string.equals_ignoring_ascii_case(u"until-found"sv)) {
            set_attribute_value(HTML::AttributeNames::hidden, "until-found"_utf16);
            return;
        }
        // 3. Otherwise, if the given value is the empty string, then remove the hidden attribute.
        if (string.is_empty()) {
            remove_attribute(HTML::AttributeNames::hidden);
            return;
        }
    }
    // 2. Otherwise, if the given value is false, then remove the hidden attribute.
    else if (given_value.has<bool>()) {
        if (!given_value.get<bool>()) {
            remove_attribute(HTML::AttributeNames::hidden);
            return;
        }
    }
    // 5. Otherwise, if the given value is 0, then remove the hidden attribute.
    // 6. Otherwise, if the given value is NaN, then remove the hidden attribute.
    else if (given_value.has<double>()) {
        auto const& double_value = given_value.get<double>();
        if (double_value == 0 || isnan(double_value)) {
            remove_attribute(HTML::AttributeNames::hidden);
            return;
        }
    }
    // 4. Otherwise, if the given value is null, then remove the hidden attribute.
    else if (given_value.has<Empty>()) {
        remove_attribute(HTML::AttributeNames::hidden);
        return;
    }
    // 7. Otherwise, set the hidden attribute to the empty string.
    set_attribute_value(HTML::AttributeNames::hidden, ""_utf16);
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-click
void HTMLElement::click()
{
    // 1. If this element is a form control that is disabled, then return.
    if (is_disabled_form_control())
        return;

    // 2. If this element's click in progress flag is set, then return.
    if (m_click_in_progress)
        return;

    // 3. Set this element's click in progress flag.
    m_click_in_progress = true;

    // 4. Fire a synthetic pointer event named click at this element, with the not trusted flag set.
    fire_a_synthetic_pointer_event(HTML::EventNames::click, *this, NotTrusted::Yes);

    // 5. Unset this element's click in progress flag.
    m_click_in_progress = false;
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#form-associated-custom-element
// https://html.spec.whatwg.org/multipage/forms.html#category-label
bool HTMLElement::input_element_is_labelable() const
{
    return static_cast<HTMLInputElement const&>(*this).type_state() != HTMLInputElement::TypeAttributeState::Hidden;
}

// https://drafts.csswg.org/css-ui/#devolvable
bool HTMLElement::input_element_is_devolvable_widget() const
{
    auto const& input = static_cast<HTMLInputElement const&>(*this);
    using TypeAttributeState = HTMLInputElement::TypeAttributeState;
    switch (input.type_state()) {
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-a-text-entry-widget
    // An input element whose type attribute is in the Text, Telephone, URL, or Email state, is a devolvable widget.
    case TypeAttributeState::Text:
    case TypeAttributeState::Telephone:
    case TypeAttributeState::URL:
    case TypeAttributeState::Email:
    // An input element whose type attribute is in the Search state is a devolvable widget.
    case TypeAttributeState::Search:
    // An input element whose type attribute is in the Password state is a devolvable widget.
    case TypeAttributeState::Password:
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-domain-specific-widgets
    // An input element whose type attribute is in the Date state is a devolvable widget [...]
    // An input element whose type attribute is in the Month state is a devolvable widget [...]
    // An input element whose type attribute is in the Week state is a devolvable widget [...]
    // An input element whose type attribute is in the Time state is a devolvable widget [...]
    // An input element whose type attribute is in the Local Date and Time state is a devolvable widget [...]
    // An input element whose type attribute is in the Number state is a devolvable widget [...]
    case TypeAttributeState::Date:
    case TypeAttributeState::Month:
    case TypeAttributeState::Week:
    case TypeAttributeState::Time:
    case TypeAttributeState::LocalDateAndTime:
    case TypeAttributeState::Number:
        return true;
    default:
        // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
        // When an element uses button layout, it is a devolvable widget [...]
        return input.uses_button_layout();
    }
}

OrderedHashMap<Utf16FlyString, Utf16String>& HTMLElement::internal_content_attribute_map()
{
    return ensure_html_element_rare_data().internal_content_attribute_map;
}

Optional<Utf16String> HTMLElement::internal_content_attribute(Utf16FlyString const& name) const
{
    auto const* rare_data = html_element_rare_data();
    if (!rare_data)
        return {};
    return rare_data->internal_content_attribute_map.get(name).copy();
}

// https://html.spec.whatwg.org/multipage/dom.html#wai-aria
Optional<Utf16String> HTMLElement::default_aria_state_or_property_value(Utf16FlyString const& state_or_property) const
{
    // https://w3c.github.io/html-aam/#el-h1-h6
    // NB: The default aria-level of a heading element is the number in its tag name.
    if (state_or_property == ARIA::AttributeNames::aria_level && is<HTMLHeadingElement>(*this))
        return Utf16String::formatted("{}", local_name().code_unit_at(1) - '0');

    // Similarly, for a custom element element, the default ARIA state and property semantics, for a state or property
    // named stateOrProperty, are determined as follows:
    if (!is_custom())
        return {};

    // 1. If element's attached internals is non-null:
    //    1. If element's attached internals's get the stateOrProperty-associated element exists, then return the
    //       result of running it.
    //    2. If element's attached internals's get the stateOrProperty-associated elements exists, then return the
    //       result of running it.
    // NB: The associated elements are given by default_aria_state_or_property_elements(). They are also stored with an
    //     empty string value in the internal content attribute map, so we return no value for them here.
    if (auto const* rare_data = html_element_rare_data(); rare_data && rare_data->attached_internals) {
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)      \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) \
        return {};
        ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
        ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    }

    // 2. If element's internal content attribute map[stateOrProperty] exists, then return it.
    // 3. Return the default value for stateOrProperty.
    // NB: The caller falls back to the default value when we return no value.
    return internal_content_attribute(state_or_property);
}

// https://html.spec.whatwg.org/multipage/dom.html#wai-aria
Optional<GC::RootVector<GC::Ref<DOM::Element>>> HTMLElement::default_aria_state_or_property_elements(Utf16FlyString const& state_or_property) const
{
    // NB: This is step 1 of the default ARIA state and property semantics of a custom element, for the states and
    //     properties that refer to elements.
    if (!is_custom())
        return {};

    // 1. If element's attached internals is non-null:
    auto const* rare_data = html_element_rare_data();
    if (!rare_data || !rare_data->attached_internals)
        return {};
    auto const& internals = *rare_data->attached_internals;

    //    1. If element's attached internals's get the stateOrProperty-associated element exists, then return the
    //       result of running it.
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)                                                 \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) {                                          \
        GC::RootVector<GC::Ref<DOM::Element>> elements;                                                              \
        if (auto element = internals.get_the_attribute_associated_element(state_or_property, internals.attribute())) \
            elements.append(*element);                                                                               \
        return elements;                                                                                             \
    }
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

    //    2. If element's attached internals's get the stateOrProperty-associated elements exists, then return the
    //       result of running it.
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)      \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) \
        return internals.get_the_attribute_associated_elements(state_or_property, internals.attribute());
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

    return {};
}

// The default ARIA role of every element of the class `class_id`, for a class whose elements all have the same one.
static Optional<ARIA::Role> default_role_of_class(DOM::NodeClassId class_id)
{
    using enum DOM::NodeClassId;
    switch (class_id) {
    // https://www.w3.org/TR/html-aria/#el-body
    case HTMLBodyElement:
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-button
    case HTMLButtonElement:
        return ARIA::Role::button;
    // https://www.w3.org/TR/html-aria/#el-data
    case HTMLDataElement:
        return ARIA::Role::generic;
    case HTMLDataListElement:
        return ARIA::Role::listbox;
    // https://www.w3.org/TR/html-aria/#el-details
    case HTMLDetailsElement:
        return ARIA::Role::group;
    // https://www.w3.org/TR/html-aria/#el-dialog
    case HTMLDialogElement:
        return ARIA::Role::dialog;
    // https://www.w3.org/TR/html-aria/#el-div
    case HTMLDivElement:
        return ARIA::Role::generic;
    case HTMLFieldSetElement:
        return ARIA::Role::group;
    // https://www.w3.org/TR/html-aria/#el-form
    case HTMLFormElement:
        return ARIA::Role::form;
    // https://www.w3.org/TR/html-aria/#el-h1-h6
    case HTMLHeadingElement:
        return ARIA::Role::heading;
    // https://www.w3.org/TR/html-aria/#el-hr
    case HTMLHRElement:
        return ARIA::Role::separator;
    // https://www.w3.org/TR/html-aria/#el-html
    case HTMLHtmlElement:
        return ARIA::Role::document;
    // https://www.w3.org/TR/html-aria/#el-menu
    case HTMLMenuElement:
        return ARIA::Role::list;
    // https://www.w3.org/TR/html-aria/#el-meter
    case HTMLMeterElement:
        return ARIA::Role::meter;
    // https://www.w3.org/TR/html-aria/#el-ol
    case HTMLOListElement:
        return ARIA::Role::list;
    // https://www.w3.org/TR/html-aria/#el-optgroup
    case HTMLOptGroupElement:
        return ARIA::Role::group;
    // https://www.w3.org/TR/html-aria/#el-option
    // TODO: Only an option element that is in a list of options or that represents a suggestion in a datalist should
    //       return option.
    case HTMLOptionElement:
        return ARIA::Role::option;
    // https://www.w3.org/TR/html-aria/#el-output
    case HTMLOutputElement:
        return ARIA::Role::status;
    // https://www.w3.org/TR/html-aria/#el-p
    case HTMLParagraphElement:
        return ARIA::Role::paragraph;
    // https://www.w3.org/TR/html-aria/#el-pre
    case HTMLPreElement:
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-progress
    case HTMLProgressElement:
        return ARIA::Role::progressbar;
    // https://www.w3.org/TR/html-aria/#el-selectedcontent
    case HTMLSelectedContentElement:
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-span
    case HTMLSpanElement:
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-details
    case HTMLSummaryElement:
        return ARIA::Role::button;
    // https://www.w3.org/TR/html-aria/#el-caption
    case HTMLTableCaptionElement:
        return ARIA::Role::caption;
    // https://www.w3.org/TR/html-aria/#el-table
    case HTMLTableElement:
        return ARIA::Role::table;
    // https://www.w3.org/TR/html-aria/#el-tr
    case HTMLTableRowElement:
        return ARIA::Role::row;
    // https://www.w3.org/TR/html-aria/#el-tbody
    // https://www.w3.org/TR/html-aria/#el-tfoot
    // https://www.w3.org/TR/html-aria/#el-thead
    case HTMLTableSectionElement:
        return ARIA::Role::rowgroup;
    // https://www.w3.org/TR/html-aria/#el-textarea
    case HTMLTextAreaElement:
        return ARIA::Role::textbox;
    // https://www.w3.org/TR/html-aria/#el-time
    case HTMLTimeElement:
        return ARIA::Role::time;
    // https://www.w3.org/TR/html-aria/#el-ul
    case HTMLUListElement:
        return ARIA::Role::list;
    default:
        return {};
    }
}

Optional<ARIA::Role> HTMLElement::default_role() const
{
    // NB: A class whose elements' default role hangs on nothing but their class has no default_role() of its own. Being
    //     a customized built-in element changes none of those roles.
    if (auto role = default_role_of_class(node_class_id()); role.has_value())
        return role;

    if (is_html_anchor_element() || is_html_area_element()) {
        // https://www.w3.org/TR/html-aria/#el-a-no-href
        // https://www.w3.org/TR/html-aria/#el-area-no-href
        if (!hyperlink_href().is_empty())
            return ARIA::Role::link;
        // https://www.w3.org/TR/html-aria/#el-a
        // https://www.w3.org/TR/html-aria/#el-area
        return ARIA::Role::generic;
    }

    // https://www.w3.org/TR/html-aria/#el-li
    if (is_html_li_element()) {
        for (auto ancestor = parent_element(); ancestor; ancestor = ancestor->parent_element()) {
            if (ancestor->role_or_default() == ARIA::Role::list)
                return ARIA::Role::listitem;
        }
        // https://w3c.github.io/core-aam/#roleMappingComputedRole
        // When an element has a role but is not contained in the required context (for example, an orphaned listitem
        // without the required accessible parent of role list), User Agents MUST ignore the role token, and return the
        // computedrole as if the ignored role token had not been included.
        return ARIA::Role::none;
    }

    if (node_class_id() == DOM::NodeClassId::HTMLTableCellElement) {
        // A cell that isn't in a table (one a script inserted into some other element, e.g.) has none of the roles below.
        auto const* table_element = first_ancestor_of_type<HTMLTableElement>();
        if (!table_element)
            return {};

        if (local_name() == TagNames::th) {
            // https://w3c.github.io/html-aam/#el-th-columnheader
            // th (is a column header or column group header): columnheader role
            // https://w3c.github.io/html-aam/#el-th-rowheader
            // th (is a row header or row group header): rowheader role
            // Which of those a th is, the HTML table model derives from its scope attribute: A header cell "is said to be a
            // column header if any of the following are true: the cell's scope attribute is in the Column state; or the
            // cell's scope attribute is in the Auto state, and there are no data cells in any of the cells covering slots
            // with y-coordinates y .. y+height-1", and likewise "a row header if any of the following are true: the cell's
            // scope attribute is in the Row state; or the cell's scope attribute is in the Auto state, the cell is not a
            // column header, and there are no data cells in any of the cells covering slots with x-coordinates x ..
            // x+width-1". The colgroup and rowgroup keywords make it a column group header or a row group header. Blink
            // (AXNodeObject::DetermineTableCellRole), WebKit (AccessibilityNodeObject::isColumnHeader) and Gecko
            // (HTMLTableHeaderCellAccessible::NativeRole) all map the four keywords this way before any heuristic.
            // https://html.spec.whatwg.org/multipage/tables.html#column-header
            auto scope = get_attribute_value(HTML::AttributeNames::scope);
            if (scope.utf16_view().is_one_of_ignoring_ascii_case("col"sv, "colgroup"sv))
                return ARIA::Role::columnheader;
            if (scope.utf16_view().is_one_of_ignoring_ascii_case("row"sv, "rowgroup"sv))
                return ARIA::Role::rowheader;
            for (auto ancestor = parent_element(); ancestor; ancestor = ancestor->parent_element()) {
                // AD-HOC: The ancestor checks here aren’t explicitly defined in the spec, but implicitly follow from what
                // the spec does state, and from the physical placement/layout of elements. Also, the el-th and el-th-in-row
                // tests at https://wpt.fyi/results/html-aam/table-roles.html require doing these ancestor checks — and
                // implementing them causes the behavior to match that of other engines.
                if (ancestor->local_name() == TagNames::thead)
                    return ARIA::Role::columnheader;
                if (ancestor->local_name() == TagNames::tbody)
                    return ARIA::Role::rowheader;
            }
        }
        // https://w3c.github.io/html-aam/#el-td
        // https://w3c.github.io/html-aam/#el-th/
        // (ancestor table element has table role)
        if (table_element->role_or_default() == ARIA::Role::table)
            return ARIA::Role::cell;
        // https://w3c.github.io/html-aam/#el-td-gridcell
        // https://w3c.github.io/html-aam/#el-th-gridcell
        // (ancestor table element has grid or treegrid role)
        if (first_is_one_of(table_element->role_or_default(), ARIA::Role::grid, ARIA::Role::gridcell))
            return ARIA::Role::gridcell;
        return {};
    }

    // https://html.spec.whatwg.org/multipage/dom.html#wai-aria
    // In addition to the rules there, for a custom element element, the default ARIA role semantics are determined as
    // follows:
    if (is_custom()) {
        // 1. Let map be element's internal content attribute map.
        // 2. If map["role"] exists, then return it.
        if (auto role = internal_content_attribute(ARIA::AttributeNames::role); role.has_value())
            return role_from_role_value(role, RoleSource::DefaultSemantics);

        // 3. Return no role.
        // AD-HOC: A customized built-in element keeps the default role of the element it extends, so we fall
        //         through to the rules below, which give no role to an autonomous custom element.
    }

    // https://www.w3.org/TR/html-aria/#el-address
    if (local_name() == TagNames::address)
        return ARIA::Role::group;
    // https://www.w3.org/TR/html-aria/#el-article
    if (local_name() == TagNames::article)
        return ARIA::Role::article;
    // https://www.w3.org/TR/html-aria/#el-aside
    if (local_name() == TagNames::aside) {
        // https://w3c.github.io/html-aam/#el-aside
        for (auto ancestor = parent_element(); ancestor; ancestor = ancestor->parent_element()) {
            if (ancestor->local_name().is_one_of(TagNames::article, TagNames::aside, TagNames::nav, TagNames::section)
                && accessible_name(document()).value().is_empty())
                return ARIA::Role::generic;
        }
        // https://w3c.github.io/html-aam/#el-aside-ancestorbodymain
        return ARIA::Role::complementary;
    }
    // https://www.w3.org/TR/html-aria/#el-b
    if (local_name() == TagNames::b)
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-bdi
    if (local_name() == TagNames::bdi)
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-bdo
    if (local_name() == TagNames::bdo)
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-blockquote
    if (local_name() == TagNames::blockquote)
        return ARIA::Role::blockquote;
    // https://www.w3.org/TR/html-aria/#el-code
    if (local_name() == TagNames::code)
        return ARIA::Role::code;
    // https://w3c.github.io/html-aam/#el-dd
    if (local_name() == TagNames::dd)
        return ARIA::Role::definition;
    // https://www.w3.org/TR/html-aria/#el-del
    if (local_name() == TagNames::del)
        return ARIA::Role::deletion;
    // https://wpt.fyi/results/html-aam/dir-role.tentative.html
    if (local_name() == TagNames::dir)
        return ARIA::Role::list;
    // https://w3c.github.io/html-aam/#el-dt
    if (local_name() == TagNames::dt)
        return ARIA::Role::term;
    // https://www.w3.org/TR/html-aria/#el-dfn
    if (local_name() == TagNames::dfn)
        return ARIA::Role::term;
    // https://www.w3.org/TR/html-aria/#el-em
    if (local_name() == TagNames::em)
        return ARIA::Role::emphasis;
    // https://www.w3.org/TR/html-aria/#el-figure
    if (local_name() == TagNames::figure)
        return ARIA::Role::figure;
    // https://www.w3.org/TR/html-aria/#el-footer
    // https://www.w3.org/TR/html-aria/#el-header
    if (local_name() == TagNames::footer || local_name() == TagNames::header) {
        // If not a descendant of an article, aside, main, nav or section element, or an element with role=article,
        // complementary, main, navigation or region then (footer) role=contentinfo (header) role=banner. Otherwise,
        // role=generic.
        for (auto ancestor = parent_element(); ancestor; ancestor = ancestor->parent_element()) {
            if (ancestor->local_name().is_one_of(TagNames::article, TagNames::aside, TagNames::main, TagNames::nav, TagNames::section)) {
                if (local_name() == TagNames::footer)
                    return ARIA::Role::sectionfooter;
                return ARIA::Role::sectionheader;
            }
            if (first_is_one_of(ancestor->role_or_default(), ARIA::Role::article, ARIA::Role::complementary, ARIA::Role::main, ARIA::Role::navigation, ARIA::Role::region)) {
                if (local_name() == TagNames::footer)
                    return ARIA::Role::sectionfooter;
                return ARIA::Role::sectionheader;
            }
        }
        // then (footer) role=contentinfo.
        if (local_name() == TagNames::footer)
            return ARIA::Role::contentinfo;
        // (header) role=banner
        return ARIA::Role::banner;
    }
    // https://www.w3.org/TR/html-aria/#el-hgroup
    if (local_name() == TagNames::hgroup)
        return ARIA::Role::group;
    // https://www.w3.org/TR/html-aria/#el-i
    if (local_name() == TagNames::i)
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-ins
    if (local_name() == TagNames::ins)
        return ARIA::Role::insertion;
    // https://www.w3.org/TR/html-aria/#el-main
    if (local_name() == TagNames::main)
        return ARIA::Role::main;
    // https://www.w3.org/TR/html-aria/#el-mark
    if (local_name() == TagNames::mark)
        return ARIA::Role::mark;
    // https://www.w3.org/TR/html-aria/#el-nav
    if (local_name() == TagNames::nav)
        return ARIA::Role::navigation;
    // https://www.w3.org/TR/html-aria/#el-q
    if (local_name() == TagNames::q)
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-s
    if (local_name() == TagNames::s)
        return ARIA::Role::deletion;
    // https://www.w3.org/TR/html-aria/#el-samp
    if (local_name() == TagNames::samp)
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-search
    if (local_name() == TagNames::search)
        return ARIA::Role::search;
    // https://www.w3.org/TR/html-aria/#el-section
    if (local_name() == TagNames::section) {
        // role=region if the section element has an accessible name
        if (!accessible_name(document()).value().is_empty())
            return ARIA::Role::region;
        // Otherwise, role=generic
        return ARIA::Role::generic;
    }
    // https://www.w3.org/TR/html-aria/#el-small
    if (local_name() == TagNames::small)
        return ARIA::Role::generic;
    // https://www.w3.org/TR/html-aria/#el-strong
    if (local_name() == TagNames::strong)
        return ARIA::Role::strong;
    // https://www.w3.org/TR/html-aria/#el-sub
    if (local_name() == TagNames::sub)
        return ARIA::Role::subscript;
    // https://www.w3.org/TR/html-aria/#el-summary
    if (local_name() == TagNames::summary)
        return ARIA::Role::button;
    // https://www.w3.org/TR/html-aria/#el-sup
    if (local_name() == TagNames::sup)
        return ARIA::Role::superscript;
    // https://www.w3.org/TR/html-aria/#el-u
    if (local_name() == TagNames::u)
        return ARIA::Role::generic;

    return {};
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-attachinternals
WebIDL::ExceptionOr<GC::Ref<ElementInternals>> HTMLElement::attach_internals()
{
    // 1. If this's is value is not null, then throw a "NotSupportedError" DOMException.
    if (is_value().has_value())
        return WebIDL::NotSupportedError::create("ElementInternals cannot be attached to a customized built-in element"_utf16);

    // 2. Let definition be the result of looking up a custom element definition given this's custom element registry,
    //    this's namespace, this's local name, and null.
    auto definition = look_up_a_custom_element_definition(custom_element_registry(), namespace_uri(), local_name(), {});

    // 3. If definition is null, then throw an "NotSupportedError" DOMException.
    if (!definition)
        return WebIDL::NotSupportedError::create("ElementInternals cannot be attached to an element that is not a custom element"_utf16);

    // 4. If definition's disable internals is true, then throw a "NotSupportedError" DOMException.
    if (definition->disable_internals())
        return WebIDL::NotSupportedError::create("ElementInternals are disabled for this custom element"_utf16);

    // 5. If this's attached internals is non-null, then throw an "NotSupportedError" DOMException.
    if (auto* rare_data = html_element_rare_data(); rare_data && rare_data->attached_internals)
        return WebIDL::NotSupportedError::create("ElementInternals already attached"_utf16);

    // 6. If this's custom element state is not "precustomized" or "custom", then throw a "NotSupportedError" DOMException.
    if (!first_is_one_of(custom_element_state(), DOM::CustomElementState::Precustomized, DOM::CustomElementState::Custom))
        return WebIDL::NotSupportedError::create("Custom element is in an invalid state to attach ElementInternals"_utf16);

    // 7. Set this's attached internals to a new ElementInternals instance whose target element is this.
    auto internals = ElementInternals::create(*this);

    ensure_html_element_rare_data().attached_internals = internals;

    // 8. Return this's attached internals.
    return { internals };
}

Optional<Utf16FlyString> HTMLElement::popover_value_to_state(Optional<Utf16View> value)
{
    if (!value.has_value())
        return {};

    if (value->is_empty() || value->equals_ignoring_ascii_case(u"auto"sv))
        return "auto"_utf16_fly_string;

    if (value->equals_ignoring_ascii_case(u"hint"sv))
        return "hint"_utf16_fly_string;

    return "manual"_utf16_fly_string;
}

// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
Optional<Utf16FlyString> HTMLElement::popover() const
{
    // FIXME: This should probably be `Reflect` in the IDL.
    // The popover IDL attribute must reflect the popover attribute, limited to only known values.
    auto value = get_attribute(HTML::AttributeNames::popover);
    return popover_value_to_state(optional_utf16_view(value));
}

// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
void HTMLElement::set_popover(Optional<Utf16String> value)
{
    // FIXME: This should probably be `Reflect` in the IDL.
    // The popover IDL attribute must reflect the popover attribute, limited to only known values.
    if (value.has_value())
        set_attribute_value(HTML::AttributeNames::popover, value.release_value());
    else
        remove_attribute(HTML::AttributeNames::popover);
}

// https://html.spec.whatwg.org/multipage/popover.html#check-popover-validity
// https://whatpr.org/html/9457/popover.html#check-popover-validity
WebIDL::ExceptionOr<bool> HTMLElement::check_popover_validity(ExpectedToBeShowing expected_to_be_showing, ThrowExceptions throw_exceptions, GC::Ptr<DOM::Document> expected_document, IgnoreDomState ignore_dom_state)
{
    // 1. If ignoreDomState is false and element's popover attribute is in the No Popover state, then:
    if (ignore_dom_state == IgnoreDomState::No && !popover().has_value()) {
        // 1.1. If throwExceptions is true, then throw a "NotSupportedError" DOMException.
        if (throw_exceptions == ThrowExceptions::Yes)
            return WebIDL::NotSupportedError::create("Element is not a popover"_utf16);
        // 1.2. Return false.
        return false;
    }

    // 2. If any of the following are true:
    // - expectedToBeShowing is true and element's popover visibility state is not showing; or
    // - expectedToBeShowing is false and element's popover visibility state is not hidden,
    if ((expected_to_be_showing == ExpectedToBeShowing::Yes && m_popover_visibility_state != PopoverVisibilityState::Showing) || (expected_to_be_showing == ExpectedToBeShowing::No && m_popover_visibility_state != PopoverVisibilityState::Hidden)) {
        // then return false.
        return false;
    }

    // 3. If any of the following are true:
    // - ignoreDomState is false and element is not connected;
    // - element's node document is not fully active;
    // - ignoreDomState is false and expectedDocument is not null and element's node document is not expectedDocument;
    // - element is a dialog element and its is modal flag is set to true; or
    // - FIXME: element's fullscreen flag is set,
    // then:
    // 3.1 If throwExceptions is true, then throw an "InvalidStateError" DOMException.
    // 3.2 Return false.

    if ((ignore_dom_state == IgnoreDomState::No && !is_connected())
        || !document().is_fully_active()
        || (ignore_dom_state == IgnoreDomState::No && expected_document && &document() != expected_document.ptr())
        || (is<HTMLDialogElement>(*this) && as<HTMLDialogElement>(*this).is_modal())) {
        if (throw_exceptions == ThrowExceptions::Yes)
            return WebIDL::InvalidStateError::create("Element is not in a valid state to show a popover"_utf16);
        return false;
    }

    // 4. Return true.
    return true;
}

// https://html.spec.whatwg.org/multipage/popover.html#dom-showpopover
WebIDL::ExceptionOr<void> HTMLElement::show_popover(ShowPopoverOptions const& options)
{
    // 1. Let source be options["source"] if it exists; otherwise, null.
    auto source = options.source;
    // 2. Run show popover given this, true, and source.
    return show_popover(ThrowExceptions::Yes, source);
}

// https://html.spec.whatwg.org/multipage/popover.html#show-popover
// https://whatpr.org/html/9457/popover.html#show-popover
WebIDL::ExceptionOr<void> HTMLElement::show_popover(ThrowExceptions throw_exceptions, GC::Ptr<HTMLElement> source)
{
    // 1. If the result of running check popover validity given element, false, throwExceptions, null and false is false, then return.
    if (!TRY(check_popover_validity(ExpectedToBeShowing::No, throw_exceptions, nullptr, IgnoreDomState::No)))
        return {};

    auto& rare_data = ensure_html_element_rare_data();

    // 2. Let document be element's node document.
    auto& document = this->document();

    // 3. Assert: element's popover trigger is null.
    VERIFY(!rare_data.popover_trigger);

    // 4. Assert: element is not in document's top layer.
    VERIFY(!in_top_layer());

    // 5. Let nestedShow be element's popover showing or hiding.
    auto nested_show = m_popover_showing_or_hiding;

    // 6. Let fireEvents be the boolean negation of nestedShow.
    FireEvents fire_events = nested_show ? FireEvents::No : FireEvents::Yes;

    // 7. Set element's popover showing or hiding to true.
    m_popover_showing_or_hiding = true;

    // 8. Let cleanupShowingFlag be the following steps:
    auto cleanup_showing_flag = [&nested_show, this] {
        // 8.1. If nestedShow is false, then set element's popover showing or hiding to false.
        if (!nested_show)
            m_popover_showing_or_hiding = false;
    };

    // 9. If the result of firing an event named beforetoggle, using ToggleEvent, with the cancelable attribute
    //    initialized to true, the oldState attribute initialized to "closed", the newState attribute initialized to
    //    "open" at element, and the source attribute initialized to source at element is false,
    //    then run cleanupShowingFlag and return.
    if (!dispatch_event(create_toggle_event(relevant_realm(*this), HTML::EventNames::beforetoggle, { .cancelable = true }, "closed"_utf16_fly_string, "open"_utf16_fly_string, source))) {
        cleanup_showing_flag();
        return {};
    }

    // 10. If the result of running check popover validity given element, false, throwExceptions, document, and false is false, then run cleanupShowingFlag and return.
    if (!TRY(check_popover_validity(ExpectedToBeShowing::No, throw_exceptions, document, IgnoreDomState::No))) {
        cleanup_showing_flag();
        return {};
    }

    // 11. Let shouldRestoreFocus be false.
    auto should_restore_focus = FocusPreviousElement::No;

    // 12. Let originalType be the current state of element's popover attribute.
    auto original_type = popover();

    // 13. Let stackToAppendTo be null.
    enum class StackToAppendTo : u8 {
        Null,
        Auto,
        Hint,
    };
    StackToAppendTo stack_to_append_to = StackToAppendTo::Null;

    // NB: Steps 14 and 15 are implemented inside step 17 instead, see note below.

    // 16. If originalType is the Auto state, then:
    if (original_type == u"auto"sv) {
        // 1. Run close entire popover list given document's showing hint popover list, shouldRestoreFocus, and fireEvents.
        close_entire_popover_list(document.showing_hint_popover_list(), should_restore_focus, fire_events);

        // 2. Let ancestor be the result of running the topmost popover ancestor algorithm given element, document's showing auto popover list, source, and true.
        Variant<GC::Ptr<HTMLElement>, GC::Ptr<DOM::Document>> ancestor = topmost_popover_ancestor(this, document.showing_auto_popover_list(), source, IsPopover::Yes);

        // 3. If ancestor is null, then set ancestor to document.
        if (!ancestor.get<GC::Ptr<HTMLElement>>())
            ancestor = GC::Ptr(document);

        // 4. Run hide all popovers until given ancestor, shouldRestoreFocus, and fireEvents.
        hide_all_popovers_until(ancestor, should_restore_focus, fire_events);

        // 5. Set stackToAppendTo to "auto".
        stack_to_append_to = StackToAppendTo::Auto;
    }

    // 17. If originalType is the hint state, then:
    if (original_type == u"hint"sv) {

        // AD-HOC: Steps 14 and 15 have been moved here to avoid hitting the `popover != manual` assertion in the topmost popover ancestor algorithm.
        // Spec issue: https://github.com/whatwg/html/issues/10988.
        // 14. Let autoAncestor be the result of running the topmost popover ancestor algorithm given element, document's showing auto popover list, invoker, and true.
        auto auto_ancestor = topmost_popover_ancestor(this, document.showing_auto_popover_list(), source, IsPopover::Yes);

        // 15. Let hintAncestor be the result of running the topmost popover ancestor algorithm given element, document's showing hint popover list, invoker, and true.
        auto hint_ancestor = topmost_popover_ancestor(this, document.showing_hint_popover_list(), source, IsPopover::Yes);

        // 1. If hintAncestor is not null, then:
        if (hint_ancestor) {
            // 1. Run hide all popovers until given hintAncestor, shouldRestoreFocus, and fireEvents.
            hide_all_popovers_until(hint_ancestor, should_restore_focus, fire_events);

            // 2. Set stackToAppendTo to "hint".
            stack_to_append_to = StackToAppendTo::Hint;
        }
        // 2. Otherwise:
        else {
            // 1. Run close entire popover list given document's showing hint popover list, shouldRestoreFocus, and fireEvents.
            close_entire_popover_list(document.showing_hint_popover_list(), should_restore_focus, fire_events);

            // 2. If autoAncestor is not null, then:
            if (auto_ancestor) {
                // 1. Run hide all popovers until given autoAncestor, shouldRestoreFocus, and fireEvents.
                hide_all_popovers_until(auto_ancestor, should_restore_focus, fire_events);

                // 2. Set stackToAppendTo to "auto".
                stack_to_append_to = StackToAppendTo::Auto;
            }
            // 3. Otherwise, set stackToAppendTo to "hint".
            else {
                stack_to_append_to = StackToAppendTo::Hint;
            }
        }
    }

    // 18. If originalType is auto or hint, then:
    if (original_type.has_value() && original_type.value().is_one_of(u"auto"sv, u"hint"sv)) {
        // 1. Assert: stackToAppendTo is not null.
        VERIFY(stack_to_append_to != StackToAppendTo::Null);

        // 2. If originalType is not equal to the value of element's popover attribute, then:
        if (original_type != popover()) {
            // 1. If throwExceptions is true, then throw an "InvalidStateError" DOMException.
            if (throw_exceptions == ThrowExceptions::Yes)
                return WebIDL::InvalidStateError::create("Element is not in a valid state to show a popover"_utf16);

            // 2. Return.
            return {};
        }

        // 3. If the result of running check popover validity given element, false, throwExceptions, document, and false is false, then run cleanupShowingFlag and return.
        if (!TRY(check_popover_validity(ExpectedToBeShowing::No, throw_exceptions, document, IgnoreDomState::No))) {
            cleanup_showing_flag();
            return {};
        }

        // 4. If the result of running topmost auto or hint popover on document is null, then set shouldRestoreFocus to true.
        if (!document.topmost_auto_or_hint_popover())
            should_restore_focus = FocusPreviousElement::Yes;

        // 5. If stackToAppendTo is "auto":
        if (stack_to_append_to == StackToAppendTo::Auto) {
            // 1. Assert: document's showing auto popover list does not contain element.
            VERIFY(!document.showing_auto_popover_list().contains_slow(GC::Ref(*this)));

            // AD-HOC: Append element to the document's showing auto popover list.
            // Spec issue: https://github.com/whatwg/html/issues/11007
            document.showing_auto_popover_list().append(*this);

            // 2. Set element's opened in popover mode to "auto".
            rare_data.opened_in_popover_mode = "auto"_utf16_fly_string;
        }
        // Otherwise:
        else {
            // 1. Assert: stackToAppendTo is "hint".
            VERIFY(stack_to_append_to == StackToAppendTo::Hint);

            // 2. Assert: document's showing hint popover list does not contain element.
            VERIFY(!document.showing_hint_popover_list().contains_slow(GC::Ref(*this)));

            // AD-HOC: Append element to the document's showing hint popover list.
            // Spec issue: https://github.com/whatwg/html/issues/11007
            document.showing_hint_popover_list().append(*this);

            // 3. Set element's opened in popover mode to "hint".
            rare_data.opened_in_popover_mode = "hint"_utf16_fly_string;
        }

        // 6. Set element's popover close watcher to the result of establishing a close watcher given element's relevant global object, with:
        // - cancelAction being to return true.
        // NB: We simply don't add an event listener for the cancel action.
        // - closeAction being to hide a popover given element, true, true, false, and null.
        auto close_callback_function = JS::NativeFunction::create(
            HTML::relevant_realm(*this), GC::create_function<JS::ThrowCompletionOr<JS::Value>(JS::VM&)>(GC::Heap::the(), GC::captures(*this), [](auto& self, JS::VM&) {
                MUST(self.hide_popover(FocusPreviousElement::Yes, FireEvents::Yes, ThrowExceptions::No, IgnoreDomState::No, nullptr));

                return JS::js_undefined();
            }),
            0, Utf16FlyString {}, &HTML::relevant_realm(*this));
        auto close_callback = GC::Heap::the().allocate<WebIDL::CallbackType>(*close_callback_function, HTML::relevant_realm(*this));
        // - getEnabledState being to return true.
        auto get_enabled_state = GC::create_function(GC::Heap::the(), [] { return true; });

        rare_data.popover_close_watcher = CloseWatcher::establish(*document.window(), move(get_enabled_state));
        rare_data.popover_close_watcher->add_event_listener(HTML::EventNames::close, DOM::IDLEventListener::create(close_callback), {});
    }
    // 19. Set element's previously focused element to null.
    rare_data.previously_focused_element = nullptr;
    // 20. Let originallyFocusedElement be document's focused area of the document's DOM anchor.
    auto originally_focused_element = document.focused_area();
    // NB: A null focused area represents viewport focus.
    if (!originally_focused_element)
        originally_focused_element = &document;
    // 21. Add an element to the top layer given element.
    document.add_an_element_to_the_top_layer(*this);
    // 22. Set element's popover visibility state to showing.
    set_popover_visibility_state(PopoverVisibilityState::Showing);
    // 23. Set element's popover trigger to source.
    rare_data.popover_trigger = source;
    // 24. Set element's implicit anchor element to source.
    set_implicit_anchor_element(source);
    // 25. Run the popover focusing steps given element.
    run_popover_focusing_steps(*this);
    // 26. If shouldRestoreFocus is true and element's popover attribute is not in the No Popover state, then set element's previously focused element to originallyFocusedElement.
    if (should_restore_focus == FocusPreviousElement::Yes && popover().has_value())
        rare_data.previously_focused_element = originally_focused_element;
    // 27. Queue a popover toggle event task given element, "closed", "open", and source.
    queue_a_popover_toggle_event_task("closed"_utf16_fly_string, "open"_utf16_fly_string, source);
    // 28. Run cleanupShowingFlag.
    cleanup_showing_flag();

    return {};
}

// https://html.spec.whatwg.org/multipage/popover.html#dom-hidepopover
// https://whatpr.org/html/9457/popover.html#dom-hidepopover
WebIDL::ExceptionOr<void> HTMLElement::hide_popover_for_bindings()
{
    // The hidePopover() method steps are to run the hide popover algorithm given this, true, true, true, false, and null.
    return hide_popover(FocusPreviousElement::Yes, FireEvents::Yes, ThrowExceptions::Yes, IgnoreDomState::No, nullptr);
}

// https://html.spec.whatwg.org/multipage/popover.html#hide-popover-algorithm
// https://whatpr.org/html/9457/popover.html#hide-popover-algorithm
WebIDL::ExceptionOr<void> HTMLElement::hide_popover(FocusPreviousElement focus_previous_element, FireEvents fire_events, ThrowExceptions throw_exceptions, IgnoreDomState ignore_dom_state, GC::Ptr<HTMLElement> source)
{
    // 1. If the result of running check popover validity given element, true, throwExceptions, null and ignoreDomState is false, then return.
    if (!TRY(check_popover_validity(ExpectedToBeShowing::Yes, throw_exceptions, nullptr, ignore_dom_state)))
        return {};

    auto& rare_data = ensure_html_element_rare_data();

    // 2. Let document be element's node document.
    auto& document = this->document();

    // 3. Let nestedHide be element's popover showing or hiding.
    auto nested_hide = m_popover_showing_or_hiding;

    // 4. Set element's popover showing or hiding to true.
    m_popover_showing_or_hiding = true;

    // 5. If nestedHide is true, then set fireEvents to false.
    if (nested_hide)
        fire_events = FireEvents::No;

    // 6. Let cleanupSteps be the following steps:
    auto cleanup_steps = [&nested_hide, &rare_data, this] {
        // 6.1. If nestedHide is false, then set element's popover showing or hiding to false.
        if (!nested_hide)
            m_popover_showing_or_hiding = false;
        // 6.2. If element's popover close watcher is not null, then:
        if (rare_data.popover_close_watcher) {
            // 6.2.1. Destroy element's popover close watcher.
            rare_data.popover_close_watcher->destroy();
            // 6.2.2. Set element's popover close watcher to null.
            rare_data.popover_close_watcher = nullptr;
        }
    };

    // 7. If element's opened in popover mode is "auto" or "hint", then:
    if (rare_data.opened_in_popover_mode.has_value() && rare_data.opened_in_popover_mode->is_one_of(u"auto"sv, u"hint"sv)) {
        // 7.1. Run hide all popovers until given element, focusPreviousElement, and fireEvents.
        hide_all_popovers_until(GC::Ptr(this), focus_previous_element, fire_events);

        // 7.2. If the result of running check popover validity given element, true, throwExceptions, and ignoreDomState is false, then run cleanupSteps and return.
        if (!TRY(check_popover_validity(ExpectedToBeShowing::Yes, throw_exceptions, nullptr, ignore_dom_state))) {
            cleanup_steps();
            return {};
        }
    }
    // 8. Let autoPopoverListContainsElement be true if document's showing auto popover list's last item is element, otherwise false.
    auto const& showing_popovers = document.showing_auto_popover_list();
    bool auto_popover_list_contains_element = !showing_popovers.is_empty() && showing_popovers.last().ptr() == this;

    // 9. If fireEvents is true:
    if (fire_events == FireEvents::Yes) {
        // 1. Fire an event named beforetoggle, using ToggleEvent, with the oldState attribute initialized to "open",
        //    the newState attribute initialized to "closed", and the source attribute set to source at element.
        dispatch_event(create_toggle_event(relevant_realm(*this), HTML::EventNames::beforetoggle, {}, "open"_utf16_fly_string, "closed"_utf16_fly_string, source));

        // 2. If autoPopoverListContainsElement is true and document's showing auto popover list's last item is not
        //    element, then run hide all popovers until given element, focusPreviousElement, and false.
        if (auto_popover_list_contains_element && (showing_popovers.is_empty() || showing_popovers.last().ptr() != this))
            hide_all_popovers_until(GC::Ptr(this), focus_previous_element, FireEvents::No);

        // 3. If the result of running check popover validity given element, true, throwExceptions, null, and
        //    ignoreDomState is false, then run cleanupSteps and return.
        if (!TRY(check_popover_validity(ExpectedToBeShowing::Yes, throw_exceptions, nullptr, ignore_dom_state))) {
            cleanup_steps();
            return {};
        }
        // 9.4. Request an element to be removed from the top layer given element.
        document.request_an_element_to_be_remove_from_the_top_layer(*this);

        // 9.5. Set element's implicit anchor element to null.
        set_implicit_anchor_element(nullptr);
    }
    // 10. Otherwise, remove an element from the top layer immediately given element.
    else {
        document.remove_an_element_from_the_top_layer_immediately(*this);
        set_implicit_anchor_element(nullptr);
    }

    // AD-HOC: The following block of code is all ad-hoc.
    // Spec issue: https://github.com/whatwg/html/issues/11007

    // If element's opened in popover mode is "auto" or "hint":
    if (rare_data.opened_in_popover_mode.has_value() && rare_data.opened_in_popover_mode->is_one_of(u"auto"sv, u"hint"sv)) {
        // If document's showing hint popover list's last item is element:
        auto& hint_popovers = document.showing_hint_popover_list();
        if (!hint_popovers.is_empty() && hint_popovers.last().ptr() == this) {
            // Assert: element's opened in popover mode is "hint".
            VERIFY(rare_data.opened_in_popover_mode == u"hint"sv);

            // Remove the last item from document's showing hint popover list.
            hint_popovers.remove(hint_popovers.size() - 1);
        }
        // Otherwise:
        else {
            // Assert: document's showing auto popover list's last item is element.
            auto& auto_popovers = document.showing_auto_popover_list();
            VERIFY(!auto_popovers.is_empty() && auto_popovers.last().ptr() == this);

            // Remove the last item from document's showing auto popover list.
            auto_popovers.remove(auto_popovers.size() - 1);
        }
    }

    // 11. Set element's popover trigger to null.
    rare_data.popover_trigger = nullptr;

    // 12. Set element's opened in popover mode to null.
    rare_data.opened_in_popover_mode = {};

    // 13. Set element's popover visibility state to hidden.
    set_popover_visibility_state(PopoverVisibilityState::Hidden);

    // 14. If fireEvents is true, then queue a popover toggle event task given element, "open", "closed", and source.
    if (fire_events == FireEvents::Yes)
        queue_a_popover_toggle_event_task("open"_utf16_fly_string, "closed"_utf16_fly_string, source);

    // 15. Let previouslyFocusedElement be element's previously focused element.
    auto previously_focused_element = rare_data.previously_focused_element;

    // 16. If previouslyFocusedElement is not null, then:
    if (previously_focused_element) {
        // 1. Set element's previously focused element to null.
        rare_data.previously_focused_element = nullptr;

        // 2. If focusPreviousElement is true and document's focused area of the document's DOM anchor is a
        //    shadow-including inclusive descendant of element, then run the focusing steps for
        //    previouslyFocusedElement; the viewport should not be scrolled by doing this step.
        auto focused_element = document.focused_area();
        if (focus_previous_element == FocusPreviousElement::Yes && focused_element && focused_element->is_shadow_including_inclusive_descendant_of(*this))
            run_focusing_steps(previously_focused_element, nullptr, FocusTrigger::Other, ScrollIntoView::No);
    }

    // 17. Run cleanupSteps.
    cleanup_steps();

    return {};
}

// https://html.spec.whatwg.org/multipage/popover.html#dom-togglepopover
// https://whatpr.org/html/9457/popover.html#dom-togglepopover
WebIDL::ExceptionOr<bool> HTMLElement::toggle_popover(TogglePopoverOptionsOrForceBoolean const& options)
{
    // 1. Let force be null.
    Optional<bool> force;
    GC::Ptr<HTMLElement> source;

    // 2. If options is a boolean, set force to options.
    options.visit(
        [&force](bool forceBool) {
            force = forceBool;
        },
        [&force, &source](TogglePopoverOptions const& options) {
            // 3. Otherwise, if options["force"] exists, set force to options["force"].
            force = options.force;
            // 4. Let source be options["source"] if it exists; otherwise, null.
            source = options.source;
        });

    // 5. If this's popover visibility state is showing, and force is null or false, then run the hide popover algorithm given this, true, true, true, false, and null.
    if (popover_visibility_state() == PopoverVisibilityState::Showing && (!force.has_value() || !force.value()))
        TRY(hide_popover(FocusPreviousElement::Yes, FireEvents::Yes, ThrowExceptions::Yes, IgnoreDomState::No, nullptr));
    // 6. Otherwise, if force is not present or true, then run show popover given this true, and source.
    else if (!force.has_value() || force.value())
        TRY(show_popover(ThrowExceptions::Yes, source));
    // 7. Otherwise:
    else {
        // 7.1 Let expectedToBeShowing be true if this's popover visibility state is showing; otherwise false.
        ExpectedToBeShowing expected_to_be_showing = popover_visibility_state() == PopoverVisibilityState::Showing ? ExpectedToBeShowing::Yes : ExpectedToBeShowing::No;
        // 7.2 Run check popover validity given expectedToBeShowing, true, null, and false.
        TRY(check_popover_validity(expected_to_be_showing, ThrowExceptions::Yes, nullptr, IgnoreDomState::No));
    }
    // 8. Return true if this's popover visibility state is showing; otherwise false.
    return popover_visibility_state() == PopoverVisibilityState::Showing;
}

// AD-HOC: This implementation checks "opened in popover mode" instead of the current popover state.
// Spec issue: https://github.com/whatwg/html/issues/10996.
// https://html.spec.whatwg.org/multipage/popover.html#hide-all-popovers-until
void HTMLElement::hide_all_popovers_until(Variant<GC::Ptr<HTMLElement>, GC::Ptr<DOM::Document>> endpoint, FocusPreviousElement focus_previous_element, FireEvents fire_events)
{
    // To hide all popovers until, given an HTML element or Document endpoint, a boolean focusPreviousElement, and a boolean fireEvents:

    // 1. If endpoint is an HTML element and endpoint is not in the popover showing state, then return.
    if (endpoint.has<GC::Ptr<HTMLElement>>() && endpoint.get<GC::Ptr<HTMLElement>>()->popover_visibility_state() != PopoverVisibilityState::Showing)
        return;

    // 2. Let document be endpoint's node document.
    auto const* document = endpoint.visit([](auto endpoint) { return &endpoint->document(); });

    // 3. Assert: endpoint is a Document or endpoint's popover visibility state is showing.
    VERIFY(endpoint.has<GC::Ptr<DOM::Document>>() || endpoint.get<GC::Ptr<HTMLElement>>()->popover_visibility_state() == PopoverVisibilityState::Showing);

    // 4. Assert: endpoint is a Document or endpoint's popover attribute is in the auto state or endpoint's popover attribute is in the hint state.
    VERIFY(endpoint.has<GC::Ptr<DOM::Document>>() || endpoint.get<GC::Ptr<HTMLElement>>()->opened_in_popover_mode()->is_one_of(u"auto"sv, u"hint"sv));

    // 5. If endpoint is a Document:
    if (endpoint.has<GC::Ptr<DOM::Document>>()) {
        // 1. Run close entire popover list given document's showing hint popover list, focusPreviousElement, and fireEvents.
        close_entire_popover_list(document->showing_hint_popover_list(), focus_previous_element, fire_events);

        // 2. Run close entire popover list given document's showing auto popover list, focusPreviousElement, and fireEvents.
        close_entire_popover_list(document->showing_auto_popover_list(), focus_previous_element, fire_events);

        // 3. Return.
        return;
    }

    // 6. If document's showing hint popover list contains endpoint:
    auto endpoint_element = endpoint.get<GC::Ptr<HTMLElement>>();
    if (document->showing_hint_popover_list().contains_slow(GC::Ref(*endpoint_element))) {
        // 1. Assert: endpoint's popover attribute is in the hint state.
        VERIFY(endpoint_element->opened_in_popover_mode() == u"hint"sv);

        // 2. Run hide popover stack until given endpoint, document's showing hint popover list, focusPreviousElement, and fireEvents.
        endpoint_element->hide_popover_stack_until(document->showing_hint_popover_list(), focus_previous_element, fire_events);

        // 3. Return.
        return;
    }

    // 7. Run close entire popover list given document's showing hint popover list, focusPreviousElement, and fireEvents.
    close_entire_popover_list(document->showing_hint_popover_list(), focus_previous_element, fire_events);

    // 8. If document's showing auto popover list does not contain endpoint, then return.
    if (!document->showing_auto_popover_list().contains_slow(GC::Ref(*endpoint_element)))
        return;

    // 9. Run hide popover stack until given endpoint, document's showing auto popover list, focusPreviousElement, and fireEvents.
    endpoint_element->hide_popover_stack_until(document->showing_auto_popover_list(), focus_previous_element, fire_events);
}

// https://html.spec.whatwg.org/multipage/popover.html#hide-popover-stack-until
void HTMLElement::hide_popover_stack_until(Vector<GC::Ref<HTMLElement>> const& popover_list, FocusPreviousElement focus_previous_element, FireEvents fire_events)
{
    // To hide popover stack until, given an HTML element endpoint, a list popoverList, a boolean focusPreviousElement, and a boolean fireEvents:

    // 1. Let repeatingHide be false.
    bool repeating_hide = false;

    // 2. Perform the following steps at least once:
    do {
        // 1. Let lastToHide be null.
        GC::Ptr<HTMLElement> last_to_hide;

        // 2. For each popover in popoverList:
        // AD-HOC: This needs to be iterated in reverse because step 4 hides items in reverse.
        for (auto const& popover : popover_list.in_reverse()) {
            // 1. If popover is endpoint, then break.
            if (popover.ptr() == this)
                break;

            // 2. Set lastToHide to popover.
            last_to_hide = popover;
        }

        // 3. If lastToHide is null, then return.
        if (!last_to_hide)
            return;

        // 4. While lastToHide's popover visibility state is showing:
        while (last_to_hide->popover_visibility_state() == PopoverVisibilityState::Showing) {
            // 1. Assert: popoverList is not empty.
            VERIFY(!popover_list.is_empty());

            // 2. Run the hide popover algorithm given the last item in popoverList, focusPreviousElement, fireEvents, false, and null.
            MUST(popover_list.last()->hide_popover(focus_previous_element, fire_events, ThrowExceptions::No, IgnoreDomState::No, nullptr));
        }

        // 5. Assert: repeatingHide is false or popoverList's last item is endpoint.
        VERIFY(!repeating_hide || popover_list.last().ptr() == this);

        // 6. Set repeatingHide to true if popoverList contains endpoint and popoverList's last item is not endpoint, otherwise false.
        repeating_hide = popover_list.contains_slow(GC::Ref(*this)) && popover_list.last().ptr() != this;

        // 7. If repeatingHide is true, then set fireEvents to false.
        if (repeating_hide)
            fire_events = FireEvents::No;

    } while (repeating_hide);
    // and keep performing them while repeatingHide is true.
}

// https://html.spec.whatwg.org/multipage/popover.html#close-entire-popover-list
void HTMLElement::close_entire_popover_list(Vector<GC::Ref<HTMLElement>> const& popover_list, FocusPreviousElement focus_previous_element, FireEvents fire_events)
{
    // To close entire popover list given a list popoverList, a boolean focusPreviousElement, and a boolean fireEvents:

    // FIXME: If an event handler opens a new popover then this could be an infinite loop.
    // 1. While popoverList is not empty:
    while (!popover_list.is_empty()) {
        // 1. Run the hide popover algorithm given popoverList's last item, focusPreviousElement, fireEvents, false, and null.
        MUST(popover_list.last()->hide_popover(focus_previous_element, fire_events, ThrowExceptions::No, IgnoreDomState::No, nullptr));
    }
}

// https://html.spec.whatwg.org/multipage/popover.html#topmost-popover-ancestor
GC::Ptr<HTMLElement> HTMLElement::topmost_popover_ancestor(GC::Ptr<DOM::Node> new_popover_or_top_layer_element, Vector<GC::Ref<HTMLElement>> const& popover_list, GC::Ptr<HTMLElement> source, IsPopover is_popover)
{
    // To find the topmost popover ancestor, given a Node newPopoverOrTopLayerElement, a list popoverList, an HTML
    // element or null source, and a boolean isPopover, perform the following steps. They return an HTML element or null.

    // 1. If isPopover is true:
    auto* new_popover = as_if<HTML::HTMLElement>(*new_popover_or_top_layer_element);
    if (is_popover == IsPopover::Yes) {
        // 1. Assert: newPopoverOrTopLayerElement is an HTML element.
        VERIFY(new_popover);

        // 2. Assert: newPopoverOrTopLayerElement's popover attribute is not in the No Popover state or the manual state.
        VERIFY(!new_popover->popover().has_value() || new_popover->popover().value() != u"manual"sv);

        // 3. Assert: newPopoverOrTopLayerElement's popover visibility state is not in the popover showing state.
        VERIFY(new_popover->popover_visibility_state() != PopoverVisibilityState::Showing);
    }
    // 2. Otherwise:
    else {
        // 1. Assert: source is null.
        VERIFY(!source);
    }

    // 3. Let popoverPositions be an empty ordered map.
    GC::OrderedRootHashMap<GC::Ref<HTMLElement>, int> popover_positions;

    // 4. Let index be 0.
    int index = 0;

    // 5. For each popover of popoverList:
    for (auto const& popover : popover_list) {
        // 1. Set popoverPositions[popover] to index.
        popover_positions.set(*popover, index);

        // 2. Increment index by 1.
        index++;
    }

    // 6. If isPopover is true, then set popoverPositions[newPopoverOrTopLayerElement] to index.
    if (is_popover == IsPopover::Yes)
        popover_positions.set(*new_popover, index);

    // 7. Increment index by 1.
    index++;

    // 8. Let topmostPopoverAncestor be null.
    GC::Ptr<HTMLElement> topmost_popover_ancestor;

    // 9. Let checkAncestor be an algorithm which performs the following steps given candidate:
    auto check_ancestor = [&](auto candidate) {
        // 1. If candidate is null, then return.
        if (!candidate)
            return;

        // 2. Let okNesting be false.
        bool ok_nesting = false;

        // 3. Let candidateAncestor be null.
        GC::Ptr<HTMLElement> candidate_ancestor;

        // 4. While okNesting is false:
        while (!ok_nesting) {
            // 1. Set candidateAncestor to the result of running nearest inclusive open popover given candidate.
            candidate_ancestor = candidate->nearest_inclusive_open_popover();

            // 2. If candidateAncestor is null or popoverPositions does not contain candidateAncestor, then return.
            if (!candidate_ancestor || !popover_positions.contains(*candidate_ancestor))
                return;

            // 3. Assert: candidateAncestor's popover attribute is not in the manual or none state.
            VERIFY(!candidate_ancestor->popover().has_value() || candidate_ancestor->popover().value() != u"manual"sv);

            // 4. Set okNesting to true if isPopover is false, newPopoverOrTopLayerElement's popover attribute is in the hint state, or candidateAncestor's popover attribute is in the auto state.
            if (is_popover == IsPopover::No || new_popover->popover() == u"hint"sv || candidate_ancestor->popover() == u"auto"sv)
                ok_nesting = true;

            // 5. If okNesting is false, then set candidate to candidateAncestor's parent in the flat tree.
            if (!ok_nesting)
                candidate = candidate_ancestor->first_flat_tree_ancestor_of_type<HTMLElement>();
        }

        // 5. Let candidatePosition be popoverPositions[candidateAncestor].
        auto candidate_position = popover_positions.get(*candidate_ancestor).value();

        // 6. If topmostPopoverAncestor is null or popoverPositions[topmostPopoverAncestor] is less than candidatePosition, then set topmostPopoverAncestor to candidateAncestor.
        if (!topmost_popover_ancestor || popover_positions.get(*topmost_popover_ancestor).value() < candidate_position)
            topmost_popover_ancestor = candidate_ancestor;
    };

    // 10. Run checkAncestor given newPopoverOrTopLayerElement's parent node within the flat tree.
    check_ancestor(new_popover_or_top_layer_element->first_flat_tree_ancestor_of_type<HTMLElement>());

    // 11. Run checkAncestor given source.
    check_ancestor(source.ptr());

    // 12. Return topmostPopoverAncestor.
    return topmost_popover_ancestor;
}

// https://html.spec.whatwg.org/multipage/popover.html#nearest-inclusive-open-popover
GC::Ptr<HTMLElement> HTMLElement::nearest_inclusive_open_popover()
{
    // To find the nearest inclusive open popover given a Node node, perform the following steps. They return an HTML element or null.

    // 1. Let currentNode be node.
    auto* current_node = this;

    // 2. While currentNode is not null:
    while (current_node) {
        // 1. If currentNode's popover attribute is in the Auto state or the Hint state, and currentNode's popover visibility state is showing, then return currentNode.
        if (current_node->popover().has_value() && current_node->popover().value().is_one_of(u"auto"sv, u"hint"sv) && current_node->popover_visibility_state() == PopoverVisibilityState::Showing)
            return current_node;

        // 2. Set currentNode to currentNode's parent in the flat tree.
        current_node = current_node->first_flat_tree_ancestor_of_type<HTMLElement>();
    }

    // 3. Return null.
    return {};
}

// https://html.spec.whatwg.org/multipage/popover.html#nearest-inclusive-target-popover
GC::Ptr<HTMLElement> HTMLElement::nearest_inclusive_target_popover()
{
    // To find the nearest inclusive target popover given a Node node:

    // 1. Let currentNode be node.
    auto* current_node = this;

    // 2. While currentNode is not null:
    while (current_node) {
        // 1. Let targetPopover be currentNode's popover target element.
        auto* target_popover = as_if<HTMLElement>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_popover_target_element(current_node)));

        // 2. If targetPopover is not null and targetPopover's popover attribute is in the Auto state or the Hint state, and targetPopover's popover visibility state is showing, then return targetPopover.
        if (target_popover) {
            if (target_popover->popover().has_value() && target_popover->popover().value().is_one_of(u"auto"sv, u"hint"sv) && target_popover->popover_visibility_state() == PopoverVisibilityState::Showing)
                return target_popover;
        }

        // 3. Set currentNode to currentNode's ancestor in the flat tree.
        current_node = current_node->first_flat_tree_ancestor_of_type<HTMLElement>();
    }

    return {};
}

// https://html.spec.whatwg.org/multipage/popover.html#queue-a-popover-toggle-event-task
void HTMLElement::queue_a_popover_toggle_event_task(Utf16FlyString old_state, Utf16FlyString new_state, GC::Ptr<HTMLElement> source)
{
    auto& popover_toggle_task_tracker = ensure_html_element_rare_data().popover_toggle_task_tracker;

    // 1. If element's popover toggle task tracker is not null, then:
    if (popover_toggle_task_tracker.has_value()) {
        // 1. Set oldState to element's popover toggle task tracker's old state.
        old_state = move(popover_toggle_task_tracker->old_state);

        // 2. Remove element's popover toggle task tracker's task from its task queue.
        HTML::main_thread_event_loop().task_queue().remove_tasks_matching([&](auto const& task) {
            return task.id() == popover_toggle_task_tracker->task_id;
        });

        // 3. Set element's popover toggle task tracker to null.
        popover_toggle_task_tracker.clear();
    }

    // 2. Queue an element task given the DOM manipulation task source and element to run the following steps:
    auto task_id = queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(*this, old_state, move(new_state), source), [](auto& self, auto& old_state, auto& new_state, auto& source) {
        // 1. Fire an event named toggle at element, using ToggleEvent, with the oldState attribute initialized to
        //    oldState, the newState attribute initialized to newState, and the source attribute initialized to source.
        self.dispatch_event(create_toggle_event(relevant_realm(self), HTML::EventNames::toggle, {}, old_state, new_state, source));

        // 2. Set element's popover toggle task tracker to null.
        self.ensure_html_element_rare_data().popover_toggle_task_tracker = {};
    }));

    // 3. Set element's popover toggle task tracker to a struct with task set to the just-queued task and old state set to oldState.
    popover_toggle_task_tracker = ToggleTaskTracker {
        .task_id = task_id,
        .old_state = move(old_state),
    };
}

// https://html.spec.whatwg.org/multipage/popover.html#light-dismiss-open-popovers
void HTMLElement::light_dismiss_open_popovers(UIEvents::PointerEvent const& event, GC::Ptr<DOM::Node> const target)
{
    // To light dismiss open popovers, given a PointerEvent event:

    // 1. Assert: event's isTrusted attribute is true.
    VERIFY(event.is_trusted());

    // 2. Let target be event's target.
    // FIXME: The event's target hasn't been initialized yet, so it's passed as an argument

    // 3. Let document be target's node document.
    auto& document = target->document();

    // 4. Let topmostPopover be the result of running topmost auto popover given document.
    auto topmost_popover = document.topmost_auto_or_hint_popover();

    // 5. If topmostPopover is null, then return.
    if (!topmost_popover)
        return;

    // 6. If event's type is "pointerdown", then: set document's popover pointerdown target to the result of running topmost clicked popover given target.
    if (event.type() == UIEvents::EventNames::pointerdown)
        document.set_popover_pointerdown_target(topmost_clicked_popover(target));

    // 7. If event's type is "pointerup", then:
    if (event.type() == UIEvents::EventNames::pointerup) {
        // 1. Let ancestor be the result of running topmost clicked popover given target.
        auto const ancestor = topmost_clicked_popover(target);

        // 2. Let sameTarget be true if ancestor is document's popover pointerdown target.
        bool const same_target = ancestor == document.popover_pointerdown_target();

        // 3. Set document's popover pointerdown target to null.
        document.set_popover_pointerdown_target({});

        // 4. If ancestor is null, then set ancestor to document.
        Variant<GC::Ptr<HTMLElement>, GC::Ptr<DOM::Document>> ancestor_or_document = ancestor;
        if (!ancestor)
            ancestor_or_document = GC::Ptr(document);

        // 5. If sameTarget is true, then run hide all popovers until given ancestor, false, and true.
        if (same_target)
            hide_all_popovers_until(ancestor_or_document, FocusPreviousElement::No, FireEvents::Yes);
    }
}

// https://html.spec.whatwg.org/multipage/popover.html#get-the-popover-stack-position
size_t HTMLElement::popover_stack_position()
{
    // To get the popover stack position, given an HTML element popover:

    // 1. Let hintList be popover's node document's showing hint popover list.
    auto const& hint_list = document().showing_hint_popover_list();

    // 2. Let autoList be popover's node document's showing auto popover list.
    auto const& auto_list = document().showing_auto_popover_list();

    // 3. If popover is in hintList, then return the index of popover in hintList + the size of autoList + 1.
    if (hint_list.contains_slow(GC::Ref(*this)))
        return hint_list.find_first_index(GC::Ref(*this)).value() + auto_list.size() + 1;

    // 4. If popover is in autoList, then return the index of popover in autoList + 1.
    if (auto_list.contains_slow(GC::Ref(*this)))
        return auto_list.find_first_index(GC::Ref(*this)).value() + 1;

    // 5. Return 0.
    return 0;
}

// https://html.spec.whatwg.org/multipage/popover.html#topmost-clicked-popover
GC::Ptr<HTMLElement> HTMLElement::topmost_clicked_popover(GC::Ptr<DOM::Node> node)
{
    // To find the topmost clicked popover, given a Node node:

    GC::Ptr<HTMLElement> nearest_element = as_if<HTMLElement>(*node);
    if (!nearest_element)
        nearest_element = node->first_flat_tree_ancestor_of_type<HTMLElement>();

    if (!nearest_element)
        return {};

    // 1. Let clickedPopover be the result of running nearest inclusive open popover given node.
    auto clicked_popover = nearest_element->nearest_inclusive_open_popover();

    // 2. Let targetPopover be the result of running nearest inclusive target popover given node.
    auto target_popover = nearest_element->nearest_inclusive_target_popover();

    if (!clicked_popover)
        return target_popover;

    if (!target_popover)
        return clicked_popover;

    // 3. If the result of getting the popover stack position given clickedPopover is greater than the result of
    //    getting the popover stack position given targetPopover, then return clickedPopover.
    if (clicked_popover->popover_stack_position() > target_popover->popover_stack_position())
        return clicked_popover;

    // 4. Return targetPopover.
    return target_popover;
}

void HTMLElement::did_receive_focus()
{
    // NB: The images that use the image map of a focused area element paint its focus outline.
    if (is_html_area_element()) {
        HTMLImageElement::repaint_images_associated_with_area(*this);
        return;
    }

    if (!first_is_one_of(m_content_editable_state, ContentEditableState::True, ContentEditableState::PlaintextOnly))
        return;

    auto editing_host = document().editing_host_manager();
    editing_host->set_active_contenteditable_element(this);

    // Don't update the selection if we're already part of the active range.
    if (auto range = document().get_selection()->range()) {
        if (is_inclusive_ancestor_of(range->start_container()) || is_inclusive_ancestor_of(range->end_container()))
            return;
    }

    // AD-HOC: Place the cursor at the first valid caret position inside the editing host, matching other browsers:
    //         the start of the first non-whitespace text node, or before the first <br> when there is no text. This
    //         matters for editor frameworks (e.g. Draft.js) that only reconcile DOM mutations occurring inside their
    //         rendered leaf elements.
    DOM::Text* first_text = nullptr;
    for_each_in_inclusive_subtree_of_type<DOM::Text>([&](auto& node) {
        if (node.data().is_ascii_whitespace())
            return TraversalDecision::Continue;
        first_text = &node;
        return TraversalDecision::Break;
    });
    if (first_text) {
        editing_host->set_selection_anchor(*first_text, 0);
        return;
    }

    HTMLBRElement* first_br = nullptr;
    for_each_in_inclusive_subtree_of_type<HTMLBRElement>([&](auto& node) {
        first_br = &node;
        return TraversalDecision::Break;
    });
    if (first_br && first_br->parent()) {
        editing_host->set_selection_anchor(*first_br->parent(), first_br->index());
        return;
    }

    editing_host->set_selection_anchor(*this, 0);
}

void HTMLElement::did_lose_focus()
{
    if (is_html_area_element()) {
        HTMLImageElement::repaint_images_associated_with_area(*this);
        return;
    }

    if (!first_is_one_of(m_content_editable_state, ContentEditableState::True, ContentEditableState::PlaintextOnly))
        return;

    document().editing_host_manager()->set_active_contenteditable_element(nullptr);
}

// https://html.spec.whatwg.org/multipage/infrastructure.html#dom-trees:concept-node-remove-ext
void HTMLElement::removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root)
{
    Element::removed_from(is_subtree_root, old_ancestor, old_root);

    // NB: Node::removed_from() performs steps 1 and 2, which fix up focus for all namespaces.

    // 3. If removedNode is an element whose namespace is the HTML namespace, and this standard defines HTML element
    //    removing steps for removedNode's local name, then run the corresponding HTML element removing steps given
    //    removedNode, isSubtreeRoot, and oldAncestor.
    // NB: This is done by overriding removed_from() in subclasses.

    // 4. If removedNode is a form-associated element with a non-null form owner and removedNode and its form owner are
    //    no longer in the same tree, then reset the form owner of removedNode.
    // FIXME: Follow the spec here.
    if (is_form_associated_element()) {
        DOM::RustFFI::rust_html_form_associated_element_was_removed(this);

        // The control took its constraints out of the form and fieldsets it was under, and they
        // answer for `:valid`/`:invalid` on behalf of what is left.
        if (old_ancestor && document().has_form_or_fieldset_element())
            CSS::Invalidation::invalidate_style_after_form_control_left(*old_ancestor);
    }

    // 5. If removedNode's popover attribute is not in the No Popover state, then run the hide popover algorithm given
    //    removedNode, false, false, false, true, and null.
    // OPTIMIZATION: The hide popover algorithm immediately returns for a hidden popover, so avoid parsing the
    //               attribute unless removal can actually hide it.
    if (popover_visibility_state() == PopoverVisibilityState::Showing)
        MUST(hide_popover(FocusPreviousElement::No, FireEvents::No, ThrowExceptions::No, IgnoreDomState::Yes, nullptr));

    // AD-HOC: Update inertness
    if (nearest_html_element_is_inert(old_ancestor) && !has_attribute(HTML::AttributeNames::inert))
        set_subtree_inertness(false);
}

// https://html.spec.whatwg.org/multipage/infrastructure.html#dom-trees:concept-node-move-ext
void HTMLElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<DOM::Node> old_ancestor)
{
    Element::moved_from(is_subtree_root, old_ancestor);

    // 1. If movedNode is an element whose namespace is the HTML namespace, and this standard defines HTML element
    //    moving steps for movedNode's local name, then run the corresponding HTML element moving steps given
    //    movedNode, isSubtreeRoot, and oldAncestor.
    // NB: This is done by overriding moved_from() in subclasses.

    // 2. If movedNode is a form-associated element with a non-null form owner and movedNode and its form owner are no
    //    longer in the same tree, then reset the form owner of movedNode.
    // FIXME: Follow the spec here.
    if (is_form_associated_element())
        DOM::RustFFI::rust_html_form_associated_element_was_moved(this);

    // AD-HOC: Update inertness
    if (!has_attribute(HTML::AttributeNames::inert)) {
        bool parent_is_inert = nearest_html_element_is_inert(parent_or_shadow_host_node());
        if (is_inert() != parent_is_inert)
            set_subtree_inertness(parent_is_inert);
    }
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-accesskeylabel
Utf16String HTMLElement::access_key_label() const
{
    // The accessKeyLabel IDL attribute must return a string that represents the element's assigned access key, if any.
    // If the element does not have one, then the IDL attribute must return the empty string.

    // An element's assigned access key is a key combination derived from the element's accesskey content attribute.
    // https://html.spec.whatwg.org/multipage/interaction.html#assigned-access-key

    // 1. If the element has no accesskey attribute, then skip to the fallback step below.
    auto access_key = get_attribute(HTML::AttributeNames::accesskey);
    if (!access_key.has_value() || access_key->is_empty())
        return {};

    // 2. Otherwise, split the attribute's value on ASCII whitespace, and let keys be the resulting tokens.
    // 3. For each value in keys in turn, in the order the tokens appeared in the attribute's value, run the following substeps:
    //    3.1. If the value is not a string exactly one code point in length, then skip the remainder of these steps for this value.
    // NB: We mimic Chromium here and treat the attribute value as a single key rather than splitting on whitespace.
    //     The spec says to split on whitespace and try each token, but no browser besides IE/Edge implemented that.
    //     If there is more than one code point, no access key is assigned. https://github.com/whatwg/html/issues/3769
    if (access_key->length_in_code_points() > 1)
        return {};

    // FIXME: 3.2. If the value does not correspond to a key on the system's keyboard, then skip the remainder of these steps for this value.
    // FIXME: 3.3. If the user agent can find a mix of zero or more modifier keys that, combined with the key that corresponds to
    //             the value given in the attribute, can be used as the access key, then the user agent may assign that combination
    //             of keys as the element's assigned access key and return.
    return access_key.release_value();

    // 4. Fallback: Optionally, the user agent may assign a key combination of its choosing as the element's assigned access key
    //    and then return.
    // 5. If this step is reached, the element has no assigned access key.
}

// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
bool HTMLElement::draggable() const
{
    auto attribute = this->attribute(HTML::AttributeNames::draggable);

    // If an element's draggable content attribute has the state True, the draggable IDL attribute must return true.
    if (attribute.has_value() && attribute->equals_ignoring_ascii_case(u"true"sv)) {
        return true;
    }

    // If an element's draggable content attribute has the state False, the draggable IDL attribute must return false.
    if (attribute.has_value() && attribute->equals_ignoring_ascii_case(u"false"sv)) {
        return false;
    }

    // Otherwise, the element's draggable content attribute has the state Auto.

    // If the element is an img element, the draggable IDL attribute must return true.
    if (is<HTML::HTMLImageElement>(*this)) {
        return true;
    }

    // If the element is an object element that represents an image, the draggable IDL attribute must return true.
    if (is<HTML::HTMLObjectElement>(*this)) {
        if (auto type_attribute = this->attribute(HTML::AttributeNames::type); type_attribute.has_value() && type_attribute->equals_ignoring_ascii_case(u"image"sv))
            return true;
    }

    // If the element is an a element with an href content attribute, the draggable IDL attribute must return true.
    if (is<HTML::HTMLAnchorElement>(*this) && has_attribute(HTML::AttributeNames::href)) {
        return true;
    }

    // Otherwise, the draggable IDL attribute must return false.
    return false;
}

void HTMLElement::set_draggable(bool draggable)
{
    set_attribute_value(HTML::AttributeNames::draggable, draggable ? "true"_utf16 : "false"_utf16);
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
bool HTMLElement::spellcheck() const
{
    // The spellcheck attribute is an enumerated attribute with the following keywords and states:
    // Keyword            | State | Brief description
    // true               | True  | Spelling and grammar will be checked.
    // (the empty string) |       |
    // false              | False | and grammar will not be checked.

    // The attribute's missing value default and invalid value default are both the Default state. The default state
    // indicates that the element is to act according to a default behavior, possibly based on the parent element's
    // own spellcheck state, as defined below.

    // For each element, user agents must establish a default behavior, either through defaults or through preferences
    // expressed by the user. There are three possible default behaviors for each element:

    // true-by-default
    //     The element will be checked for spelling and grammar if its contents are editable and spellchecking is not
    //     explicitly disabled through the spellcheck attribute.
    // false-by-default
    //     The element will never be checked for spelling and grammar unless spellchecking is explicitly enabled
    //     through the spellcheck attribute.
    // inherit-by-default
    //     The element's default behavior is the same as its parent element's. Elements that have no parent element
    //     cannot have this as their default behavior.

    // NOTE: We use "true-by-default" for elements which are editable, editing hosts, or form associated text control
    //       elements "false-by-default" for root elements, and "inherit-by-default" for other elements.

    auto maybe_spellcheck_attribute = attribute(HTML::AttributeNames::spellcheck);

    // The spellcheck IDL attribute, on getting, must return true if the element's spellcheck content attribute is in the True state,
    if (maybe_spellcheck_attribute.has_value() && (maybe_spellcheck_attribute.value().equals_ignoring_ascii_case(u"true"sv) || maybe_spellcheck_attribute.value().is_empty()))
        return true;

    if (!maybe_spellcheck_attribute.has_value() || !maybe_spellcheck_attribute.value().equals_ignoring_ascii_case(u"false"sv)) {
        // or if the element's spellcheck content attribute is in the Default state and the element's default behavior is true-by-default,
        if (is_editable_or_editing_host() || is<FormAssociatedTextControlElement>(this))
            return true;

        // or if the element's spellcheck content attribute is in the Default state and the element's default behavior is inherit-by-default
        if (auto* parent_html_element = first_ancestor_of_type<HTMLElement>()) {
            // and the element's parent element's spellcheck IDL attribute would return true;
            if (parent_html_element->spellcheck())
                return true;
        }
    }

    // if none of those conditions applies, then the attribute must instead return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
void HTMLElement::set_spellcheck(bool spellcheck)
{
    // On setting, if the new value is true, then the element's spellcheck content attribute must be set to "true", otherwise it must be set to "false".
    if (spellcheck)
        set_attribute_value(HTML::AttributeNames::spellcheck, "true"_utf16);
    else
        set_attribute_value(HTML::AttributeNames::spellcheck, "false"_utf16);
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
Utf16FlyString HTMLElement::writing_suggestions() const
{
    // The writingsuggestions content attribute is an enumerated attribute with the following keywords and states:
    // Keyword            | State | Brief description
    // true               | True  | Writing suggestions should be offered on this element.
    // (the empty string) |       |
    // false              | False | Writing suggestions should not be offered on this element.

    // The attribute's missing value default is the Default state. The default state indicates that the element is to
    // act according to a default behavior, possibly based on the parent element's own writingsuggestions state, as
    // defined below.

    // The attribute's invalid value default is the True state.

    // 1. If element's writingsuggestions content attribute is in the False state, return "false".
    auto maybe_writing_suggestions_attribute = attribute(HTML::AttributeNames::writingsuggestions);

    if (maybe_writing_suggestions_attribute.has_value() && maybe_writing_suggestions_attribute.value().equals_ignoring_ascii_case(u"false"sv))
        return "false"_utf16_fly_string;

    // 2. If element's writingsuggestions content attribute is in the Default state, element has a parent element, and the computed writing suggestions value of element's parent element is "false", then return "false".
    if (!maybe_writing_suggestions_attribute.has_value() && first_ancestor_of_type<HTMLElement>() && first_ancestor_of_type<HTMLElement>()->writing_suggestions() == u"false"sv) {
        return "false"_utf16_fly_string;
    }

    // 3. Return "true".
    return "true"_utf16_fly_string;
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
void HTMLElement::set_writing_suggestions(Utf16View given_value)
{
    // 1. Set this's writingsuggestions content attribute to the given value.
    set_attribute_value(HTML::AttributeNames::writingsuggestions, given_value);
}

// https://html.spec.whatwg.org/multipage/interaction.html#own-autocapitalization-hint
HTMLElement::AutocapitalizationHint HTMLElement::own_autocapitalization_hint() const
{
    // The autocapitalization processing model is based on selecting among five autocapitalization hints, defined as follows:
    //
    // Default
    //     The user agent and input method should make their own determination of whether or not to enable autocapitalization.
    // none
    //     No autocapitalization should be applied (all letters should default to lowercase).
    // Sentences
    //     The first letter of each sentence should default to a capital letter; all other letters should default to lowercase.
    // Words
    //     The first letter of each word should default to a capital letter; all other letters should default to lowercase.
    // Characters
    //     All letters should default to uppercase.

    // The autocapitalize attribute is an enumerated attribute whose states are the possible autocapitalization hints.
    // The autocapitalization hint specified by the attribute's state combines with other considerations to form the
    // used autocapitalization hint, which informs the behavior of the user agent. The keywords for this attribute and
    // their state mappings are as follows:

    // Keyword    | State
    // off        | None
    // none       |
    // on         | Sentences
    // sentences  |
    // words      | Words
    // characters | Characters

    // The attribute's missing value default is the Default state, and its invalid value default is the Sentences state.

    // To compute the own autocapitalization hint of an element element, run the following steps:
    // 1. If the autocapitalize content attribute is present on element, and its value is not the empty string, return the
    //    state of the attribute.
    auto maybe_autocapitalize_attribute = attribute(HTML::AttributeNames::autocapitalize);

    if (maybe_autocapitalize_attribute.has_value() && !maybe_autocapitalize_attribute.value().is_empty()) {
        if (maybe_autocapitalize_attribute->equals_ignoring_ascii_case(u"off"sv)
            || maybe_autocapitalize_attribute->equals_ignoring_ascii_case(u"none"sv))
            return AutocapitalizationHint::None;

        if (maybe_autocapitalize_attribute->equals_ignoring_ascii_case(u"words"sv))
            return AutocapitalizationHint::Words;

        if (maybe_autocapitalize_attribute->equals_ignoring_ascii_case(u"characters"sv))
            return AutocapitalizationHint::Characters;

        return AutocapitalizationHint::Sentences;
    }

    // 2. If element is an autocapitalize-and-autocorrect inheriting element and has a non-null form owner, return the
    //    own autocapitalization hint of element's form owner.
    auto const* form_associated_element = as_if<FormAssociatedElement>(this);
    if (form_associated_element && form_associated_element->is_autocapitalize_and_autocorrect_inheriting() && form_associated_element->form())
        return form_associated_element->form()->own_autocapitalization_hint();

    // 3. Return Default.
    return AutocapitalizationHint::Default;
}

// https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
Utf16FlyString HTMLElement::autocapitalize() const
{
    // The autocapitalize getter steps are to:
    // 1. Let state be the own autocapitalization hint of this.
    auto state = own_autocapitalization_hint();

    // 2. If state is Default, then return the empty string.
    // 3. If state is None, then return "none".
    // 4. If state is Sentences, then return "sentences".
    // 5. Return the keyword value corresponding to state.
    switch (state) {
    case AutocapitalizationHint::Default:
        return {};
    case AutocapitalizationHint::None:
        return "none"_utf16_fly_string;
    case AutocapitalizationHint::Sentences:
        return "sentences"_utf16_fly_string;
    case AutocapitalizationHint::Words:
        return "words"_utf16_fly_string;
    case AutocapitalizationHint::Characters:
        return "characters"_utf16_fly_string;
    }

    VERIFY_NOT_REACHED();
}

void HTMLElement::set_autocapitalize(Utf16View given_value)
{
    // The autocapitalize setter steps are to set the autocapitalize content attribute to the given value.
    set_attribute_value(HTML::AttributeNames::autocapitalize, given_value);
}

// https://html.spec.whatwg.org/multipage/interaction.html#used-autocorrection-state
HTMLElement::AutocorrectionState HTMLElement::used_autocorrection_state() const
{
    // The autocorrect attribute is an enumerated attribute with the following keywords and states:
    // Keyword            | State | Brief description
    // on                 | On    | The user agent is permitted to automatically correct spelling errors while the user
    // (the empty string) |       | types. Whether spelling is automatically corrected while typing left is for the user
    //                    |       | agent to decide, and may depend on the element as well as the user's preferences.
    // off                | Off   | The user agent is not allowed to automatically correct spelling while the user types.

    // The attribute's invalid value default and missing value default are both the On state.

    auto autocorrect_attribute_state = [](Optional<Utf16View> attribute) {
        if (attribute.has_value() && attribute->equals_ignoring_ascii_case(u"off"sv))
            return AutocorrectionState::Off;

        return AutocorrectionState::On;
    };

    // To compute the used autocorrection state of an element element, run these steps:
    // 1. If element is an input element whose type attribute is in one of the URL, E-mail, or Password states, then
    //    return Off.
    if (auto const* input_element = as_if<HTMLInputElement>(this)) {
        if (first_is_one_of(input_element->type_state(), HTMLInputElement::TypeAttributeState::URL, HTMLInputElement::TypeAttributeState::Email, HTMLInputElement::TypeAttributeState::Password))
            return AutocorrectionState::Off;
    }

    // 2. If the autocorrect content attribute is present on element, then return the state of the attribute.
    auto maybe_autocorrect_attribute = attribute(HTML::AttributeNames::autocorrect);

    if (maybe_autocorrect_attribute.has_value())
        return autocorrect_attribute_state(optional_utf16_view(maybe_autocorrect_attribute));

    // 3. If element is an autocapitalize-and-autocorrect inheriting element and has a non-null form owner, then return
    //    the state of element's form owner's autocorrect attribute.
    if (auto const* form_associated_element = as_if<FormAssociatedElement>(this)) {
        if (form_associated_element->is_autocapitalize_and_autocorrect_inheriting() && form_associated_element->form())
            return autocorrect_attribute_state(optional_utf16_view(form_associated_element->form()->attribute(HTML::AttributeNames::autocorrect)));
    }

    // 4. Return On.
    return AutocorrectionState::On;
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
bool HTMLElement::autocorrect() const
{
    // The autocorrect getter steps are: return true if the element's used autocorrection state is On and false if the
    // element's used autocorrection state is Off.
    return used_autocorrection_state() == AutocorrectionState::On;
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
void HTMLElement::set_autocorrect(bool given_value)
{
    // The setter steps are: if the given value is true, then the element's autocorrect attribute must be set to "on";
    // otherwise it must be set to "off".
    if (given_value)
        set_attribute_value(HTML::AttributeNames::autocorrect, "on"_utf16);
    else
        set_attribute_value(HTML::AttributeNames::autocorrect, "off"_utf16);
}

// https://html.spec.whatwg.org/multipage/sections.html#get-an-element's-computed-heading-level
WebIDL::UnsignedLong HTMLElement::computed_heading_level() const
{
    // 1. Let level be 0.
    auto level = 0u;

    // 2. If element's local name is h1, then set level to 1.
    if (local_name() == TagNames::h1)
        level = 1;
    // 3. If element's local name is h2, then set level to 2.
    else if (local_name() == TagNames::h2)
        level = 2;
    // 4. If element's local name is h3, then set level to 3.
    else if (local_name() == TagNames::h3)
        level = 3;
    // 5. If element's local name is h4, then set level to 4.
    else if (local_name() == TagNames::h4)
        level = 4;
    // 6. If element's local name is h5, then set level to 5.
    else if (local_name() == TagNames::h5)
        level = 5;
    // 7. If element's local name is h6, then set level to 6.
    else if (local_name() == TagNames::h6)
        level = 6;

    // 8. Assert: level is not 0.
    VERIFY(level != 0);

    // 9. Increment level by the result of getting an element's computed heading offset given element.
    level += computed_heading_offset();

    // 10. If level is greater than 9, then return 9.
    if (level > 9)
        return 9;

    // 11. Return level.
    return level;
}

WebIDL::UnsignedLong HTMLElement::computed_heading_offset() const
{
    // 1. Let offset be 0.
    auto offset = 0u;

    // 2. Let inclusiveAncestor be element.
    DOM::Node const* inclusive_ancestor = this;

    // 3. While inclusiveAncestor is not null:
    while (inclusive_ancestor) {
        // 1. Let nextOffset be 0.
        auto next_offset = 0u;

        // 2. If inclusiveAncestor is an HTML element and has a headingoffset attribute, then parse its value using the
        //    rules for parsing non-negative integers.
        //    If the result of parsing the value is not an error, then set nextOffset to that value.
        auto const* inclusive_ancestor_html_element = as_if<HTMLElement>(*inclusive_ancestor);
        if (inclusive_ancestor_html_element) {
            if (auto attribute = inclusive_ancestor_html_element->get_attribute(AttributeNames::headingoffset); attribute.has_value()) {
                if (auto heading_offset = parse_non_negative_integer(attribute.value()); heading_offset.has_value())
                    next_offset = *heading_offset;
            }
        }

        // 3. Increment offset by nextOffset.
        offset += next_offset;

        // 4. If inclusiveAncestor is an HTML element and has a headingreset attribute, then return offset.
        if (inclusive_ancestor_html_element && inclusive_ancestor_html_element->has_attribute(AttributeNames::headingreset))
            return offset;

        // 5. If inclusiveAncestor's parent is a shadow root, then set inclusiveAncestor to that shadow root's host
        //    and continue.
        if (auto const* shadow_root = as_if<DOM::ShadowRoot>(inclusive_ancestor->parent())) {
            inclusive_ancestor = shadow_root->host();
            continue;
        }

        // 6. Set inclusiveAncestor to inclusiveAncestor's parent element.
        inclusive_ancestor = inclusive_ancestor->parent_element().ptr();
    }

    // 4. Return offset.
    return offset;
}

// A user-agent shadow tree's inner elements share their default declarations, parsed once, but each
// holds its own copy: a declaration block is an element's own input, and one shared between elements
// would change every one of them at once while telling none. The element's copy is replaced only
// when the defaults it should hold differ from the ones it holds.
void HTMLElement::set_own_inline_style(DOM::Element& element, CSS::CSSStyleProperties const& defaults)
{
    // Every value change asks again, and nearly always the element holds the defaults already. The element's copy
    // shares the declarations it was given until either side changes, so sharing answers that without serializing.
    if (auto current = element.inline_style(); current && current->owner_node().has_value() && current->declaration_block().shares_declarations_with(defaults.declaration_block()))
        return;
    auto style = CSS::CSSStyleProperties::create_element_inline_style({ element });
    style->set_declarations_from(defaults);
    element.set_inline_style(style);
}

static GC::Ref<CSS::CSSStyleProperties> slider_track_style_without_native_appearance()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text(R"~~~(
                height: 100%;
                margin-top: 0;
                border-radius: 0;
                background-color: gray;
            )~~~"sv);
    }
    return *style;
}

void HTMLElement::computed_properties_changed()
{
    // NB: libweb_rust keeps the shadow trees of progress and meter elements, see Rust/src/html/gauges.rs.
    if (!is<HTMLMeterElement>(*this) && !is<HTMLProgressElement>(*this))
        return;
    if (auto* slider_track = DOM::RustFFI::rust_html_slider_track(this))
        update_slider_track_style(static_cast<DOM::Element&>(*slider_track));
}

void HTMLElement::update_slider_track_style(DOM::Element& slider_track) const
{
    auto style = computed_style();
    if (!style)
        return;

    if (style->appearance() != CSS::Appearance::None && !style->native_appearance_disabled())
        slider_track.set_inline_style(nullptr);
    else
        set_own_inline_style(slider_track, slider_track_style_without_native_appearance());
}

GC::Ptr<DOM::EventTarget> HTMLElement::global_event_handlers_to_event_target(Utf16FlyString const& event_name)
{
    // NB: The event handlers of the Window-reflecting body element event handler set on a body or frameset element,
    //     the one that document.body returns, are those of the window of its node document.
    // AD-HOC: This is the window of the node document even where that document is not active, which determining the
    //         target of an event handler has no target for.
    if ((is<HTMLBodyElement>(*this) || is<HTMLFrameSetElement>(*this)) && DOM::is_window_reflecting_body_element_event_handler(event_name))
        return document().window();
    return *this;
}

void assign_slottables_if_needed(HTMLSlotElement const& slot)
{
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(const_cast<HTMLSlotElement&>(slot).root()))
        shadow_root->assign_slottables_if_needed();
}

GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const& template_element)
{
    return static_cast<DOM::DocumentFragment&>(*DOM::RustFFI::rust_html_template_contents(&template_element));
}

}
