/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! execCommand() and the queryCommand*() methods of a document, and the commands that the user's edits run.
//! https://w3c.github.io/editing/docs/execCommand/#methods-to-query-and-execute-commands

use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};

use crate::dom::dispatch;
use crate::dom::editability::{editing_host, is_editable_or_editing_host, is_editing_host};
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{
    DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES, DOCUMENT_EDITING_INSIDE_CLIPBOARD_EXEC_COMMAND,
    DOCUMENT_EDITING_INSIDE_EXEC_COMMAND, DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN,
    DOCUMENT_EDITING_RUNNING_COMMAND_ACTION, DOCUMENT_IS_HTML_DOCUMENT,
    DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT,
};
use crate::dom::node_ref::NodeRef;
use crate::dom::prefix::CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY;
use crate::dom::range::{RangeCell, range_boundary_points};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{equals_ignoring_ascii_case, units_equal_ascii};
use crate::dom::tree_version::{character_data_version, dom_tree_version};
use crate::editing::algorithms::{
    BoundaryPoint, block_node_of_node, is_invisible_node, is_non_list_single_line_container, is_whitespace_node,
    next_in_pre_order, remove_extraneous_line_breaks_at_the_end_of_node,
};
use crate::editing::command_table::{
    EditingCommand, is_indeterminate, state as command_state, take_the_action, value as command_value,
};
use crate::editing::commands::{
    RecordedOverride, RestoreOverrides, canonicalize_collapsed_selection_for_editing, record_current_overrides,
    restore_recorded_overrides,
};
use crate::editing::deletion::active_range_points;
use crate::editing::document_editing;
use crate::editing::history::{self, HistoryAction, UndoStepCategory};
use crate::editing::insertion::{InsertedHtml, insert_html};
use crate::html::focus::focused_area;
use crate::html::input_state::{self, INPUT_FACT_HAS_SELECTABLE_TEXT};
use crate::html::text_area;
use crate::html::text_control::text_control_core;
use crate::html::text_control_editing;
use crate::selection::caret_navigation::{AdjacentContent, adjacent_content_for_editing};
use crate::selection::core as selection_core;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The exceptions that execCommand() and the queryCommand*() methods throw, beyond those of getting the value.
pub enum ExecCommandError<E> {
    /// An "InvalidStateError" DOMException: the document is not an HTML document.
    NotAnHtmlDocument,
    /// What getting the Trusted Types compliant value threw.
    Value(E),
}

/// What the commands that the user's edits run answer.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditingCommandResult {
    False,
    True,
    /// The document is not an HTML document, where execCommand() would throw.
    NotAnHtmlDocument,
}

/// Sets a DOCUMENT_EDITING_* flag of a document for as long as it lives, and then restores what the flag was, so that
/// a nested change restores the flag the outer one set.
struct EditingFlagChange {
    document: NodeRef,
    flag: u8,
    old_value: bool,
}

impl EditingFlagChange {
    fn new(document: NodeRef, flag: u8, value: bool) -> Self {
        let core = document.document_core();
        let old_value = core.has_editing_flag(flag);
        core.set_editing_flag(flag, value);
        Self {
            document,
            flag,
            old_value,
        }
    }
}

impl Drop for EditingFlagChange {
    fn drop(&mut self) {
        self.document
            .document_core()
            .set_editing_flag(self.flag, self.old_value);
    }
}

fn has_editing_flag(document: NodeRef, flag: u8) -> bool {
    document.document_core().has_editing_flag(flag)
}

fn is_html_document(document: NodeRef) -> bool {
    document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0
}

fn ascii(string: &str) -> Utf16StringUnits<'_> {
    Utf16StringUnits::Ascii(string.as_bytes())
}

fn is_clipboard_command(command: Utf16StringUnits<'_>) -> bool {
    equals_ignoring_ascii_case(command, ascii("copy")) || equals_ignoring_ascii_case(command, ascii("cut"))
}

fn is_cut_command(command: Utf16StringUnits<'_>) -> bool {
    equals_ignoring_ascii_case(command, ascii("cut"))
}

// https://w3c.github.io/editing/docs/execCommand/#properties-of-commands
fn find_command(command: Utf16StringUnits<'_>) -> Option<EditingCommand> {
    EditingCommand::named(command)
}

// https://w3c.github.io/editing/docs/execCommand/#dfn-map-an-edit-command-to-input-type-value
fn mapped_value(command: EditingCommand) -> &'static str {
    match command {
        EditingCommand::BackColor => "formatBackColor",
        EditingCommand::Bold => "formatBold",
        EditingCommand::CreateLink => "insertLink",
        EditingCommand::Delete => "deleteContentBackward",
        EditingCommand::FontName => "formatFontName",
        EditingCommand::ForeColor => "formatFontColor",
        EditingCommand::ForwardDelete => "deleteContentForward",
        EditingCommand::Indent => "formatIndent",
        EditingCommand::InsertHorizontalRule => "insertHorizontalRule",
        EditingCommand::InsertLineBreak => "insertLineBreak",
        EditingCommand::InsertOrderedList => "insertOrderedList",
        EditingCommand::InsertParagraph => "insertParagraph",
        EditingCommand::InsertText => "insertText",
        EditingCommand::InsertUnorderedList => "insertUnorderedList",
        EditingCommand::JustifyCenter => "formatJustifyCenter",
        EditingCommand::JustifyFull => "formatJustifyFull",
        EditingCommand::JustifyLeft => "formatJustifyLeft",
        EditingCommand::JustifyRight => "formatJustifyRight",
        EditingCommand::Outdent => "formatOutdent",
        EditingCommand::Redo => "historyRedo",
        EditingCommand::Strikethrough => "formatStrikeThrough",
        EditingCommand::Superscript => "formatSuperscript",
        EditingCommand::Undo => "historyUndo",
        _ => "",
    }
}

