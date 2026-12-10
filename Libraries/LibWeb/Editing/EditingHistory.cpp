/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibGfx/Color.h>
#include <LibWeb/CSS/CSSGroupingRule.h>
#include <LibWeb/CSS/CSSRuleList.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/CSSStyleSheet.h>
#include <LibWeb/CSS/StyleSheetList.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWeb/UIEvents/InputTypes.h>

namespace Web::Editing {

// INTEROP: Chromium fires a non-cancelable input event with inputType "historyUndo" or "historyRedo" at the undo step's
//          editing host after applying it, for both execCommand() and the keyboard shortcuts. Its keyboard undo/redo
//          dispatches a cancelable beforeinput event with the same inputType before touching anything.
bool RustEditingHooks::dispatch_history_input_event(DOM::Node* editing_host, DOM::RustFFI::HistoryAction action, bool before_input)
{
    UIEvents::InputEventOptions event_init;
    event_init.cancelable = before_input;
    event_init.input_type = action == DOM::RustFFI::HistoryAction::Undo ? UIEvents::InputTypes::historyUndo : UIEvents::InputTypes::historyRedo;
    auto event = UIEvents::create_input_event_from_platform_event(before_input ? UIEvents::EventNames::beforeinput : HTML::EventNames::input, event_init);
    return editing_host->dispatch_event(event);
}

void RustEditingHooks::editing_history_state_changed(DOM::Node* document, bool can_undo, bool can_redo)
{
    document->document().page().client().page_did_update_editing_history_state(can_undo, can_redo);
}

void RustEditingHooks::text_area_record_user_edit(DOM::Node* text_area, size_t previous_value)
{
    as<HTML::HTMLTextAreaElement>(*text_area).record_user_edit(Utf16String::from_raw(previous_value));
}

DOM::Node* RustEditingHooks::create_element_named(DOM::Node* document, size_t local_name, DOM::RustFFI::ElementCreation creation)
{
    auto& owner_document = as<DOM::Document>(*document);
    auto name = Utf16FlyString::from_raw(local_name);
    // NB: No custom element definition has the name of an HTML element, so creating one runs no script, and throws
    //     nothing.
    if (creation == DOM::RustFFI::ElementCreation::CreateElementMethod)
        return MUST(owner_document.create_element(name, DOM::Document::ElementCreationOptions {})).ptr();
    return MUST(DOM::create_element(owner_document, name, Namespace::HTML)).ptr();
}

void RustEditingHooks::set_inline_style_property(DOM::Node* element, u16 property, size_t value)
{
    auto& target = as<DOM::Element>(*element);
    auto property_id = static_cast<CSS::PropertyID>(property);
    if (!value) {
        if (auto inline_style = target.inline_style())
            (void)MUST(inline_style->remove_property(property_id));
        return;
    }
    MUST(target.style()->set_property(property_id, Utf16String::from_raw(value)));
}

// https://drafts.csswg.org/css-color/#parse-a-css-color-value
// NB: A system color or currentColor resolves to its value at context, if given.
bool RustEditingHooks::parse_a_css_color(size_t value, DOM::Node* context, u32* rgba, u8* flags)
{
    auto color = parse_css_value(CSS::Parser::ParsingParams {}, Utf16String::from_raw(value), CSS::PropertyID::Color);
    *flags = 0;
    if (!color)
        return false;
    if (color->to_keyword() == CSS::Keyword::Currentcolor)
        *flags |= DOM::RustFFI::CSS_COLOR_IS_CURRENT_COLOR;
    if (color->color_depends_on_context())
        *flags |= DOM::RustFFI::CSS_COLOR_DEPENDS_ON_CONTEXT;
    if (!color->has_color())
        return false;
    CSS::ColorResolutionStyle resolution_style;
    if (context) {
        GC::Ptr<DOM::Element const> element = is<DOM::Element>(*context) ? static_cast<DOM::Element const*>(context) : context->parent_element().ptr();
        if (element)
            resolution_style = CSS::ColorResolutionStyle::for_element(DOM::AbstractElement { *element });
    }
    Optional<Color> resolved_color = color->to_color(resolution_style);
    if (!resolved_color.has_value())
        return false;
    *rgba = resolved_color->value();
    return true;
}

// NB: This looks at the rules that match element, and not at the cascade, so it also finds rules that are overridden.
bool RustEditingHooks::author_style_sheet_sets_white_space(DOM::Node* node)
{
    auto& element = as<DOM::Element>(*node);
    auto rule_list_sets_white_space = [&](auto& self, CSS::CSSRuleList& rules) -> bool {
        for (size_t index = 0; index < rules.length(); ++index) {
            auto* rule = rules.item(index);
            if (auto* style_rule = as_if<CSS::CSSStyleRule>(rule); style_rule
                && style_rule->style()->has_property(CSS::PropertyID::WhiteSpaceCollapse)) {
                auto matches = element.matches(style_rule->selector_text());
                if (!matches.is_error() && matches.value())
                    return true;
            }
            if (auto* grouping_rule = as_if<CSS::CSSGroupingRule>(rule); grouping_rule && self(self, grouping_rule->css_rules()))
                return true;
        }
        return false;
    };

    for (auto const& style_sheet : element.document().style_scope().style_sheets()) {
        if (style_sheet->disabled() || !style_sheet->is_origin_clean())
            continue;
        if (rule_list_sets_white_space(rule_list_sets_white_space, style_sheet->rules()))
            return true;
    }
    return false;
}

DOM::Node* RustEditingHooks::create_contextual_fragment(DOM::AbstractRange* range, size_t html)
{
    auto& live_range = static_cast<DOM::Range&>(*range);
    ProxyMutationScope mutation_scope { *live_range.start_container() };
    auto result = live_range.create_contextual_fragment(Utf16String::from_raw(html).to_utf8_but_should_be_ported_to_utf16());
    if (result.is_exception())
        return nullptr;
    return result.release_value().ptr();
}

// NB: A page may edit for the user, such as with execCommand("insertText") from a keydown handler, or from the click
//     handler of a toolbar button, which gives the window transient activation. That edit is the user's, unlike one a
//     script makes on its own.
bool RustEditingHooks::script_edits_for_the_user(DOM::Node* document)
{
    if (Web::EventHandler::is_handling_user_key_press_or_paste())
        return true;
    auto window = as<DOM::Document>(*document).window();
    return window && window->has_transient_activation();
}

void RustEditingHooks::did_make_user_edit(DOM::Node* document)
{
    as<DOM::Document>(*document).did_make_user_edit();
}

bool RustEditingHooks::perform_clipboard_action(DOM::Node* node, bool cut)
{
    auto& document = as<DOM::Document>(*node);
    // NB: See the note about edits for the user in exec_command() in Rust/src/editing/exec_command.rs.
    auto was_inside_script_edit_on_its_own = document.is_inside_script_edit_on_its_own();
    document.set_inside_script_edit_on_its_own(!script_edits_for_the_user(node));
    ScopeGuard restore_script_edit_state = [&] { document.set_inside_script_edit_on_its_own(was_inside_script_edit_on_its_own); };
    auto navigable = document.navigable();
    if (!navigable || navigable->active_document().ptr() != &document)
        return false;
    auto trigger = Web::EventHandler::ClipboardActionTrigger::Script;
    if (!cut)
        return navigable->event_handler().perform_copy_action(trigger);
    return navigable->event_handler().perform_cut_action(trigger);
}

void RustEditingHooks::edit_text_control(DOM::Node* element, DOM::RustFFI::EditingCommand command, size_t raw_value)
{
    using EditingCommand = DOM::RustFFI::EditingCommand;
    HTML::FormAssociatedTextControlElement& control = is<HTML::HTMLInputElement>(*element)
        ? static_cast<HTML::FormAssociatedTextControlElement&>(as<HTML::HTMLInputElement>(*element))
        : as<HTML::HTMLTextAreaElement>(*element);
    auto value = Utf16String::from_raw(raw_value);

    // NB: See the note at CursorRevealAfterEdit.
    using CursorRevealAfterEdit = HTML::FormAssociatedTextControlElement::CursorRevealAfterEdit;
    control.set_cursor_reveal_after_edit(CursorRevealAfterEdit::InNextRenderingUpdate);
    ScopeGuard reveal_cursor_immediately_again = [&] {
        control.set_cursor_reveal_after_edit(CursorRevealAfterEdit::Immediately);
    };

    if (command == EditingCommand::Delete) {
        control.handle_delete(UIEvents::InputTypes::deleteContentBackward);
    } else if (command == EditingCommand::ForwardDelete) {
        control.handle_delete(UIEvents::InputTypes::deleteContentForward);
    } else if (command == EditingCommand::InsertText) {
        control.handle_insert(UIEvents::InputTypes::insertText, value);
    } else if (command == EditingCommand::InsertHTML) {
        // NB: A text control can only contain text, so insert the text of the HTML. Parse it with a div as the
        //     context element, since a textarea as the context element would parse it as text.
        auto context = MUST(DOM::create_element(control.text_control_to_html_element().document(), HTML::TagNames::div, Namespace::HTML));
        auto fragment = HTML::HTMLParser::parse_html_fragment(context, value);
        auto text = fragment.is_error() ? Utf16String {} : fragment.value()->text_content().value_or({});
        control.handle_insert(UIEvents::InputTypes::insertText, text);
    } else if (command == EditingCommand::InsertLineBreak) {
        control.handle_insert(UIEvents::InputTypes::insertLineBreak, u"\n"sv);
    } else if (command == EditingCommand::InsertParagraph) {
        control.handle_insert(UIEvents::InputTypes::insertParagraph, u"\n"sv);
    } else if (command == EditingCommand::SelectAll) {
        control.select_all();
    } else {
        VERIFY_NOT_REACHED();
    }
}

void RustEditingHooks::finish_editing_command(DOM::Node* node, DOM::Node* editing_host, u8 tasks, size_t input_type, size_t data)
{
    auto& document = as<DOM::Document>(*node);
    queue_editing_tasks(document, tasks);

    if (input_type) {
        UIEvents::InputEventOptions event_init;
        event_init.input_type = Utf16FlyString::from_raw(input_type);
        if (data)
            event_init.data = Utf16String::from_raw(data);

        // https://w3c.github.io/uievents/#dom-inputevent-iscomposing
        // true if the input event occurs as part of a composition session; that is, after a compositionstart event and
        // before the corresponding compositionend event.
        event_init.is_composing = document.is_input_method_composing();

        auto event = UIEvents::create_input_event_from_platform_event(HTML::EventNames::input, event_init, {}, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(document)));
        editing_host->dispatch_event(event);
    }

