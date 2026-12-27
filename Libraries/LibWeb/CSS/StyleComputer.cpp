/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/BinarySearch.h>
#include <AK/BuiltinWrappers.h>
#include <AK/Debug.h>
#include <AK/Error.h>
#include <AK/Find.h>
#include <AK/FixedBitmap.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonObject.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullRawPtr.h>
#include <AK/QuickSort.h>
#include <AK/Utf8View.h>
#include <LibGC/Heap.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/CustomPropertyRegistration.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Parser/SyntaxParsing.h>
#include <LibWeb/CSS/PropertyNameAndID.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleProperty.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetIdentifier.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/ColorStyleValue.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/NumberStyleValue.h>
#include <LibWeb/CSS/StyleValues/PercentageStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/MathML/MathMLElement.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/SVG/SVGUseElement.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>
#include <LibWeb/WebDriver/JSON.h>
#include <math.h>

namespace Web::CSS {

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/devtools_applied_rules.rs.
extern "C" void web_css_collect_devtools_applied_style_rules(DOM::Node const* element, bool is_pseudo_element, Parser::ValueParserFFI::DeclarationBlock const* inline_declarations, bool include_inherited, bool include_user_agent_styles, WebDriver::JSONBuilder& builder);

GC_DEFINE_ALLOCATOR(StyleComputer);

StyleComputer::StyleComputer(DOM::Document& document)
    : m_document(document)
    , m_style_engine(this)
{
    m_style_change_generation = next_style_change_generation();
}

u64 StyleComputer::next_style_change_generation()
{
    static u64 s_next_style_change_generation = 0;
    return ++s_next_style_change_generation;
}

void StyleComputer::begin_style_update() const
{
    ++m_style_update_depth;
    m_style_change_generation = next_style_change_generation();
}

void StyleComputer::end_style_update() const
{
    VERIFY(m_style_update_depth > 0);
    if (--m_style_update_depth != 0)
        return;
    m_style_update_ffi_media_environment.clear();
    m_style_update_media_environment.clear();
}

Parser::ValueParserFFI::FfiMediaEnvironment const* StyleComputer::ensure_media_environment_for_style_update() const
{
    // NB: Outside a style update there is nothing to clear the cached snapshot, so always take a
    //     fresh one. Every style-computation entry point currently opens a scope, so this is a
    //     defensive path rather than one the engine relies on.
    if (m_style_update_depth == 0 || !m_style_update_media_environment.has_value()) {
        m_style_update_media_environment.emplace(m_document);
        m_style_update_ffi_media_environment = m_style_update_media_environment->ffi_environment(nullptr);
    }
    return &*m_style_update_ffi_media_environment;
}

ComputedStyleRecordView StyleComputer::computed_style_record_view(InstalledStyle const& style) const
{
    if (!style)
        return {};
    // NB: The view holds the style it reads, so it reads it however long it lives.
    return ComputedStyleRecordView { style };
}

void StyleComputer::begin_style_record_view_epoch() const
{
    if (m_style_record_view_epoch_depth++ == 0)
        StyleEngineFFI::style_engine_begin_style_record_view_epoch(m_style_engine.host());
}

void StyleComputer::end_style_record_view_epoch() const
{
    VERIFY(m_style_record_view_epoch_depth > 0);
    if (--m_style_record_view_epoch_depth == 0)
        StyleEngineFFI::style_engine_end_style_record_view_epoch(m_style_engine.host());
}

// Registration is where an element's publications keyed by its style node begin: an attribute written before it had one
// published nothing.
void StyleEngineFFI::web_css_publish_attribute_facts_of_registered_element(DOM::Node const* node)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*node));
    if (element.is_svg_element())
        Layout::RustFFI::rust_svg_publish_attribute_facts(element.document().layout_node_arena().host(), &element);
    else if (auto* mathml_element = as_if<MathML::MathMLElement>(element))
        DOM::RustFFI::rust_mathml_publish_attribute_facts(mathml_element->document().layout_node_arena().host(), mathml_element);
}

void StyleComputer::for_each_shadow_root(Function<void(DOM::ShadowRoot&)> const& callback) const
{
    auto* host = m_style_engine.host();
    auto last_tree_scope = StyleEngineFFI::style_engine_last_tree_scope(host);
    u32 tree_scope = 0;
    while (auto* shadow_root = StyleEngineFFI::style_engine_next_numbered_shadow_root(host, m_document.ptr(), &tree_scope, last_tree_scope))
        callback(as<DOM::ShadowRoot>(*shadow_root));
}

