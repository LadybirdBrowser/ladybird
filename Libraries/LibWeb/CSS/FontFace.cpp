/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/ByteBuffer.h>
#include <AK/Diagnostics.h>
#include <AK/Mutex.h>
#include <AK/ScopeGuard.h>
#include <LibCore/Promise.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibGfx/Font/FontSupport.h>
#include <LibGfx/Font/Typeface.h>
#include <LibWeb/Bindings/FontFace.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/CSSFontFaceRule.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/FontFace.h>
#include <LibWeb/CSS/FontFaceSet.h>
#include <LibWeb/CSS/FontLoading.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/CalculatedStyleValue.h>
#include <LibWeb/CSS/StyleValues/ComputationContext.h>
#include <LibWeb/CSS/StyleValues/NumberStyleValue.h>
#include <LibWeb/CSS/StyleValues/PercentageStyleValue.h>
#include <LibWeb/CSS/StyleValues/StringStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/CSS/StyleValues/URLStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Platform/Timer.h>
#include <LibWeb/ValueParserRustFFI.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::CSS {

// The sources of a src value a font can load from.
static Vector<FontLoader::Source> loadable_sources_from_style_value(StyleValue const& value)
{
    Vector<FontLoader::Source> sources;
    auto add_source = [&](StyleValue const& source_value) {
        auto const& font_source = *source_value.rust_style_value_data()->font_source._0;
        if (font_source.is_local) {
            sources.append(string_from_style_value(StyleValue::wrap_rust_child(font_source.local_name)));
            return;
        }
        // In order to avoid conflicts with the old WinIE style of @font-face, if there is no format specified,
        // we check to see if the URL ends with .eot. We will not try to load those.
        // This matches the behavior of other engines (Blink, WebKit).
        auto url = url_from_rust_data(font_source.url, font_source.url_type, font_source.url_modifiers);
        if (font_source.has_format ? !font_format_is_supported(css_string_from_rust(&font_source.format)) : Utf16View { url.url() }.ends_with(".eot"sv))
            return;
        sources.append(move(url));
    };

    if (value.is_font_source()) {
        add_source(value);
    } else if (value.is_value_list()) {
        for (auto const& source : value.as_value_list().values())
            add_source(source);
    }
    return sources;
}

static Utf16String serialize_style_value_to_utf16(StyleValue const& value)
{
    return value.to_utf16_string(SerializationMode::Normal);
}

struct FontFaceAttribute {
    DescriptorID descriptor;
    StringView name;
};

// The FontFace attributes, each of which reflects an @font-face descriptor.
static constexpr Array<FontFaceAttribute, FontFaceState::attribute_count> font_face_attributes { {
    { DescriptorID::FontFamily, "family"sv },
    { DescriptorID::FontStyle, "style"sv },
    { DescriptorID::FontWeight, "weight"sv },
    { DescriptorID::FontWidth, "stretch"sv },
    { DescriptorID::UnicodeRange, "unicodeRange"sv },
    { DescriptorID::FontFeatureSettings, "featureSettings"sv },
    { DescriptorID::FontVariationSettings, "variationSettings"sv },
    { DescriptorID::FontDisplay, "display"sv },
    { DescriptorID::AscentOverride, "ascentOverride"sv },
    { DescriptorID::DescentOverride, "descentOverride"sv },
    { DescriptorID::LineGapOverride, "lineGapOverride"sv },
    { DescriptorID::SizeAdjust, "sizeAdjust"sv },
} };

static size_t attribute_index(DescriptorID descriptor)
{
    for (size_t index = 0; index < font_face_attributes.size(); ++index) {
        if (font_face_attributes[index].descriptor == descriptor)
            return index;
    }
    VERIFY_NOT_REACHED();
}

Utf16String const& FontFaceState::descriptor_text(DescriptorID descriptor) const
{
    return m_descriptor_texts[attribute_index(descriptor)];
}

static FontWeightRange compute_weight_range(StyleValue const& value)
{
    if (value.to_keyword() == Keyword::Auto || value.to_keyword() == Keyword::Normal)
        return { 400, 400 };

    auto weight_values = value.as_value_list().values();
    if (weight_values.size() == 1) {
        auto one_weight = static_cast<int>(StyleComputer::compute_font_weight(weight_values[0], {})->as_number().number());
        return { one_weight, one_weight };
    }
    if (weight_values.size() == 2) {
        auto first = static_cast<int>(StyleComputer::compute_font_weight(weight_values[0], {})->as_number().number());
        auto second = static_cast<int>(StyleComputer::compute_font_weight(weight_values[1], {})->as_number().number());
        return { min(first, second), max(first, second) };
    }
    return { 400, 400 };
}

static int compute_slope(StyleValue const& value)
{
    if (value.to_keyword() == Keyword::Auto || value.to_keyword() == Keyword::Normal)
        return 0;

    return StyleComputer::font_slope(StyleComputer::compute_font_style(value));
}

static int compute_one_width(StyleValue const& value)
{
    if (value.to_keyword() == Keyword::Auto || value.to_keyword() == Keyword::Normal)
        return 100;

    // NB: Truncate as a matching key, after keeping the percentage within the range of int.
    auto percentage = StyleComputer::compute_font_width(value)->as_percentage().raw_value();
    return static_cast<int>(clamp(percentage, static_cast<double>(NumericLimits<int>::min()), static_cast<double>(NumericLimits<int>::max())));
}

static int compute_width(StyleValue const& value)
{
    if (!value.is_value_list())
        return compute_one_width(value);
    auto const& width_values = value.as_value_list().values();
    if (width_values.size() == 1)
        return compute_one_width(width_values[0]);
    if (width_values.size() == 2) {
        // FIXME: Match against the whole range. Until then, use the width of a normal face clamped into it.
        auto first = compute_one_width(width_values[0]);
        auto second = compute_one_width(width_values[1]);
        return clamp(100, min(first, second), max(first, second));
    }
    return 100;
}

static Optional<FontWidthRange> compute_width_descriptor(StyleValue const& value)
{
    if (value.to_keyword() == Keyword::Auto)
        return {};
    auto width_of = [](StyleValue const& width) {
        return static_cast<float>(StyleComputer::compute_font_width(width)->as_percentage().raw_value());
    };
    if (!value.is_value_list()) {
        auto width = width_of(value);
        return FontWidthRange { width, width };
    }
    auto const& width_values = value.as_value_list().values();
    if (width_values.size() == 1) {
        auto width = width_of(width_values[0]);
        return FontWidthRange { width, width };
    }
    if (width_values.size() == 2) {
        auto first = width_of(width_values[0]);
        auto second = width_of(width_values[1]);
        return FontWidthRange { min(first, second), max(first, second) };
    }
    return {};
}

