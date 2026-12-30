/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Selection/Selection.h>

namespace Web::Editing {

void RustEditingHooks::editing_history_state_changed(DOM::Node* document, bool can_undo, bool can_redo)
{
    document->document().page().client().page_did_update_editing_history_state(can_undo, can_redo);
}

void RustEditingHooks::set_inline_style_property(DOM::Node* element, u16 property, size_t value)
{
    auto& target = as<DOM::Element>(*element);
    auto property_id = static_cast<CSS::PropertyID>(property);
    if (!value) {
        if (auto inline_style = target.inline_style())
            inline_style->set_property(property_id, {});
        return;
    }
    target.style()->set_property(property_id, Utf16String::from_raw(value));
}

void RustEditingHooks::did_make_user_edit(DOM::Node* document)
{
    as<DOM::Document>(*document).did_make_user_edit();
}

void RustEditingHooks::scroll_selection_focus_into_view(DOM::Node* document)
{
    if (auto selection = as<DOM::Document>(*document).get_selection())
        selection->scroll_focus_into_view();
}

void RustEditingHooks::writing_suggestion_changed(DOM::Node* text)
{
    if (text->parent())
        text->parent()->set_needs_layout_tree_update(DOM::RustFFI::LayoutTreeUpdateReason::WritingSuggestionChange);
}

// Whether layout draws a suggestion in the text. Text that a ::first-letter may split gets none, so a suggestion there
// would be one the user can't see.
bool RustEditingHooks::can_draw_writing_suggestion_at(DOM::Node* text)
{
    if (text->style_node_id().value() == 0)
        return false;
    for (auto const* ancestor = text->parent_or_shadow_host_node(); ancestor; ancestor = ancestor->parent_or_shadow_host_node()) {
        if (auto const* element = as_if<DOM::Element>(*ancestor); element && element->has_style(CSS::PseudoElement::FirstLetter))
            return false;
    }
    return true;
}

InputMethodSurroundingText input_method_surrounding_text(DOM::Document& document)
{
    auto text = DOM::RustFFI::rust_editing_input_method_surrounding_text(&document);
    return { text.cursor, text.anchor, Utf16String::adopt_raw(text.before), Utf16String::adopt_raw(text.after) };
}

void dismiss_writing_suggestion(DOM::Document& document)
{
    // NB: Only a document whose writing suggestion follows the caret has one showing or on its way.
    if (document.editing_follows_caret())
        DOM::RustFFI::rust_editing_dismiss_writing_suggestion(&document);
}

u8 web_page_editing_services(DOM::Node* node)
{
    auto& document = as<DOM::Document>(*node);
    u8 services = 0;
    if (document.page().spell_checking_available())
        services |= DOM::RustFFI::EDITING_SERVICE_SPELL_CHECKING;
    if (document.page().writing_suggestions_available())
        services |= DOM::RustFFI::EDITING_SERVICE_WRITING_SUGGESTIONS;
    if (auto window = document.window(); window && window->has_transient_activation())
        services |= DOM::RustFFI::EDITING_SERVICE_TRANSIENT_ACTIVATION;
    return services;
}

}
