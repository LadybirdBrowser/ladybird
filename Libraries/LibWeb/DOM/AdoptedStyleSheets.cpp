/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleSheet.h>
#include <LibWeb/CSS/FontFaceSet.h>
#include <LibWeb/CSS/Invalidation/AdoptedStyleSheetInvalidator.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/AdoptedStyleSheets.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::DOM {

extern "C" {
// Defined in Bindings/Rust/src/dom/adopted_style_sheets.rs.
GC::ForeignCell* web_dom_create_adopted_style_sheets(HTML::EnvironmentSettingsObject&, Node&);
void web_dom_for_each_adopted_style_sheet(GC::ForeignCell&, void* context, void (*callback)(void*, CSS::CSSStyleSheet*));
void web_dom_clear_adopted_style_sheets(GC::ForeignCell&);

// Called by Bindings/Rust/src/dom/adopted_style_sheets.rs.
bool web_dom_adopted_style_sheet_is_constructed(CSS::CSSStyleSheet*);
bool web_dom_adopted_style_sheet_was_constructed_for(CSS::CSSStyleSheet*, Node*);
bool web_dom_adopted_style_sheet_is_owned_by(CSS::CSSStyleSheet*, Node*);
void web_dom_adopted_style_sheet_attached(Node*, CSS::CSSStyleSheet*, CSS::CSSStyleSheet* before);
void web_dom_adopted_style_sheet_detached(Node*, CSS::CSSStyleSheet*);
void web_dom_adopted_style_sheets_changed(Node*);
GC::ForeignCell* web_dom_node_adopted_style_sheets(Node*);
}

GC::Ref<GC::ForeignCell> AdoptedStyleSheetsAccess::adopted_style_sheets(Document& document)
{
    return document.adopted_style_sheets();
}

GC::Ref<GC::ForeignCell> AdoptedStyleSheetsAccess::adopted_style_sheets(ShadowRoot& shadow_root)
{
    return shadow_root.adopted_style_sheets();
}

GC::Ref<GC::ForeignCell> create_adopted_style_sheets_list(Node& document_or_shadow_root)
{
    return *web_dom_create_adopted_style_sheets(document_or_shadow_root.document().relevant_settings_object(), document_or_shadow_root);
}

void for_each_adopted_style_sheet(GC::ForeignCell& adopted_style_sheets, Function<void(CSS::StyleSheetState&)> const& callback)
{
    web_dom_for_each_adopted_style_sheet(adopted_style_sheets, const_cast<Function<void(CSS::StyleSheetState&)>*>(&callback), [](void* context, CSS::CSSStyleSheet* style_sheet) {
        (*static_cast<Function<void(CSS::StyleSheetState&)>*>(context))(style_sheet->state());
    });
}

void clear_adopted_style_sheets(GC::ForeignCell& adopted_style_sheets)
{
    web_dom_clear_adopted_style_sheets(adopted_style_sheets);
}

bool web_dom_adopted_style_sheet_is_constructed(CSS::CSSStyleSheet* style_sheet)
{
    return style_sheet->state().constructed();
}

bool web_dom_adopted_style_sheet_was_constructed_for(CSS::CSSStyleSheet* style_sheet, Node* document_or_shadow_root)
{
    return style_sheet->state().constructor_document().ptr() == &document_or_shadow_root->document();
}

bool web_dom_adopted_style_sheet_is_owned_by(CSS::CSSStyleSheet* style_sheet, Node* document_or_shadow_root)
{
    return style_sheet->state().owning_documents_or_shadow_roots().contains(document_or_shadow_root);
}

void web_dom_adopted_style_sheet_attached(Node* document_or_shadow_root, CSS::CSSStyleSheet* style_sheet, CSS::CSSStyleSheet* before)
{
    auto& state = style_sheet->state();
    auto* following = before ? &before->state() : nullptr;
    // The injected author sheets of a document cascade after its adopted sheets.
    if (auto* document = as_if<Document>(*document_or_shadow_root); !following && document)
        following = document->style_scope().first_injected_author_style_sheet();
    CSS::record_stylesheet_attached(state, *document_or_shadow_root, following);
    CSS::Invalidation::invalidate_style_after_adopting_style_sheet(*document_or_shadow_root, state);
}

void web_dom_adopted_style_sheet_detached(Node* document_or_shadow_root, CSS::CSSStyleSheet* style_sheet)
{
    auto& state = style_sheet->state();
    CSS::record_stylesheet_detached(state, *document_or_shadow_root);
    CSS::Invalidation::invalidate_style_after_removing_adopted_style_sheet(*document_or_shadow_root, state);
}

void web_dom_adopted_style_sheets_changed(Node* document_or_shadow_root)
{
    // The indexed algorithms run before the backing list changes. Font matching needs the resulting sheet order.
    if (auto* document = as_if<Document>(*document_or_shadow_root))
        document->fonts()->synchronize_css_connected_font_order();
}

GC::ForeignCell* web_dom_node_adopted_style_sheets(Node* node)
{
    if (auto* document = as_if<Document>(*node))
        return AdoptedStyleSheetsAccess::adopted_style_sheets(*document).ptr();
    return AdoptedStyleSheetsAccess::adopted_style_sheets(as<ShadowRoot>(*node)).ptr();
}

}
