/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Callum Law <callumlaw1709@outlook.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FontComputer.h"
#include <AK/Platform.h>
#include <AK/ScopeGuard.h>
#include <LibGC/RootHashTable.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibWeb/CSS/Fetch.h>
#include <LibWeb/CSS/FontFaceSet.h>
#include <LibWeb/CSS/FontFaceState.h>
#include <LibWeb/CSS/FontLoading.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>

namespace Web::CSS {

GC_DEFINE_ALLOCATOR(FontComputer);
GC_DEFINE_ALLOCATOR(FontLoader);

FontComputer::FontComputer(HTML::EnvironmentSettingsObject& environment_settings_object)
    : m_environment_settings_object(environment_settings_object)
    , m_state(StyleEngineFFI::font_computer_state_create())
{
    bump_environment_generation();
}

FontComputer::FontComputer(DOM::Document& document)
    : m_document(document)
    , m_state(StyleEngineFFI::font_computer_state_create())
{
    bump_environment_generation();
}

void FontComputer::finalize()
{
    Base::finalize();
    StyleEngineFFI::font_computer_state_destroy(exchange(m_state, nullptr));
}

FontLoader::FontLoader(FontComputer& font_computer, RuleOrDeclaration rule_or_declaration, Vector<Source> sources, GC::Ptr<GC::Function<void(RefPtr<Gfx::Typeface const>)>> on_load)
    : m_font_computer(font_computer)
    , m_rule_or_declaration(rule_or_declaration)
    , m_sources(move(sources))
{
    if (on_load)
        m_subscribers.append(*on_load);
}

FontLoader::~FontLoader() = default;

void FontLoader::subscribe(GC::Ref<GC::Function<void(RefPtr<Gfx::Typeface const>)>> callback)
{
    if (m_has_completed) {
        callback->function()(m_typeface);
        return;
    }
    m_subscribers.append(callback);
}

void FontLoader::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_font_computer);
    if (auto* rule = m_rule_or_declaration.value.get_pointer<RuleOrDeclaration::Rule>())
        visitor.visit(rule->parent_style_sheet);
    else if (auto* block = m_rule_or_declaration.value.get_pointer<RuleOrDeclaration::StyleDeclaration>())
        visitor.visit(block->parent_rule);
    visitor.visit(m_fetch_controller);
    visitor.visit(m_subscribers);
}

bool FontLoader::is_loading() const
{
    return m_fetch_controller && !m_typeface;
}

bool FontLoader::may_finish_from_cache() const
{
    return !m_fetch_controller || !m_fetch_controller->requires_network();
}

bool FontLoader::has_started_request() const
{
    return m_fetch_controller && m_fetch_controller->has_started_request();
}

void FontLoader::did_request_for_rendering()
{
    // INTEROP: Delay the document load event til the fetch for this font has settled. Blink, Gecko, and WebKit all
    //          keep the document from completing while a font load requested for rendering is pending — so pages
    //          that measure font-dependent geometry in a load-event handler see the loaded font, not a fallback.
    if (is_loading() && !m_document_load_event_delayer.has_value() && m_font_computer->has_document())
        m_document_load_event_delayer.emplace(m_font_computer->document());
}

