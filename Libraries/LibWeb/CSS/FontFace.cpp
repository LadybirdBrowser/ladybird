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
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibGfx/Font/FontSupport.h>
#include <LibGfx/Font/Typeface.h>
#include <LibWeb/CSS/CSSFontFaceRule.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/FontFace.h>
#include <LibWeb/CSS/FontFaceSet.h>
#include <LibWeb/CSS/FontFaceState.h>
#include <LibWeb/CSS/FontLoading.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/CalculatedStyleValue.h>
#include <LibWeb/CSS/StyleValues/ComputationContext.h>
#include <LibWeb/CSS/StyleValues/NumberStyleValue.h>
#include <LibWeb/CSS/StyleValues/PercentageStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/CSS/StyleValues/URLStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Platform/Timer.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

extern "C" {

// Defined in Bindings/Rust/src/css/exports.rs.
void* web_font_face_create(void* state);
void* web_font_face_state(void* font_face);
void web_font_face_load(void* state);
void web_font_face_did_load_urls(void* state, bool succeeded);
void web_font_face_did_load_data(void* state, FlatPtr error_message);

// Declared in Bindings/Rust/src/css/font_face.rs.
void* web_css_font_face_create_state(void* environment);
void web_css_font_face_ref(void* state);
void web_css_font_face_unref(void* state);
void web_css_font_face_visit_edges(void* state, void* visitor);
void* web_css_font_face_cssom_font_face(void* state);
void* web_css_font_face_existing_cssom_font_face(void* state);
void* web_css_font_face_relevant_settings_object(void* state);
bool web_css_font_face_is_css_connected(void* state);
bool web_css_font_face_is_from_injected_style_sheet(void* state);
bool web_css_font_face_css_rule_identity(void* state, u64* identity);
u8 web_css_font_face_status(void* state);
void web_css_font_face_set_status(void* state, u8 status);
FlatPtr web_css_font_face_family_name(void* state);
bool web_css_font_face_unicode_ranges_include_any_of(void* state, FlatPtr text);
FlatPtr web_css_font_face_descriptor(void* state, u8 descriptor);
void web_css_font_face_set_descriptor(void* state, u8 descriptor, void const* value);
void web_css_font_face_apply_descriptor(void* state, u8 descriptor, void const* value);
bool web_css_font_face_has_urls(void* state);
void web_css_font_face_set_urls(void* state, void const* src);
void web_css_font_face_load_urls(void* state);
void web_css_font_face_did_finish_loading_urls(void* state);
void web_css_font_face_load_data(void* state, ReadonlyBytes data);
void web_css_font_face_register_with_font_computer(void* state);
void web_css_font_face_invalidate_font_display(void* state);
void web_css_font_face_for_each_containing_set(void* state, void* context, void (*callback)(void*, void*));
void web_css_font_face_did_join_set(void* state, void* set);
void web_css_font_face_did_leave_set(void* state, void* set);
}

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

// The descriptors that the attributes of a FontFace reflect, in the order of FontFaceDescriptor in
// Bindings/Rust/src/css/font_face.rs.
static constexpr Array<DescriptorID, FontFaceState::attribute_count> font_face_attributes { {
    DescriptorID::FontFamily,
    DescriptorID::FontStyle,
    DescriptorID::FontWeight,
    DescriptorID::FontWidth,
    DescriptorID::UnicodeRange,
    DescriptorID::FontFeatureSettings,
    DescriptorID::FontVariationSettings,
    DescriptorID::FontDisplay,
    DescriptorID::AscentOverride,
    DescriptorID::DescentOverride,
    DescriptorID::LineGapOverride,
    DescriptorID::SizeAdjust,
} };