    if (auto selection = document.get_selection())
        selection->scroll_focus_into_view();
}

void RustEditingHooks::request_spell_check(DOM::Node* node, u64 request_id, size_t text)
{
    auto& document = as<DOM::Document>(*node);
    document.page().request_spell_check(Utf16String::from_raw(text), GC::create_function(document.heap(), GC::captures(GC::Weak<DOM::Document> { document }, request_id), [](auto& document, auto& request_id, Vector<SpellingError> errors) {
        auto strong_document = document.ptr();
        if (!strong_document)
            return;
        Vector<DOM::RustFFI::SpellingError> ranges;
        ranges.ensure_capacity(errors.size());
        for (auto const& error : errors)
            ranges.unchecked_append({ .offset = error.offset, .length = error.length });
        queue_editing_tasks(*strong_document, DOM::RustFFI::rust_editing_did_check_spelling(strong_document.ptr(), request_id, ranges.span()));
        strong_document->page().notify_spell_check_progress();
    }));
}

bool RustEditingHooks::is_accepted_spelling_word(DOM::Node* document, size_t word)
{
    auto word_string = Utf16String::from_raw(word);
    return document->document().page().is_accepted_spelling_word(word_string.utf16_view());
}

void RustEditingHooks::spelling_markers_changed(DOM::Node* document)
{
    as<DOM::Document>(*document).note_spelling_markers_changed();
}

