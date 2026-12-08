/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibRegex/ECMAScriptRegex.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Export.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/Layout/ImageProvider.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWebCommon/HTML/ColorPickerUpdateState.h>
#include <LibWebCommon/HTML/FileFilter.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace JS {

class Object;
class Realm;

}

namespace Web::HTML {

// NB: libweb_rust keeps what applies to an input element in each of its type attribute states, see
//     Rust/src/html/input_state.rs.
extern "C" WEB_API Array<u32, DOM::RustFFI::INPUT_TYPE_STATE_COUNT> const ladybird_input_type_facts;

// https://html.spec.whatwg.org/multipage/input.html#attr-input-type
#define ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTES                                  \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("hidden", Hidden)                   \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("text", Text)                       \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("search", Search)                   \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("tel", Telephone)                   \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("url", URL)                         \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("email", Email)                     \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("password", Password)               \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("date", Date)                       \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("month", Month)                     \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("week", Week)                       \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("time", Time)                       \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("datetime-local", LocalDateAndTime) \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("number", Number)                   \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("range", Range)                     \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("color", Color)                     \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("checkbox", Checkbox)               \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("radio", RadioButton)               \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("file", FileUpload)                 \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("submit", SubmitButton)             \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("image", ImageButton)               \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("reset", ResetButton)               \
    __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE("button", Button)

class WEB_API HTMLInputElement final
    : public HTMLElement
    , public FormAssociatedTextControlElement {
    WEB_WRAPPABLE(HTMLInputElement, HTMLElement);

public:
    virtual ~HTMLInputElement() override;

    virtual CSS::ElementBoxKind box_kind() const override;
    virtual void set_being_activated(bool) override;

    enum class TypeAttributeState : u8 {
#define __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE(_, state) state,
        ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTES
#undef __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE
    };

    Utf16FlyString type() const;
    TypeAttributeState type_state() const { return static_cast<TypeAttributeState>(class_state()); }
    void set_type(Utf16View);

    Utf16String default_value() const { return get_attribute_value(HTML::AttributeNames::value); }
    void set_default_value(Utf16View value) { set_attribute_value(HTML::AttributeNames::value, value); }

    // NB: libweb_rust works out the value and sets it, see Rust/src/html/input_state.rs.
    Utf16String value() const;
    WebIDL::ExceptionOr<void> set_value(Utf16View);

    // NB: libweb_rust runs these for the element, see Rust/src/dom/hooks.rs.
    bool run_input_step(DOM::RustFFI::InputStep, bool flag);
    Utf16String input_string(DOM::RustFFI::InputString, Utf16String value);

    bool user_validity() const { return has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY); }
    void set_user_validity(bool);

    void commit_pending_changes();
    void clear_search_value();
    bool has_uncommitted_changes() const { return has_text_control_flag(DOM::RustFFI::INPUT_HAS_UNCOMMITTED_CHANGES); }

    void ensure_user_agent_shadow_tree(Badge<Internals::Internals>) { create_shadow_tree_if_needed(); }

    Utf16String placeholder() const;
    Optional<Utf16String> placeholder_value() const;

    bool checked() const { return has_text_control_flag(DOM::RustFFI::INPUT_CHECKED); }
    void set_checked(bool);

    bool indeterminate() const;
    void set_indeterminate(bool);