void FontLoader::start_loading_next_source()
{
    // A loader that has settled must not consume another source: its typeface is final, and fetching a
    // further src would replace it after subscribers already saw the settled one. load_font_face()
    // hands back an existing loader for a shared source list, so a second FontFace can reach here after
    // the first one finished.
    if (m_has_completed)
        return;

    if (m_fetch_controller && m_fetch_controller->control_block().is_ongoing())
        return;

    while (true) {
        // https://drafts.csswg.org/css-fonts-4/#src-desc
        // NB: Try local names and URLs in source order, continuing after an unavailable face.
        while (!m_sources.is_empty() && m_sources.first().has<Utf16FlyString>()) {
            auto name = m_sources.take_first().get<Utf16FlyString>();
            if (auto typeface = Gfx::FontDatabase::get_typeface_by_local_name(name)) {
                font_did_load_or_fail(move(typeface));
                return;
            }
        }
        if (m_sources.is_empty()) {
            font_did_load_or_fail(nullptr);
            return;
        }

        // https://drafts.csswg.org/css-fonts-4/#fetch-a-font
        // To fetch a font given a selected <url> url for @font-face rule, fetch url, with ruleOrDeclaration being rule,
        // destination "font", CORS mode "cors", and processResponse being the following steps given response res and null,
        // failure or a byte stream stream:
        m_has_received_font_data = false;
        m_fetch_controller = fetch_a_style_resource(m_sources.take_first().get<URL>(), m_rule_or_declaration, Fetch::Infrastructure::Request::Destination::Font, CorsMode::Cors,
            GC::create_function(heap(), GC::captures(this), [](FontLoader* loader, GC::Ref<Fetch::Infrastructure::ResponseView>, Fetch::Infrastructure::FetchAlgorithms::BodyBytes stream) {
                // 1. If stream is null, return.
                // 2. Load a font from stream according to its type.

                auto* immutable_bytes = stream.template get_pointer<Core::ImmutableBytes>();
                if (!immutable_bytes) {
                    if (loader->m_sources.is_empty()) {
                        loader->font_did_load_or_fail(nullptr);
                    } else {
                        loader->m_fetch_controller = nullptr;
                        loader->start_loading_next_source();
                    }
                    return;
                }
                loader->m_has_received_font_data = true;
                auto bytes = immutable_bytes->copy_to_byte_buffer().release_value_but_fixme_should_propagate_errors();

                if (!requires_off_thread_vector_font_preparation(bytes)) {
                    auto maybe_typeface = try_load_vector_font(bytes);
                    if (maybe_typeface.is_error()) {
                        if (loader->m_sources.is_empty()) {
                            loader->font_did_load_or_fail(nullptr);
                        } else {
                            loader->m_fetch_controller = nullptr;
                            loader->start_loading_next_source();
                        }
                        return;
                    }

                    loader->font_did_load_or_fail(maybe_typeface.release_value());
                    return;
                }

                auto loader_handle = GC::make_root(GC::Ref(*loader));
                prepare_vector_font_data_off_thread(move(bytes), [loader = move(loader_handle)](auto prepared_font_data) mutable {
                // NB: The data comes back outside any task, so an SVG image's document isn't the one its shared window
                //     is associated with anymore. Restore it, so the font load updates and repaints that document.
                GC::Ptr<DOM::Document const> document;
                if (loader->m_font_computer->has_document())
                    document = &loader->m_font_computer->document();
                auto svg_image_document_scope = SVG::ScopedSVGImageDocument::create_if_needed(document, SVG::ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage);

                if (prepared_font_data.is_error()) {
                    // NB: If we have other sources available, try the next one.
                    if (loader->m_sources.is_empty()) {
                        loader->font_did_load_or_fail(nullptr);
                    } else {
                        loader->m_fetch_controller = nullptr;
                        loader->start_loading_next_source();
                    }
                    return;
                }

                auto prepared = prepared_font_data.release_value();
                auto maybe_typeface = Gfx::Typeface::try_load_from_anonymous_buffer(move(prepared));
                if (maybe_typeface.is_error()) {
                    if (loader->m_sources.is_empty()) {
                        loader->font_did_load_or_fail(nullptr);
                    } else {
                        loader->m_fetch_controller = nullptr;
                        loader->start_loading_next_source();
                    }
                    return;
                }

                loader->font_did_load_or_fail(maybe_typeface.release_value()); });
            }));

        if (m_fetch_controller || m_has_completed)
            return;
    }
}