void StyleComputer::prepare_elements_for_style_computation()
{
    HTML::ForbidScript forbid_script { HTML::main_thread_event_loop() };

    for (;;) {
        auto elements = m_style_engine.take_elements_awaiting_preparation_for_style_computation();
        if (elements.is_empty())
            break;
        for (auto style_node : elements) {
            auto element = element_for_style_node(style_node);
            if (!element || !element->is_connected())
                continue;
            if (is<SVG::SVGUseElement>(*element))
                DOM::RustFFI::rust_svg_use_element_prepare_for_style_computation(element.ptr());
            else if (is<HTML::HTMLDetailsElement>(*element))
                DOM::RustFFI::rust_html_details_create_default_summary_if_needed(element.ptr());
            else if (is<HTML::HTMLImageElement>(*element))
                DOM::RustFFI::rust_html_image_create_alt_text_shadow_tree_if_needed(element.ptr());
        }
    }
}

void StyleComputer::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_document);
    m_style_engine.visit_edges(visitor);
    StyleEngineFFI::style_engine_visit_style_nodes(m_style_engine.host(), &visitor);
}

template<size_t length>
static constexpr Utf16View utf16_view(char16_t const (&string)[length])
{
    return { string, length - 1 };
}

Optional<Utf16String> StyleComputer::user_agent_style_sheet_source(Utf16View name)
{
    using Parser::ValueParserFFI::UserAgentStyleSheetKind;

    auto source_text = [](UserAgentStyleSheetKind kind) {
        return Utf16String::adopt_raw(Parser::ValueParserFFI::rust_preparsed_user_agent_stylesheet_source_text(kind));
    };

    if (name == utf16_view(u"CSS/Default.css"))
        return source_text(UserAgentStyleSheetKind::Default);
    if (name == utf16_view(u"CSS/QuirksMode.css"))
        return source_text(UserAgentStyleSheetKind::QuirksMode);
    if (name == utf16_view(u"MathML/Default.css"))
        return source_text(UserAgentStyleSheetKind::MathML);
    if (name == utf16_view(u"SVG/Default.css"))
        return source_text(UserAgentStyleSheetKind::SVG);
    return {};
}

static ComputedValuesFFI::FfiEffectiveColorSchemeInput color_scheme_input_of(DOM::Document const& document, Vector<u8>& supported_scheme_codes)
{
    auto supported_color_schemes = document.supported_color_schemes();
    if (supported_color_schemes.has_value()) {
        supported_scheme_codes.ensure_capacity(supported_color_schemes->size());
        for (auto const& scheme : *supported_color_schemes)
            supported_scheme_codes.unchecked_append(to_underlying(preferred_color_scheme_from_string(scheme)));
    }
    return {
        .preferred_color_scheme = static_cast<u8>(to_underlying(document.page().preferred_color_scheme())),
        .has_document_supported_schemes = supported_color_schemes.has_value(),
        .document_supported_scheme_codes = supported_scheme_codes.data(),
        .document_supported_scheme_count = supported_scheme_codes.size(),
    };
}

void StyleEngineFFI::web_css_with_style_computation_environment(DOM::Node const* document_node, void* context, void (*run)(void*, ComputedValuesFFI::FfiStyleComputationEnvironment const*))
{
    auto const& document = as<DOM::Document>(*document_node);
    Vector<u8> supported_scheme_codes;
    auto document_base_url_bytes = document.serialized_base_url().bytes();
    ComputedValuesFFI::FfiStyleComputationEnvironment const environment {
        .box_type_input = {},
        .color_scheme_input = color_scheme_input_of(document, supported_scheme_codes),
        .is_th_element = false,
        .has_new_font_size = false,
        .new_font_size_includes_cascaded_value = false,
        .has_tree_counting_context = false,
        .sibling_count = 0,
        .sibling_index = 0,
        .random_base_values = nullptr,
        .random_base_value_count = 0,
        .document_base_url = document_base_url_bytes.data(),
        .document_base_url_length = document_base_url_bytes.size(),
        .style_sheet_resource_contexts = nullptr,
        .style_sheet_resource_context_count = 0,
        .device_pixels_per_css_pixel = document.page().client().device_pixels_per_css_pixel(),
        .initial_font_size_raw = InitialValues::font_size().raw_value(),
        .default_font_size_raw = StyleComputer::default_user_font_size().raw_value(),
        .root_effective_zoom = 0,
    };
    run(context, &environment);
}

bool StyleEngineFFI::web_css_style_stabilization_has_style_reactions(DOM::Node const* document)
{
    return as<DOM::Document>(*document).style_stabilization_has_style_reactions();
}

