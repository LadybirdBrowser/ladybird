/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Callum Law <callumlaw1709@outlook.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/CellAllocator.h>
#include <LibGfx/FontCascadeList.h>
#include <LibWeb/CSS/Fetch.h>
#include <LibWeb/CSS/Percentage.h>
#include <LibWeb/CSS/StyleEngineIdentifiers.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/CSS/URL.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::CSS::StyleEngineFFI {

struct FontComputerState;

}

namespace Web::CSS {

class RustRuleView;

struct FontWeightRange {
    int min { 0 };
    int max { 0 };
    [[nodiscard]] u32 hash() const { return pair_int_hash(min, max); }
    [[nodiscard]] bool operator==(FontWeightRange const&) const = default;
};

struct FontWidthRange {
    float min { 100 };
    float max { 100 };
    [[nodiscard]] bool operator==(FontWidthRange const&) const = default;
};

struct FontFaceKey {
    Utf16FlyString family_name;
    FontWeightRange weight;
    int slope { 0 };
    int width { 100 };
    [[nodiscard]] u32 hash() const { return pair_int_hash(family_name.ascii_case_insensitive_hash(), pair_int_hash(weight.hash(), pair_int_hash(slope, width))); }
    [[nodiscard]] bool operator==(FontFaceKey const& other) const
    {
        return family_name.equals_ignoring_ascii_case(other.family_name)
            && weight == other.weight
            && slope == other.slope
            && width == other.width;
    }
};

}

template<>
struct AK::Traits<Web::CSS::FontFaceKey> : public AK::DefaultTraits<Web::CSS::FontFaceKey> {
    static unsigned hash(Web::CSS::FontFaceKey const& key) { return key.hash(); }
};

namespace Web::CSS {

class FontLoader final : public GC::Cell {
    GC_CELL(FontLoader, GC::Cell);
    GC_DECLARE_ALLOCATOR(FontLoader);

public:
    using Source = Variant<Utf16FlyString, URL>;
    FontLoader(FontComputer&, RuleOrDeclaration, Vector<Source> sources, GC::Ptr<GC::Function<void(RefPtr<Gfx::Typeface const>)>> on_load = {});

    virtual ~FontLoader();

    void start_loading_next_source();

    bool is_loading() const;
    void did_request_for_rendering();
    bool may_finish_from_cache() const;
    bool has_started_request() const;
    bool has_received_font_data() const { return m_has_received_font_data; }

    void subscribe(GC::Ref<GC::Function<void(RefPtr<Gfx::Typeface const>)>>);

private:
    virtual void visit_edges(Visitor&) override;

    void font_did_load_or_fail(RefPtr<Gfx::Typeface const>);

    GC::Ref<FontComputer> m_font_computer;
    RuleOrDeclaration m_rule_or_declaration;
    RefPtr<Gfx::Typeface const> m_typeface;
    Vector<Source> m_sources;
    GC::Ptr<Fetch::Infrastructure::FetchController> m_fetch_controller;
    Vector<GC::Ref<GC::Function<void(RefPtr<Gfx::Typeface const>)>>> m_subscribers;
    Optional<DOM::DocumentLoadEventDelayer> m_document_load_event_delayer;
    bool m_has_completed { false };
    bool m_has_received_font_data { false };
};

class WEB_API FontComputer final : public GC::Cell {
    GC_CELL(FontComputer, GC::Cell);
    GC_DECLARE_ALLOCATOR(FontComputer);

public:
    explicit FontComputer(HTML::EnvironmentSettingsObject&);
    explicit FontComputer(DOM::Document&);

    bool has_document() const { return m_document != nullptr; }
    DOM::Document& document() { return *m_document; }
    DOM::Document const& document() const { return *m_document; }

    static Gfx::Font const& initial_font();
    bool should_defer_initial_paint();
    bool has_completed_initial_paint() const { return m_has_completed_initial_paint; }
    bool initial_paint_had_pending_fonts() const { return m_initial_paint_had_pending_fonts; }