void FontLoader::font_did_load_or_fail(RefPtr<Gfx::Typeface const> typeface)
{
    if (typeface)
        m_typeface = typeface.release_nonnull();
    m_has_completed = true;
    m_document_load_event_delayer.clear();
    // Each subscriber publishes its now-loaded FontFace to FontComputer. The face's complete
    // descriptors are needed to compare the old and new selections, so invalidation happens there.
    for (auto& callback : m_subscribers)
        callback->function()(m_typeface);
    m_subscribers.clear();
    m_fetch_controller = nullptr;
}

void FontComputer::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_document);
    visitor.visit(m_environment_settings_object);
    for (auto& [_, faces] : m_font_faces)
        visitor.visit(faces);
    for (auto& [_, loader] : m_loaders_by_source)
        visitor.visit(loader);
}

static void for_each_nested_font_rule(Parser::ValueParserFFI::NativeRuleList const* rules, Function<void(RustRuleView const&)> const& callback)
{
    Parser::ValueParserFFI::rust_rule_list_visit_font_rules(rules, &callback, [](void const* context, Parser::ValueParserFFI::NativeRuleView const* rule) {
        (*static_cast<Function<void(RustRuleView const&)> const*>(context))(RustRuleView { *rule });
    });
}

static Vector<Utf16FlyString> families_with_font_values_declared_by(RustRuleView const& rule)
{
    Vector<Utf16FlyString> families;
    Parser::ValueParserFFI::rust_rule_view_visit_font_values_families(&rule.ffi_view(), &families, [](void* families, Parser::ValueParserFFI::FfiUtf16View family) {
        static_cast<Vector<Utf16FlyString>*>(families)->append(Utf16FlyString::from_utf16({ reinterpret_cast<char16_t const*>(family.utf16), family.length }));
    });
    return families;
}

// Publishes what the @font-feature-values and @font-palette-values rules of the document's tree scope declare, and of
// each shadow tree scope that declares any itself.
void FontComputer::publish_font_feature_values() const
{
    StyleEngineFFI::font_computer_state_forget_feature_values(m_state);
    m_has_published_font_feature_values = true;
    if (!m_document)
        return;

    // FIXME: We only account for Author stylesheets here, we should also account for UserAgent and User
    auto add_declared_in = [&](StyleScope const& style_scope) {
        auto tree_scope = style_scope.style_engine_tree_scope().value();
        bool declares_any = false;
        style_scope.for_each_active_css_style_sheet([&](CSS::StyleSheetState const& sheet) {
            declares_any |= StyleEngineFFI::font_computer_state_add_feature_values(m_state, tree_scope, sheet.native_sheet().handle());
        });
        return declares_any;
    };
    add_declared_in(m_document->style_scope());
    m_document->style_computer().for_each_shadow_root([&](DOM::ShadowRoot& shadow_root) {
        if (!add_declared_in(shadow_root.style_scope()))
            return;
        Vector<u32> enclosing_tree_scopes;
        for (auto const* host = shadow_root.host(); host;) {
            enclosing_tree_scopes.append(host->style_scope().style_engine_tree_scope().value());
            auto const* enclosing_shadow_root = as_if<DOM::ShadowRoot>(host->root());
            host = enclosing_shadow_root ? enclosing_shadow_root->host() : nullptr;
        }
        StyleEngineFFI::font_computer_state_set_enclosing_tree_scopes(m_state, shadow_root.style_engine_tree_scope().value(), enclosing_tree_scopes.data(), enclosing_tree_scopes.size());
    });
}

// The font of the initial values of font-family (serif) and font-size (medium, 16px), which font-relative lengths
// outside an element, such as those of a media query, use.
Gfx::Font const& FontComputer::initial_font()
{
    return *static_cast<Gfx::Font const*>(StyleEngineFFI::font_plugin_initial_font());
}

static void append_font_list(void* font_lists, void const* font_list)
{
    static_cast<Vector<Gfx::FontCascadeList const*>*>(font_lists)->append(static_cast<Gfx::FontCascadeList const*>(font_list));
}