// INTEROP: The editing commands act on the selection, but when a text control has focus, browsers apply the commands
//          that make sense for plain text to that text control instead, and disable the other commands.
fn focused_text_control(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<NodeRef> {
    let focused_area = focused_area(main_thread, document)?;
    match focused_area.class_id() {
        NodeClassId::HTMLInputElement
            if input_state::facts(input_state::type_state(focused_area)) & INPUT_FACT_HAS_SELECTABLE_TEXT != 0 =>
        {
            Some(focused_area)
        }
        NodeClassId::HTMLTextAreaElement => Some(focused_area),
        _ => None,
    }
}

fn is_text_area(control: NodeRef) -> bool {
    control.class_id() == NodeClassId::HTMLTextAreaElement
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-mutable
pub(crate) fn is_mutable(main_thread: &MainThread<'_>, control: NodeRef) -> bool {
    if is_text_area(control) {
        return text_area::is_mutable(main_thread, control);
    }
    input_state::is_mutable(
        main_thread,
        control,
        input_state::facts(input_state::type_state(control)),
    )
}

fn command_applies_to_text_control(command: EditingCommand, control: NodeRef) -> bool {
    if matches!(
        command,
        EditingCommand::InsertLineBreak | EditingCommand::InsertParagraph
    ) {
        return is_text_area(control);
    }
    matches!(
        command,
        EditingCommand::Delete
            | EditingCommand::ForwardDelete
            | EditingCommand::InsertHTML
            | EditingCommand::InsertText
            | EditingCommand::Redo
            | EditingCommand::SelectAll
            | EditingCommand::Undo
    )
}

fn query_command_enabled_in_text_control(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: EditingCommand,
) -> Option<bool> {
    let control = focused_text_control(main_thread, document)?;

    // NB: These commands only change editing state, which only makes sense if the text control is in editable
    //     content.
    if matches!(
        command,
        EditingCommand::DefaultParagraphSeparator | EditingCommand::StyleWithCSS | EditingCommand::UseCSS
    ) {
        return Some(is_editable_or_editing_host(main_thread, control));
    }

    if !command_applies_to_text_control(command, control) {
        return Some(false);
    }

    // NB: Undo and redo use the editing history, which also records the edits in text controls.
    if matches!(command, EditingCommand::Undo | EditingCommand::Redo) {
        return None;
    }

    if command == EditingCommand::SelectAll {
        return Some(true);
    }
    Some(is_mutable(main_thread, control))
}

// Whether the copy or cut command has selected content to act on.
fn clipboard_command_is_enabled(main_thread: &mut MainThread<'_>, document: NodeRef, is_cut: bool) -> bool {
    if let Some(control) = focused_text_control(main_thread, document) {
        if control.class_id() == NodeClassId::HTMLInputElement
            && input_state::type_state(control) == INPUT_TYPE_STATE_PASSWORD
        {
            return false;
        }
        let core = text_control_core(&control);
        if core.selection_start() == core.selection_end() {
            return false;
        }
        return !is_cut || is_mutable(main_thread, control);
    }
    let Some((start, end)) = active_range_points(main_thread, document) else {
        return false;
    };
    if start == end {
        return false;
    }
    !is_cut || (is_editable_or_editing_host(main_thread, start.0) && is_editable_or_editing_host(main_thread, end.0))
}

/// https://w3c.github.io/editing/docs/execCommand/#execcommand()
///
/// `compliant_value` answers the value of the call: the Trusted Types compliant string of the value where its argument
/// says the command is insertHTML, and the stringified value otherwise. It can run script.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
pub unsafe fn exec_command<E>(
    document: &NodeCell,
    command: &Utf16String,
    compliant_value: impl FnOnce(bool) -> Result<Utf16String, E>,
) -> Result<bool, ExecCommandError<E>> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let main_thread = &mut main_thread;
    let command = command.as_units();

    // NB: Clipboard actions can delete through the internal editing entry point, but their script callbacks must
    //     not recursively execute public commands, including input listeners on text controls.
    if has_editing_flag(document, DOCUMENT_EDITING_INSIDE_CLIPBOARD_EXEC_COMMAND) {
        return Ok(false);
    }

    // NB: An edit a script makes on its own is not one the user would lose. Whether it edits for the user is decided
    //     here, as an input listener may consume the window's transient activation while the command runs. A
    //     clipboard action decides it in the call that performs the action, before anything runs.
    let is_clipboard_action = is_clipboard_command(command) && is_html_document(document);
    let _inside_script_edit_on_its_own = (!is_clipboard_action).then(|| {
        let edits_for_the_user = hooks::script_edits_for_the_user(main_thread, document);
        EditingFlagChange::new(
            document,
            DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN,
            !edits_for_the_user,
        )
    });

    // AD-HOC: The spec gets the Trusted Types compliant string for an insertHTML value in step 1 of the insertHTML
    //         command's action. Get it here instead, where only a script's value arrives: The action also inserts the
    //         HTML a user pastes, which isn't an injection sink. And so a script's string is rejected even when the
    //         command isn't enabled, before any beforeinput event fires.
    let value = if equals_ignoring_ascii_case(command, ascii("insertHTML")) {
        // NB: See the AD-HOC note about recursive calls in exec_command_internal(). A default policy's createHTML
        //     callback runs the page's script, so that script mustn't run a command while this one gets its value.
        if has_editing_flag(document, DOCUMENT_EDITING_INSIDE_EXEC_COMMAND) {
            return Ok(false);
        }
        let _guard_recursion = EditingFlagChange::new(document, DOCUMENT_EDITING_INSIDE_EXEC_COMMAND, true);
        compliant_value(true).map_err(ExecCommandError::Value)?
    } else {
        compliant_value(false).map_err(ExecCommandError::Value)?
    };

    // https://w3c.github.io/clipboard-apis/#integration-with-rich-text-editing
    // These are the steps to follow when triggering copy, cut or paste actions through a scripting API:
    // 1. Execute the corresponding action synchronously.
    // 2. Use the action's return value as the return value for the API call.
    // NB: The actions also run when the command is not enabled, since they fire their clipboard event in any case.
    if is_clipboard_action {
        // NB: See the AD-HOC note about recursive calls in exec_command_internal().
        if has_editing_flag(document, DOCUMENT_EDITING_INSIDE_EXEC_COMMAND) {
            return Ok(false);
        }
        let _guard_recursion = EditingFlagChange::new(document, DOCUMENT_EDITING_INSIDE_CLIPBOARD_EXEC_COMMAND, true);
        return Ok(hooks::perform_clipboard_action(
            main_thread,
            document,
            is_cut_command(command),
        ));
    }

    // NB: See the INTEROP note at focused_text_control(). exec_command_internal() checks whether the command is
    //     enabled for the active range only, so check whether it is enabled for the text control here.
    if let Some(control) = focused_text_control(main_thread, document)
        && is_html_document(document)
        && !has_editing_flag(document, DOCUMENT_EDITING_INSIDE_EXEC_COMMAND)
    {
        if !query_command_enabled_steps(main_thread, document, command) {
            return Ok(false);
        }
        if let Some(found) = find_command(command)
            && !matches!(found, EditingCommand::Undo | EditingCommand::Redo)
            && command_applies_to_text_control(found, control)
        {
            let _guard_recursion = EditingFlagChange::new(document, DOCUMENT_EDITING_INSIDE_EXEC_COMMAND, true);
            text_control_editing::edit_text_control(main_thread, control, found, &value);
            return Ok(true);
        }
    }

    let content_versions_before = content_versions(document);
    let found = if is_clipboard_command(command) {
        None
    } else {
        find_command(command)
    };
    let result = exec_command_internal(main_thread, document, found, &value, None, 0, None, None);
    // NB: A page that edits for the user in an editing host, such as from a keydown or paste handler or a toolbar
    //     button's click handler, makes the user's edit.
    // NB: A command can succeed without changing anything, such as a deletion at the start of the editing host.
    if result == Ok(true) && content_versions(document) != content_versions_before {
        hooks::did_make_user_edit(main_thread, document);
    }
    result.map_err(|NotAnHtmlDocument| ExecCommandError::NotAnHtmlDocument)
}

/// The versions of the content of `document`, which change as its tree or the data of its nodes change.
fn content_versions(document: NodeRef) -> [u64; 2] {
    [dom_tree_version(document), character_data_version(document)]
}

/// Inserts `value` as the user does where they type in an editing host of `document`, with the input type
/// `input_type` and the editing services `services`, as C++'s EditingHostManager::handle_insert() does.
/// https://w3c.github.io/editing/docs/execCommand/#additional-requirements
pub(crate) fn insert_text_for_the_user(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    value: &Utf16String,
    input_type: &Utf16FlyString,
    services: u8,
) {
    // When the user instructs the user agent to insert text inside an editing host, such as by typing on the keyboard
    // while the cursor is in an editable node, the user agent must call execCommand("inserttext", false, value) on the
    // relevant document, with value equal to the text the user provided.
    let content_versions_before = content_versions(document);
    let result = exec_command_internal(
        main_thread,
        document,
        Some(EditingCommand::InsertText),
        value,
        Some(input_type),
        services,
        None,
        None,
    );
    match result {
        Err(NotAnHtmlDocument) => {
            ak::dbgln!("Editing resulted in exception: execCommand is only supported on HTML documents");
        }
        // NB: A command can succeed without changing anything, such as a deletion at the start of the editing host.
        // OPTIMIZATION: Only the first edit of a document that a script does not make on its own notes anything.
        Ok(true)
            if content_versions(document) != content_versions_before
                && !document.document_core().had_user_edits()
                && !has_editing_flag(document, DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN) =>
        {
            hooks::did_make_user_edit(main_thread, document);
        }
        Ok(_) => {}
    }
}

/// An "InvalidStateError" DOMException: the document is not an HTML document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAnHtmlDocument;

/// Whether `node` is a Text node.
fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

/// Whether an element that is a descendant of `fragment` has the class `class_name`, as getElementsByClassName() on
/// `fragment` would find it.
fn has_descendant_with_class(fragment: NodeRef, class_name: &str) -> bool {
    let ignoring_ascii_case = fragment.document().document_core().in_quirks_mode();
    let mut node = next_in_pre_order(fragment, Some(fragment));
    while let Some(current) = node {
        if let Some(element) = current.element_core()
            && element.classes().iter().any(|class| {
                if ignoring_ascii_case {
                    equals_ignoring_ascii_case(class.units(), ascii(class_name))
                } else {
                    units_equal_ascii(class.units(), class_name)
                }
            })
        {
            return true;
        }
        node = next_in_pre_order(current, Some(fragment));
    }
    false
}

/// Whether the string `value` contains `needle`.
fn contains_ascii(value: &Utf16String, needle: &str) -> bool {
    let value = value.to_utf16();
    let needle: Vec<u16> = needle.bytes().map(u16::from).collect();
    value.windows(needle.len()).any(|window| window == needle.as_slice())
}

/// Whether `ancestor` is an ancestor of `node`.
fn is_ancestor_of(ancestor: NodeRef, node: NodeRef) -> bool {
    core::iter::successors(node.parent(), |current| current.parent()).any(|current| current == ancestor)
}

/// The steps of execCommand() from the check whether the document is an HTML document on, for `command`, or none where
/// the command is not supported, with `value`, as the user's edit of `user_input_type` runs it, if any, deleting
/// `deletion_range`, or inserting `pasted_fragment`, if given.
/// https://w3c.github.io/editing/docs/execCommand/#execcommand()
#[allow(clippy::too_many_arguments)]
fn exec_command_internal(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: Option<EditingCommand>,
    value: &Utf16String,
    user_input_type: Option<&Utf16FlyString>,
    services: u8,
    deletion_range: Option<NonNull<RangeCell>>,
    pasted_fragment: Option<NodeRef>,
) -> Result<bool, NotAnHtmlDocument> {
    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if !is_html_document(document) {
        return Err(NotAnHtmlDocument);
    }

    // AD-HOC: All major browsers refuse to recursively execute execCommand() (e.g. inside input event handlers).
    if has_editing_flag(document, DOCUMENT_EDITING_INSIDE_EXEC_COMMAND) {
        return Ok(false);
    }
    let _guard_recursion = EditingFlagChange::new(document, DOCUMENT_EDITING_INSIDE_EXEC_COMMAND, true);

    // 1. If only one argument was provided, let show UI be false.
    // 2. If only one or two arguments were provided, let value be the empty string.
    // NOTE: these steps are dealt by the default values for both show_ui and value

    // 3. If command is not supported or not enabled, return false.
    // NB: This does not use query_command_enabled(), which reports whether a command is enabled in a focused text
    //     control. The commands below act on the active range, and rely on it being checked here. The clipboard
    //     commands are handled by exec_command().
    let Some(editing_command) = command else {
        return Ok(false);
    };
    if !command_is_enabled(main_thread, document, editing_command) {
        return Ok(false);
    }

    // 4. If command is not in the Miscellaneous commands section:
    //
    //    We don't fire events for copy/cut/paste/undo/redo/selectAll because they should all have their own events. We
    //    don't fire events for styleWithCSS/useCSS because it's not obvious where to fire them, or why anyone would
    //    want them. We don't fire events for unsupported commands, because then if they became supported and were
    //    classified with the miscellaneous events, we'd have to stop firing events for consistency's sake.
    //
    // AD-HOC: The defaultParagraphSeparator command is also in the Miscellaneous commands section
    // NB: The copy, cut and paste commands do not get here, see above.
    let mut affected_editing_host = None;
    if !matches!(
        editing_command,
        EditingCommand::DefaultParagraphSeparator
            | EditingCommand::Redo
            | EditingCommand::SelectAll
            | EditingCommand::StyleWithCSS
            | EditingCommand::Undo
            | EditingCommand::UseCSS
    ) {
        // 1. Let affected editing host be the editing host that is an inclusive ancestor of the active range's start
        //    node and end node, and is not the ancestor of any editing host that is an inclusive ancestor of the active
        //    range's start node and end node.
        //
        // NOTE: Because either the start or end node of the range could be inside an editing host that is part of the
        //       other node's editing host, we can probe both and see if either one is the other's ancestor.
        // NOTE: We can reuse ->editing_host() here since command_is_enabled() above already checked that both the
        //       start and end nodes are either editable or an editing host.
        let (start, end) =
            active_range_points(main_thread, document).expect("an enabled command of this kind has an active range");
        let start_node_editing_host =
            editing_host(main_thread, start.0).expect("the start node of the active range has an editing host");
        let end_node_editing_host =
            editing_host(main_thread, end.0).expect("the end node of the active range has an editing host");
        affected_editing_host = Some(if is_ancestor_of(start_node_editing_host, end_node_editing_host) {
            end_node_editing_host
        } else {
            start_node_editing_host
        });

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
    // NB: The affected editing host stays on the stack, where the conservative scan finds it, for as long as the
    //     command runs.

    // https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
    // If a command preserves overrides, then before taking its action, the user agent must record current overrides.
    let overrides = if editing_command.preserves_overrides()
        && has_editing_flag(document, DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES)
    {
        record_current_overrides(document)
    } else {
        Vec::new()
    };

    let is_user_input_type =
        |name: &str| user_input_type.is_some_and(|input_type| units_equal_ascii(input_type.as_units(), name));

    // INTEROP: Chromium distinguishes pastes that begin inside text from pastes at an element boundary when deciding
    //          whether a trailing line break is merely a placeholder. Record this before caret canonicalization can
    //          turn an element-level boundary into an equivalent text position.
    let range_before_command = active_range_points(main_thread, document);
    let paste_started_in_text_node = is_user_input_type("insertFromPaste")
        && range_before_command.is_some_and(|(start, _)| is_text(start.0))
        // INTEROP: An Apple-interchange-newline represents an intentional paragraph boundary, not a fragment-ending
        //          placeholder. Blink and WebKit preserve the destination paragraph's trailing break in this case.
        && !match pasted_fragment {
            Some(fragment) => has_descendant_with_class(fragment, "Apple-interchange-newline"),
            None => contains_ascii(value, "Apple-interchange-newline"),
        };

    with_rooted_nodes(main_thread, |main_thread, roots| {
        if paste_started_in_text_node {
            let (start, _) = range_before_command.expect("a paste that started in a text node has an active range");
            if let Some(block) = block_node_of_node(main_thread, start.0) {
                roots.push(block);
            }
        }
        let paste_start_block = if roots.is_empty() { None } else { Some(roots.get(0)) };
        Ok(run_command(
            main_thread,
            document,
            editing_command,
            value,
            user_input_type,
            services,
            deletion_range,
            pasted_fragment,
            affected_editing_host,
            overrides,
            range_before_command,
            paste_started_in_text_node,
            paste_start_block,
        ))
    })
}

/// The steps of execCommand() from the deletion at the edge of the editing host on, which
/// [`exec_command_internal`] runs.
#[allow(clippy::too_many_arguments)]
fn run_command(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    editing_command: EditingCommand,
    value: &Utf16String,
    user_input_type: Option<&Utf16FlyString>,
    services: u8,
    deletion_range: Option<NonNull<RangeCell>>,
    pasted_fragment: Option<NodeRef>,
    affected_editing_host: Option<NodeRef>,
    overrides: Vec<RecordedOverride>,
    range_before_command: Option<(BoundaryPoint, BoundaryPoint)>,
    paste_started_in_text_node: bool,
    paste_start_block: Option<NodeRef>,
) -> bool {
    let is_user_input_type =
        |name: &str| user_input_type.is_some_and(|input_type| units_equal_ascii(input_type.as_units(), name));

    // INTEROP: Deleting out of the first or last ordinary paragraph is a no-op, including when the DOM caret
    //          lies in collapsed whitespace. Do this before canonicalization so neither the DOM nor the selection
    //          changes. List items and indentation containers still need their structural deletion behavior.
    if let (Some(affected_editing_host), Some((start, end))) = (affected_editing_host, range_before_command)
        && start == end
        && matches!(editing_command, EditingCommand::Delete | EditingCommand::ForwardDelete)
    {
        let position = (start.0, start.1 as usize, true);
        if let Some(block) = block_node_of_node(main_thread, start.0)
            && block.parent() == Some(affected_editing_host)
            && is_non_list_single_line_container(block)
        {
            let mut previous = block.previous_sibling();
            while let Some(sibling) = previous
                && (is_invisible_node(main_thread, sibling) || is_whitespace_node(main_thread, sibling))
            {
                previous = sibling.previous_sibling();
            }
            let mut next = block.next_sibling();
            while let Some(sibling) = next
                && (is_invisible_node(main_thread, sibling) || is_whitespace_node(main_thread, sibling))
            {
                next = sibling.next_sibling();
            }
            if editing_command == EditingCommand::Delete
                && previous.is_none()
                && adjacent_content_for_editing(main_thread, document, position, false)
                    == Some(AdjacentContent::BlockBoundary)
            {
                return true;
            }
            if editing_command == EditingCommand::ForwardDelete
                && next.is_none()
                && adjacent_content_for_editing(main_thread, document, position, true)
                    == Some(AdjacentContent::BlockBoundary)
            {
                return true;
            }
        }
    }

    // NOTE: Step 7 below asks us whether the DOM tree was modified, so keep track of the document versions.
    let old_dom_tree_version = dom_tree_version(document);
    let old_character_data_version = character_data_version(document);

    // NB: Canonicalize the caret before the command acts and records its starting selection, so that e.g. typing at an
    //     element-level caret inserts into the adjacent content like Chromium does. Inline formatting commands with a
    //     collapsed selection only set overrides, and Chromium does not move the caret for those.
    let command_edits_at_caret = matches!(
        editing_command,
        EditingCommand::Delete
            | EditingCommand::FormatBlock
            | EditingCommand::ForwardDelete
            | EditingCommand::Indent
            | EditingCommand::InsertHorizontalRule
            | EditingCommand::InsertHTML
            | EditingCommand::InsertImage
            | EditingCommand::InsertLineBreak
            | EditingCommand::InsertOrderedList
            | EditingCommand::InsertParagraph
            | EditingCommand::InsertText
            | EditingCommand::InsertUnorderedList
            | EditingCommand::JustifyCenter
            | EditingCommand::JustifyFull
            | EditingCommand::JustifyLeft
            | EditingCommand::JustifyRight
            | EditingCommand::Outdent
    );
    let has_selection_object = || selection_core::selection_object_of(document).is_some();
    if affected_editing_host.is_some() && has_selection_object() && command_edits_at_caret {
        canonicalize_collapsed_selection_for_editing(main_thread, document);
    }

    // AD-HOC: Record the mutations performed by the command action on the editing history, so the user can undo them.
    // NB: The early return below ends the recording itself, before the recording is ended explicitly.
    let is_cut_or_paste = is_user_input_type("deleteByCut") || is_user_input_type("insertFromPaste");
    if let Some(affected_editing_host) = affected_editing_host {
        let mut category = UndoStepCategory::Other;
        // INTEROP: Cut and paste are standalone undo units in Chromium: they never coalesce with typing or deletion
        //          runs, so they categorize as Other even though they run the delete and insertText commands.
        if !is_cut_or_paste && deletion_range.is_none() {
            if matches!(
                editing_command,
                EditingCommand::InsertText | EditingCommand::InsertLineBreak | EditingCommand::InsertParagraph
            ) {
                category = UndoStepCategory::Insertion;
            } else if editing_command == EditingCommand::Delete {
                category = UndoStepCategory::BackwardDeletion;
            } else if editing_command == EditingCommand::ForwardDelete {
                category = UndoStepCategory::ForwardDeletion;
            }
        }
        history::begin_recording(main_thread, document, affected_editing_host, category);
    }

    if let Some(deletion_range) = deletion_range {
        // SAFETY: The caller keeps the deletion range alive for the call.
        let ((start_node, start_offset), (end_node, end_offset)) =
            range_boundary_points(main_thread, unsafe { deletion_range.as_ref() });
        let (start_node, end_node) = (NodeRef::from(start_node), NodeRef::from(end_node));
        if let Some(selection) = selection_core::selection_object_of(document) {
            // NB: A listener of the focus events that moving the caret above fires can change the tree so that the
            //     deletion range no longer fits it, where setBaseAndExtent() throws. Leave the selection as it is then.
            let _ = selection.set_base_and_extent(main_thread, (start_node, start_offset), (end_node, end_offset));
        }
    }

    // NB: Moving the caret above focuses its editing host, and focusing an editing host such as a contenteditable
    //     textarea can remove the selection. Commands with an affected editing host require an active range, so stop
    //     here if it is gone.
    if affected_editing_host.is_some() && active_range_points(main_thread, document).is_none() {
        history::end_recording(main_thread, document);
        return false;
    }

    // 5. Take the action for command, passing value to the instructions as an argument.
    let command_result = {
        let _running_action = EditingFlagChange::new(document, DOCUMENT_EDITING_RUNNING_COMMAND_ACTION, true);
        match pasted_fragment {
            Some(fragment) => {
                assert_eq!(editing_command, EditingCommand::InsertHTML);
                insert_html(main_thread, document, InsertedHtml::Fragment(fragment))
            }
            None => take_the_action(main_thread, document, editing_command, value),
        }
    };

    // INTEROP: Chromium removes the trailing placeholder line break after pasting into an existing text node. The
    //          execCommand draft only removes it when insertion creates a new text node. Perform this while the paste
    //          history transaction is still open so undo restores the placeholder and redo removes it again.
    if paste_started_in_text_node && let Some((start, _)) = active_range_points(main_thread, document) {
        // INTEROP: A trailing break remains the list item's line terminator after a block fragment is merged into
        //          that item. Blink removes paragraph placeholders here, but preserves list-item terminators.
        if let Some(block) = block_node_of_node(main_thread, start.0)
            && Some(block) == paste_start_block
            && !block.class_id().is_a(NodeClassId::HTMLLIElement)
        {
            remove_extraneous_line_breaks_at_the_end_of_node(main_thread, block);
        }
    }

    // NB: Canonicalize the caret the command produced before the ending selection is recorded, but only if the
    //     command actually performed an edit; Chromium leaves the caret alone otherwise.
    // INTEROP: A user cut or paste counts as an edit whenever its command ran: Chromium fires the input event and
    //          settles the caret even when the pasted fragment reduces to nothing but transport markers.
    let tree_was_modified = dom_tree_version(document) != old_dom_tree_version
        || character_data_version(document) != old_character_data_version
        || (is_cut_or_paste && command_result);
    if affected_editing_host.is_some() && has_selection_object() && tree_was_modified {
        canonicalize_collapsed_selection_for_editing(main_thread, document);
    }

    // https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
    // After taking the action, if the active range is collapsed, it must restore states and values from the recorded
    // list.
    // NB: Do this after canonicalizing the caret above, since moving the caret unsets the overrides.
    if !overrides.is_empty()
        && let Some(selection) = selection_core::selection_object_of(document)
        && selection.is_collapsed_steps(main_thread)
    {
        let is_deletion = matches!(editing_command, EditingCommand::Delete | EditingCommand::ForwardDelete);
        restore_recorded_overrides(
            main_thread,
            document,
            if is_deletion {
                RestoreOverrides::StatesAndValuesAfterDeletion
            } else {
                RestoreOverrides::StatesAndValues
            },
            overrides,
        );
    }

    // NB: End the recording before dispatching the input event below, so that the undo step's ending selection is the
    //     selection produced by the command itself, not whatever an input event handler changed it to.
    history::end_recording(main_thread, document);

    // 6. If the previous step returned false, return false.
    if !command_result {
        return false;
    }

    // A command the user ran by editing, rather than one a script called, is a user edit for spellchecking and writing
    // suggestions.
    let is_user_edit = affected_editing_host.is_some() && user_input_type.is_some() && tree_was_modified;
    let tasks = match affected_editing_host {
        Some(editing_host) if is_user_edit => {
            document_editing::did_user_edit(main_thread, document, editing_host, services)
        }
        _ => 0,
    };

    // 7. If the action modified DOM tree, then fire an event named "input" at affected editing host using InputEvent,
    //    with its isTrusted and bubbles attributes initialized to true, inputType attribute initialized to the mapped
    //    value of command, and its data attribute initialized to null.
    let mapped_input_type;
    let mut input_event = None;
    if affected_editing_host.is_some() && tree_was_modified {
        // INTEROP: When the command runs on behalf of a user cut or paste, the input event carries the user's input
        //          type (deleteByCut or insertFromPaste) rather than the command's mapped value, like other browsers.
        let input_type = match user_input_type {
            Some(input_type) => input_type,
            None => {
                mapped_input_type = Utf16FlyString::from_utf16_string(&Utf16String::from_ascii(
                    mapped_value(editing_command).as_bytes(),
                ));
                &mapped_input_type
            }
        };

        // AD-HOC: For insertText, we do what other browsers do and set data to value. A paste carries null data even
        //         though it runs the insertText command.
        let data = (units_equal_ascii(input_type.as_units(), "insertText")
            || units_equal_ascii(input_type.as_units(), "insertCompositionText"))
        .then_some(value);
        input_event = Some((input_type, data));
    }

    // AD-HOC: Scroll the cursor into view after executing a command.
    // NB: The tasks of the user edit are queued before the input event fires, and the scroll comes after it. Replacing
    //     the data of a node with the same data keeps the offsets of the selection while the input event fires, as
    //     only the event can do so.
    let core = document.document_core();
    let preserves_selection_offsets =
        input_event.is_some() && core.flags() & DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT == 0;
    if preserves_selection_offsets {
        core.add_flags(DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT);
    }
    match (input_event, affected_editing_host) {
        (Some((input_type, data)), Some(editing_host)) => {
            hooks::queue_user_edit_tasks(main_thread, document, tasks);
            // NB: The input event is a trusted event named "input" that bubbles, using InputEvent, whose isComposing
            //     attribute says whether an input method is composing in the document.
            dispatch::fire_input_event(main_thread, editing_host, input_type.raw_identity(), data);
            hooks::finish_editing_command(main_thread, document, 0);
        }
        _ => hooks::finish_editing_command(main_thread, document, tasks),
    }
    if preserves_selection_offsets {
        document
            .document_core()
            .remove_flags(DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT);
    }

    // 8. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandenabled()
fn query_command_enabled_steps(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: Utf16StringUnits<'_>,
) -> bool {
    // 2. Return true if command is both supported and enabled, false otherwise.
    if is_clipboard_command(command) {
        return clipboard_command_is_enabled(main_thread, document, is_cut_command(command));
    }
    let Some(command) = find_command(command) else {
        return false;
    };

    // NB: See the INTEROP note at focused_text_control().
    if let Some(enabled) = query_command_enabled_in_text_control(main_thread, document, command) {
        return enabled;
    }

    command_is_enabled(main_thread, document, command)
}

// https://w3c.github.io/editing/docs/execCommand/#enabled
fn command_is_enabled(main_thread: &mut MainThread<'_>, document: NodeRef, command: EditingCommand) -> bool {
    // Among commands defined in this specification, those listed in Miscellaneous commands are always enabled, except
    // for the cut command and the paste command.
    // NOTE: cut and paste are actually in the Clipboard commands section
    // INTEROP: Browsers do not enable these commands if the active range's start node is neither editable nor an
    //          editing host.
    if matches!(
        command,
        EditingCommand::DefaultParagraphSeparator | EditingCommand::StyleWithCSS | EditingCommand::UseCSS
    ) {
        return active_range_points(main_thread, document)
            .is_none_or(|(start, _)| is_editable_or_editing_host(main_thread, start.0));
    }

    // INTEROP: The spec lists undo and redo among the always-enabled miscellaneous commands, but in Chromium
    //          queryCommandEnabled("undo") is true only when there is a step to undo, and execCommand("undo") on an
    //          empty history returns false. Redo behaves symmetrically.
    if command == EditingCommand::Undo {
        return history::has_step(document, HistoryAction::Undo);
    }
    if command == EditingCommand::Redo {
        return history::has_step(document, HistoryAction::Redo);
    }

    // AD-HOC: selectAll requires a selection object to exist.
    if command == EditingCommand::SelectAll {
        return selection_core::get_selection(document).is_some();
    }

    // The other commands defined here are enabled if the active range is not null,
    let Some((start, end)) = active_range_points(main_thread, document) else {
        return false;
    };

    // its start node is either editable or an editing host,
    let start_node = start.0;
    if !is_editable_or_editing_host(main_thread, start_node) {
        return false;
    }

    // FIXME: the editing host of its start node is not an EditContext editing host,

    // its end node is either editable or an editing host,
    let end_node = end.0;
    if !is_editable_or_editing_host(main_thread, end_node) {
        return false;
    }

    // FIXME: the editing host of its end node is not an EditContext editing host,

    // and there is some editing host that is an inclusive ancestor of both its start node and its end node.
    let Some(inclusive_ancestor_editing_host) =
        core::iter::successors(Some(start_node), |node| node.parent()).find(|&ancestor| {
            is_editing_host(main_thread, ancestor) && (ancestor == end_node || is_ancestor_of(ancestor, end_node))
        })
    else {
        return false;
    };

    // NOTE: Commands can define additional conditions for being enabled, and currently the only condition mentioned in
    //       the spec is that certain commands must not be enabled if the editing host is in the plaintext-only state.
    if inclusive_ancestor_editing_host
        .html_element_prefix()
        .is_some_and(|prefix| prefix.content_editable_state() == CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY)
        && matches!(
            command,
            EditingCommand::BackColor
                | EditingCommand::Bold
                | EditingCommand::CreateLink
                | EditingCommand::FontName
                | EditingCommand::FontSize
                | EditingCommand::ForeColor
                | EditingCommand::FormatBlock // AD-HOC: https://github.com/w3c/editing/issues/478
                | EditingCommand::HiliteColor
                | EditingCommand::Indent
                | EditingCommand::InsertHorizontalRule
                | EditingCommand::InsertImage
                | EditingCommand::InsertOrderedList
                | EditingCommand::InsertUnorderedList
                | EditingCommand::Italic
                | EditingCommand::JustifyCenter
                | EditingCommand::JustifyFull
                | EditingCommand::JustifyLeft
                | EditingCommand::JustifyRight
                | EditingCommand::Outdent
                | EditingCommand::RemoveFormat
                | EditingCommand::Strikethrough
                | EditingCommand::Subscript
                | EditingCommand::Superscript
                | EditingCommand::Underline
                | EditingCommand::Unlink
        )
    {
        return false;
    }

    true
}

/// The query methods of the editing commands that [`query_command`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryCommand {
    /// https://w3c.github.io/editing/docs/execCommand/#querycommandenabled()
    Enabled,
    /// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
    Indeterm,
    /// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
    State,
    /// https://w3c.github.io/editing/docs/execCommand/#querycommandsupported()
    Supported,
}

/// The answer of the query method `which` for `command`.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
pub unsafe fn query_command(
    document: &NodeCell,
    which: QueryCommand,
    command: &Utf16String,
) -> Result<bool, NotAnHtmlDocument> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let main_thread = &mut main_thread;
    let command = command.as_units();

    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if !is_html_document(document) {
        return Err(NotAnHtmlDocument);
    }

    Ok(match which {
        QueryCommand::Enabled => query_command_enabled_steps(main_thread, document, command),
        QueryCommand::Indeterm => {
            // 1. If command is not supported or has no indeterminacy, return false.
            // 2. Return true if command is indeterminate, otherwise false.
            find_command(command).is_some_and(|command| is_indeterminate(main_thread, document, command))
        }
        QueryCommand::State => {
            // 1. If command is not supported or has no state, return false.
            // 2. If the state override for command is set, return it.
            // 3. Return true if command's state is true, otherwise false.
            // NB: Only the inline formatting commands have state overrides, which their state takes into account.
            find_command(command).is_some_and(|command| command_state(main_thread, document, command))
        }
        QueryCommand::Supported => {
            // When the queryCommandSupported(command) method on the Document interface is invoked, the user agent must
            // return true if command is supported and available within the current script on the current site, and
            // false otherwise.
            // NB: The copy and cut commands are defined by the clipboard API, and execCommand() triggers their actions.
            find_command(command).is_some() || is_clipboard_command(command)
        }
    })
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
pub unsafe fn query_command_value(
    document: &NodeCell,
    command: &Utf16String,
) -> Result<Utf16String, NotAnHtmlDocument> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };

    // AD-HOC: This is not directly mentioned in the spec, but all major browsers limit editing API calls to HTML documents
    if !is_html_document(document) {
        return Err(NotAnHtmlDocument);
    }

    // 1. If command is not supported or has no value, return the empty string.
    // NB: A command without a value has the empty string as its value.
    let Some(command) = find_command(command.as_units()) else {
        return Ok(Utf16String::default());
    };

    // 2. If command is "fontSize" and its value override is set, convert the value override to an
    //    integer number of pixels and return the legacy font size for the result.
    // 3. If the value override for command is set, return it.
    // NB: Only the inline formatting commands have value overrides, which their value takes into account.

    // 4. Return command's value.
    Ok(command_value(&mut main_thread, document, command))
}