    void did_load_font(Utf16FlyString const& family_name);
    void did_load_font(FontFaceKey const&);
    // The style update that flew has been drained, so the styles it computed are the elements' own.
    void did_end_flown_style_drain();
    void take_in_resolutions_against_older_tables();

    void register_font_face(NonnullRefPtr<FontFaceState>);
    void unregister_font_face(NonnullRefPtr<FontFaceState>);
    void synchronize_font_face_order(Vector<NonnullRefPtr<FontFaceState>> const&);

    GC::Ptr<FontLoader> load_font_face(ReadonlySpan<FontLoader::Source>, RefPtr<StyleSheetState>, GC::Ptr<GC::Function<void(RefPtr<Gfx::Typeface const>)>> on_load = {});

    void load_fonts_from_sheet(StyleSheetState&);
    void unload_fonts_from_sheet(StyleSheetState&);
    // An @font-feature-values rule reaches the elements of every tree scope its sheet is in, where @font-face only
    // reaches the document's font source, so its sheet forgets what was built from it whoever owns the sheet.
    void forget_font_feature_values_of(ReadonlySpan<Utf16FlyString> family_names);
    void forget_font_feature_values_declared_by(RustRuleView const&);
    void forget_font_feature_values_declared_in(StyleSheetState const&);

    u64 environment_generation() const { return m_environment_generation; }

    // What a font resolution reads: the @font-face table at the current font environment generation, and the cascades
    // resolved for this document. Inside a font face change batch the live table moves ahead of it, and the generation
    // catches up when the batch ends; nothing resolves a font in between.
    [[nodiscard]] StyleEngineFFI::FontComputerState const& published_state() const;

private:
    virtual void visit_edges(Visitor&) override;
    virtual void finalize() override;

    // The one funnel: every change to what a font resolution would answer passes through here.
    void bump_environment_generation();
    void clear_computed_font_cache(Utf16FlyString const& family_name);

    void begin_font_face_change_batch();
    void end_font_face_change_batch();
    void invalidate_changed_font_cascades(Vector<Utf16FlyString> const& family_names);
    void record_font_input_changes(ReadonlySpan<Utf16FlyString> family_names, ReadonlySpan<Gfx::FontCascadeList const*> font_lists);
    // A cascade waiting on faces that loaded, and the cascade the newer @font-face table resolves its request to, which
    // filling the loaded faces into the first makes it select as.
    struct LoadedFaceFill {
        NonnullRefPtr<Gfx::FontCascadeList const> font_list;
        NonnullRefPtr<Gfx::FontCascadeList const> resolved;
    };
    void fill_loaded_font_faces(Vector<LoadedFaceFill>);
    void prepare_font_style_inputs();

    void publish_font_feature_values() const;
    void publish_font_faces_if_needed() const;

    GC::Ptr<DOM::Document> m_document;
    GC::Ptr<HTML::EnvironmentSettingsObject> m_environment_settings_object;

    HashMap<FontFaceKey, Vector<NonnullRefPtr<FontFaceState>>> m_font_faces;
    HashMap<String, GC::Ref<FontLoader>> m_loaders_by_source;

    StyleEngineFFI::FontComputerState* m_state { nullptr };
    mutable bool m_has_published_font_faces { false };
    mutable bool m_has_published_font_feature_values { false };

    bool m_has_completed_initial_paint { false };
    bool m_initial_paint_had_pending_fonts { false };
    u32 m_font_face_change_batch_depth { 0 };
    u64 m_environment_generation { 0 };
    Vector<Utf16FlyString> m_batched_font_face_change_families;
    // What font resolution answers changed beside a style update that flew, which computed styles from the old
    // answers: the elements that use the changed fonts are found once the transaction's drain installed them.
    Vector<Utf16FlyString> m_font_families_changed_beside_flown_transaction;
    Vector<Gfx::FontCascadeList const*> m_font_lists_changed_beside_flown_transaction;
    Vector<LoadedFaceFill> m_loaded_face_fills_beside_flown_transaction;
};

// NB: This takes the relevant settings object of the global object.
WEB_API Optional<FontComputer&> font_computer_for_font_source(HTML::EnvironmentSettingsObject&);

}