void FontComputer::clear_computed_font_cache(Utf16FlyString const& family_name)
{
    bump_environment_generation();
    Vector<Gfx::FontCascadeList const*> invalidated_font_lists;
    StyleEngineFFI::font_computer_state_forget_family(m_state, m_environment_generation, &family_name, &invalidated_font_lists, append_font_list);
    record_font_input_changes({ &family_name, 1 }, invalidated_font_lists);
}

void FontComputer::invalidate_changed_font_cascades(Vector<Utf16FlyString> const& family_names)
{
    VERIFY(!family_names.is_empty());
    bump_environment_generation();
    if (!StyleEngineFFI::font_computer_state_begin_change(m_state, m_environment_generation, family_names.data(), family_names.size()))
        return;

    struct ChangedCascades {
        Vector<Gfx::FontCascadeList const*> invalidated;
        Vector<LoadedFaceFill> loaded_face_fills;
    } changed_cascades;
    publish_font_faces_if_needed();
    StyleEngineFFI::font_computer_state_update_changed_cascades(m_state, family_names.data(), family_names.size(), has_document(), &changed_cascades, [](void* context, void const* font_list_pointer, void const* resolved) {
        auto& changed_cascades = *static_cast<ChangedCascades*>(context);
        auto const& font_list = *static_cast<Gfx::FontCascadeList const*>(font_list_pointer);
        if (resolved)
            changed_cascades.loaded_face_fills.append({ font_list, *static_cast<Gfx::FontCascadeList const*>(resolved) });
        else
            changed_cascades.invalidated.append(&font_list);
    });
    if (!changed_cascades.loaded_face_fills.is_empty())
        fill_loaded_font_faces(move(changed_cascades.loaded_face_fills));
    if (!changed_cascades.invalidated.is_empty() && m_document)
        record_font_input_changes({}, changed_cascades.invalidated);
}

// Has the style engine record an input change for every element whose style uses a font that resolves differently
// now: one whose font-family names one of the families, or whose cascade is one of the font lists. Beside a style
// transaction that flew, the elements are found once its drain has installed the styles it computed.
void FontComputer::record_font_input_changes(ReadonlySpan<Utf16FlyString> family_names, ReadonlySpan<Gfx::FontCascadeList const*> font_lists)
{
    if (document().has_flown_style_update()) {
        m_font_families_changed_beside_flown_transaction.append(family_names.data(), family_names.size());
        m_font_lists_changed_beside_flown_transaction.append(font_lists.data(), font_lists.size());
        return;
    }
    Vector<u32> family_name_lengths;
    Vector<u16> family_name_units;
    family_name_lengths.ensure_capacity(family_names.size());
    for (auto const& family_name : family_names) {
        family_name_lengths.unchecked_append(family_name.length_in_code_units());
        for (size_t index = 0; index < family_name.length_in_code_units(); ++index)
            family_name_units.append(family_name.code_unit_at(index));
    }
    // NB: The engine compares the lists by address only: a record that holds a list keeps it alive.
    Vector<u64> font_list_addresses;
    font_list_addresses.ensure_capacity(font_lists.size());
    for (auto const* font_list : font_lists)
        font_list_addresses.unchecked_append(bit_cast<FlatPtr>(font_list));

    prepare_font_style_inputs();
    StyleEngineFFI::style_engine_record_font_input_changes(document().style_computer().style_engine().host(), family_name_lengths, family_name_units, font_list_addresses);
}

// These are style inputs like any other: the transaction a geometry read deferred is flushed before them, and the first
// one asks for a frame.
void FontComputer::prepare_font_style_inputs()
{
    auto& style_engine = document().style_computer().style_engine();
    if (style_engine.may_have_deferred_geometry_transaction())
        document().flush_deferred_style_change_event();
    if (!style_engine.has_recorded_input()) {
        set_rendering_pending(document(), RenderingPendingReason::NeedsRenderingUpdate, 1);
        document().page().client().request_frame();
    }
}