static NonnullRefPtr<Core::Promise<NonnullRefPtr<Gfx::Typeface const>>> load_vector_font(ByteBuffer data)
{
    auto promise = Core::Promise<NonnullRefPtr<Gfx::Typeface const>>::construct();

    if (!requires_off_thread_vector_font_preparation(data)) {
        auto result = try_load_vector_font(data);
        if (result.is_error()) {
            promise->reject(result.release_error());
            return promise;
        }

        promise->resolve(result.release_value());
        return promise;
    }

    prepare_vector_font_data_off_thread(move(data), [promise](auto prepared_font_data) {
        if (prepared_font_data.is_error()) {
            promise->reject(prepared_font_data.release_error());
            return;
        }

        auto prepared = prepared_font_data.release_value();
        auto result = Gfx::Typeface::try_load_from_anonymous_buffer(move(prepared));
        if (result.is_error()) {
            promise->reject(result.release_error());
            return;
        }

        promise->resolve(result.release_value());
    });

    return promise;
}

GC_DEFINE_ALLOCATOR(FontFace);

GC::Ref<FontFace> FontFace::create(FontFaceState& state)
{
    return GC::Heap::the().allocate<FontFace>(state);
}

GC::Ref<FontFace> FontFace::create_for_constructor(HTML::EnvironmentSettingsObject& environment, Utf16String family, FontFaceSource source, Bindings::FontFaceDescriptors const& descriptors)
{
    return FontFaceState::create_for_constructor(environment, move(family), move(source), descriptors);
}

FontFace::FontFace(FontFaceState& state)
    : m_state(state)
{
}

void FontFace::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_state);
}

FontFace& FontFaceState::cssom_font_face() const
{
    if (!m_cssom_font_face)
        m_cssom_font_face = FontFace::create(const_cast<FontFaceState&>(*this));
    return *m_cssom_font_face;
}

GC::Ref<GC::HeapVector<NonnullRefPtr<FontFaceState>>> FontFaceState::keep_alive_during_load()
{
    auto root = GC::Heap::the().allocate<GC::HeapVector<NonnullRefPtr<FontFaceState>>>();
    root->elements().append(*this);
    return root;
}

static void resolve_font_face_promise(WebIDL::Promise const& promise, FontFaceState& font_face)
{
    WebIDL::resolve_promise(promise, GC::Ref<Bindings::Wrappable> { font_face.cssom_font_face() });
}