    bool can_have_text_editing_cursor() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR); }

    GC::Ptr<HTMLDataListElement const> list() const;
    void suggestions_source_element_did_change();

    void did_pick_color(Optional<Color> picked_color, ColorPickerUpdateState state);
    void did_dismiss_color_picker(Optional<Utf16String> value_before_picker);
    void did_pick_date(Optional<Utf16String> picked_value);
    bool has_date_picker() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_HAS_DATE_PICKER); }
    void show_the_picker_if_applicable();
    bool handle_date_time_field_key(UIEvents::KeyCode, u32 modifiers, u32 code_point);
    Optional<double> min() const;
    Optional<double> max() const;
    Optional<double> allowed_value_step() const;
    bool handle_range_key(UIEvents::KeyCode, u32 modifiers);
    bool handle_radio_button_key(UIEvents::KeyCode, u32 modifiers);
    void set_slider_value_from_position(CSSPixelPoint viewport_position);
    void finish_slider_drag(Utf16String const& value_before_edit);
    void activate_last_date_time_field();
    void update_date_time_fields_for_step();

    struct DateTimeField {
        enum class Kind : u8 {
            Year,
            Month,
            Day,
            Week,
            Hour,
            Minute,
            Second,
            DayPeriod,
        };
        Kind kind;
        Optional<i32> value;
        GC::Ptr<DOM::Element> element;
    };

    enum class MultipleHandling {
        Replace,
        Append,
    };
    void did_select_files(Span<SelectedFile> selected_files, MultipleHandling = MultipleHandling::Replace);

    GC::Ptr<FileAPI::FileList> files();
    void set_files(GC::Ptr<FileAPI::FileList>);

    bool should_apply_middle_ellipsis() const;

    FileFilter parse_accept_attribute() const;

    WebIDL::Long max_length() const;

    WebIDL::UnsignedLong size() const;
    Optional<u32> number_input_size_in_characters() const;

    WebIDL::UnsignedLong height() const;
    void set_height(WebIDL::UnsignedLong value);

    WebIDL::UnsignedLong width() const;
    void set_width(WebIDL::UnsignedLong value);

    struct SelectedCoordinate {
        int x { 0 };
        int y { 0 };
    };
    SelectedCoordinate selected_coordinate() const { return m_type_specific_state ? m_type_specific_state->selected_coordinate : SelectedCoordinate {}; }

    Color value_as_color() const;

    enum class StepDirection : u8 {
        Up,
        Down,
    };
    enum class CommitChange : u8 {
        No,
        Yes,
    };
    void set_slider_value_from_user(double, CommitChange);
    void step_for_user_interaction(StepDirection, CommitChange);
    bool before_stepping_by_user_interaction(Utf16String const& value_as_string);

    WebIDL::ExceptionOr<void> show_picker();

    // ^EventTarget
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-input-element
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
    virtual bool is_focusable() const override;

    // https://html.spec.whatwg.org/multipage/forms.html#concept-button
    // https://html.spec.whatwg.org/multipage/forms.html#concept-submit-button
    static bool is_submit_button(TypeAttributeState type_state) { return has_type_fact(type_state, DOM::RustFFI::INPUT_FACT_IS_SUBMIT_BUTTON); }

    bool is_single_line() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_IS_SINGLE_LINE); }

    virtual void inserted() override;
    virtual void removed_from(IsSubtreeRoot, DOM::Node* old_ancestor, DOM::Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<DOM::Node> old_ancestor) override;

    // NB: libweb_rust calls this as the form owner changes, see Rust/src/html/form_owner.rs.
    void form_owner_changed();

    // NB: The fragment parser sets this while it appends the attributes of an element it made, and runs the reset
    //     algorithm right after it clears it, see attribute_changed().
    enum class ParserIsAppendingAttributes : bool {
        No,
        Yes,
    };
    void set_parser_is_appending_attributes(ParserIsAppendingAttributes state) { set_text_control_flag(DOM::RustFFI::INPUT_PARSER_IS_APPENDING_ATTRIBUTES, state == ParserIsAppendingAttributes::Yes); }

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    // NB: The local names that attribute_changed() acts on beyond those of HTMLElement. libweb_rust leaves out the call
    //     for a name that neither it nor a base class acts on, see GC::CellConstructionHook in DOM/Node.h, so a name
    //     the override starts to act on must be added here.
    static constexpr auto own_attribute_change_step_names = to_array<StringView>({
        "alpha"sv,
        "alt"sv,
        "checked"sv,
        "colorspace"sv,
        "list"sv,
        "max"sv,
        "maxlength"sv,
        "min"sv,
        "minlength"sv,
        "multiple"sv,
        "name"sv,
        "pattern"sv,
        "placeholder"sv,
        "popovertarget"sv,
        "required"sv,
        "size"sv,
        "src"sv,
        "step"sv,
        "type"sv,
        "value"sv,
    });

    GC::Ptr<Element> placeholder_element() { return m_text_input_parts ? m_text_input_parts->placeholder_element : nullptr; }
    GC::Ptr<Element const> placeholder_element() const { return m_text_input_parts ? m_text_input_parts->placeholder_element : nullptr; }

    virtual bool has_activation_behavior() const override;
    virtual void activation_behavior(DOM::Event const&) override;

    // NB: libweb_rust keeps what applies to an input element in each of its type attribute states, see
    //     Rust/src/html/input_state.rs.
    // https://html.spec.whatwg.org/multipage/input.html#do-not-apply
    static bool has_type_fact(TypeAttributeState type_state, u32 fact) { return ladybird_input_type_facts.data()[to_underlying(type_state)] & fact; }
    bool has_type_fact(u32 fact) const { return has_type_fact(type_state(), fact); }

    bool has_input_activation_behavior() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR); }
    bool change_event_applies() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_CHANGE_EVENT_APPLIES); }
    bool selection_or_range_applies() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_SELECTION_APPLIES); }
    bool pattern_applies() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_PATTERN_APPLIES); }
    bool multiple_applies() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_MULTIPLE_APPLIES); }
    bool required_applies() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_REQUIRED_APPLIES); }
    bool checked_applies() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_CHECKED_APPLIES); }
    bool has_selectable_text() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_HAS_SELECTABLE_TEXT); }

    bool supports_a_picker() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_SUPPORTS_A_PICKER); }
    bool is_open() const { return m_type_specific_state && m_type_specific_state->is_open; }
    void set_is_open(bool);

    // ^FormAssociatedTextControlElement
    virtual HTMLElement& text_control_to_html_element() override { return *this; }
    virtual void did_edit_text_node(Utf16FlyString const& input_type, Optional<Utf16String> const& data, Utf16View previous_value) override;
    virtual GC::Ptr<DOM::Element> text_control_scroll_container() override { return m_text_input_parts ? m_text_input_parts->inner_text_element : nullptr; }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#definitions
    bool suffering_from_being_missing() const;
    bool suffering_from_a_pattern_mismatch() const;

    virtual bool is_mutable() const override;
    virtual GC::Ptr<DOM::Text> ensure_text_node() override;

    // Whether the element holds the editable text of a text input, inside the input's internal shadow tree.
    static bool is_inner_editor_of_text_input(DOM::Element const&);

    virtual bool uses_button_layout() const override { return has_type_fact(DOM::RustFFI::INPUT_FACT_USES_BUTTON_LAYOUT); }
    bool is_allowed_to_be_readonly() const { return has_type_fact(DOM::RustFFI::INPUT_FACT_READONLY_APPLIES); }

    // NB: What the image box of an image button shows.
    Layout::ImageProvider const& image_button_image_provider() const;