/// Runs `command` with the value whose raw word is `raw_value`, as the user's edit whose input type is the fly string
/// whose raw word is `raw_user_input_type`, if not zero, deleting `deletion_range` or inserting `pasted_fragment`, if
/// given, as execCommand() does from the check whether the document is an HTML document on. `services` says what C++
/// knows of the services that the spellchecker and the writing suggestions use, see EDITING_SERVICE_*.
///
/// # Safety
///
/// The document, the range and the fragment must be live, the raw words must be those of live strings, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_run_user_edit_command(
    document: &NodeCell,
    command: EditingCommand,
    raw_value: usize,
    raw_user_input_type: usize,
    services: u8,
    deletion_range: Option<NonNull<RangeCell>>,
    pasted_fragment: Option<&NodeCell>,
) -> EditingCommandResult {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document and the fragment are live.
    let (document, pasted_fragment) = unsafe {
        (
            NodeRef::from_cell(document, &main_thread),
            pasted_fragment.map(|fragment| NodeRef::from_cell(fragment, &main_thread)),
        )
    };
    // SAFETY: The caller keeps the strings alive for the call.
    let value = unsafe { Utf16String::from_raw_borrowed(raw_value) };
    // SAFETY: As above.
    let user_input_type =
        (raw_user_input_type != 0).then(|| unsafe { Utf16FlyString::from_raw_borrowed(raw_user_input_type) });
    match exec_command_internal(
        &mut main_thread,
        document,
        Some(command),
        &value,
        user_input_type.as_ref(),
        services,
        deletion_range,
        pasted_fragment,
    ) {
        Ok(false) => EditingCommandResult::False,
        Ok(true) => EditingCommandResult::True,
        Err(NotAnHtmlDocument) => EditingCommandResult::NotAnHtmlDocument,
    }
}