// https://drafts.csswg.org/css-font-loading/#font-face-constructor
GC::Ref<FontFace> FontFaceState::create_for_constructor(HTML::EnvironmentSettingsObject& environment, Utf16String family, FontFaceSource source, Bindings::FontFaceDescriptors const& descriptors)
{
    // 1. Let font face be a fresh FontFace object. Set font face’s status attribute to "unloaded",
    //    Set its internal [[FontStatusPromise]] slot to a fresh pending Promise object.
    // NB: The state's GC edges are only visited through an owner, so create its FontFace before anything that the GC
    //     could collect is stored in the state.
    auto font_face = adopt_ref(*new FontFaceState(GC::Ref { environment }));
    GC::Ref cssom_font_face = font_face->cssom_font_face();
    font_face->m_font_status_promise = WebIDL::create_promise_for(environment);

    //    Parse the family argument, and the members of the descriptors argument,
    //    according to the grammars of the corresponding descriptors of the CSS @font-face rule.
    //    If the source argument is a CSSOMString, parse it according to the grammar of the CSS src descriptor of the @font-face rule.
    //    If any of them fail to parse correctly, reject font face’s [[FontStatusPromise]] with a DOMException named "SyntaxError",
    //    set font face’s corresponding attributes to the empty string, and set font face’s status attribute to "error".
    //    Otherwise, set font face’s corresponding attributes to the serialization of the parsed values.

    Parser::ParsingParams parsing_params {};
    auto try_set_descriptor = [&](DescriptorID descriptor_id, Utf16String const& string) {
        auto result = parse_css_descriptor(parsing_params, AtRuleID::FontFace, DescriptorNameAndID::from_id(descriptor_id), string.utf16_view());
        if (!result) {
            font_face->reject_status_promise(WebIDL::SyntaxError::create(Utf16String::formatted("FontFace constructor: Invalid {}", to_string(descriptor_id))));
            return;
        }
        font_face->apply_descriptor(descriptor_id, *result);
    };
    try_set_descriptor(DescriptorID::FontFamily, family);
    try_set_descriptor(DescriptorID::FontStyle, descriptors.style);
    try_set_descriptor(DescriptorID::FontWeight, descriptors.weight);
    try_set_descriptor(DescriptorID::FontWidth, descriptors.width.value_or(descriptors.stretch));
    try_set_descriptor(DescriptorID::UnicodeRange, descriptors.unicode_range);
    try_set_descriptor(DescriptorID::FontFeatureSettings, descriptors.feature_settings);
    try_set_descriptor(DescriptorID::FontVariationSettings, descriptors.variation_settings);
    try_set_descriptor(DescriptorID::FontDisplay, descriptors.display);
    try_set_descriptor(DescriptorID::AscentOverride, descriptors.ascent_override);
    try_set_descriptor(DescriptorID::DescentOverride, descriptors.descent_override);
    try_set_descriptor(DescriptorID::LineGapOverride, descriptors.line_gap_override);
    try_set_descriptor(DescriptorID::SizeAdjust, descriptors.size_adjust);
    RefPtr<StyleValue const> parsed_source;
    if (auto* source_string = source.get_pointer<Utf16String>()) {
        parsed_source = parse_css_descriptor(parsing_params, AtRuleID::FontFace, DescriptorNameAndID::from_id(DescriptorID::Src), source_string->utf16_view());
        if (!parsed_source) {
            font_face->reject_status_promise(WebIDL::SyntaxError::create(Utf16String::formatted("FontFace constructor: Invalid {}", to_string(DescriptorID::Src))));
        }
    }
    //    Return font face. If font face’s status is "error", terminate this algorithm;
    //    otherwise, complete the rest of these steps asynchronously.
    // FIXME: Do the rest of this asynchronously.
    if (font_face->status() == FontFaceLoadStatus::Error)
        return cssom_font_face;

    // 2. If the source argument was a CSSOMString, set font face’s internal [[Urls]] slot to the string.
    //    If the source argument was a BinaryData, set font face’s internal [[Data]] slot to the passed argument.
    if (source.has<Utf16String>()) {
        font_face->m_urls = loadable_sources_from_style_value(*parsed_source);
    } else {
        // NB: Copying the passed buffer fails only when out of memory.
        font_face->m_binary_data = MUST(move(source.get<ErrorOr<ByteBuffer>>()));
    }

    if (font_face->m_binary_data.is_empty() && font_face->m_urls.is_empty())
        font_face->reject_status_promise(WebIDL::SyntaxError::create("FontFace constructor: Invalid font source"_utf16));

    // 3. If font face’s [[Data]] slot is not null, queue a task to run the following steps synchronously:
    if (font_face->m_binary_data.is_empty())
        return cssom_font_face;

    HTML::queue_global_task(HTML::Task::Source::FontLoading, *font_face->m_environment, GC::create_function(GC::Heap::the(), GC::captures(font_face->keep_alive_during_load()), [](auto& font_root) {
        auto font_face = font_root->elements().first();
        HTML::TemporaryExecutionContext context(*font_face->m_environment, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
        // 1.  Set font face’s status attribute to "loading".
        font_face->m_status = FontFaceLoadStatus::Loading;

        // 2. For each FontFaceSet font face is in:
        for (auto& font_face_set : font_face->m_containing_sets) {
            // 1. If the FontFaceSet’s [[LoadingFonts]] list is empty, switch the FontFaceSet to loading.
            // 2. Append font face to the FontFaceSet’s [[LoadingFonts]] list.
            font_face_set->font_started_loading(*font_face);
        }

        // 3. Asynchronously, attempt to parse the data in it as a font.
        //    When this is completed, successfully or not, queue a task to run the following steps synchronously:
        font_face->m_font_load_promise = load_vector_font(move(font_face->m_binary_data));

        font_face->m_font_load_promise->when_resolved([font_root = GC::make_root(font_face->keep_alive_during_load())](auto const& vector_font) -> ErrorOr<void> {
            auto font = font_root->elements().first();
            HTML::queue_global_task(HTML::Task::Source::FontLoading, *font->m_environment, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *font_root }, vector_font), [](auto& font_root, auto& vector_font) {
                auto font = font_root->elements().first();
                HTML::TemporaryExecutionContext context(*font->m_environment, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
                // 1. If the load was successful, font face now represents the parsed font;
                //    fulfill font face’s [[FontStatusPromise]] with font face, and set its status attribute to "loaded".

                // FIXME: Are we supposed to set the properties of the FontFace based on the loaded vector font?
                font->set_parsed_font(vector_font);
                font->m_status = FontFaceLoadStatus::Loaded;
                if (font->m_font_status_promise)
                    resolve_font_face_promise(*font->m_font_status_promise, *font);

                if (auto font_computer = font->font_computer(); font_computer.has_value())
                    font_computer->register_font_face(*font);

                font->did_finish_loading_in_containing_sets(true);

                font->m_font_load_promise = nullptr;
            }));
            return {};
        });
        font_face->m_font_load_promise->when_rejected([font_root = GC::make_root(font_face->keep_alive_during_load())](auto const& error) {
            auto font = font_root->elements().first();
            HTML::queue_global_task(HTML::Task::Source::FontLoading, *font->m_environment, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *font_root }, Utf16String::formatted("Failed to load font: {}", error)), [](auto& font_root, auto& message) {
                auto font = font_root->elements().first();
                HTML::TemporaryExecutionContext context(*font->m_environment, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
                // 2. Otherwise, reject font face’s [[FontStatusPromise]] with a DOMException named "SyntaxError"
                //    and set font face’s status attribute to "error".
                font->reject_status_promise(WebIDL::SyntaxError::create(message));

                font->did_finish_loading_in_containing_sets(false);

                font->m_font_load_promise = nullptr;
            }));
        });
    }));

    return cssom_font_face;
}

// https://drafts.csswg.org/css-font-loading/#font-face-css-connection
NonnullRefPtr<FontFaceState> FontFaceState::create_css_connected(HTML::EnvironmentSettingsObject& environment, u64 rule_identity, StyleSheetState& sheet)
{
    HTML::TemporaryExecutionContext execution_context { environment };

    auto font_face = adopt_ref(*new FontFaceState(environment));

    font_face->m_css_font_face_rule_identity = rule_identity;
    font_face->m_source_style_sheet = &sheet;
    for (auto const* ancestor = &sheet; ancestor; ancestor = ancestor->parent_style_sheet())
        font_face->m_is_from_injected_style_sheet |= ancestor->is_injected();
    font_face->reparse_connected_css_font_face_rule_descriptors();

    // NB: A change to the rule's src connects a new FontFace, so the sources stay the rule's for this one's lifetime.
    if (auto src_value = font_face->connected_descriptors().descriptor(DescriptorNameAndID::from_id(DescriptorID::Src)))
        font_face->m_urls = loadable_sources_from_style_value(*src_value);

    sheet.set_css_connected_font_face(rule_identity, font_face);

    return font_face;
}

void FontFaceState::reparse_connected_css_font_face_rule_descriptors()
{
    auto descriptors = connected_descriptors();
    for (auto const& attribute : font_face_attributes) {
        auto id = attribute.descriptor;
        if (auto specified = descriptors.descriptor(DescriptorNameAndID::from_id(id))) {
            apply_descriptor(id, *specified);
            continue;
        }
        apply_descriptor(id, *descriptor_initial_value(AtRuleID::FontFace, id));

        // AD-HOC: Font matching uses the descriptor's initial value, but FontFace exposes its dictionary default.
        // https://github.com/w3c/csswg-drafts/issues/11561
        if (first_is_one_of(id, DescriptorID::FontStyle, DescriptorID::FontWeight, DescriptorID::FontWidth))
            m_descriptor_texts[attribute_index(id)] = "normal"_utf16;
    }
}

