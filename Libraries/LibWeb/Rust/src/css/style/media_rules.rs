/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Evaluating the media queries of every style sheet of a document.

use crate::animations::rendering_trace::note_rendering_trace_event;
use crate::css::style::non_author_sheets::{NonAuthorOrigin, non_author_sheets};
use crate::css::style::scope_sheets::{
    FfiScopeSheets, for_each_sheet, has_counter_style_rules, invalidate_counter_style_cache, invalidate_style_cache,
    publish_cascade_layer_order, scope_sheet_changed,
};
use crate::css::style::shared_sheets::evaluate_shared_compiled_media;
use crate::css::style::sheet_input::{
    FfiSheetFontsChange, MediaEnvironmentReaders, evaluate_media_queries, flush_deferred_style_change_event, host_of,
    record_conditions_for_owners, record_stylesheet_rule_conditions, sheet_fonts, sheet_fonts_of_document,
    with_media_environment,
};
use crate::css::style_sheet::NativeStyleSheet;
use crate::dom::document_shadow_roots::shadow_roots;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::fast_hash::FastSet;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The style scopes whose cascade layer order changed, each once.
struct ChangedLayerOrder<'a, 'list> {
    scopes: &'a mut RootedNodes<'list>,
    seen: FastSet<NodeRef>,
}

impl ChangedLayerOrder<'_, '_> {
    fn insert(&mut self, scope: NodeRef) {
        if self.seen.insert(scope) {
            self.scopes.push(scope);
        }
    }
}

/// Re-evaluates every media query of the sheets of `document` and reports what moved.
///
/// A condition coming true or stopping being true is a program input, and StyleEngine routes it to the rules it gates
/// and the elements those decide for. Nothing here marks style: what it does is evaluate the queries, reload fonts
/// whose availability the new match state changes, publish the conditions, and drop the scope's cached rule set.
pub(super) fn evaluate_media_queries_of_sheets(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    note_rendering_trace_event("media rules evaluated");
    flush_deferred_style_change_event(main_thread, document);

    with_rooted_nodes(main_thread, |main_thread, scopes| {
        // OPTIMIZATION: A sheet that many shadow roots adopt is evaluated once, not once per root. Its evaluation is
        //               the same for every scope that owns it, and the changes it finds go to all of them below.
        let mut evaluated = FastSet::default();
        let mut changed = ChangedLayerOrder {
            scopes,
            seen: FastSet::default(),
        };
        for scope in core::iter::once(document).chain(shadow_roots(document)) {
            for_each_sheet(scope, FfiScopeSheets::Active, &mut |sheet| {
                if evaluated.insert(sheet.identity()) {
                    evaluate_author_sheet(main_thread, document, sheet, &mut changed);
                }
            });
        }

        let user_layer_order_changed = evaluate_non_author_sheets(main_thread, document);

        evaluate_shared_compiled_media(host_of(document), &mut |visit| {
            with_media_environment(document, MediaEnvironmentReaders::MediaRules, visit);
        });

        let document_layer_order_changed = changed.seen.contains(&document);
        if user_layer_order_changed {
            changed.insert(document);
        }
        for index in 0..changed.scopes.len() {
            publish_cascade_layer_order(main_thread, changed.scopes.get(index), None);
        }
        if document_layer_order_changed {
            sheet_fonts_of_document(main_thread, document, FfiSheetFontsChange::ConnectedFontOrder);
        }
    });
}

fn evaluate_author_sheet(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    sheet: &NativeStyleSheet,
    changed: &mut ChangedLayerOrder<'_, '_>,
) {
    let result = evaluate_media_queries(main_thread, sheet, document);
    if !result.any_changed {
        return;
    }
    if result.font_rule_inputs_changed {
        sheet_fonts(main_thread, sheet, None, FfiSheetFontsChange::MediaQueries);
    }
    // The evaluation recorded the changed rule conditions already; publish the sheet gate too.
    record_conditions_for_owners(main_thread, sheet);
    for index in 0..sheet.engine.owners.len() {
        let scope = sheet.engine.owners.get(index);
        if result.style_cache_inputs_changed {
            scope_sheet_changed(scope, has_counter_style_rules(sheet));
        }
        if result.layer_order_inputs_changed {
            changed.insert(scope);
            // NB: The layer order decides which of the @property rules for a name registers it.
            if scope.is_document() {
                document.document_core().set_needs_registered_properties_cache_update();
            }
        }
    }
}

/// Evaluates the user agent and user sheets, and answers whether the layer order of the user sheets changed.
fn evaluate_non_author_sheets(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    let mut user_layer_order_changed = false;
    for origin in [NonAuthorOrigin::UserAgent, NonAuthorOrigin::User] {
        non_author_sheets(document, origin, &mut |sheet| {
            let result = evaluate_media_queries(main_thread, sheet, document);
            user_layer_order_changed |= origin == NonAuthorOrigin::User && result.layer_order_inputs_changed;
            record_stylesheet_rule_conditions(main_thread, sheet, document, true);
            if result.any_changed {
                invalidate_style_cache(document);
                invalidate_counter_style_cache(document);
                sheet_fonts(main_thread, sheet, None, FfiSheetFontsChange::MediaQueries);
            }
        });
    }
    user_layer_order_changed
}