// Fills the faces that loaded into the cascades that waited on them. The style engine fills the frozen cascades in, in
// order with the other changes to the document's render state, and computes again only the styles that read the
// metrics of a filled cascade's first available font; every other style keeps its record, and the boxes whose text a
// filled cascade renders lay out again.
void FontComputer::fill_loaded_font_faces(Vector<LoadedFaceFill> fills)
{
    if (document().has_flown_style_update()) {
        m_loaded_face_fills_beside_flown_transaction.extend(move(fills));
        return;
    }
    // NB: Each filled cascade is followed by the cascade it fills toward, which the engine reads during the call.
    Vector<u64> font_list_addresses;
    font_list_addresses.ensure_capacity(fills.size() * 2);
    for (auto const& fill : fills) {
        font_list_addresses.unchecked_append(bit_cast<FlatPtr>(fill.font_list.ptr()));
        font_list_addresses.unchecked_append(bit_cast<FlatPtr>(fill.resolved.ptr()));
    }
    prepare_font_style_inputs();
    StyleEngineFFI::style_engine_fill_loaded_font_faces(document().style_computer().style_engine().host(), font_list_addresses);
    Vector<u64> filled_font_lists;
    filled_font_lists.ensure_capacity(fills.size());
    for (auto const& fill : fills)
        filled_font_lists.unchecked_append(bit_cast<FlatPtr>(fill.font_list.ptr()));
    Layout::RustFFI::render_state_relayout_users_of_font_lists(document().layout_node_arena().host(), filled_font_lists);
}

void FontComputer::take_in_resolutions_against_older_tables()
{
    // A style pass resolved fonts against the table the engine was last given, where a change since made that older
    // than the memo, into cascades the memo does not hold. The memo takes in the ones that answer the same now, where
    // it holds none for their requests; the elements holding any other, which answers differently now, waits on a
    // face the memo would no longer find it waiting on, or is not the cascade the memo names for the request, are
    // found here.
    if (!StyleEngineFFI::font_computer_state_has_resolutions_against_older_tables(m_state))
        return;
    publish_font_faces_if_needed();
    Vector<Gfx::FontCascadeList const*> font_lists;
    StyleEngineFFI::font_computer_state_adopt_resolutions_against_older_tables(m_state, &font_lists, append_font_list);
    if (!font_lists.is_empty())
        record_font_input_changes({}, font_lists);
}

void FontComputer::did_end_flown_style_drain()
{
    take_in_resolutions_against_older_tables();
    auto loaded_face_fills = move(m_loaded_face_fills_beside_flown_transaction);
    if (!loaded_face_fills.is_empty())
        fill_loaded_font_faces(move(loaded_face_fills));
    auto family_names = move(m_font_families_changed_beside_flown_transaction);
    auto font_lists = move(m_font_lists_changed_beside_flown_transaction);
    if (!family_names.is_empty() || !font_lists.is_empty())
        record_font_input_changes(family_names, font_lists);
}

// Every change to what a font resolution would answer passes through here. Nothing else may touch
// m_environment_generation.
void FontComputer::bump_environment_generation()
{
    // NB: No two font computers ever share a generation, so a font that one of them chose never passes for a font of
    //     another, for example after a canvas moves to another document.
    static Atomic<u64> s_next_environment_generation { 1 };
    m_environment_generation = s_next_environment_generation.fetch_add(1);
    m_has_published_font_faces = false;
}

StyleEngineFFI::FontComputerState const& FontComputer::published_state() const
{
    publish_font_faces_if_needed();
    return *m_state;
}