private:
    explicit HTMLInputElement(DOM::RustMadePrefix);

    void type_attribute_changed(TypeAttributeState old_state, TypeAttributeState new_state);
    void checked_attribute_changed(bool has_checked_attribute);
    void value_attribute_changed(Optional<Utf16String> const& value);
    void run_attribute_change_steps_left_to_reset();
    void update_radio_button_group_registration();
    virtual void computed_properties_changed() override;
    bool installed_style_needs_shadow_tree() const;

    virtual EventResult handle_return_key(Utf16FlyString const& ui_input_type) override;
    bool blocks_implicit_submission() const;

    // ^DOM::EventTarget
    virtual void did_lose_focus() override;
    virtual void did_receive_focus() override;
    virtual void legacy_pre_activation_behavior() override;
    virtual void legacy_cancelled_activation_behavior() override;
    virtual void legacy_cancelled_activation_behavior_was_not_called() override;

    // ^DOM::Element
    virtual i32 default_tab_index_value() const override;

    // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):dimension-attributes
    virtual bool supports_dimension_attributes() const override { return type_state() == TypeAttributeState::ImageButton; }

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;
    virtual void adopted_from(DOM::Document&) override;

    Optional<double> convert_string_to_number(Utf16View input) const;
    Utf16String convert_number_to_string(double input) const;

    void step_for_range_key(bool is_down, i32 n);

    static TypeAttributeState parse_type_attribute(Utf16View);

    Utf16String button_label() const;

    void create_shadow_tree_if_needed();
    void update_shadow_tree();
    void create_button_input_shadow_tree();
    void create_image_button_alt_text_shadow_tree();
    void remove_image_button_alt_text_shadow_tree();
    void update_image_button_alt_text_shadow_tree();
    Utf16String image_button_alternative_text() const;
    void create_text_input_shadow_tree();
    void create_placeholder_element_if_needed();
    void create_color_input_shadow_tree();
    void create_file_input_shadow_tree();
    void create_range_input_shadow_tree();
    WebIDL::ExceptionOr<void> run_input_activation_behavior(DOM::Event const&);

    void handle_maxlength_attribute();
    WebIDL::ExceptionOr<void> handle_src_attribute(Utf16View value);

    void user_interaction_did_change_input_value(Utf16FlyString const& input_type = {}, Optional<Utf16String> const& data = {});

    // https://html.spec.whatwg.org/multipage/input.html#value-sanitization-algorithm
    Utf16String value_sanitization_algorithm(Utf16View) const;

    enum class ColorSpaceState : u8 {
        LimitedSRGB,
        DisplayP3,
    };
    ColorSpaceState color_space_state() const;
    Utf16String update_a_color_well_control_color(Utf16View element_value) const;
    Utf16String serialize_a_color_well_control_color(CSS::StyleValue const&) const;

    void update_text_input_decorations();

    // NB: libweb_rust finds this as the first member of the element, see Rust/src/html/radio_button_group.rs.
    DOM::RustFFI::RadioButtonGroupMembership m_radio_button_group_membership {};

    // OPTIMIZATION: The parts of the shadow tree of a text input live outside the element, which allocates them the
    //               first time it makes that shadow tree and keeps them until it dies, so that every input is a smaller
    //               cell.
    struct TextInputParts {
        AK_ALLOC_WITH_KMALLOC;

        GC::Ptr<DOM::Element> inner_text_element;
        GC::Ptr<DOM::Element> placeholder_element;
        GC::Ptr<DOM::Text> placeholder_text_node;
    };
    TextInputParts& ensure_text_input_parts();
    OwnPtr<TextInputParts> m_text_input_parts;

    void update_button_input_shadow_tree();

    void update_text_input_shadow_tree();

    void create_date_time_fields();
    void update_date_time_fields();
    void update_date_time_field_elements();
    void set_active_date_time_field(size_t index);
    void date_time_fields_did_change();
    void commit_date_time_value(Utf16String new_value);
    bool date_time_fields_want_seconds() const;
    bool date_time_fields_use_12_hour_clock() const;
    bool date_time_fields_describe_bad_input() const;
    ReadonlySpan<DateTimeField> date_time_fields() const;
    Optional<DateTimeField const&> date_time_field(DateTimeField::Kind) const;
    Optional<i32> date_time_field_value(DateTimeField::Kind) const;
    i32 date_time_field_minimum(DateTimeField::Kind) const;
    i32 date_time_field_maximum(DateTimeField::Kind) const;

    // OPTIMIZATION: An image button provides the image of its image box through this object, which lives in the type
    //               specific state, so that no other input pays for a pointer to a table of virtual functions.
    class ImageButtonImageProvider final : public Layout::ImageProvider {
    public:
        explicit ImageButtonImageProvider(HTMLInputElement const& input)
            : m_input(input)
        {
        }

        virtual bool is_image_pending() const override { return m_input->is_image_pending(); }
        virtual GC::Ptr<HTML::DecodedImageData> decoded_image_data() const override { return m_input->image_data(); }

        using DecodedImageData::Client::register_with_decoded_image_data_if_needed;
        using DecodedImageData::Client::unregister_with_decoded_image_data_if_needed;

        void visit_edges(GC::Cell::Visitor& visitor) const { visitor.visit(m_input); }

    private:
        virtual DOM::Element const* element_showing_image() const override { return m_input.ptr(); }

        GC::Ref<HTMLInputElement const> m_input;
    };

    // OPTIMIZATION: The state that only inputs of some types need lives outside the element, which allocates it the
    //               first time it needs it and keeps it until it dies, so that every input is a smaller cell.
    struct TypeSpecificState {
        AK_ALLOC_WITH_KMALLOC;

        explicit TypeSpecificState(HTMLInputElement const& input)
            : image_button_image_provider(input)
        {
        }

        // The fields of a date or time input.
        GC::Ptr<DOM::Element> date_time_fields_container;
        Vector<DateTimeField> date_time_fields;
        Vector<Utf16String> day_period_names;
        Optional<Utf16String> date_time_fields_value;
        size_t active_date_time_field { 0 };
        u8 date_time_field_typed_digits { 0 };
        bool date_time_fields_show_seconds { false };

        // The parts of the shadow tree of a range input.
        GC::Ptr<DOM::Element> slider_runnable_track;
        GC::Ptr<DOM::Element> slider_progress_element;
        GC::Ptr<DOM::Element> slider_thumb_container;
        GC::Ptr<DOM::Element> slider_thumb;
        GC::Ptr<DOM::Element> slider_ticks_element;
        Vector<double> slider_tick_positions;

        // The state of an image button.
        ImageButtonImageProvider image_button_image_provider;
        GC::Ptr<DOM::Text> image_button_alt_text_node;
        GC::Ptr<SharedResourceRequest> resource_request;
        SelectedCoordinate selected_coordinate;
        Optional<DOM::DocumentLoadEventDelayer> load_event_delayer;
        Utf16String last_src_value;

        // The part of the shadow tree of a color input that shows its color.
        GC::Ptr<DOM::Element> color_well_element;

        // The parts of the shadow tree of a file input, and its selected files.
        GC::Ptr<DOM::Element> file_button;
        GC::Ptr<DOM::Element> file_label;
        // https://html.spec.whatwg.org/multipage/input.html#concept-input-type-file-selected
        GC::Ptr<FileAPI::FileList> selected_files;

        // The clear button of a search input, and the stepper buttons of a number input.
        GC::Ptr<DOM::Element> search_clear_button;
        GC::Ptr<DOM::Element> up_button_element;
        GC::Ptr<DOM::Element> down_button_element;

        // Whether the picker of an input that supports one is open.
        bool is_open { false };
    };
    TypeSpecificState& ensure_type_specific_state();
    OwnPtr<TypeSpecificState> m_type_specific_state;

    void update_color_well_element();

    void update_file_input_shadow_tree();

    void update_slider_shadow_tree_elements();
    void update_slider_ticks();
    void slider_value_did_change(CommitChange);
    void commit_slider_change();

    GC::Ptr<DecodedImageData> image_data() const;
    bool is_image_pending() const;
    // https://html.spec.whatwg.org/multipage/rendering.html#images-3
    bool image_button_renders_as_alt_text() const { return !image_data() && !is_image_pending(); }

    Optional<regex::ECMAScriptRegex> compiled_pattern_regular_expression() const;

    Optional<GC::Ref<HTMLDataListElement const>> suggestions_source_element() const;

    void set_has_uncommitted_changes(bool flag) { set_text_control_flag(DOM::RustFFI::INPUT_HAS_UNCOMMITTED_CHANGES, flag); }
    bool parser_is_appending_attributes() const { return has_text_control_flag(DOM::RustFFI::INPUT_PARSER_IS_APPENDING_ATTRIBUTES); }
};

}