void RustEditingHooks::request_writing_suggestion(DOM::Node* node, u64 request_id, size_t text, u32 caret_offset)
{
    auto& document = as<DOM::Document>(*node);
    document.page().request_writing_suggestion(Utf16String::from_raw(text), caret_offset, GC::create_function(document.heap(), GC::captures(GC::Weak<DOM::Document> { document }, request_id), [](auto& document, auto& request_id, Optional<WritingSuggestion> suggestion) {
        auto strong_document = document.ptr();
        if (!strong_document)
            return;
        if (suggestion.has_value())
            DOM::RustFFI::rust_editing_did_receive_writing_suggestion(strong_document.ptr(), request_id, true, suggestion->replacement_start, suggestion->replacement_length, suggestion->text.raw_identity());
        else
            DOM::RustFFI::rust_editing_did_receive_writing_suggestion(strong_document.ptr(), request_id, false, 0, 0, 0);
        strong_document->page().notify_writing_suggestion_progress();
    }));
}

void RustEditingHooks::writing_suggestion_changed(DOM::Node* node, DOM::Node* old_text, DOM::Node* new_text, size_t offset, size_t remainder)
{
    auto invalidate = [](DOM::Node* text) {
        if (text && text->parent())
            text->parent()->set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::WritingSuggestionChange);
    };
    invalidate(old_text);
    auto remainder_string = new_text ? Utf16String::from_raw(remainder) : Utf16String {};
    Layout::publish_writing_suggestion(as<DOM::Document>(*node), as_if<DOM::Text>(new_text), offset, remainder_string.utf16_view());
    invalidate(new_text);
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