void FontComputer::publish_font_faces_if_needed() const
{
    if (m_has_published_font_faces)
        return;
    if (!m_has_published_font_feature_values)
        publish_font_feature_values();

    Vector<StyleEngineFFI::FfiFontFace> published_faces;
    for (auto const& [key, faces] : m_font_faces) {
        // https://drafts.csswg.org/css-fonts-4/#font-style-matching
        // Try the faces of a composite face in reverse order of definition.
        for (auto const& face : faces.in_reverse())
            published_faces.append(face->to_ffi(key));
    }
    StyleEngineFFI::font_computer_state_publish_faces(m_state, m_environment_generation, published_faces.data(), published_faces.size());
    m_has_published_font_faces = true;
}

bool FontComputer::should_defer_initial_paint()
{
    if (m_has_completed_initial_paint)
        return false;
    bool has_pending_fonts = false;
    // OPTIMIZATION: Finish cache lookups and decode cache-resident fonts before the first paint. A cache miss
    //               releases this wait before any network activity; subsequent paints use the font display timeline.
    for (auto const& entry : m_font_faces) {
        for (auto const& face : entry.value) {
            if (face->is_pending_rendering_from_cache())
                return true;
            has_pending_fonts |= face->has_pending_rendering();
        }
    }
    m_initial_paint_had_pending_fonts = has_pending_fonts;
    m_has_completed_initial_paint = true;
    return false;
}

void FontComputer::did_load_font(Utf16FlyString const& family_name)
{
    if (m_font_face_change_batch_depth > 0) {
        if (!any_of(m_batched_font_face_change_families, [&](auto const& existing_family_name) { return existing_family_name.equals_ignoring_ascii_case(family_name); }))
            m_batched_font_face_change_families.append(family_name);
        return;
    }

    Vector<Utf16FlyString> family_names;
    family_names.append(family_name);
    invalidate_changed_font_cascades(family_names);
}

void FontComputer::did_load_font(FontFaceKey const& changed_face)
{
    did_load_font(changed_face.family_name);
}

void FontComputer::begin_font_face_change_batch()
{
    ++m_font_face_change_batch_depth;
}

void FontComputer::end_font_face_change_batch()
{
    VERIFY(m_font_face_change_batch_depth > 0);
    --m_font_face_change_batch_depth;

    if (m_font_face_change_batch_depth > 0 || m_batched_font_face_change_families.is_empty())
        return;

    invalidate_changed_font_cascades(m_batched_font_face_change_families);
    m_batched_font_face_change_families.clear();
}

void FontComputer::register_font_face(NonnullRefPtr<FontFaceState> face)
{
    VERIFY(face->should_be_registered_with_font_computer());

    auto key = face->matching_key();
    auto& faces = m_font_faces.ensure(key);
    if (faces.contains_slow(face))
        return;
    faces.append(face);
    // Editing a matching descriptor can return an earlier face to a group that already has a later one.
    // Loading a sheet synchronizes the whole batch once every face has joined the font source.
    if (faces.size() > 1 && m_document && m_font_face_change_batch_depth == 0)
        document().fonts()->synchronize_css_connected_font_order();
    did_load_font(key);
}

void FontComputer::unregister_font_face(NonnullRefPtr<FontFaceState> face)
{
    VERIFY(face->should_be_registered_with_font_computer());

    auto key = face->matching_key();
    if (auto it = m_font_faces.find(key); it != m_font_faces.end()) {
        it->value.remove_all_matching([&](auto const& entry) { return entry == face; });
        if (it->value.is_empty())
            m_font_faces.remove(it);
    }
    did_load_font(key);
}