// A face belongs to the agent that made it, so an agent only finds its own.
static HashMap<u64, FontFaceState*>& font_faces_by_id()
{
    using FontFaces = HashMap<u64, FontFaceState*>;
    // NB: Free what this thread kept when it exits.
#ifdef AK_COMPILER_CLANG
    AK_IGNORE_DIAGNOSTIC("-Wexit-time-destructors", static thread_local FontFaces font_faces)
#else
    static thread_local FontFaces font_faces;
#endif
    return font_faces;
}

static Atomic<u64, AK::MemoryOrder::memory_order_relaxed> s_next_font_face_id { 1 };

FontFaceState::FontFaceState(GC::Ref<HTML::EnvironmentSettingsObject> environment)
    : m_id(s_next_font_face_id.fetch_add(1))
    , m_environment(environment)
    , m_status(FontFaceLoadStatus::Unloaded)
{
    font_faces_by_id().set(m_id, this);
    // NB: A cascade names its pending faces by number, and resolves them through this.
    Gfx::set_pending_face_resolver([](u64 id) -> Optional<Gfx::PendingFontState> {
        if (auto face = with_id(id))
            return face->resolve_for_rendering();
        return {};
    });
}

FontFaceState::~FontFaceState()
{
    font_faces_by_id().remove(m_id);
}

RefPtr<FontFaceState> FontFaceState::with_id(u64 id)
{
    return font_faces_by_id().get(id).value_or(nullptr);
}

bool FontFaceState::should_be_registered_with_font_computer() const
{
    return is_css_connected() || has_urls() || status() == FontFaceLoadStatus::Loaded;
}

void FontFaceState::visit_edges(GC::Cell::Visitor& visitor)
{
    if (m_visiting_edges)
        return;
    m_visiting_edges = true;
    ScopeGuard finish_visiting = [&] { m_visiting_edges = false; };

    visitor.visit(m_cssom_font_face.ptr());
    visitor.visit(m_load_error);
    visitor.visit(m_environment);
    visitor.visit(m_font_status_promise);
    visitor.visit(m_source_style_sheet);
    visitor.visit(m_font_loader);
    visitor.visit(m_font_download_timer);
    for (auto const& font_face_set : m_containing_sets)
        visitor.visit(font_face_set);
}