void dismiss_writing_suggestion(DOM::Document& document)
{
    // NB: Only a document whose writing suggestion follows the caret has one showing or on its way.
    if (document.editing_follows_caret())
        DOM::RustFFI::rust_editing_dismiss_writing_suggestion(&document);
}

u8 editing_services(DOM::Document& document)
{
    u8 services = 0;
    if (document.page().spell_checking_available())
        services |= DOM::RustFFI::EDITING_SERVICE_SPELL_CHECKING;
    if (document.page().writing_suggestions_available())
        services |= DOM::RustFFI::EDITING_SERVICE_WRITING_SUGGESTIONS;
    if (auto window = document.window(); window && window->has_transient_activation())
        services |= DOM::RustFFI::EDITING_SERVICE_TRANSIENT_ACTIVATION;
    if (document.is_input_method_composing())
        services |= DOM::RustFFI::EDITING_SERVICE_INPUT_METHOD_COMPOSING;
    return services;
}

void did_user_edit_text_control(DOM::Node& control)
{
    auto& document = control.document();
    // OPTIMIZATION: Neither does anything while the page can neither check spelling nor suggest text.
    if (!document.page().spell_checking_available() && !document.page().writing_suggestions_available())
        return;
    queue_editing_tasks(document, DOM::RustFFI::rust_editing_did_user_edit(&control, editing_services(document)));
}

void queue_editing_tasks(DOM::Document& document, u8 tasks)
{
    for (u8 task = 1; task && task <= tasks; task <<= 1) {
        if (!(tasks & task))
            continue;
        HTML::queue_global_task(HTML::Task::Source::UserInteraction, HTML::relevant_settings_object(document), GC::create_function(document.heap(), GC::captures(GC::Weak<DOM::Document> { document }, task), [](auto& document, auto& task) {
            auto strong_document = document.ptr();
            if (!strong_document)
                return;
            queue_editing_tasks(*strong_document, DOM::RustFFI::rust_editing_run_task(strong_document.ptr(), task, editing_services(*strong_document)));
            if (task & (DOM::RustFFI::EDITING_TASK_SPELL_TYPING_CHECK | DOM::RustFFI::EDITING_TASK_SPELL_EXEMPT_WORD_CHECK))
                strong_document->page().notify_spell_check_progress();
            else
                strong_document->page().notify_writing_suggestion_progress();
        }));
    }
}

ProxyMutationScope::ProxyMutationScope(DOM::Node& node)
    : m_document(node.document())
    , m_entered(m_document->has_editing_history())
{
    if (m_entered)
        DOM::RustFFI::rust_editing_history_proxy_mutation_scope(m_document.ptr(), true);
}

ProxyMutationScope::~ProxyMutationScope()
{
    if (m_entered)
        DOM::RustFFI::rust_editing_history_proxy_mutation_scope(m_document.ptr(), false);
}

}
