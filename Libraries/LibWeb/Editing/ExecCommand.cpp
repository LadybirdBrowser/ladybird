/*
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/ScopeGuard.h>
#include <AK/TemporaryChange.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/EditingHostManager.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/CommandNames.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/Editing/SpellCheckController.h>
#include <LibWeb/Editing/VisiblePosition.h>
#include <LibWeb/Editing/WritingSuggestionController.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLLIElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWeb/UIEvents/InputTypes.h>

namespace Web::DOM {

using EditingCommand = RustFFI::EditingCommand;

static bool command_is_enabled(Document&, EditingCommand);

// https://w3c.github.io/editing/docs/execCommand/#properties-of-commands
static Optional<RustFFI::EditingCommandFacts> find_command(Utf16FlyString const& command)
{
    RustFFI::EditingCommandFacts facts;
    if (!RustFFI::rust_editing_find_command(command.raw_identity(), &facts))
        return {};
    return facts;
}

// https://w3c.github.io/editing/docs/execCommand/#dfn-map-an-edit-command-to-input-type-value
static Utf16FlyString mapped_value(EditingCommand command)
{
    switch (command) {
    case EditingCommand::BackColor:
        return "formatBackColor"_utf16_fly_string;
    case EditingCommand::Bold:
        return "formatBold"_utf16_fly_string;
    case EditingCommand::CreateLink:
        return "insertLink"_utf16_fly_string;
    case EditingCommand::Delete:
        return UIEvents::InputTypes::deleteContentBackward;
    case EditingCommand::FontName:
        return "formatFontName"_utf16_fly_string;
    case EditingCommand::ForeColor:
        return "formatFontColor"_utf16_fly_string;
    case EditingCommand::ForwardDelete:
        return UIEvents::InputTypes::deleteContentForward;
    case EditingCommand::Indent:
        return "formatIndent"_utf16_fly_string;
    case EditingCommand::InsertHorizontalRule:
        return "insertHorizontalRule"_utf16_fly_string;
    case EditingCommand::InsertLineBreak:
        return UIEvents::InputTypes::insertLineBreak;
    case EditingCommand::InsertOrderedList:
        return "insertOrderedList"_utf16_fly_string;
    case EditingCommand::InsertParagraph:
        return UIEvents::InputTypes::insertParagraph;
    case EditingCommand::InsertText:
        return UIEvents::InputTypes::insertText;
    case EditingCommand::InsertUnorderedList:
        return "insertUnorderedList"_utf16_fly_string;
    case EditingCommand::JustifyCenter:
        return "formatJustifyCenter"_utf16_fly_string;
    case EditingCommand::JustifyFull:
        return "formatJustifyFull"_utf16_fly_string;
    case EditingCommand::JustifyLeft:
        return "formatJustifyLeft"_utf16_fly_string;
    case EditingCommand::JustifyRight:
        return "formatJustifyRight"_utf16_fly_string;
    case EditingCommand::Outdent:
        return "formatOutdent"_utf16_fly_string;
    case EditingCommand::Redo:
        return UIEvents::InputTypes::historyRedo;
    case EditingCommand::Strikethrough:
        return "formatStrikeThrough"_utf16_fly_string;
    case EditingCommand::Superscript:
        return "formatSuperscript"_utf16_fly_string;
    case EditingCommand::Undo:
        return UIEvents::InputTypes::historyUndo;
    default:
        return {};
    }
}

// INTEROP: The editing commands act on the selection, but when a text control has focus, browsers apply the commands
//          that make sense for plain text to that text control instead, and disable the other commands.
static HTML::FormAssociatedTextControlElement* focused_text_control(Document& document)
{
    auto focused_area = document.focused_area();
    if (!focused_area)
        return nullptr;
    if (auto* input = as_if<HTML::HTMLInputElement>(*focused_area); input && input->has_selectable_text())
        return input;
    return as_if<HTML::HTMLTextAreaElement>(*focused_area);
}

static bool command_applies_to_text_control(EditingCommand command, HTML::FormAssociatedTextControlElement& control)
{
    if (first_is_one_of(command, EditingCommand::InsertLineBreak, EditingCommand::InsertParagraph))
        return is<HTML::HTMLTextAreaElement>(control.text_control_to_html_element());
    return first_is_one_of(command, EditingCommand::Delete, EditingCommand::ForwardDelete, EditingCommand::InsertHTML,
        EditingCommand::InsertText, EditingCommand::Redo, EditingCommand::SelectAll, EditingCommand::Undo);
}

static Optional<bool> query_command_enabled_in_text_control(Document& document, EditingCommand command)
{
    auto* control = focused_text_control(document);
    if (!control)
        return {};
    auto& element = control->text_control_to_html_element();

    // NB: These commands only change editing state, which only makes sense if the text control is in editable
    //     content.
    if (first_is_one_of(command, EditingCommand::DefaultParagraphSeparator, EditingCommand::StyleWithCSS, EditingCommand::UseCSS))
        return element.is_editable_or_editing_host();

    if (!command_applies_to_text_control(command, *control))
        return false;

    // NB: Undo and redo use the editing history, which also records the edits in text controls.
    if (first_is_one_of(command, EditingCommand::Undo, EditingCommand::Redo))
        return {};

    if (command == EditingCommand::SelectAll)
        return true;
    return as<HTML::FormAssociatedElement>(element).is_mutable();
}

static bool exec_command_in_text_control(HTML::FormAssociatedTextControlElement& control, EditingCommand command, Utf16View value)
{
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
    return true;
}

static bool is_clipboard_command(Utf16FlyString const& command)
{
    return command.is_one_of_ignoring_ascii_case(Editing::CommandNames::copy, Editing::CommandNames::cut);
}

// Whether the copy or cut command has selected content to act on.
static bool clipboard_command_is_enabled(Document& document, Utf16FlyString const& command)
{
    if (auto* control = focused_text_control(document)) {
        if (auto* input = as_if<HTML::HTMLInputElement>(control->text_control_to_html_element());
            input && input->type_state() == HTML::HTMLInputElement::TypeAttributeState::Password)
            return false;
        if (control->selection_start() == control->selection_end())
            return false;
        return !command.equals_ignoring_ascii_case(Editing::CommandNames::cut)
            || as<HTML::FormAssociatedElement>(control->text_control_to_html_element()).is_mutable();
    }
    auto range = Editing::active_range(document);
    if (!range || range->collapsed())
        return false;
    return !command.equals_ignoring_ascii_case(Editing::CommandNames::cut)
        || (range->start_container()->is_editable_or_editing_host() && range->end_container()->is_editable_or_editing_host());
}

// https://w3c.github.io/editing/docs/execCommand/#execcommand()
WebIDL::ExceptionOr<bool> Document::exec_command(Utf16FlyString const& command, [[maybe_unused]] bool show_ui, TrustedTypes::TrustedHTMLOrString const& trusted_value)
{
    // NB: Clipboard actions can delete through the internal editing entry point, but their script callbacks must
    //     not recursively execute public commands, including input listeners on text controls.
    if (m_inside_clipboard_exec_command)
        return false;

    // NB: An edit a script makes on its own is not one the user would lose. Whether it edits for the user is decided
    //     here, as an input listener may consume the window's transient activation while the command runs.
    TemporaryChange inside_script_edit_on_its_own { m_inside_script_edit_on_its_own, !script_edits_for_the_user() };

    // AD-HOC: The spec gets the Trusted Types compliant string for an insertHTML value in step 1 of the insertHTML
    //         command's action. Get it here instead, where only a script's value arrives: The action also inserts the
    //         HTML a user pastes, which isn't an injection sink. And so a script's string is rejected even when the
    //         command isn't enabled, before any beforeinput event fires.
    Utf16String compliant_value;
    if (command.equals_ignoring_ascii_case(Editing::CommandNames::insertHTML)) {
        // NB: See the AD-HOC note about recursive calls in exec_command_internal(). A default policy's createHTML
        //     callback runs the page's script, so that script mustn't run a command while this one gets its value.
        if (m_inside_exec_command)
            return false;
        TemporaryChange guard_recursion { m_inside_exec_command, true };
        compliant_value = TRY(TrustedTypes::get_trusted_type_compliant_string(
            TrustedTypes::TrustedTypeName::TrustedHTML,
            HTML::relevant_settings_object(*this),
            trusted_value,
            TrustedTypes::InjectionSink::Document_execCommand,
            TrustedTypes::Script.view()));
    } else {
        compliant_value = trusted_value.visit(
            [](GC::Ref<TrustedTypes::TrustedHTML> const& html) { return html->to_string(); },
            [](Utf16String const& string) { return string; });
    }
    Utf16View value = compliant_value;

    // https://w3c.github.io/clipboard-apis/#integration-with-rich-text-editing
    // These are the steps to follow when triggering copy, cut or paste actions through a scripting API:
    // 1. Execute the corresponding action synchronously.
    // 2. Use the action's return value as the return value for the API call.
    // NB: The actions also run when the command is not enabled, since they fire their clipboard event in any case.
    if (is_clipboard_command(command) && is_html_document()) {
        // NB: See the AD-HOC note about recursive calls in exec_command_internal().
        if (m_inside_exec_command)
            return false;
        TemporaryChange guard_recursion { m_inside_clipboard_exec_command, true };

        auto navigable = this->navigable();
        if (!navigable || navigable->active_document().ptr() != this)
            return false;
        auto trigger = Web::EventHandler::ClipboardActionTrigger::Script;
        if (command.equals_ignoring_ascii_case(Editing::CommandNames::copy))
            return navigable->event_handler().perform_copy_action(trigger);
        return navigable->event_handler().perform_cut_action(trigger);
    }

    // NB: See the INTEROP note at focused_text_control(). exec_command_internal() checks whether the command is
    //     enabled for the active range only, so check whether it is enabled for the text control here.
    if (auto* control = focused_text_control(*this); control && is_html_document() && !m_inside_exec_command) {
        if (!MUST(query_command_enabled(command)))
            return false;
        auto facts = find_command(command);
        if (facts.has_value() && !first_is_one_of(facts->command, EditingCommand::Undo, EditingCommand::Redo)
            && command_applies_to_text_control(facts->command, *control)) {
            TemporaryChange guard_recursion { m_inside_exec_command, true };
            return exec_command_in_text_control(*control, facts->command, value);
        }
    }

    auto content_versions_before = EditingHostManager::content_versions(*this);
    auto result = exec_command_internal(command, show_ui, value, DispatchInputEvent::Yes);
    // NB: A page that edits for the user in an editing host, such as from a keydown or paste handler or a toolbar
    //     button's click handler, makes the user's edit.
    EditingHostManager::did_run_user_edit(*this, result, content_versions_before);
    return result;
}

// NB: A page may edit for the user, such as with execCommand("insertText") from a keydown handler, or from the click
//     handler of a toolbar button, which gives the window transient activation. That edit is the user's, unlike one a
//     script makes on its own.
bool Document::script_edits_for_the_user() const
{
    if (Web::EventHandler::is_handling_user_key_press_or_paste())
        return true;
    auto window = this->window();
    return window && window->has_transient_activation();
}

void Document::did_make_user_edit()
{
    if (m_had_user_edits || m_inside_script_edit_on_its_own)
        return;
    m_had_user_edits = true;
    if (auto navigable = this->navigable())
        navigable->page().update_had_user_edits();
}

WebIDL::ExceptionOr<bool> Document::exec_command_internal(Utf16FlyString const& command, [[maybe_unused]] bool show_ui, Utf16View value, DispatchInputEvent dispatch_input_event, Optional<Utf16FlyString> const& user_input_type, GC::Ptr<StaticRange> deletion_range, GC::Ptr<DocumentFragment> pasted_fragment)
{
    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if (!is_html_document())
        return WebIDL::InvalidStateError::create("execCommand is only supported on HTML documents"_utf16);

    // AD-HOC: All major browsers refuse to recursively execute execCommand() (e.g. inside input event handlers).
    if (m_inside_exec_command)
        return false;
    TemporaryChange guard_recursion { m_inside_exec_command, true };

    // 1. If only one argument was provided, let show UI be false.
    // 2. If only one or two arguments were provided, let value be the empty string.
    // NOTE: these steps are dealt by the default values for both show_ui and value

    // 3. If command is not supported or not enabled, return false.
    // NB: This does not use query_command_enabled(), which reports whether a command is enabled in a focused text
    //     control. The commands below act on the active range, and rely on it being checked here. The clipboard
    //     commands are handled by exec_command().
    if (is_clipboard_command(command))
        return false;
    auto facts = find_command(command);
    if (!facts.has_value() || !command_is_enabled(*this, facts->command))
        return false;
    auto const editing_command = facts->command;

    // 4. If command is not in the Miscellaneous commands section:
    //
    //    We don't fire events for copy/cut/paste/undo/redo/selectAll because they should all have their own events. We
    //    don't fire events for styleWithCSS/useCSS because it's not obvious where to fire them, or why anyone would
    //    want them. We don't fire events for unsupported commands, because then if they became supported and were
    //    classified with the miscellaneous events, we'd have to stop firing events for consistency's sake.
    //
    // AD-HOC: The defaultParagraphSeparator command is also in the Miscellaneous commands section
    // NB: The copy, cut and paste commands do not get here, see above.
    GC::Ptr<Node> affected_editing_host;
    if (!first_is_one_of(editing_command, EditingCommand::DefaultParagraphSeparator, EditingCommand::Redo,
            EditingCommand::SelectAll, EditingCommand::StyleWithCSS, EditingCommand::Undo, EditingCommand::UseCSS)) {
        // 1. Let affected editing host be the editing host that is an inclusive ancestor of the active range's start
        //    node and end node, and is not the ancestor of any editing host that is an inclusive ancestor of the active
        //    range's start node and end node.
        //
        // NOTE: Because either the start or end node of the range could be inside an editing host that is part of the
        //       other node's editing host, we can probe both and see if either one is the other's ancestor.
        // NOTE: We can reuse ->editing_host() here since command_is_enabled() above already checked that both the
        //       start and end nodes are either editable or an editing host.
        auto range = Editing::active_range(*this);
        auto& start_node_editing_host = *range->start_container()->editing_host();
        auto& end_node_editing_host = *range->end_container()->editing_host();
        affected_editing_host = start_node_editing_host.is_ancestor_of(end_node_editing_host)
            ? end_node_editing_host
            : start_node_editing_host;

        // 2. Fire an event named "beforeinput" at affected editing host using InputEvent, with its
        //    bubbles and cancelable attributes initialized to true, and its data attribute
        //    initialized to null.
        // 3. If the value returned by the previous step is false, return false.
        // 4. If command is not enabled, return false.
        //
        //    We have to check again whether the command is enabled, because the beforeinput handler might have done
        //    something annoying like getSelection().removeAllRanges().
        // 5. Let affected editing host be the editing host that is an inclusive ancestor of the active range's start
        //    node and end node, and is not the ancestor of any editing host that is an inclusive ancestor of the active
        //    range's start node and end node.
        //
        //    This new affected editing host is what we'll fire the input event at in a couple of lines. We want to
        //    compute it beforehand just to be safe: bugs in the command action might remove the selection or something
        //    bad like that, and we don't want to have to handle it later. We recompute it after the beforeinput event
        //    is handled so that if the handler moves the selection to some other editing host, the input event will be
        //    fired at the editing host that was actually affected.

        // AD-HOC: No, we don't. Neither Chrome nor Firefox fire the "beforeinput" event for execCommand(). This is an
        //         open discussion for the spec: https://github.com/w3c/editing/issues/200
    }

    // https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
    // If a command preserves overrides, then before taking its action, the user agent must record current overrides.
    Optional<Editing::RecordedOverrides> overrides;
    if (facts->preserves_overrides)
        overrides.emplace(*this);

    // INTEROP: Chromium distinguishes pastes that begin inside text from pastes at an element boundary when deciding
    //          whether a trailing line break is merely a placeholder. Record this before caret canonicalization can
    //          turn an element-level boundary into an equivalent text position.
    auto range_before_command = Editing::active_range(*this);
    bool paste_started_in_text_node = user_input_type == UIEvents::InputTypes::insertFromPaste
        && range_before_command && is<DOM::Text>(*range_before_command->start_container())
        // INTEROP: An Apple-interchange-newline represents an intentional paragraph boundary, not a fragment-ending
        //          placeholder. Blink and WebKit preserve the destination paragraph's trailing break in this case.
        && !(pasted_fragment ? pasted_fragment->get_elements_by_class_name(u"Apple-interchange-newline"sv)->length() > 0
                             : value.contains(u"Apple-interchange-newline"sv));
    GC::Root<DOM::Node> paste_start_block;
    if (paste_started_in_text_node)
        paste_start_block = DOM::RustFFI::rust_editing_block_node_of_node(&*range_before_command->start_container());

    // INTEROP: Deleting out of the first or last ordinary paragraph is a no-op, including when the DOM caret
    //          lies in collapsed whitespace. Do this before canonicalization so neither the DOM nor the selection
    //          changes. List items and indentation containers still need their structural deletion behavior.
    if (affected_editing_host && range_before_command && range_before_command->collapsed()
        && first_is_one_of(editing_command, EditingCommand::Delete, EditingCommand::ForwardDelete)) {
        auto position = Editing::VisiblePosition::create(*this, range_before_command->start());
        GC::Ptr<DOM::Node> block = DOM::RustFFI::rust_editing_block_node_of_node(&*range_before_command->start_container());
        if (block && block->parent() == affected_editing_host.ptr() && DOM::RustFFI::rust_editing_is_non_list_single_line_container(&*block)) {
            auto* previous = block->previous_sibling();
            while (previous && (DOM::RustFFI::rust_editing_is_invisible_node(&*previous) || DOM::RustFFI::rust_editing_is_whitespace_node(&*previous)))
                previous = previous->previous_sibling();
            auto* next = block->next_sibling();
            while (next && (DOM::RustFFI::rust_editing_is_invisible_node(&*next) || DOM::RustFFI::rust_editing_is_whitespace_node(&*next)))
                next = next->next_sibling();
            if (editing_command == EditingCommand::Delete && !previous
                && position.is_start_of_containing_block())
                return true;
            if (editing_command == EditingCommand::ForwardDelete && !next
                && position.is_end_of_containing_block())
                return true;
        }
    }

    // NOTE: Step 7 below asks us whether the DOM tree was modified, so keep track of the document versions.
    auto old_dom_tree_version = dom_tree_version();
    auto old_character_data_version = character_data_version();

    // NB: Canonicalize the caret before the command acts and records its starting selection, so that e.g. typing at an
    //     element-level caret inserts into the adjacent content like Chromium does. Inline formatting commands with a
    //     collapsed selection only set overrides, and Chromium does not move the caret for those.
    bool command_edits_at_caret = first_is_one_of(editing_command,
        EditingCommand::Delete, EditingCommand::FormatBlock, EditingCommand::ForwardDelete, EditingCommand::Indent,
        EditingCommand::InsertHorizontalRule, EditingCommand::InsertHTML, EditingCommand::InsertImage,
        EditingCommand::InsertLineBreak, EditingCommand::InsertOrderedList, EditingCommand::InsertParagraph,
        EditingCommand::InsertText, EditingCommand::InsertUnorderedList, EditingCommand::JustifyCenter,
        EditingCommand::JustifyFull, EditingCommand::JustifyLeft, EditingCommand::JustifyRight, EditingCommand::Outdent);
    if (affected_editing_host && selection_object() && command_edits_at_caret)
        RustFFI::rust_editing_canonicalize_collapsed_selection(this);

    // AD-HOC: Record the mutations performed by the command action on the editing history, so the user can undo them.
    //         end_recording() is a no-op if the guard below already ended the recording.
    bool is_cut_or_paste = user_input_type == UIEvents::InputTypes::deleteByCut || user_input_type == UIEvents::InputTypes::insertFromPaste;
    if (affected_editing_host) {
        auto category = RustFFI::UndoStepCategory::Other;
        // INTEROP: Cut and paste are standalone undo units in Chromium: they never coalesce with typing or deletion
        //          runs, so they categorize as Other even though they run the delete and insertText commands.
        if (!is_cut_or_paste && !deletion_range) {
            if (first_is_one_of(editing_command, EditingCommand::InsertText, EditingCommand::InsertLineBreak, EditingCommand::InsertParagraph))
                category = RustFFI::UndoStepCategory::Insertion;
            else if (editing_command == EditingCommand::Delete)
                category = RustFFI::UndoStepCategory::BackwardDeletion;
            else if (editing_command == EditingCommand::ForwardDelete)
                category = RustFFI::UndoStepCategory::ForwardDeletion;
        }
        RustFFI::rust_editing_history_begin_recording(this, affected_editing_host.ptr(), category);
    }
    // NB: The guard is for the early returns below, before the recording is ended explicitly.
    bool recording_ended = false;
    ScopeGuard end_recording_guard = [&] {
        if (!recording_ended && has_editing_history())
            RustFFI::rust_editing_history_end_recording(this);
    };

    if (deletion_range) {
        MUST(selection_object()->set_base_and_extent(deletion_range->start_container(), deletion_range->start_offset(),
            deletion_range->end_container(), deletion_range->end_offset()));
    }

    // NB: Moving the caret above focuses its editing host, and focusing an editing host such as a contenteditable
    //     textarea can remove the selection. Commands with an affected editing host require an active range, so stop
    //     here if it is gone.
    if (affected_editing_host && !Editing::active_range(*this))
        return false;

    // 5. Take the action for command, passing value to the instructions as an argument.
    auto command_result = [&] {
        TemporaryChange running_action { m_running_editing_command_action, true };
        if (pasted_fragment) {
            VERIFY(editing_command == EditingCommand::InsertHTML);
            return RustFFI::rust_editing_insert_pasted_fragment(this, pasted_fragment.ptr());
        }
        return RustFFI::rust_editing_command_action(this, editing_command, Utf16String::from_utf16(value).raw_identity());
    }();

    // INTEROP: Chromium removes the trailing placeholder line break after pasting into an existing text node. The
    //          execCommand draft only removes it when insertion creates a new text node. Perform this while the paste
    //          history transaction is still open so undo restores the placeholder and redo removes it again.
    if (paste_started_in_text_node) {
        if (auto range = Editing::active_range(*this)) {
            // INTEROP: A trailing break remains the list item's line terminator after a block fragment is merged into
            //          that item. Blink removes paragraph placeholders here, but preserves list-item terminators.
            if (GC::Ptr<DOM::Node> block = DOM::RustFFI::rust_editing_block_node_of_node(&*range->start_container()); block && block.ptr() == paste_start_block.ptr()
                && !is<HTML::HTMLLIElement>(*block))
                DOM::RustFFI::rust_editing_remove_extraneous_line_breaks(&*block, DOM::RustFFI::ExtraneousLineBreaks::AtTheEndOf);
        }
    }

    // NB: Canonicalize the caret the command produced before the ending selection is recorded, but only if the
    //     command actually performed an edit; Chromium leaves the caret alone otherwise.
    // INTEROP: A user cut or paste counts as an edit whenever its command ran: Chromium fires the input event and
    //          settles the caret even when the pasted fragment reduces to nothing but transport markers.
    bool tree_was_modified = dom_tree_version() != old_dom_tree_version
        || character_data_version() != old_character_data_version
        || (is_cut_or_paste && command_result);
    if (affected_editing_host && selection_object() && tree_was_modified)
        RustFFI::rust_editing_canonicalize_collapsed_selection(this);

    // https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
    // After taking the action, if the active range is collapsed, it must restore states and values from the recorded
    // list.
    // NB: Do this after canonicalizing the caret above, since moving the caret unsets the overrides.
    if (overrides.has_value() && !overrides->is_empty() && selection_object() && selection_object()->is_collapsed()) {
        auto is_deletion = first_is_one_of(editing_command, EditingCommand::Delete, EditingCommand::ForwardDelete);
        overrides->restore(*this, is_deletion ? RustFFI::RestoreOverrides::StatesAndValuesAfterDeletion : RustFFI::RestoreOverrides::StatesAndValues);
    }

    // NB: End the recording before dispatching the input event below, so that the undo step's ending selection is the
    //     selection produced by the command itself, not whatever an input event handler changed it to.
    if (has_editing_history())
        RustFFI::rust_editing_history_end_recording(this);
    recording_ended = true;

    // 6. If the previous step returned false, return false.
    if (!command_result)
        return false;

    // A command the user ran by editing, rather than one a script called, is a user edit for spellchecking and writing
    // suggestions.
    if (user_input_type.has_value() && tree_was_modified && affected_editing_host) {
        spell_check_controller().did_user_edit(*affected_editing_host);
        writing_suggestion_controller().did_user_edit(*affected_editing_host);
    }

    // 7. If the action modified DOM tree, then fire an event named "input" at affected editing host using InputEvent,
    //    with its isTrusted and bubbles attributes initialized to true, inputType attribute initialized to the mapped
    //    value of command, and its data attribute initialized to null.
    if (dispatch_input_event == DispatchInputEvent::Yes && tree_was_modified && affected_editing_host) {
        UIEvents::InputEventOptions event_init;
        // INTEROP: When the command runs on behalf of a user cut or paste, the input event carries the user's input
        //          type (deleteByCut or insertFromPaste) rather than the command's mapped value, like other browsers.
        event_init.input_type = user_input_type.value_or(mapped_value(editing_command));

        // AD-HOC: For insertText, we do what other browsers do and set data to value. A paste carries null data even
        //         though it runs the insertText command.
        if (event_init.input_type == UIEvents::InputTypes::insertText || event_init.input_type == UIEvents::InputTypes::insertCompositionText)
            event_init.data = Utf16String::from_utf16(value);

        // https://w3c.github.io/uievents/#dom-inputevent-iscomposing
        // true if the input event occurs as part of a composition session; that is, after a compositionstart event and
        // before the corresponding compositionend event.
        event_init.is_composing = is_input_method_composing();

        auto event = UIEvents::create_input_event_from_platform_event(HTML::EventNames::input, event_init, {}, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)));

        auto preserved_selection_offsets = m_document_core.flags & RustFFI::DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT;
        m_document_core.flags |= RustFFI::DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT;
        affected_editing_host->dispatch_event(event);
        if (!preserved_selection_offsets)
            m_document_core.flags &= ~RustFFI::DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT;
    }

    // AD-HOC: Scroll the cursor into view after executing a command.
    if (auto selection = get_selection())
        selection->scroll_focus_into_view();

    // 8. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#querycommandenabled()
WebIDL::ExceptionOr<bool> Document::query_command_enabled(Utf16FlyString const& command)
{
    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if (!is_html_document())
        return WebIDL::InvalidStateError::create("queryCommandEnabled is only supported on HTML documents"_utf16);

    // 2. Return true if command is both supported and enabled, false otherwise.
    if (is_clipboard_command(command))
        return clipboard_command_is_enabled(*this, command);
    auto facts = find_command(command);
    if (!facts.has_value())
        return false;

    // NB: See the INTEROP note at focused_text_control().
    if (auto enabled = query_command_enabled_in_text_control(*this, facts->command); enabled.has_value())
        return *enabled;

    return command_is_enabled(*this, facts->command);
}

// https://w3c.github.io/editing/docs/execCommand/#enabled
static bool command_is_enabled(Document& document, EditingCommand command)
{
    // Among commands defined in this specification, those listed in Miscellaneous commands are always enabled, except
    // for the cut command and the paste command.
    // NOTE: cut and paste are actually in the Clipboard commands section
    // INTEROP: Browsers do not enable these commands if the active range's start node is neither editable nor an
    //          editing host.
    if (first_is_one_of(command, EditingCommand::DefaultParagraphSeparator, EditingCommand::StyleWithCSS, EditingCommand::UseCSS)) {
        auto active_range = Editing::active_range(document);
        return !active_range || active_range->start_container()->is_editable_or_editing_host();
    }

    // INTEROP: The spec lists undo and redo among the always-enabled miscellaneous commands, but in Chromium
    //          queryCommandEnabled("undo") is true only when there is a step to undo, and execCommand("undo") on an
    //          empty history returns false. Redo behaves symmetrically.
    if (command == EditingCommand::Undo)
        return RustFFI::rust_editing_history_has_step(&document, RustFFI::HistoryAction::Undo);
    if (command == EditingCommand::Redo)
        return RustFFI::rust_editing_history_has_step(&document, RustFFI::HistoryAction::Redo);

    // AD-HOC: selectAll requires a selection object to exist.
    if (command == EditingCommand::SelectAll)
        return document.get_selection() != nullptr;

    // The other commands defined here are enabled if the active range is not null,
    auto active_range = Editing::active_range(document);
    if (!active_range)
        return false;

    // its start node is either editable or an editing host,
    auto start_node = active_range->start_container();
    if (!start_node->is_editable_or_editing_host())
        return false;

    // FIXME: the editing host of its start node is not an EditContext editing host,
    [[maybe_unused]] auto start_node_editing_host = start_node->editing_host();

    // its end node is either editable or an editing host,
    auto& end_node = *active_range->end_container();
    if (!end_node.is_editable_or_editing_host())
        return false;

    // FIXME: the editing host of its end node is not an EditContext editing host,
    [[maybe_unused]] auto end_node_editing_host = end_node.editing_host();

    // and there is some editing host that is an inclusive ancestor of both its start node and its end node.
    GC::Ptr<Node> inclusive_ancestor_editing_host;
    start_node->for_each_inclusive_ancestor([&](GC::Ref<Node> ancestor) {
        if (ancestor->is_editing_host() && ancestor->is_inclusive_ancestor_of(end_node)) {
            inclusive_ancestor_editing_host = ancestor;
            return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    });
    if (!inclusive_ancestor_editing_host)
        return false;

    // NOTE: Commands can define additional conditions for being enabled, and currently the only condition mentioned in
    //       the spec is that certain commands must not be enabled if the editing host is in the plaintext-only state.
    if (auto const* html_element = as_if<HTML::HTMLElement>(inclusive_ancestor_editing_host.ptr()); html_element
        && html_element->content_editable_state() == HTML::ContentEditableState::PlaintextOnly
        && first_is_one_of(command,
            EditingCommand::BackColor,
            EditingCommand::Bold,
            EditingCommand::CreateLink,
            EditingCommand::FontName,
            EditingCommand::FontSize,
            EditingCommand::ForeColor,
            EditingCommand::FormatBlock, // AD-HOC: https://github.com/w3c/editing/issues/478
            EditingCommand::HiliteColor,
            EditingCommand::Indent,
            EditingCommand::InsertHorizontalRule,
            EditingCommand::InsertImage,
            EditingCommand::InsertOrderedList,
            EditingCommand::InsertUnorderedList,
            EditingCommand::Italic,
            EditingCommand::JustifyCenter,
            EditingCommand::JustifyFull,
            EditingCommand::JustifyLeft,
            EditingCommand::JustifyRight,
            EditingCommand::Outdent,
            EditingCommand::RemoveFormat,
            EditingCommand::Strikethrough,
            EditingCommand::Subscript,
            EditingCommand::Superscript,
            EditingCommand::Underline,
            EditingCommand::Unlink))
        return false;

    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
WebIDL::ExceptionOr<bool> Document::query_command_indeterm(Utf16FlyString const& command)
{
    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if (!is_html_document())
        return WebIDL::InvalidStateError::create("queryCommandIndeterm is only supported on HTML documents"_utf16);

    // 1. If command is not supported or has no indeterminacy, return false.
    auto facts = find_command(command);
    if (!facts.has_value())
        return false;

    // 2. Return true if command is indeterminate, otherwise false.
    return RustFFI::rust_editing_command_indeterminate(this, facts->command);
}

// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
WebIDL::ExceptionOr<bool> Document::query_command_state(Utf16FlyString const& command)
{
    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if (!is_html_document())
        return WebIDL::InvalidStateError::create("queryCommandState is only supported on HTML documents"_utf16);

    // 1. If command is not supported or has no state, return false.
    auto facts = find_command(command);
    if (!facts.has_value())
        return false;

    // 2. If the state override for command is set, return it.
    // 3. Return true if command's state is true, otherwise false.
    // NB: Only the inline formatting commands have state overrides, which Rust has, so their state takes them into
    //     account.
    return RustFFI::rust_editing_command_state(this, facts->command);
}

// https://w3c.github.io/editing/docs/execCommand/#querycommandsupported()
WebIDL::ExceptionOr<bool> Document::query_command_supported(Utf16FlyString const& command)
{
    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if (!is_html_document())
        return WebIDL::InvalidStateError::create("queryCommandSupported is only supported on HTML documents"_utf16);

    // When the queryCommandSupported(command) method on the Document interface is invoked, the user agent must return
    // true if command is supported and available within the current script on the current site, and false otherwise.
    // NB: The copy and cut commands are defined by the clipboard API, and execCommand() triggers their actions.
    return find_command(command).has_value() || is_clipboard_command(command);
}

// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
WebIDL::ExceptionOr<Utf16String> Document::query_command_value(Utf16FlyString const& command)
{
    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if (!is_html_document())
        return WebIDL::InvalidStateError::create("queryCommandValue is only supported on HTML documents"_utf16);

    // 1. If command is not supported or has no value, return the empty string.
    // NB: A command without a value has the empty string as its value.
    auto facts = find_command(command);
    if (!facts.has_value())
        return Utf16String {};

    // 2. If command is "fontSize" and its value override is set, convert the value override to an
    //    integer number of pixels and return the legacy font size for the result.
    // 3. If the value override for command is set, return it.
    // NB: Only the inline formatting commands have value overrides, which Rust has, so their value takes them into
    //     account.

    // 4. Return command's value.
    return Utf16String::adopt_raw(RustFFI::rust_editing_command_value(this, facts->command));
}

}