static size_t attribute_index(DescriptorID descriptor)
{
    for (size_t index = 0; index < font_face_attributes.size(); ++index) {
        if (font_face_attributes[index] == descriptor)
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

static void load_vector_font(ByteBuffer data, Function<void(ErrorOr<NonnullRefPtr<Gfx::Typeface const>>)> on_complete)
{
    if (!requires_off_thread_vector_font_preparation(data)) {
        on_complete(try_load_vector_font(data));
        return;
    }

    prepare_vector_font_data_off_thread(move(data), [on_complete = move(on_complete)](auto prepared_font_data) {
        if (prepared_font_data.is_error()) {
            on_complete(prepared_font_data.release_error());
            return;
        }
        on_complete(Gfx::Typeface::try_load_from_anonymous_buffer(prepared_font_data.release_value()));
    });
}

GC::Ref<FontFace> FontFace::create(FontFaceState& state)
{
    return *static_cast<FontFace*>(web_font_face_create(&state));
}

FontFaceState& FontFace::state() const
{
    return *static_cast<FontFaceState*>(web_font_face_state(const_cast<FontFace*>(this)));
}

FontFace& FontFaceState::cssom_font_face() const
{
    if (!m_cssom_font_face)
        m_cssom_font_face = FontFace::create(const_cast<FontFaceState&>(*this));
    return *m_cssom_font_face;
}

GC::Ref<FontFaceState::Handle> FontFaceState::handle()
{
    if (!m_handle) {
        auto handle = GC::Heap::the().allocate<Handle>();
        handle->elements().append(*this);
        m_handle = handle;
    }
    return *m_handle;
}

NonnullRefPtr<FontFaceState> FontFaceState::create(HTML::EnvironmentSettingsObject& environment)
{
    return adopt_ref(*new FontFaceState(GC::Ref { environment }));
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
    if (auto src_value = font_face->connected_descriptors().descriptor(DescriptorID::Src))
        font_face->m_urls = loadable_sources_from_style_value(*src_value);

    sheet.set_css_connected_font_face(rule_identity, font_face);

    return font_face;
}

void FontFaceState::reparse_connected_css_font_face_rule_descriptors()
{
    auto descriptors = connected_descriptors();
    for (auto id : font_face_attributes) {
        if (auto specified = descriptors.descriptor(id)) {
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
    , m_rendering_typeface(StyleEngineFFI::font_face_rendering_typeface_create())
{
    font_faces_by_id().set(m_id, this);
    // NB: A cascade names its pending faces by number, and resolves them through this.
    Gfx::set_pending_face_resolver([](u64 id) -> Optional<Gfx::PendingFontState> {
        auto handle = with_id(id);
        if (!handle)
            return {};
        auto& face = *handle->elements().first();
        // NB: A layout can want a face that left its last font source before the layout was taken in. Its handle keeps
        //     it around until the next collection, but nothing renders with it anymore, so it must not start loading.
        if (face.containing_sets().is_empty())
            return {};
        return face.resolve_for_rendering();
    });
}

FontFaceState::~FontFaceState()
{
    font_faces_by_id().remove(m_id);
    StyleEngineFFI::font_face_rendering_typeface_destroy(m_rendering_typeface);
}

GC::Root<FontFaceState::Handle> FontFaceState::with_id(u64 id)
{
    auto* face = font_faces_by_id().get(id).value_or(nullptr);
    if (!face)
        return {};
    // NB: This must not make a handle. A state without one was either never in a font source, so no cascade can name
    //     it, or is unreachable. The root keeps the cells the state points to alive while the caller uses it.
    return GC::Root<Handle> { face->m_handle.ptr() };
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
    visitor.visit(m_handle.ptr());
    visitor.visit(m_environment);
    visitor.visit(m_source_style_sheet);
    visitor.visit(m_font_loader);
    visitor.visit(m_font_download_timer);
    for (auto const& font_face_set : m_containing_sets)
        visitor.visit(font_face_set);
}

Optional<FontComputer&> FontFaceState::font_computer() const
{
    for (auto& font_face_set : m_containing_sets) {
        if (auto font_computer = font_computer_for_font_source(font_face_set->relevant_settings_object()); font_computer.has_value())
            return font_computer;
    }
    return {};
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
    web_font_face_load(this);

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
        StyleEngineFFI::font_face_rendering_typeface_set(m_rendering_typeface, nullptr);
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
        m_font_download_timer = Platform::Timer::create_single_shot(GC::Heap::the(), AK::Duration::from_milliseconds(0), GC::create_function(GC::Heap::the(), GC::captures(handle()), [](auto& font_root) {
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
    StyleEngineFFI::font_face_rendering_typeface_set(m_rendering_typeface, m_font_display_failed ? nullptr : m_parsed_font.ptr());
}

StyleEngineFFI::FfiFontFace FontFaceState::to_ffi(FontFaceKey const& key) const
{
    auto data_of = [](RefPtr<StyleValue const> const& value) { return value ? value->rust_style_value_data() : nullptr; };
    auto const width_descriptor = m_width_descriptor.value_or({});
    return {
        .family = &key.family_name,
        .weight_min = key.weight.min,
        .weight_max = key.weight.max,
        .slope = key.slope,
        .width = key.width,
        .id = m_id,
        .typeface = m_parsed_font.ptr(),
        .rendering_typeface = m_rendering_typeface,
        .rendering_state = to_underlying(rendering_state_without_requesting()),
        .unicode_range = data_of(m_unicode_range),
        .feature_settings = data_of(m_feature_settings),
        .variation_settings = data_of(m_variation_settings),
        .size_adjust = m_size_adjust,
        .ascent_override = m_metrics_overrides.ascent.value_or(NAN),
        .descent_override = m_metrics_overrides.descent.value_or(NAN),
        .line_gap_override = m_metrics_overrides.line_gap.value_or(NAN),
        .has_urls = has_urls(),
        .is_unusable = is_unusable_for_rendering(),
        .weight_descriptor_is_auto = m_weight_descriptor_is_auto,
        .has_width_descriptor = m_width_descriptor.has_value(),
        .width_descriptor_min = width_descriptor.min,
        .width_descriptor_max = width_descriptor.max,
    };
}

bool FontFaceState::unicode_ranges_include_any_of(Utf16View text) const
{
    if (!m_unicode_range)
        return false;
    for (auto code_point : text) {
        for (auto const& range : m_unicode_range->as_value_list().values()) {
            auto const& data = range->rust_style_value_data()->unicode_range;
            if (data.min_code_point <= code_point && code_point <= data.max_code_point)
                return true;
        }
    }
    return false;
}

void FontFaceState::set_descriptor(DescriptorID descriptor, StyleValue const& value)
{
    if (m_css_font_face_rule_identity.has_value()) {
        auto& rule = cssom_rule();
        flush_deferred_style_change_events_for_rule(rule);
        RustDescriptorBlock { Parser::ValueParserFFI::rust_descriptor_block_retain(rule.native_rule().payload().descriptors) }.set(descriptor, value);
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

    apply_descriptor(descriptor, value);

    if (auto font_computer = registered_font_computer(); font_computer.has_value()) {
        if (changes_matching_key)
            font_computer->register_font_face(*this);
        else if (first_is_one_of(descriptor, DescriptorID::UnicodeRange, DescriptorID::SizeAdjust, DescriptorID::AscentOverride, DescriptorID::DescentOverride, DescriptorID::LineGapOverride, DescriptorID::FontFeatureSettings, DescriptorID::FontVariationSettings))
            font_computer->did_load_font(m_family);
    }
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
    case DescriptorID::UnicodeRange:
        text = serialize_style_value_to_utf16(value);
        m_unicode_range = value;
        break;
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
        m_feature_settings = value.absolutized(computation_context());
        break;
    case DescriptorID::FontVariationSettings:
        text = serialize_style_value_to_utf16(value);
        m_variation_settings = value.absolutized(computation_context());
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

void FontFaceState::set_urls(StyleValue const& src)
{
    m_urls = loadable_sources_from_style_value(src);
}

void FontFaceState::load_urls()
{
    auto on_load = GC::create_function(GC::Heap::the(), GC::captures(handle()), [](auto& font_root, RefPtr<Gfx::Typeface const> maybe_typeface) {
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
        web_font_face_did_load_urls(&font, !maybe_typeface.is_null());
    });

    if (auto font_computer = font_computer_for_font_source(*m_environment); font_computer.has_value()) {
        if (auto loader = font_computer->load_font_face(m_urls, m_source_style_sheet, move(on_load))) {
            m_font_loader = loader;
            loader->start_loading_next_source();
        }
    }
}

void FontFaceState::add_to_set(FontFaceSet& set)
{
    m_containing_sets.set(set);
    // NB: A cascade can name the face from here on, and with_id() finds it by its handle.
    (void)handle();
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

static FontFaceState& state_from_abi(void* state)
{
    return *static_cast<FontFaceState*>(state);
}

void* web_css_font_face_create_state(void* environment)
{
    return &FontFaceState::create(*static_cast<HTML::EnvironmentSettingsObject*>(static_cast<GC::Cell*>(environment))).leak_ref();
}

void web_css_font_face_ref(void* state)
{
    state_from_abi(state).ref();
}

void web_css_font_face_unref(void* state)
{
    state_from_abi(state).unref();
}

void web_css_font_face_visit_edges(void* state, void* visitor)
{
    state_from_abi(state).visit_edges(*static_cast<GC::Cell::Visitor*>(visitor));
}

void* web_css_font_face_cssom_font_face(void* state)
{
    return &state_from_abi(state).cssom_font_face();
}

void* web_css_font_face_existing_cssom_font_face(void* state)
{
    return state_from_abi(state).existing_cssom_font_face().ptr();
}

void* web_css_font_face_relevant_settings_object(void* state)
{
    return static_cast<GC::Cell*>(&state_from_abi(state).relevant_settings_object());
}

bool web_css_font_face_is_css_connected(void* state)
{
    return state_from_abi(state).is_css_connected();
}

bool web_css_font_face_is_from_injected_style_sheet(void* state)
{
    return state_from_abi(state).is_from_injected_style_sheet();
}

bool web_css_font_face_css_rule_identity(void* state, u64* identity)
{
    auto rule_identity = state_from_abi(state).css_rule_identity();
    if (!rule_identity.has_value())
        return false;
    *identity = *rule_identity;
    return true;
}

u8 web_css_font_face_status(void* state)
{
    return to_underlying(state_from_abi(state).status());
}

void web_css_font_face_set_status(void* state, u8 status)
{
    state_from_abi(state).set_status(static_cast<FontFaceLoadStatus>(status));
}

FlatPtr web_css_font_face_family_name(void* state)
{
    return state_from_abi(state).family_name().to_utf16_string().into_raw();
}

bool web_css_font_face_unicode_ranges_include_any_of(void* state, FlatPtr raw_text)
{
    return state_from_abi(state).unicode_ranges_include_any_of(Utf16String::adopt_raw(raw_text));
}

FlatPtr web_css_font_face_descriptor(void* state, u8 descriptor)
{
    return Utf16String { state_from_abi(state).descriptor_text(font_face_attributes[descriptor]) }.into_raw();
}

static NonnullRefPtr<StyleValue const> adopt_style_value(void const* value)
{
    return StyleValue::adopt_rust_style_value_data(static_cast<StyleValueFFI::StyleValueData const*>(value));
}

void web_css_font_face_set_descriptor(void* state, u8 descriptor, void const* value)
{
    state_from_abi(state).set_descriptor(font_face_attributes[descriptor], adopt_style_value(value));
}

void web_css_font_face_apply_descriptor(void* state, u8 descriptor, void const* value)
{
    state_from_abi(state).apply_descriptor(font_face_attributes[descriptor], adopt_style_value(value));
}

bool web_css_font_face_has_urls(void* state)
{
    return state_from_abi(state).has_urls();
}

void web_css_font_face_set_urls(void* state, void const* src)
{
    state_from_abi(state).set_urls(adopt_style_value(src));
}

void web_css_font_face_load_urls(void* state)
{
    state_from_abi(state).load_urls();
}

void web_css_font_face_did_finish_loading_urls(void* state)
{
    state_from_abi(state).did_finish_loading_urls();
}

void web_css_font_face_load_data(void* state, ReadonlyBytes data)
{
    // NB: Copying the data fails only when out of memory.
    load_vector_font(MUST(ByteBuffer::copy(data)), [font_root = GC::make_root(state_from_abi(state).handle())](auto typeface_or_error) {
        auto& font = *font_root->elements().first();
        if (typeface_or_error.is_error()) {
            web_font_face_did_load_data(&font, Utf16String::formatted("Failed to load font: {}", typeface_or_error.error()).into_raw());
            return;
        }
        font.set_parsed_font(typeface_or_error.release_value());
        web_font_face_did_load_data(&font, 0);
    });
}

void web_css_font_face_register_with_font_computer(void* state)
{
    auto& font_face = state_from_abi(state);
    if (auto font_computer = font_face.font_computer(); font_computer.has_value())
        font_computer->register_font_face(font_face);
}

void web_css_font_face_invalidate_font_display(void* state)
{
    state_from_abi(state).invalidate_font_display();
}

void web_css_font_face_for_each_containing_set(void* state, void* context, void (*callback)(void*, void*))
{
    for (auto& set : state_from_abi(state).containing_sets())
        callback(context, set.ptr());
}

void web_css_font_face_did_join_set(void* state, void* raw_set)
{
    auto& font_face = state_from_abi(state);
    auto& set = *static_cast<FontFaceSet*>(raw_set);
    font_face.add_to_set(set);
    if (font_face.should_be_registered_with_font_computer()) {
        if (auto font_computer = font_computer_for_font_source(set.relevant_settings_object()); font_computer.has_value())
            font_computer->register_font_face(font_face);
    }
}

void web_css_font_face_did_leave_set(void* state, void* raw_set)
{
    auto& font_face = state_from_abi(state);
    auto& set = *static_cast<FontFaceSet*>(raw_set);
    if (font_face.should_be_registered_with_font_computer()) {
        if (auto font_computer = font_computer_for_font_source(set.relevant_settings_object()); font_computer.has_value())
            font_computer->unregister_font_face(font_face);
    }
    font_face.remove_from_set(set);
}

}