u64 StyleEngineFFI::web_css_note_animated_custom_properties_moved_in_stabilization_epoch(DOM::Node const* document, u32 style_node)
{
    return const_cast<DOM::Document&>(as<DOM::Document>(*document)).note_animated_custom_properties_moved_in_stabilization_epoch(StyleNodeID { style_node });
}

u64 StyleEngineFFI::web_css_timeline_declarations_generation(DOM::Node const* document)
{
    return as<DOM::Document>(*document).timeline_declarations_generation();
}

bool StyleEngineFFI::web_css_is_reading_inheritance_chain(DOM::Node const* document)
{
    return as<DOM::Document>(*document).style_computer().is_reading_inheritance_chain();
}

bool StyleEngineFFI::web_css_last_style_update_has_starting_style_rules(DOM::Node const* document)
{
    return as<DOM::Document>(*document).style_computer().style_engine().last_style_update_has_starting_style_rules();
}

StyleEngineFFI::FfiTransitionStepFacts StyleEngineFFI::web_css_transition_step_facts(DOM::Node const* document_node)
{
    auto const& document = as<DOM::Document>(*document_node);
    auto const& event_loop = HTML::main_thread_event_loop();
    return {
        .transition_generation = document.transition_generation(),
        .has_last_animation_frame_timestamp = document.last_animation_frame_timestamp().has_value(),
        .needs_animated_style_update = document.needs_animated_style_update(),
        .is_in_rendering_update = event_loop.running_rendering_task() || event_loop.has_rendering_update_in_flight_of(document),
    };
}

void StyleEngineFFI::web_css_note_style_change(DOM::Node const* document)
{
    as<DOM::Document>(*document).style_computer().note_style_change();
}

void StyleEngineFFI::web_css_request_frame_for_started_transitions(DOM::Node const* document_node, bool needed_animated_style_update)
{
    auto& document = const_cast<DOM::Document&>(as<DOM::Document>(*document_node));
    set_rendering_pending(document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document.page().client().request_frame();
    if (!needed_animated_style_update)
        document.clear_needs_animated_style_update();
}

static Optional<double> collect_dimension_attribute(Vector<PresentationalHint>& properties, DOM::Element const& element, Utf16FlyString const& attribute_name, CSS::PropertyID property_id)
{
    auto attribute = element.attribute(attribute_name);
    if (!attribute.has_value())
        return {};

    double unclamped_value = 0;
    bool has_asterisk_suffix = false;
    auto parsed_value = HTML::parse_dimension_value(*attribute, unclamped_value, has_asterisk_suffix);
    if (!parsed_value)
        return {};

    // INTEROP: Chromium and WebKit ignore a relative length like "2*" as a pixel size on img.
    //          WebKit still uses the numeric part to compute the aspect ratio, as does Firefox.
    if (!has_asterisk_suffix || !is<HTML::HTMLImageElement>(element))
        properties.append({ property_id, RustStyleValueHandle::retained(parsed_value->rust_style_value_data()) });
    // NB: The ratio uses the parsed number, rather than the clamped layout dimension. Values beyond the numeric
    //     representation's range cannot form a finite ratio hint, but keep their ordinary dimension mapping.
    if (!parsed_value->is_length() || !__builtin_isfinite(unclamped_value))
        return {};
    return unclamped_value;
}

// https://html.spec.whatwg.org/multipage/rendering.html#map-to-the-aspect-ratio-property-(using-dimension-rules)
static void collect_aspect_ratio_from_dimension_values(Vector<PresentationalHint>& properties, Optional<double> width, Optional<double> height)
{
    // if element has both attributes w and h, and parsing those attributes' values using the rules for parsing
    // dimension values doesn't generate an error or return a percentage for either,
    if (!width.has_value() || !height.has_value())
        return;

    // then the user agent is expected to use the parsed dimensions as a presentational hint for the 'aspect-ratio'
    // property of the form auto w / h.
    auto aspect_ratio = CSS::StyleValueList::create(
        CSS::StyleValueVector {
            CSS::KeywordStyleValue::create(CSS::Keyword::Auto),
            StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_create_ratio(
                StyleValueFFI::rust_style_value_retain(CSS::NumberStyleValue::create(*width)->rust_style_value_data()),
                StyleValueFFI::rust_style_value_retain(CSS::NumberStyleValue::create(*height)->rust_style_value_data()))),
        },
        CSS::StyleValueList::Separator::Space);
    properties.append({ CSS::PropertyID::AspectRatio, RustStyleValueHandle::retained(aspect_ratio->rust_style_value_data()) });
}

