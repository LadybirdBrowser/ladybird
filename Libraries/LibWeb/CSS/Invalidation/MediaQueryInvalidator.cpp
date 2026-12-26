/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/RootHashTable.h>
#include <LibWeb/CSS/Invalidation/MediaQueryInvalidator.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS::Invalidation {

// Re-evaluate every media query and report what moved.
//
// A condition coming true or stopping being true is a program input, and StyleEngine routes it to the
// rules it gates and the elements those decide for. Nothing here marks style: what it does is
// evaluate the queries, reload fonts whose availability the new match state changes, publish the
// conditions, and drop the scope's cached rule set.
void evaluate_media_rules_and_publish_conditions(DOM::Document& document)
{
    HTML::note_rendering_trace_event("media rules evaluated"sv);

    GC::RootHashTable<GC::Ref<DOM::Node>> scopes_with_changed_layer_order;
    // OPTIMIZATION: A sheet that many shadow roots adopt is evaluated once, not once per root. Its evaluation is the
    //               same for every scope that owns it, and the changes it finds go to all of them below.
    HashTable<StyleSheetState*> evaluated_author_sheets;
    Function<void(StyleSheetState&)> evaluate_author_sheet = [&](StyleSheetState& style_sheet) {
        if (evaluated_author_sheets.set(&style_sheet) != HashSetResult::InsertedNewEntry)
            return;
        Parser::ValueParserFFI::NativeStyleSheetMediaEvaluation result {};
        if (!style_sheet.evaluate_media_queries(document, result))
            return;
        if (result.font_rule_inputs_changed)
            StyleEngineFFI::rust_sheet_fonts_changed(style_sheet.native_sheet().handle(), nullptr, StyleEngineFFI::FfiSheetFontsChange::MediaQueries);
        // The evaluation recorded the changed rule conditions already; publish the sheet gate too.
        StyleEngineFFI::rust_sheet_record_conditions_for_owners(style_sheet.native_sheet().handle());
        style_sheet.for_each_owning_style_scope([&](StyleScope const& style_scope) {
            if (result.style_cache_inputs_changed)
                StyleEngineFFI::rust_style_scope_sheet_changed(&style_scope.node(), style_sheet.has_counter_style_rules());
            if (result.layer_order_inputs_changed) {
                scopes_with_changed_layer_order.set(style_scope.node());
                // NB: The layer order decides which of the @property rules for a name registers it.
                if (style_scope.node().is_document())
                    document.set_needs_registered_properties_cache_update();
            }
        });
    };
    document.style_scope().for_each_active_css_style_sheet(evaluate_author_sheet);

    bool user_layer_order_changed = false;
    for (auto origin : { CascadeOrigin::UserAgent, CascadeOrigin::User }) {
        document.style_scope().for_each_stylesheet(origin, [&](CSS::StyleSheetState& style_sheet) {
            Parser::ValueParserFFI::NativeStyleSheetMediaEvaluation result {};
            auto changed = style_sheet.evaluate_media_queries(document, result);
            if (origin == CascadeOrigin::User && result.layer_order_inputs_changed)
                user_layer_order_changed = true;
            StyleEngineFFI::rust_sheet_record_rule_conditions(style_sheet.native_sheet().handle(), &document);

            if (!changed)
                return;
            document.style_scope().invalidate_style_cache();
            document.style_scope().invalidate_counter_style_cache();
            StyleEngineFFI::rust_sheet_fonts_changed(style_sheet.native_sheet().handle(), nullptr, StyleEngineFFI::FfiSheetFontsChange::MediaQueries);
        });
    }

    document.for_each_shadow_root([&](auto& shadow_root) {
        StyleScope { shadow_root }.for_each_active_css_style_sheet(evaluate_author_sheet);
    });

    Parser::ValueParserFFI::rust_style_sheets_evaluate_shared_compiled_media(document.style_computer().style_engine().host(), &document,
        [](void* document_pointer, void* evaluate, void (*call)(void*, Parser::ValueParserFFI::FfiMediaEnvironment)) {
            auto& document = *static_cast<DOM::Document*>(document_pointer);
            document.flush_deferred_style_change_event();
            MediaEnvironmentSnapshot environment { document };
            call(evaluate, environment.ffi_environment(&document.steady_viewport_for_media_rules()));
        });

    for (auto scope : scopes_with_changed_layer_order)
        StyleEngineFFI::rust_style_scope_publish_cascade_layer_order(scope.ptr());
    if (user_layer_order_changed && !scopes_with_changed_layer_order.contains(document))
        StyleEngineFFI::rust_style_scope_publish_cascade_layer_order(&document);
    if (scopes_with_changed_layer_order.contains(document))
        StyleEngineFFI::rust_sheet_fonts_changed(nullptr, &document, StyleEngineFFI::FfiSheetFontsChange::ConnectedFontOrder);
}

}