GC::Ref<WebIDL::Promise> FontFaceState::loaded() const
{
    if (!m_font_status_promise) {
        HTML::TemporaryExecutionContext context { *m_environment, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        m_font_status_promise = WebIDL::create_promise_for(*m_environment);
        if (m_status == FontFaceLoadStatus::Loaded)
            resolve_font_face_promise(*m_font_status_promise, const_cast<FontFaceState&>(*this));
        else if (m_status == FontFaceLoadStatus::Error) {
            VERIFY(m_load_error);
            WebIDL::reject_promise_with_exception(*m_font_status_promise, GC::Ref { *m_load_error });
            WebIDL::mark_promise_as_handled(*m_font_status_promise);
        }
    }
    return *m_font_status_promise;
}

void FontFaceState::reject_status_promise(WebIDL::Exception reason)
{
    if (m_status != FontFaceLoadStatus::Error) {
        if (m_font_status_promise) {
            WebIDL::reject_promise_with_exception(*m_font_status_promise, move(reason));
            WebIDL::mark_promise_as_handled(*m_font_status_promise);
        } else {
            m_load_error = reason.get<GC::Ref<WebIDL::DOMException>>();
        }
        m_status = FontFaceLoadStatus::Error;
    }
}

Optional<FontComputer&> FontFaceState::font_computer() const
{
    for (auto& font_face_set : m_containing_sets) {
        if (auto font_computer = font_computer_for_font_source(font_face_set->relevant_settings_object()); font_computer.has_value())
            return font_computer;
    }
    return {};
}

// NB: Switching a FontFaceSet to loaded can run script that adds the font face to or deletes it from sets. Callers
//     skip the sets it was deleted from.
GC::RootVector<GC::Ref<FontFaceSet>> FontFaceState::containing_sets() const
{
    GC::RootVector<GC::Ref<FontFaceSet>> sets;
    for (auto& font_face_set : m_containing_sets)
        sets.append(font_face_set);
    return sets;
}

ComputationContext FontFaceState::computation_context() const
{
    if (m_css_font_face_rule_identity.has_value()) {
        if (auto document = m_source_style_sheet->owning_document())
            return ComputationContext { .length_resolution_context = Length::ResolutionContext::for_document(*document) };
    }
    if (auto document = m_environment->responsible_document())
        return ComputationContext { .length_resolution_context = Length::ResolutionContext::for_document(*document) };
    auto const& initial_font = FontComputer::initial_font();
    auto const& pixel_metrics = initial_font.pixel_metrics();
    Length::FontMetrics font_metrics { initial_font.pixel_size(), pixel_metrics, normal_line_height(pixel_metrics) };
    return ComputationContext {
        .length_resolution_context = {
            .viewport_rect = {},
            .font_metrics = font_metrics,
            .root_font_metrics = font_metrics,
        },
    };
}

void FontFaceState::disconnect_from_css_rule()
{
    if (!m_css_font_face_rule_identity.has_value())
        return;
    if (auto document = m_source_style_sheet->owning_document())
        document->fonts()->remove_css_connected_font(*this);
    m_source_style_sheet->remove_css_connected_font_face(*m_css_font_face_rule_identity);
    m_css_font_face_rule_identity.clear();
    m_source_style_sheet = nullptr;
}

RustDescriptorBlock FontFaceState::connected_descriptors() const
{
    VERIFY(m_css_font_face_rule_identity.has_value());
    return RustDescriptorBlock { Parser::ValueParserFFI::rust_rule_list_descriptor_snapshot(m_source_style_sheet->native_rules().handle(), *m_css_font_face_rule_identity) };
}

CSSFontFaceRule& FontFaceState::cssom_rule() const
{
    VERIFY(m_css_font_face_rule_identity.has_value());
    auto* rule = m_source_style_sheet->rules().rule_for_identity(*m_css_font_face_rule_identity);
    VERIFY(rule);
    return as<CSSFontFaceRule>(*rule);
}

// https://drafts.csswg.org/css-fonts-4/#font-display-timeline
Gfx::PendingFontState FontFaceState::resolve_for_rendering()
{
    if (m_font_display_failed || m_status == FontFaceLoadStatus::Error)
        return Gfx::PendingFontState::Failed;
    if (m_status == FontFaceLoadStatus::Loaded)
        return Gfx::PendingFontState::Visible;

    // https://drafts.csswg.org/css-font-loading/#font-face-load
    // When this happens, they must act as if they had called the corresponding FontFace’s load() method described here.
    load_for_style();

    // At the moment the user agent first attempts to use a given downloaded font face on a page,
    // the font face's font download timer is started.
    // NB: A local face that loading resolved synchronously has nothing to download, so no timer runs for it.
    if (!m_font_download_timer_start.has_value() && !m_font_download_completed) {
        m_font_download_timer_start = MonotonicTime::now();
        if (m_font_display == FontDisplay::Swap)
            m_font_display_period = FontDisplayPeriod::Swap;
        update_font_display_period();
    }

    if (m_font_loader)
        m_font_loader->did_request_for_rendering();
    switch (m_font_display_period) {
    case FontDisplayPeriod::Block:
        // During this period, if the font face is not loaded, any element attempting to use it must instead
        // render with an invisible fallback font face.
        return Gfx::PendingFontState::Invisible;
    case FontDisplayPeriod::Swap:
        // During this period, if the font face is not loaded, any element attempting to use it must instead
        // render with a fallback font face.
        return Gfx::PendingFontState::Visible;
    case FontDisplayPeriod::Failure:
        return Gfx::PendingFontState::Failed;
    }
    VERIFY_NOT_REACHED();
}

void FontFaceState::invalidate_font_display()
{
    if (auto font_computer = this->font_computer(); font_computer.has_value())
        font_computer->did_load_font(m_family);
}

namespace {

struct FontDisplayDeadlines {
    i64 block_period { 0 };
    Optional<i64> failure_period_start;
};

// INTEROP: Use WebKit's timeouts: 3 seconds for auto/block, 100 milliseconds for fallback/optional,
//          and a further 3 seconds of swapping for fallback. Blink also uses no block period for swap.
FontDisplayDeadlines font_display_deadlines(FontDisplay font_display)
{
    switch (font_display) {
    case FontDisplay::Auto:
    case FontDisplay::Block:
        return { .block_period = 3000, .failure_period_start = {} };
    case FontDisplay::Swap:
        return {};
    case FontDisplay::Fallback:
        return { .block_period = 100, .failure_period_start = 3100 };
    case FontDisplay::Optional:
        return { .block_period = 100, .failure_period_start = 100 };
    }
    VERIFY_NOT_REACHED();
}

}

// https://drafts.csswg.org/css-fonts-4/#font-display-timeline
// NB: What resolve_for_rendering() would answer, without any of what it does to get there: no fetch, no download timer,
//     no load-event delayer. A frozen cascade records this so that a layout pass can pick the right fallback for a face
//     still on its timeline without entering the document.
Gfx::PendingFontState FontFaceState::rendering_state_without_requesting() const
{
    if (m_font_display_failed || m_status == FontFaceLoadStatus::Error)
        return Gfx::PendingFontState::Failed;
    if (m_status == FontFaceLoadStatus::Loaded)
        return Gfx::PendingFontState::Visible;

    if (m_font_download_timer_start.has_value() || m_font_download_completed) {
        // NB: The timeline is already running, and the download timer keeps the period current.
        switch (m_font_display_period) {
        case FontDisplayPeriod::Block:
            return Gfx::PendingFontState::Invisible;
        case FontDisplayPeriod::Swap:
            return Gfx::PendingFontState::Visible;
        case FontDisplayPeriod::Failure:
            return Gfx::PendingFontState::Failed;
        }
        VERIFY_NOT_REACHED();
    }

    // NB: The timer has not started. Answer with the period the first use would put this face in.
    auto deadlines = font_display_deadlines(m_font_display);
    auto elapsed = static_cast<i64>(m_font_display_time_for_testing.value_or(0));
    if (deadlines.failure_period_start.has_value() && elapsed >= *deadlines.failure_period_start)
        return Gfx::PendingFontState::Failed;
    if (elapsed < deadlines.block_period)
        return Gfx::PendingFontState::Invisible;
    return Gfx::PendingFontState::Visible;
}

// https://drafts.csswg.org/css-fonts-4/#font-display-desc
void FontFaceState::update_font_display_period()
{
    if (m_font_download_timer)
        m_font_download_timer->stop();
    if (!m_font_download_timer_start.has_value() || m_font_download_completed || m_status == FontFaceLoadStatus::Loaded || m_status == FontFaceLoadStatus::Error)
        return;

    auto [block_period, failure_period_start] = font_display_deadlines(m_font_display);

    auto elapsed = font_download_elapsed_time();
    auto previous_period = m_font_display_period;
    Optional<i64> next_deadline;
    if (m_font_display_failed || (failure_period_start.has_value() && elapsed >= *failure_period_start)) {
        // If the font face is not yet loaded when this period starts, it's marked as a failed load,
        // causing normal font fallback.
        // NB: This failure only affects rendering. The Font Loading API can still finish loading the font.
        m_font_display_period = FontDisplayPeriod::Failure;
        m_font_display_failed = true;
        m_rendering_typeface->set(nullptr);
    } else if (elapsed < block_period) {
        m_font_display_period = FontDisplayPeriod::Block;
        next_deadline = block_period;
    } else {
        m_font_display_period = FontDisplayPeriod::Swap;
        next_deadline = failure_period_start;
    }

    if (previous_period != m_font_display_period)
        invalidate_font_display();
    if (!next_deadline.has_value() || m_font_display_time_for_testing.has_value())
        return;
    if (!m_font_download_timer) {
        m_font_download_timer = Platform::Timer::create_single_shot(GC::Heap::the(), AK::Duration::from_milliseconds(0), GC::create_function(GC::Heap::the(), GC::captures(keep_alive_during_load()), [](auto& font_root) {
            font_root->elements().first()->update_font_display_period();
        }));
    }
    m_font_download_timer->start(AK::Duration::from_milliseconds(static_cast<int>(*next_deadline - elapsed)));
}

i64 FontFaceState::font_download_elapsed_time() const
{
    VERIFY(m_font_download_timer_start.has_value());
    return m_font_display_time_for_testing.has_value()
        ? static_cast<i64>(*m_font_display_time_for_testing)
        : (MonotonicTime::now() - *m_font_download_timer_start).to_milliseconds();
}

bool FontFaceState::has_pending_rendering() const
{
    return m_font_download_timer_start.has_value()
        && !m_font_download_completed
        && m_status == FontFaceLoadStatus::Loading
        && !m_font_display_failed;
}

bool FontFaceState::is_pending_rendering_from_cache() const
{
    // OPTIMIZATION: Once RequestServer is checking the cache, wait for its result and local font decoding.
    //               Cache misses release the wait before network activity. Bound the wait for requests that
    //               have not reached RequestServer, including pending service worker responses.
    return has_pending_rendering() && m_font_loader && m_font_loader->may_finish_from_cache()
        && (m_font_loader->has_started_request() || m_font_loader->has_received_font_data() || font_download_elapsed_time() < 100);
}

void FontFaceState::set_font_display_time_for_testing(u32 milliseconds)
{
    m_font_display_time_for_testing = milliseconds;
    // NB: Before its timer starts, the period the face's snapshot records is the one this time puts it in.
    if (!m_font_download_timer_start.has_value())
        invalidate_font_display();
    update_font_display_period();
}

void FontFaceState::set_parsed_font(RefPtr<Gfx::Typeface const> typeface)
{
    m_parsed_font = move(typeface);
    m_rendering_typeface->set(m_font_display_failed ? nullptr : m_parsed_font);
}

// https://drafts.csswg.org/css-font-loading/#fontface-interface
WebIDL::ExceptionOr<void> FontFaceState::set_descriptor(DescriptorID descriptor, Utf16View string)
{
    // On setting, parse the string according to the grammar for the corresponding @font-face descriptor.
    // If it does not match the grammar, throw a SyntaxError; otherwise, set the attribute to the serialization of the
    // parsed value.
    auto value = parse_css_descriptor(Parser::ParsingParams(), AtRuleID::FontFace, DescriptorNameAndID::from_id(descriptor), string);
    if (!value)
        return WebIDL::SyntaxError::create(Utf16String::formatted("FontFace.{} setter: Invalid descriptor value", font_face_attributes[attribute_index(descriptor)].name));

    if (m_css_font_face_rule_identity.has_value()) {
        auto& rule = cssom_rule();
        flush_deferred_style_change_events_for_rule(rule);
        RustDescriptorBlock { Parser::ValueParserFFI::rust_descriptor_block_retain(rule.native_rule().payload().descriptors) }.set(DescriptorNameAndID::from_id(descriptor), *value);
        rule.handle_descriptor_change(descriptor == DescriptorID::Src, first_is_one_of(descriptor, DescriptorID::FontFamily, DescriptorID::FontStyle, DescriptorID::FontWeight, DescriptorID::FontWidth));
    }

    auto registered_font_computer = [&] -> Optional<FontComputer&> {
        if (!should_be_registered_with_font_computer())
            return {};
        return font_computer();
    };

    // The family, style, weight and width are the key the font computer files the face under.
    bool changes_matching_key = first_is_one_of(descriptor, DescriptorID::FontFamily, DescriptorID::FontStyle, DescriptorID::FontWeight, DescriptorID::FontWidth);
    if (changes_matching_key) {
        if (auto font_computer = registered_font_computer(); font_computer.has_value())
            font_computer->unregister_font_face(*this);
    }

    apply_descriptor(descriptor, *value);

    if (auto font_computer = registered_font_computer(); font_computer.has_value()) {
        if (changes_matching_key)
            font_computer->register_font_face(*this);
        else if (first_is_one_of(descriptor, DescriptorID::UnicodeRange, DescriptorID::SizeAdjust, DescriptorID::AscentOverride, DescriptorID::DescentOverride, DescriptorID::LineGapOverride, DescriptorID::FontFeatureSettings, DescriptorID::FontVariationSettings))
            font_computer->did_load_font(m_family);
    }
    return {};
}

void FontFaceState::apply_descriptor(DescriptorID descriptor, StyleValue const& value)
{
    auto& text = m_descriptor_texts[attribute_index(descriptor)];
    auto absolutized = [&] -> NonnullRefPtr<StyleValue const> {
        auto context = computation_context();
        auto absolutized_value = value.absolutized(context);
        text = serialize_style_value_to_utf16(*absolutized_value);
        return absolutized_value;
    };

    switch (descriptor) {
    case DescriptorID::FontFamily:
        m_family = string_from_style_value(value);
        text = m_family.to_utf16_string();
        break;
    case DescriptorID::FontStyle:
        m_cached_slope = compute_slope(*absolutized());
        break;
    case DescriptorID::FontWeight:
        m_cached_weight_range = compute_weight_range(*absolutized());
        m_weight_descriptor_is_auto = value.to_keyword() == Keyword::Auto;
        break;
    case DescriptorID::FontWidth:
        m_cached_width = compute_width(*absolutized());
        m_width_descriptor = compute_width_descriptor(*absolutized());
        break;
    case DescriptorID::UnicodeRange: {
        text = serialize_style_value_to_utf16(value);
        auto const& ranges = value.as_value_list().values();
        m_unicode_ranges.clear_with_capacity();
        m_unicode_ranges.ensure_capacity(ranges.size());
        for (auto const& range : ranges) {
            auto const& data = range->rust_style_value_data()->unicode_range;
            m_unicode_ranges.unchecked_append(Gfx::UnicodeRange(data.min_code_point, data.max_code_point));
        }
        break;
    }
    case DescriptorID::SizeAdjust: {
        auto computed_value = absolutized();
        m_size_adjust = computed_value->is_percentage()
            ? computed_value->as_percentage().percentage().as_fraction()
            : computed_value->as_calculated().resolve_percentage({}).value().as_fraction();
        break;
    }
    case DescriptorID::AscentOverride:
    case DescriptorID::DescentOverride:
    case DescriptorID::LineGapOverride: {
        auto computed_value = absolutized();
        Optional<float> fraction;
        if (computed_value->is_percentage())
            fraction = computed_value->as_percentage().percentage().as_fraction();
        else if (computed_value->is_calculated())
            fraction = computed_value->as_calculated().resolve_percentage({}).value().as_fraction();
        // AD-HOC: A calc() that resolves to infinity would clamp to the largest value, but a metric that large has no
        //         use, so an infinite or NaN override counts as normal.
        if (fraction.has_value() && !isfinite(*fraction))
            fraction = {};
        auto& override = descriptor == DescriptorID::AscentOverride ? m_metrics_overrides.ascent
            : descriptor == DescriptorID::DescentOverride           ? m_metrics_overrides.descent
                                                                    : m_metrics_overrides.line_gap;
        override = fraction;
        break;
    }
    case DescriptorID::FontFeatureSettings:
        text = serialize_style_value_to_utf16(value);
        m_feature_settings.clear();
        Parser::ValueParserFFI::rust_font_feature_settings(value.absolutized(computation_context())->rust_style_value_data(), &m_feature_settings, [](void* features, u32 tag, u32 setting) {
            auto four_cc = Gfx::FourCC::from_u32(tag);
            auto& feature_list = *static_cast<Gfx::ShapeFeatures*>(features);
            // https://drafts.csswg.org/css-fonts-4/#font-feature-settings-prop
            // If the same feature tag appears more than once, the value associated with the last appearance supersedes
            // any previous value for that axis.
            feature_list.remove_all_matching([&](auto const& feature) { return memcmp(feature.tag, four_cc.cc, 4) == 0; });
            feature_list.append({ { four_cc.cc[0], four_cc.cc[1], four_cc.cc[2], four_cc.cc[3] }, setting });
        });
        break;
    case DescriptorID::FontVariationSettings:
        text = serialize_style_value_to_utf16(value);
        m_variation_settings = {};
        Parser::ValueParserFFI::rust_font_variation_axes(value.absolutized(computation_context())->rust_style_value_data(), &m_variation_settings, [](void* variations, u32 tag, double axis_value) {
            static_cast<Gfx::FontVariationSettings*>(variations)->axes.set(Gfx::FourCC::from_u32(tag), axis_value);
        });
        break;
    case DescriptorID::FontDisplay:
        text = serialize_style_value_to_utf16(value);
        m_font_display = keyword_to_font_display(value.to_keyword()).value_or(FontDisplay::Auto);
        update_font_display_period();
        break;
    default:
        text = serialize_style_value_to_utf16(value);
        break;
    }
}

// https://drafts.csswg.org/css-font-loading/#dom-fontface-load
GC::Ref<WebIDL::Promise> FontFaceState::load()
{
    load_for_style();
    return loaded();
}

void FontFaceState::load_for_style()
{
    // OPTIMIZATION: Styling can initiate the load without exposing a FontFace or its promise.
    //               load() materializes the promise when this algorithm is invoked from JavaScript.
    //  1. Let font face be the FontFace object on which this method was called.
    auto& font_face = *this;

    // 2. If font face’s [[Urls]] slot is null, or its status attribute is anything other than "unloaded",
    //    return font face’s [[FontStatusPromise]] and abort these steps.
    if (font_face.m_urls.is_empty() || font_face.m_status != FontFaceLoadStatus::Unloaded)
        return;

    // 3. Otherwise, set font face’s status attribute to "loading", return font face’s [[FontStatusPromise]],
    //    and continue executing the rest of this algorithm asynchronously.
    m_status = FontFaceLoadStatus::Loading;

    // AD-HOC: Switch the containing FontFaceSets to "loading" for URL-backed fonts too, mirroring the step the
    //         constructor performs for BufferSource-backed fonts.
    // Spec issue: https://github.com/w3c/csswg-drafts/issues/13235
    {
        HTML::TemporaryExecutionContext context(*m_environment, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
        for (auto& font_face_set : m_containing_sets)
            font_face_set->font_started_loading(*this);
    }

    // AD-HOC: The remaining steps run on the current task rather than truly async. So the fetch is observably in flight
    //         by the time load() returns. Style computation depends on that: When computing a style wants a font
    //         loaded, the in-flight fetch must engage the document-load-event delayer within the same task. Only the
    //         fetch kickoff happens sync; the load operation itself, and the completion steps below, remain async.
    // 4. Using the value of font face’s [[Urls]] slot, attempt to load a font as defined in [CSS-FONTS-3],
    //     as if it was the value of a @font-face rule’s src descriptor.

    // 5. When the load operation completes, successfully or not, queue a task to run the following steps synchronously:
    auto on_load = GC::create_function(GC::Heap::the(), GC::captures(keep_alive_during_load()), [](auto& font_root, RefPtr<Gfx::Typeface const> maybe_typeface) {
        auto& font = *font_root->elements().first();
        // NB: A resident typeface is available to synchronous layout immediately. Keep the
        //     observable load status, promise settlement, and FontFaceSet notifications in
        //     the queued font-loading task.
        font.update_font_display_period();
        font.m_font_download_completed = true;
        if (font.m_font_download_timer)
            font.m_font_download_timer->stop();
        font.set_parsed_font(maybe_typeface);
        // NB: The typeface is usable from here on, one task before the font-loading task below announces it, so the
        //     selections that met the face pending are stale now rather than then.
        if (maybe_typeface && font.should_be_registered_with_font_computer()) {
            if (auto font_computer = font.font_computer(); font_computer.has_value())
                font_computer->did_load_font(font.matching_key());
        }
        HTML::queue_global_task(HTML::Task::Source::FontLoading, *font.m_environment, GC::create_function(GC::Heap::the(), GC::captures(font_root, maybe_typeface), [](auto& font_root, auto& maybe_typeface) {
            font_root->elements().first()->did_load(maybe_typeface);
        }));
    });

    if (auto font_computer = font_computer_for_font_source(*m_environment); font_computer.has_value()) {
        if (auto loader = font_computer->load_font_face(m_urls, m_source_style_sheet, move(on_load))) {
            m_font_loader = loader;
            loader->start_loading_next_source();
        }
    }
}

void FontFaceState::did_load(RefPtr<Gfx::Typeface const> maybe_typeface)
{
    HTML::TemporaryExecutionContext context(*m_environment, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
    // 1. If the attempt to load fails, reject font face’s [[FontStatusPromise]] with a DOMException whose name
    //    is "NetworkError" and set font face’s status attribute to "error".
    if (!maybe_typeface) {
        // NB: reject_status_promise() also marks the promise as handled: A font that fails to load must not
        //     surface an unhandled rejection on a page that never looks at the FontFace API.
        reject_status_promise(WebIDL::NetworkError::create("Failed to load font"_utf16));
        invalidate_font_display();

        did_finish_loading_in_containing_sets(false);
    }

    // 2. Otherwise, font face now represents the loaded font; fulfill font face’s [[FontStatusPromise]] with font face
    //    and set font face’s status attribute to "loaded".
    else {
        set_parsed_font(maybe_typeface);
        m_status = FontFaceLoadStatus::Loaded;
        if (m_font_status_promise)
            resolve_font_face_promise(*m_font_status_promise, *this);

        if (auto font_computer = this->font_computer(); font_computer.has_value())
            font_computer->register_font_face(*this);

        did_finish_loading_in_containing_sets(true);
    }

    m_font_loader = nullptr;
}

void FontFaceState::did_finish_loading_in_containing_sets(bool succeeded)
{
    // For each FontFaceSet font face is in:
    for (auto& font_face_set : containing_sets()) {
        if (!m_containing_sets.contains(font_face_set))
            continue;

        // 1. Add font face to the FontFaceSet’s [[LoadedFonts]] list, or to its [[FailedFonts]] list.
        // 2. Remove font face from the FontFaceSet’s [[LoadingFonts]] list. If font was the last item in that list
        //    (and so the list is now empty), switch the FontFaceSet to loaded.
        font_face_set->font_finished_loading(*this, succeeded);
    }
}

void FontFaceState::add_to_set(FontFaceSet& set)
{
    m_containing_sets.set(set);
}

void FontFaceState::remove_from_set(FontFaceSet& set)
{
    m_containing_sets.remove(set);
}

template<typename Name>
static bool font_format_is_supported_impl(Name const& name)
{
    // https://drafts.csswg.org/css-fonts-4/#font-format-definitions
    if (name.equals_ignoring_ascii_case("collection"sv))
        return Gfx::font_format_is_supported(Gfx::FontFormat::TrueTypeCollection);
    if (name.equals_ignoring_ascii_case("embedded-opentype"sv))
        return Gfx::font_format_is_supported(Gfx::FontFormat::EmbeddedOpenType);
    if (name.equals_ignoring_ascii_case("opentype"sv))
        return Gfx::font_format_is_supported(Gfx::FontFormat::OpenType);
    if (name.equals_ignoring_ascii_case("svg"sv))
        return Gfx::font_format_is_supported(Gfx::FontFormat::SVG);
    if (name.equals_ignoring_ascii_case("truetype"sv))
        return Gfx::font_format_is_supported(Gfx::FontFormat::TrueType);
    if (name.equals_ignoring_ascii_case("woff"sv))
        return Gfx::font_format_is_supported(Gfx::FontFormat::WOFF);
    if (name.equals_ignoring_ascii_case("woff2"sv))
        return Gfx::font_format_is_supported(Gfx::FontFormat::WOFF2);
    return false;
}

bool font_format_is_supported(Utf16View name)
{
    return font_format_is_supported_impl(name);
}

}

// NB: The exports for the Rust bindings of FontFace, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/css/font_face.rs.
namespace Web::CSS {

enum class FontFaceDescriptor : u8 {
    Family,
    Style,
    Weight,
    Stretch,
    UnicodeRange,
    FeatureSettings,
    VariationSettings,
    Display,
    AscentOverride,
    DescentOverride,
    LineGapOverride,
    SizeAdjust,
};

enum class FontFacePromise : u8 {
    Load,
    Loaded,
};

extern "C" {
FlatPtr web_css_font_face_descriptor(FontFace& font_face, FontFaceDescriptor);
bool web_css_font_face_set_descriptor(DOM::RustFFI::HookException*, FontFace& font_face, FontFaceDescriptor, FlatPtr value);
u8 web_css_font_face_status(FontFace& font_face);
WebIDL::Promise* web_css_font_face_promise(FontFace& font_face, FontFacePromise);
}

static FontFaceState& state_of(FontFace& font_face)
{
    return font_face.state();
}

static DescriptorID descriptor_id(FontFaceDescriptor descriptor)
{
    switch (descriptor) {
    case FontFaceDescriptor::Family:
        return DescriptorID::FontFamily;
    case FontFaceDescriptor::Style:
        return DescriptorID::FontStyle;
    case FontFaceDescriptor::Weight:
        return DescriptorID::FontWeight;
    case FontFaceDescriptor::Stretch:
        return DescriptorID::FontWidth;
    case FontFaceDescriptor::UnicodeRange:
        return DescriptorID::UnicodeRange;
    case FontFaceDescriptor::FeatureSettings:
        return DescriptorID::FontFeatureSettings;
    case FontFaceDescriptor::VariationSettings:
        return DescriptorID::FontVariationSettings;
    case FontFaceDescriptor::Display:
        return DescriptorID::FontDisplay;
    case FontFaceDescriptor::AscentOverride:
        return DescriptorID::AscentOverride;
    case FontFaceDescriptor::DescentOverride:
        return DescriptorID::DescentOverride;
    case FontFaceDescriptor::LineGapOverride:
        return DescriptorID::LineGapOverride;
    case FontFaceDescriptor::SizeAdjust:
        return DescriptorID::SizeAdjust;
    }
    VERIFY_NOT_REACHED();
}

FlatPtr web_css_font_face_descriptor(FontFace& font_face, FontFaceDescriptor descriptor)
{
    return Utf16String { state_of(font_face).descriptor_text(descriptor_id(descriptor)) }.into_raw();
}

bool web_css_font_face_set_descriptor(DOM::RustFFI::HookException* exception, FontFace& font_face, FontFaceDescriptor descriptor, FlatPtr value)
{
    auto string = Utf16String::from_raw(value);
    auto result = state_of(font_face).set_descriptor(descriptor_id(descriptor), string);
    return DOM::completed_normally(*exception, result);
}

u8 web_css_font_face_status(FontFace& font_face)
{
    switch (state_of(font_face).status()) {
    case FontFaceLoadStatus::Unloaded:
        return 0;
    case FontFaceLoadStatus::Loading:
        return 1;
    case FontFaceLoadStatus::Loaded:
        return 2;
    case FontFaceLoadStatus::Error:
        return 3;
    }
    VERIFY_NOT_REACHED();
}

WebIDL::Promise* web_css_font_face_promise(FontFace& font_face, FontFacePromise promise)
{
    auto& state = state_of(font_face);
    switch (promise) {
    case FontFacePromise::Load:
        return state.load().ptr();
    case FontFacePromise::Loaded:
        return state.loaded().ptr();
    }
    VERIFY_NOT_REACHED();
}

}