JsonValue StyleComputer::collect_devtools_applied_style_rules(Layout::BegunRead const& read, DOM::AbstractElement abstract_element, bool include_inherited, bool include_user_agent_styles)
{
    // Asking for the rules that match is an observation boundary. A read of the style of a detached document can arrive
    // while mutation facts are still staged, which the committed arrangement does not know.
    if (style_engine().has_pending_transaction(read))
        style_engine().flush();
    return WebDriver::build_json_value([&](WebDriver::JSONBuilder& builder) {
        web_css_collect_devtools_applied_style_rules(&abstract_element.element(), abstract_element.pseudo_element().has_value(),
            abstract_element.inline_style_declarations(), include_inherited, include_user_agent_styles, builder);
    });
}

Vector<PresentationalHint> StyleComputer::collect_presentational_hint_properties(DOM::AbstractElement abstract_element)
{
    Vector<PresentationalHint> properties;
    if (abstract_element.pseudo_element().has_value())
        return properties;

    auto& element = abstract_element.element();
    element.append_presentational_hints(properties);
    if (element.supports_dimension_attributes()) {
        auto const& dimension_source = is<HTML::HTMLImageElement>(element)
            ? as<DOM::Element>(*DOM::RustFFI::rust_html_image_dimension_attribute_source(&element))
            : element;
        auto width = collect_dimension_attribute(properties, dimension_source, HTML::AttributeNames::width, CSS::PropertyID::Width);
        auto height = collect_dimension_attribute(properties, dimension_source, HTML::AttributeNames::height, CSS::PropertyID::Height);

        // The width and height attributes map to the aspect-ratio property (using dimension rules) on img and video
        // elements, and input elements with a type attribute in the Image Button state.
        // NB: An input element only supports dimension attributes in the Image Button state.
        if (is<HTML::HTMLImageElement>(element) || is<HTML::HTMLVideoElement>(element) || is<HTML::HTMLInputElement>(element))
            collect_aspect_ratio_from_dimension_values(properties, width, height);
    }
    if (properties.size() > 1) {
        if (properties.size() <= 16) {
            for (size_t i = properties.size(); i > 0; --i) {
                auto property_id = properties[i - 1].property_id;
                for (size_t j = i; j < properties.size(); ++j) {
                    if (properties[j].property_id == property_id) {
                        properties.remove(i - 1);
                        break;
                    }
                }
            }
        } else {
            HashTable<CSS::PropertyID> seen_properties;
            for (size_t i = properties.size(); i > 0; --i) {
                if (seen_properties.set(properties[i - 1].property_id) != AK::HashSetResult::InsertedNewEntry)
                    properties.remove(i - 1);
            }
        }
    }
    // Which properties a hint decides is a fact about the element, and this is the one place that
    // knows it: mapping the attributes needs the element fully built, and for a table cell it needs
    // the table's computed style, so it cannot be done when the element arrives.
    // NB: The style engine ignores hints that are the ones it has.
    record_element_presentational_hint_properties(element, properties);
    return properties;
}

CSSPixels StyleComputer::default_user_font_size()
{
    // FIXME: This value should be configurable by the user.
    return 16;
}

StyleRecordID StyleComputer::intern_document_style(Layout::BegunRead const& read) const
{
    Vector<u8> supported_scheme_codes;
    ComputedValuesFFI::FfiDocumentLonghandInput const input {
        .color_scheme_input = color_scheme_input_of(document(), supported_scheme_codes),
        .device_pixels_per_css_pixel = m_document->page().client().device_pixels_per_css_pixel(),
        .initial_font_size_raw = InitialValues::font_size().raw_value(),
        .default_font_size_raw = default_user_font_size().raw_value(),
        .viewport_width = m_viewport_rect.width().to_double(),
        .viewport_height = m_viewport_rect.height().to_double(),
    };
    if (auto record = ComputedValuesFFI::rust_intern_document_style(m_style_engine.host(), &read, &input, document().style_node_id().value()))
        return StyleRecordID { record };
    // The engine resolves the document style's font, so a document never styled gives it its fonts first.
    m_style_engine.publish_font_faces(document());
    return StyleRecordID { ComputedValuesFFI::rust_intern_document_style(m_style_engine.host(), &read, &input, document().style_node_id().value()) };
}

u64 StyleComputer::style_environment_version_for_sharing() const
{
    return document().style_environment_version() ^ (m_viewport_environment_version << 32);
}

// The FontStyleKeyword discriminants cross the boundary as the mapped keyword code; pin them.
static_assert(to_underlying(FontStyleKeyword::Normal) == 0);
static_assert(to_underlying(FontStyleKeyword::Italic) == 1);
static_assert(to_underlying(FontStyleKeyword::Left) == 2);
static_assert(to_underlying(FontStyleKeyword::Right) == 3);
static_assert(to_underlying(FontStyleKeyword::Oblique) == 4);

}