void FontComputer::synchronize_font_face_order(Vector<NonnullRefPtr<FontFaceState>> const& font_source_order)
{
    begin_font_face_change_batch();
    ScopeGuard finish_font_face_change_batch = [&] {
        end_font_face_change_batch();
    };

    for (auto& entry : m_font_faces) {
        if (entry.value.size() < 2)
            continue;
        Vector<NonnullRefPtr<FontFaceState>> ordered_faces;
        for (auto& font_face : font_source_order) {
            if (entry.value.contains_slow(font_face))
                ordered_faces.append(font_face);
        }
        for (auto& font_face : entry.value) {
            if (!ordered_faces.contains_slow(font_face))
                ordered_faces.append(font_face);
        }

        bool order_changed = ordered_faces.size() != entry.value.size();
        if (!order_changed) {
            for (size_t index = 0; index < entry.value.size(); ++index) {
                if (ordered_faces[index] != entry.value[index]) {
                    order_changed = true;
                    break;
                }
            }
        }
        if (!order_changed)
            continue;

        entry.value = move(ordered_faces);
        did_load_font(entry.key.family_name);
    }
}

GC::Ptr<FontLoader> FontComputer::load_font_face(ReadonlySpan<FontLoader::Source> sources, RefPtr<StyleSheetState> parent_style_sheet, GC::Ptr<GC::Function<void(RefPtr<Gfx::Typeface const>)>> on_load)
{
    if (sources.is_empty()) {
        if (on_load)
            on_load->function()({});
        return {};
    }

    RuleOrDeclaration rule_or_declaration {
        .environment_settings_object = m_document ? m_document->relevant_settings_object() : *m_environment_settings_object,
        .value = RuleOrDeclaration::Rule {
            .parent_style_sheet = parent_style_sheet,
        },
        .style_resource_base_url = {},
        .parent_style_sheet_origin_clean = {},
    };

    // NB: Identical source text can resolve to different URLs in style sheets with different base URLs.
    auto url_source_key = [&](URL const& url) {
        if (auto resolved_url = resolve_a_style_resource_url(url, rule_or_declaration); resolved_url.has_value())
            return URL { resolved_url->serialize(), url.type(), url.request_url_modifiers() }.to_string();
        return url.to_string();
    };

    StringBuilder key_builder;
    if (parent_style_sheet && any_of(sources, [](auto const& source) { return source.template has<URL>(); })) {
        // NB: Font fetching uses the sheet's base URL as its referrer, and may inherit its response's referrer policy.
        //     Equal resolved URLs must not reuse a loader that fetches with another sheet's request context.
        auto referrer = style_resource_base_url(rule_or_declaration).serialize();
        auto policy = parent_style_sheet->fetched_referrer_policy().value_or(ReferrerPolicy::ReferrerPolicy::EmptyString);
        key_builder.appendff("r{}:{}p{};", referrer.bytes_as_string_view().length(), referrer, to_underlying(policy));
    }
    for (auto const& source : sources) {
        auto value = source.has<URL>()
            ? url_source_key(source.get<URL>())
            : MUST(source.get<Utf16FlyString>().view().to_utf8());
        key_builder.appendff("{}{}:{}", source.has<URL>() ? 'u' : 'l', value.bytes_as_string_view().length(), value);
    }

    auto key = MUST(key_builder.to_string());
    if (auto it = m_loaders_by_source.find(key); it != m_loaders_by_source.end()) {
        // NB: A loader that has settled answers a new subscriber at once, which can load further faces and so add to
        //     the map, so nothing of the map is read past this.
        GC::Ref<FontLoader> loader = *it->value;
        if (on_load)
            loader->subscribe(*on_load);
        return loader;
    }

    auto loader = GC::Heap::the().allocate<FontLoader>(*this, rule_or_declaration, Vector<FontLoader::Source> { sources }, move(on_load));
    m_loaders_by_source.set(move(key), loader);
    return loader;
}

void FontComputer::forget_font_feature_values_of(ReadonlySpan<Utf16FlyString> family_names)
{
    if (family_names.is_empty())
        return;
    // NB: A style update resolves fonts, and publishes the feature values for the current font environment generation.
    //     One that a geometry read deferred runs before anything is forgotten, so that it does not publish feature
    //     values that are changing for the generation they have changed by.
    if (!document().has_flown_style_update())
        document().flush_deferred_style_change_event();
    m_has_published_font_feature_values = false;
    for (auto const& family_name : family_names)
        clear_computed_font_cache(family_name);
}

void FontComputer::forget_font_feature_values_declared_by(RustRuleView const& rule)
{
    forget_font_feature_values_of(families_with_font_values_declared_by(rule));
}

void FontComputer::forget_font_feature_values_declared_in(StyleSheetState const& sheet)
{
    Vector<Utf16FlyString> family_names;
    for_each_nested_font_rule(sheet.native_rules().handle(), [&](RustRuleView const& rule) {
        if (rule.type() == RustRule::Type::FontFeatureValues || rule.type() == RustRule::Type::FontPaletteValues)
            family_names.extend(families_with_font_values_declared_by(rule));
    });
    forget_font_feature_values_of(family_names);
}

void FontComputer::load_fonts_from_sheet(StyleSheetState& sheet)
{
    begin_font_face_change_batch();
    ScopeGuard finish_font_face_change_batch = [&] {
        end_font_face_change_batch();
    };

    HashTable<u64> effective_font_rules;
    bool ancestors_match = true;
    for (auto* ancestor = &sheet; ancestor; ancestor = ancestor->parent_style_sheet()) {
        if (ancestor->disabled() || !ancestor->native_media_list().matches()) {
            ancestors_match = false;
            break;
        }
    }
    if (ancestors_match) {
        sheet.for_each_effective_rule_data(TraversalOrder::Preorder, [&](RustRuleView const& rule, Utf16View) {
            // Only this sheet's rules are connected below. Imported sheets synchronize separately.
            if (rule.type() == RustRule::Type::FontFace)
                effective_font_rules.set(rule.identity());
        });
    }

    for_each_nested_font_rule(sheet.native_rules().handle(), [&](RustRuleView const& rule) {
        if (rule.type() == RustRule::Type::FontFace) {
            auto descriptors = rule.descriptors();
            auto should_be_css_connected = effective_font_rules.contains(rule.identity())
                && descriptors.descriptor(DescriptorID::FontFamily)
                && descriptors.descriptor(DescriptorID::Src);
            auto connected_font_face = sheet.css_connected_font_face(rule.identity());
            if (!should_be_css_connected) {
                if (connected_font_face)
                    connected_font_face->disconnect_from_css_rule();
                return;
            }

            if (connected_font_face)
                return;

            // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
            // A CSS @font-face rule automatically defines a corresponding FontFace object, which is automatically
            // placed in the document's font source when the rule is parsed. This FontFace object is CSS-connected.
            auto font_face = FontFaceState::create_css_connected(document().relevant_settings_object(), rule.identity(), sheet);
            document().fonts()->add_css_connected_font(font_face);
        }
    });

    document().fonts()->synchronize_css_connected_font_order();
}

void FontComputer::unload_fonts_from_sheet(StyleSheetState& sheet)
{
    begin_font_face_change_batch();
    ScopeGuard finish_font_face_change_batch = [&] {
        end_font_face_change_batch();
    };

    // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
    // If a @font-face rule is removed from the document, its connected FontFace object is no longer CSS-connected.
    for_each_nested_font_rule(sheet.native_rules().handle(), [&](RustRuleView const& rule) {
        if (rule.type() == RustRule::Type::FontFace) {
            if (auto font_face = sheet.css_connected_font_face(rule.identity()))
                font_face->disconnect_from_css_rule();
        }
    });
}

Optional<FontComputer&> font_computer_for_font_source(HTML::EnvironmentSettingsObject& settings_object)
{
    auto& global = settings_object.global_object_impl();
    if (auto* window = as_if<HTML::Window>(global))
        return window->associated_document().font_computer();
    if (auto* worker_global_scope = as_if<HTML::WorkerGlobalScope>(global))
        return worker_global_scope->font_computer();
    return {};
}

}
