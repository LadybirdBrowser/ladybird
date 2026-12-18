/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The script elements, HTML and SVG, which prepare, fetch and execute their scripts alike,
//! https://html.spec.whatwg.org/multipage/scripting.html#the-script-element
//!
//! An HTML script element keeps its state in its payload, and an SVG script element in its rare extras. C++ keeps the
//! scripts themselves, and fetches, creates and runs them, for which the steps here call into HTML/HTMLScriptElement.cpp.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use libgc_api::Trace;
use libwebcommon_rust::infra;
use libwebcommon_rust::mime_sniff::mime_type::is_javascript_mime_type_essence_match;

use crate::dom::clone::CloneError;
use crate::dom::clone::Cloning;
use crate::dom::dispatch::ERROR;
use crate::dom::dispatch::LOAD;
use crate::dom::dispatch::fire_an_event;
use crate::dom::element::as_element;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::child_text_content;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::slots::NodeListField;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::equals_ignoring_ascii_case;
use crate::dom::trace::WrappableMember;
use crate::encoding_detection::standardized_encoding;
use crate::html::body::changed_attribute_value;
use crate::html::hyperlink::xlink_href_value;
use crate::html::image::cors_setting_attribute_from_keyword;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Tells that the scripts of the parser of `document`, whose script-inserted scripts wait for them, are done or will
    /// not finish.
    fn web_html_document_parser_scripts_are_done(document: NonNull<NodeCell>);
    /// Whether the steps of getting the Trusted Type compliant string for `script_text`, which is to run as the script
    /// of `element`, gave a string rather than an exception, with that string in `*compliant_string`, whose reference
    /// passes to the caller. The sink is "HTMLScriptElement text" where `sink_is_html` says so, and otherwise
    /// "SVGScriptElement text". NB: Can run script.
    fn web_html_script_element_get_trusted_type_compliant_text(
        element: NonNull<NodeCell>,
        script_text: usize,
        sink_is_html: bool,
        compliant_string: &mut usize,
    ) -> bool;
    /// Whether the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked"
    /// for `element`, "script" and `source_text`.
    fn web_html_script_element_inline_behavior_is_blocked_by_csp(
        element: NonNull<NodeCell>,
        source_text: usize,
    ) -> bool;
    /// Whether the running script is of a wrapper world other than the main one.
    pub(crate) fn web_html_script_element_running_script_is_of_other_world() -> bool;
    /// Queues an element task on the DOM manipulation task source given `element` to fire an event named error at it.
    fn web_html_script_element_queue_error_event_task(element: NonNull<NodeCell>);
    /// The [[CryptographicNonce]] of `element`, whose reference passes to the caller, where `element` is nonceable, and
    /// otherwise the empty string.
    fn web_html_script_element_cryptographic_nonce_if_nonceable(element: NonNull<NodeCell>) -> usize;
    /// The result of encoding-parsing a URL given `url`, relative to the node document of `element`, which a fetch then
    /// takes over, or none where it is failure.
    fn web_html_script_element_encoding_parse_url(element: NonNull<NodeCell>, url: usize) -> Option<NonNull<c_void>>;
    /// Fetches a classic script for `element`, given `url`, which it takes over, the relevant settings object of its
    /// node document, `options`, `cors_setting` and `encoding`, and then marks `element` as ready given the result.
    fn web_html_script_element_fetch_a_classic_script(
        element: NonNull<NodeCell>,
        url: NonNull<c_void>,
        options: &FfiScriptFetchOptions,
        cors_setting: u8,
        encoding: usize,
    );
    /// Fetches an external module script graph for `element`, given `url`, which it takes over, the relevant settings
    /// object of its node document and `options`, whose integrity metadata it resolves first where
    /// `resolve_integrity_metadata` says so, and then queues a task that marks `element` as ready given the result.
    fn web_html_script_element_fetch_an_external_module_script_graph(
        element: NonNull<NodeCell>,
        url: NonNull<c_void>,
        options: &FfiScriptFetchOptions,
        resolve_integrity_metadata: bool,
    );
    /// Fetches an inline module script graph for `element`, given `source_text`, which starts on the line
    /// `source_line_number`, the document base URL and the relevant settings object of its node document, and `options`,
    /// and then queues a task that marks `element` as ready given the result.
    fn web_html_script_element_fetch_an_inline_module_script_graph(
        element: NonNull<NodeCell>,
        source_text: usize,
        source_line_number: usize,
        from_document_source: bool,
        options: &FfiScriptFetchOptions,
    );
    /// The result of creating a classic script using `source_text`, which starts on the line `source_line_number`, the
    /// relevant settings object and the document base URL of the node document of `element`, and `options`.
    fn web_html_script_element_create_a_classic_script(
        element: NonNull<NodeCell>,
        source_text: usize,
        source_line_number: usize,
        from_document_source: bool,
        options: &FfiScriptFetchOptions,
    ) -> NonNull<c_void>;
    /// The result of creating an import map parse result given `source_text` and the document base URL of the node
    /// document of `element`.
    fn web_html_script_element_create_an_import_map_parse_result(
        element: NonNull<NodeCell>,
        source_text: usize,
    ) -> NonNull<c_void>;
    /// Runs the classic script `script`. NB: Runs script.
    fn web_html_script_element_run_the_classic_script(script: NonNull<c_void>);
    /// Runs the module script `script`. NB: Runs script.
    fn web_html_script_element_run_the_module_script(script: NonNull<c_void>);
    /// Registers an import map given the relevant global object of `element` and `result`.
    fn web_html_script_element_register_an_import_map(element: NonNull<NodeCell>, result: NonNull<c_void>);

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#potentially-render-blocking
    pub(crate) fn web_dom_element_is_potentially_render_blocking(element: NonNull<NodeCell>) -> bool;
    /// Whether `element` is in the render-blocking element set of its node document.
    pub(crate) fn web_dom_element_is_render_blocking(element: NonNull<NodeCell>) -> bool;
    /// https://html.spec.whatwg.org/multipage/dom.html#block-rendering
    pub(crate) fn web_dom_element_block_rendering(element: NonNull<NodeCell>);
    /// https://html.spec.whatwg.org/multipage/dom.html#unblock-rendering
    pub(crate) fn web_dom_element_unblock_rendering(element: NonNull<NodeCell>);

    /// The name of the encoding of `document`, whose reference passes to the caller.
    /// https://dom.spec.whatwg.org/#concept-document-encoding
    fn web_dom_document_encoding_or_default(document: NonNull<NodeCell>) -> usize;
    /// Has `document` see whether its parser or "the end" of its parser can go on, now that a script is ready or a style
    /// sheet no longer blocks scripts.
    pub(super) fn web_dom_document_schedule_html_parser_end_check(document: NonNull<NodeCell>);
    /// Delays the load event of `document` until web_dom_document_stop_delaying_the_load_event() takes over what this
    /// returns.
    fn web_dom_document_delay_the_load_event(document: NonNull<NodeCell>) -> NonNull<c_void>;
    fn web_dom_document_stop_delaying_the_load_event(delayer: NonNull<c_void>);
}

/// The type of a script element, or null.
/// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-type
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScriptType {
    Null,
    Classic,
    Module,
    ImportMap,
}

/// The result of a script element, whose script or import map parse result is the cell the core keeps with it.
/// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-result
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScriptResult {
    Uninitialized,
    Null,
    Script(NonNull<c_void>),
    ImportMapParseResult(NonNull<c_void>),
}

/// Which result a script element has, see ScriptResult.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScriptResultKind {
    Uninitialized,
    Null,
    Script,
    ImportMapParseResult,
}

/// The steps to run when the result of a script element is ready, or null.
/// https://html.spec.whatwg.org/multipage/scripting.html#steps-to-run-when-the-result-is-ready
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepsToRunWhenTheResultIsReady {
    Null,
    /// Execute the element, and remove it from the set of scripts that will execute as soon as possible of its
    /// preparation-time document.
    ExecuteAsSoonAsPossible,
    /// Execute the scripts at the start of the list of scripts that will execute in order as soon as possible of the
    /// preparation-time document of the element, where the element is the first of them.
    ExecuteInOrderAsSoonAsPossible,
    /// Set the ready to be parser-executed flag of the element.
    SetReadyToBeParserExecuted,
}

/// What delays the load event of a document for as long as it lives.
/// https://html.spec.whatwg.org/multipage/parsing.html#delay-the-load-event
pub(crate) struct DocumentLoadEventDelayer(NonNull<c_void>);

impl DocumentLoadEventDelayer {
    pub(crate) fn new(document: NodeRef) -> Self {
        // SAFETY: The document is live.
        Self(unsafe { web_dom_document_delay_the_load_event(document.cell().into()) })
    }
}

impl Drop for DocumentLoadEventDelayer {
    fn drop(&mut self) {
        // SAFETY: The delayer is live, and nothing uses it after this.
        unsafe { web_dom_document_stop_delaying_the_load_event(self.0) };
    }
}

/// The state of a script element.
pub(crate) struct ScriptCore {
    /// The SCRIPT_* flags of the element.
    flags: Cell<u8>,
    /// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-type
    script_type: Cell<ScriptType>,
    /// https://html.spec.whatwg.org/multipage/scripting.html#steps-to-run-when-the-result-is-ready
    steps_to_run_when_the_result_is_ready: Cell<StepsToRunWhenTheResultIsReady>,
    /// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-result
    result_kind: Cell<ScriptResultKind>,
    /// The cell of the HTML::Script or the import map parse result that is the result, or null.
    result_cell: WrappableMember,
    /// https://html.spec.whatwg.org/multipage/scripting.html#parser-document
    parser_document: NodeMember,
    /// https://html.spec.whatwg.org/multipage/scripting.html#preparation-time-document
    preparation_time_document: NodeMember,
    /// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-delay-load
    document_load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
    source_line_number: Cell<usize>,
    /// https://www.w3.org/TR/trusted-types/#htmlscriptelement-script-text
    script_text: RefCell<ak::Utf16String>,
}

/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
const SCRIPT_FORCE_ASYNC: u8 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/scripting.html#already-started
const SCRIPT_ALREADY_STARTED: u8 = 1 << 1;
/// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-external
const SCRIPT_FROM_AN_EXTERNAL_FILE: u8 = 1 << 2;
/// https://html.spec.whatwg.org/multipage/scripting.html#ready-to-be-parser-executed
const SCRIPT_READY_TO_BE_PARSER_EXECUTED: u8 = 1 << 3;
/// Whether the parser is changing the children of the element.
const SCRIPT_PARSER_IS_CHANGING_CHILDREN: u8 = 1 << 4;
/// Whether anything but the parser ever changed the children of the element.
const SCRIPT_CHILDREN_CHANGED_BY_API: u8 = 1 << 5;
/// Whether script of the main world ever changed the children of the element.
const SCRIPT_CHILDREN_CHANGED_BY_MAIN_WORLD: u8 = 1 << 6;
const SCRIPT_FROM_DOCUMENT_SOURCE: u8 = 1 << 7;

impl Default for ScriptCore {
    fn default() -> Self {
        Self {
            flags: Cell::new(SCRIPT_FORCE_ASYNC),
            script_type: Cell::new(ScriptType::Null),
            steps_to_run_when_the_result_is_ready: Cell::new(StepsToRunWhenTheResultIsReady::Null),
            result_kind: Cell::new(ScriptResultKind::Uninitialized),
            result_cell: WrappableMember::null(),
            parser_document: NodeMember::null(),
            preparation_time_document: NodeMember::null(),
            document_load_event_delayer: RefCell::new(None),
            source_line_number: Cell::new(1),
            script_text: RefCell::default(),
        }
    }
}

// SAFETY: Visits the cells the members hold. The other fields hold none, as the delayer holds its document weakly.
unsafe impl Trace for ScriptCore {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.result_cell.trace(visitor);
        self.parser_document.trace(visitor);
        self.preparation_time_document.trace(visitor);
    }
}

impl RustPayload for ScriptCore {
    const NAME: &'static str = "HTMLScriptElement";

    #[inline(always)]
    fn new() -> Self {
        Self::default()
    }
}

/// The class of the HTML script elements, whose state is a ScriptCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<ScriptCore>();

/// The field of the rarer extras of an SVG script element that holds its ScriptCore.
#[derive(Default)]
pub(crate) struct SvgScriptCoreField(OnceCell<Box<ScriptCore>>);

// SAFETY: Visits the cells of the core in place, in memory that the element owns.
unsafe impl Trace for SvgScriptCoreField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(core) = self.0.get() {
            core.trace(visitor);
        }
    }
}

/// Whether nodes of the class `class_id` are script elements.
#[inline(always)]
pub(crate) fn is_script_element_class(class_id: NodeClassId) -> bool {
    class_id == NodeClassId::HTMLScriptElement || class_id == NodeClassId::SVGScriptElement
}

/// The core of `element`, a script element.
#[inline(always)]
fn script_core<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a ScriptCore {
    if element.class_id() == NodeClassId::HTMLScriptElement {
        // SAFETY: The payload of an HTML script element is a ScriptCore, which lives as long as the element.
        return unsafe { &*core::ptr::from_ref(element.payload::<ScriptCore>()) };
    }
    assert!(element.class_id() == NodeClassId::SVGScriptElement);
    ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .svg_script_core
        .0
        .get_or_init(Box::default)
}

impl ScriptCore {
    #[inline(always)]
    fn has(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    fn set(&self, flag: u8, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }

    fn result(&self) -> ScriptResult {
        let cell = || self.result_cell.get().expect("the core keeps the cell of its result");
        match self.result_kind.get() {
            ScriptResultKind::Uninitialized => ScriptResult::Uninitialized,
            ScriptResultKind::Null => ScriptResult::Null,
            ScriptResultKind::Script => ScriptResult::Script(cell()),
            ScriptResultKind::ImportMapParseResult => ScriptResult::ImportMapParseResult(cell()),
        }
    }

    fn set_result(&self, result: ScriptResult) {
        let (kind, cell) = match result {
            ScriptResult::Uninitialized => (ScriptResultKind::Uninitialized, None),
            ScriptResult::Null => (ScriptResultKind::Null, None),
            ScriptResult::Script(script) => (ScriptResultKind::Script, Some(script)),
            ScriptResult::ImportMapParseResult(result) => (ScriptResultKind::ImportMapParseResult, Some(result)),
        };
        self.result_kind.set(kind);
        match cell {
            Some(cell) => self.result_cell.set(cell),
            None => self.result_cell.clear(),
        }
    }

    fn document_source_line(&self) -> Option<usize> {
        self.parser_document()?;
        (self.has(SCRIPT_FROM_DOCUMENT_SOURCE) && !self.has(SCRIPT_CHILDREN_CHANGED_BY_API))
            .then_some(self.source_line_number.get())
    }

    fn parser_document(&self) -> Option<NodeRef> {
        // SAFETY: The core keeps its parser document alive.
        unsafe { NodeRef::from_member(&self.parser_document) }
    }

    fn set_parser_document(&self, document: Option<NodeRef>) {
        self.parser_document.set(document.map(|document| document.pointer()));
    }

    fn preparation_time_document(&self) -> Option<NodeRef> {
        // SAFETY: The core keeps its preparation-time document alive.
        unsafe { NodeRef::from_member(&self.preparation_time_document) }
    }

    /// Has the element delay the load event of `document`, rather than that of any document it delayed so far.
    fn begin_delaying_document_load_event(&self, document: NodeRef) {
        // https://html.spec.whatwg.org/multipage/scripting.html#concept-script-script
        // The user agent must delay the load event of the element's node document until the script is ready.
        self.stop_delaying_document_load_event();
        self.document_load_event_delayer
            .replace(Some(DocumentLoadEventDelayer::new(document)));
    }

    fn stop_delaying_document_load_event(&self) {
        let delayer = self.document_load_event_delayer.take();
        drop(delayer);
    }
}

/// The scripts that a document is going to execute, the elements whose style sheets block them, and its
/// ignore-destructive-writes counter.
struct DocumentScripts {
    /// https://html.spec.whatwg.org/multipage/scripting.html#pending-parsing-blocking-script
    pending_parsing_blocking_script: NodeMember,
    /// https://html.spec.whatwg.org/multipage/scripting.html#list-of-scripts-that-will-execute-when-the-document-has-finished-parsing
    scripts_to_execute_when_parsing_has_finished: NodeListField,
    /// https://html.spec.whatwg.org/multipage/scripting.html#list-of-scripts-that-will-execute-in-order-as-soon-as-possible
    scripts_to_execute_in_order_as_soon_as_possible: NodeListField,
    /// https://html.spec.whatwg.org/multipage/scripting.html#set-of-scripts-that-will-execute-as-soon-as-possible
    scripts_to_execute_as_soon_as_possible: NodeListField,
    /// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
    script_blocking_style_sheet_set: NodeListField,
    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#ignore-destructive-writes-counter
    ignore_destructive_writes_counter: Cell<u32>,
    /// Whether a script-inserted script whose result is ready waits until the parser has finished and the scripts that
    /// execute when parsing has finished have run.
    script_inserted_scripts_wait_for_parsing: Cell<bool>,
    /// Whether the parser's scripts are done, so that script-inserted scripts no longer wait.
    parser_scripts_are_done: Cell<bool>,
    /// The script-inserted scripts whose result is ready, but which wait for the parser's scripts, in the order their
    /// results became ready.
    scripts_waiting_for_parsing: NodeListField,
}

impl Default for DocumentScripts {
    fn default() -> Self {
        Self {
            pending_parsing_blocking_script: NodeMember::null(),
            scripts_to_execute_when_parsing_has_finished: NodeListField::new(),
            scripts_to_execute_in_order_as_soon_as_possible: NodeListField::new(),
            scripts_to_execute_as_soon_as_possible: NodeListField::new(),
            script_blocking_style_sheet_set: NodeListField::new(),
            ignore_destructive_writes_counter: Cell::new(0),
            script_inserted_scripts_wait_for_parsing: Cell::new(false),
            parser_scripts_are_done: Cell::new(false),
            scripts_waiting_for_parsing: NodeListField::new(),
        }
    }
}

impl Drop for DocumentScripts {
    fn drop(&mut self) {
        self.scripts_to_execute_when_parsing_has_finished.free();
        self.scripts_to_execute_in_order_as_soon_as_possible.free();
        self.scripts_to_execute_as_soon_as_possible.free();
        self.script_blocking_style_sheet_set.free();
        self.scripts_waiting_for_parsing.free();
    }
}

/// The field of the rarer extras of a document that holds its DocumentScripts.
#[derive(Default)]
pub(crate) struct DocumentScriptsField(OnceCell<Box<DocumentScripts>>);

// SAFETY: Visits the elements of the lists in place, in memory that the document owns, which only the algorithms here
//         grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for DocumentScriptsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(scripts) = self.0.get() else {
            return;
        };
        scripts.pending_parsing_blocking_script.trace(visitor);
        scripts.scripts_to_execute_when_parsing_has_finished.trace(visitor);
        scripts.scripts_to_execute_in_order_as_soon_as_possible.trace(visitor);
        scripts.scripts_to_execute_as_soon_as_possible.trace(visitor);
        scripts.script_blocking_style_sheet_set.trace(visitor);
        scripts.scripts_waiting_for_parsing.trace(visitor);
    }
}

/// The DocumentScripts of `document`, if a script element of it ever needed them.
fn document_scripts<'a>(document: NodeRef) -> Option<&'a DocumentScripts> {
    rare_extras(document)?
        .rarer()?
        .document_scripts
        .0
        .get()
        .map(|scripts| &**scripts)
}

/// The DocumentScripts of `document`, which are allocated if no script element of it needed them yet.
fn ensure_document_scripts<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a DocumentScripts {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .document_scripts
        .0
        .get_or_init(Box::default)
}

/// https://html.spec.whatwg.org/multipage/scripting.html#pending-parsing-blocking-script
pub(crate) fn pending_parsing_blocking_script(document: NodeRef) -> Option<NodeRef> {
    // SAFETY: The document keeps the script alive.
    unsafe { NodeRef::from_member(&document_scripts(document)?.pending_parsing_blocking_script) }
}

/// Sets the pending parsing-blocking script of `document` to `script`.
/// https://html.spec.whatwg.org/multipage/scripting.html#pending-parsing-blocking-script
pub(crate) fn set_pending_parsing_blocking_script(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    script: Option<NodeRef>,
) {
    ensure_document_scripts(main_thread, document)
        .pending_parsing_blocking_script
        .set(script.map(|script| script.pointer()));
}

// INTEROP: For a document that asks for it, a script-inserted script that is ready waits until the parser has finished
//          and the scripts that execute when parsing has finished have run, as other browsers do, so that it cannot
//          run between the parser's scripts.
/// Makes the script-inserted scripts of `document` wait for the scripts of its parser.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_make_script_inserted_scripts_wait_for_parsing(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    ensure_document_scripts(&mut main_thread, document)
        .script_inserted_scripts_wait_for_parsing
        .set(true);
}

fn script_waits_for_parsing(scripts: &DocumentScripts) -> bool {
    scripts.script_inserted_scripts_wait_for_parsing.get() && !scripts.parser_scripts_are_done.get()
}

/// Executes the scripts of the list of scripts that will execute in order as soon as possible whose result is ready,
/// from the start of the list.
fn execute_ready_scripts_in_order(main_thread: &mut MainThread<'_>, scripts: &NodeListField) {
    // 2. While scripts is not empty, and scripts[0]'s result is not "uninitialized":
    while !scripts.is_empty() && script_core(main_thread, scripts.get(0)).result() != ScriptResult::Uninitialized {
        // 1. Execute the script element scripts[0].
        let element = scripts.get(0);
        execute_script(main_thread, element);

        // 2. Remove scripts[0].
        // NB: The script or its load event can call document.open(), which can drop scripts from the list.
        if let Some(index) = scripts.position(element) {
            scripts.remove(index);
        }
    }
}

fn tell_parser_scripts_are_done(document: NodeRef, scripts: &DocumentScripts) {
    if scripts.parser_scripts_are_done.replace(true) || !scripts.script_inserted_scripts_wait_for_parsing.get() {
        return;
    }
    // SAFETY: The document is live.
    unsafe { web_html_document_parser_scripts_are_done(document.cell().into()) };
}

/// Marks the scripts of the parser of `document` as done, and executes the script-inserted scripts that waited for
/// them, in the order their results became ready.
pub(crate) fn execute_scripts_waiting_for_parsing(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(scripts) = document_scripts(document) else {
        return;
    };
    tell_parser_scripts_are_done(document, scripts);
    let waiting = &scripts.scripts_waiting_for_parsing;
    while !waiting.is_empty() {
        let element = waiting.get(0);
        waiting.remove(0);
        let as_soon_as_possible = &scripts.scripts_to_execute_as_soon_as_possible;
        if let Some(index) = as_soon_as_possible.position(element) {
            // NB: The script is removed before it runs, as a script that it inserts can change the set.
            as_soon_as_possible.remove(index);
            execute_script(main_thread, element);
        } else {
            execute_ready_scripts_in_order(main_thread, &scripts.scripts_to_execute_in_order_as_soon_as_possible);
        }
    }
}

/// Drops the script-inserted scripts of `document` that wait for the scripts of its parser, which will not finish, so
/// that the document can complete.
pub(crate) fn discard_scripts_waiting_for_parsing(document: NodeRef) {
    let Some(scripts) = document_scripts(document) else {
        return;
    };
    tell_parser_scripts_are_done(document, scripts);
    let waiting = &scripts.scripts_waiting_for_parsing;
    while !waiting.is_empty() {
        let element = waiting.get(0);
        waiting.remove(0);
        for list in [
            &scripts.scripts_to_execute_as_soon_as_possible,
            &scripts.scripts_to_execute_in_order_as_soon_as_possible,
        ] {
            if let Some(index) = list.position(element) {
                list.remove(index);
            }
        }
    }
}

/// Whether the script-inserted scripts of `document` wait for the scripts of its parser.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_script_inserted_scripts_wait_for_parsing(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    document_scripts(document).is_some_and(|scripts| scripts.script_inserted_scripts_wait_for_parsing.get())
}

/// The first script in the list of scripts that will execute when `document` has finished parsing.
pub(crate) fn first_script_to_execute_when_parsing_has_finished(document: NodeRef) -> Option<NodeRef> {
    let scripts = &document_scripts(document)?.scripts_to_execute_when_parsing_has_finished;
    (!scripts.is_empty()).then(|| scripts.get(0))
}

/// Removes the first script from the list of scripts that will execute when `document` has finished parsing.
pub(crate) fn remove_first_script_to_execute_when_parsing_has_finished(document: NodeRef) {
    document_scripts(document)
        .expect("the document has a script to execute once parsing has finished")
        .scripts_to_execute_when_parsing_has_finished
        .remove(0);
}

/// Whether the set of scripts that will execute as soon as possible or the list of scripts that will execute in order
/// as soon as possible of `document` has any script.
pub(crate) fn has_scripts_to_execute_as_soon_as_possible(document: NodeRef) -> bool {
    document_scripts(document).is_some_and(|scripts| {
        !scripts.scripts_to_execute_as_soon_as_possible.is_empty()
            || !scripts.scripts_to_execute_in_order_as_soon_as_possible.is_empty()
    })
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#ignore-destructive-writes-counter
pub(crate) fn ignore_destructive_writes_counter(document: NodeRef) -> u32 {
    document_scripts(document).map_or(0, |scripts| scripts.ignore_destructive_writes_counter.get())
}

pub(crate) fn discard_pending_parser_scripts(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(scripts) = document_scripts(document) else {
        return;
    };
    if let Some(script) = pending_parsing_blocking_script(document) {
        script_core(main_thread, script).stop_delaying_document_load_event();
    }
    let when_parsing_has_finished = &scripts.scripts_to_execute_when_parsing_has_finished;
    for index in 0..when_parsing_has_finished.len() {
        script_core(main_thread, when_parsing_has_finished.get(index)).stop_delaying_document_load_event();
    }
    scripts.pending_parsing_blocking_script.set(None);
    when_parsing_has_finished.free();
    discard_scripts_waiting_for_parsing(document);
}

/// Whether `document` has a style sheet that is blocking scripts.
/// https://html.spec.whatwg.org/multipage/semantics.html#has-a-style-sheet-that-is-blocking-scripts
pub(crate) fn has_a_style_sheet_that_is_blocking_scripts(document: NodeRef) -> bool {
    // 1. If document's script-blocking style sheet set is not empty, then return true.
    // INTEROP: The spec goes on to also return true when the container document's script-blocking style sheet set is
    //          non-empty (steps 2-4). No engine implements that fully: Blink and WebKit only ever consult the
    //          document's own set, and Gecko only consults ancestor documents for parser-blocking scripts, not for
    //          deferred or module scripts. Blocking child document scripts on the container document's style sheets
    //          makes iframes needlessly wait for the embedding page's CSS, so match Blink and WebKit by only
    //          considering our own set.
    !script_blocking_style_sheet_set_is_empty(document)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
pub(crate) fn script_blocking_style_sheet_set_is_empty(document: NodeRef) -> bool {
    document_scripts(document).is_none_or(|scripts| scripts.script_blocking_style_sheet_set.is_empty())
}

/// https://html.spec.whatwg.org/multipage/semantics.html#has-a-style-sheet-that-is-blocking-scripts
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_has_a_style_sheet_that_is_blocking_scripts(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    has_a_style_sheet_that_is_blocking_scripts(document)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
///
/// # Safety
///
/// The document and the element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_script_blocking_style_sheet_set_contains(
    document: &NodeCell,
    element: &NodeCell,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: As above.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    script_blocking_style_sheet_set_contains(document, element)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
pub(crate) fn script_blocking_style_sheet_set_contains(document: NodeRef, element: NodeRef) -> bool {
    document_scripts(document).is_some_and(|scripts| scripts.script_blocking_style_sheet_set.contains(element))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
///
/// # Safety
///
/// The document and the element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_script_blocking_style_sheet_set_append(document: &NodeCell, element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: As above.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    script_blocking_style_sheet_set_append(&mut main_thread, document, element);
}

/// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
pub(crate) fn script_blocking_style_sheet_set_append(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    element: NodeRef,
) {
    let set = &ensure_document_scripts(main_thread, document).script_blocking_style_sheet_set;
    if !set.contains(element) {
        set.push(element);
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
///
/// # Safety
///
/// The document and the element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_script_blocking_style_sheet_set_remove(document: &NodeCell, element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: As above.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    script_blocking_style_sheet_set_remove(document, element);
}

/// https://html.spec.whatwg.org/multipage/semantics.html#script-blocking-style-sheet-set
pub(crate) fn script_blocking_style_sheet_set_remove(document: NodeRef, element: NodeRef) {
    if let Some(scripts) = document_scripts(document)
        && let Some(index) = scripts.script_blocking_style_sheet_set.position(element)
    {
        scripts.script_blocking_style_sheet_set.remove(index);
    }

    // NB: Removing from the set can unblock this document's parser or parser end state, both of which wait for the set
    //     to become empty. Always schedule the wake-up here so no removal site can forget it.
    // SAFETY: The document is live.
    unsafe { web_dom_document_schedule_html_parser_end_check(document.cell().into()) };
}

/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
pub(crate) fn force_async(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    script_core(main_thread, element).has(SCRIPT_FORCE_ASYNC)
}

/// Sets the force async of the script element `element` to `value`.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
pub(crate) fn set_force_async(main_thread: &mut MainThread<'_>, element: NodeRef, value: bool) {
    script_core(main_thread, element).set(SCRIPT_FORCE_ASYNC, value);
}

/// Sets the already started of the script element `element` to `value`.
/// https://html.spec.whatwg.org/multipage/scripting.html#already-started
pub(crate) fn set_already_started(main_thread: &mut MainThread<'_>, element: NodeRef, value: bool) {
    script_core(main_thread, element).set(SCRIPT_ALREADY_STARTED, value);
}

/// Sets the parser document of the script element `element` to `document`.
/// https://html.spec.whatwg.org/multipage/scripting.html#parser-document
pub(crate) fn set_parser_document(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    document: NodeRef,
    from_source: bool,
) {
    let core = script_core(main_thread, element);
    core.set_parser_document(Some(document));
    core.set(SCRIPT_FROM_DOCUMENT_SOURCE, from_source);
}

/// Sets the line that the script text of the script element `element` starts on.
pub(crate) fn set_source_line_number(main_thread: &mut MainThread<'_>, element: NodeRef, source_line_number: usize) {
    script_core(main_thread, element)
        .source_line_number
        .set(source_line_number);
}

/// Sets the script text of the script element `element`.
/// https://www.w3.org/TR/trusted-types/#htmlscriptelement-script-text
pub(crate) fn set_script_text(main_thread: &mut MainThread<'_>, element: NodeRef, text: &ak::Utf16String) {
    script_core(main_thread, element).script_text.replace(text.clone());
}

/// https://html.spec.whatwg.org/multipage/scripting.html#ready-to-be-parser-executed
pub(crate) fn is_ready_to_be_parser_executed(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    script_core(main_thread, element).has(SCRIPT_READY_TO_BE_PARSER_EXECUTED)
}

/// Sets the script text of the script element `element`, whose end tag the parser has just processed.
pub(crate) fn set_script_text_from_parser(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let core = script_core(main_thread, element);

    // https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
    // NOTE: The above algorithm doesn’t account for the case when the script element’s content is changed mid-parse.
    //       Implementors must ensure they protect against this case.
    //       See https://github.com/w3c/trusted-types/issues/507.
    if core.has(SCRIPT_CHILDREN_CHANGED_BY_API) {
        return;
    }

    let text = child_text_content(main_thread, element);
    core.script_text.replace(text);
}

/// Runs `steps`, which change the children of `parent`, telling `parent` that the parser changes them where it is a
/// script element, whose children changed steps then know the change is not one that script made.
pub(crate) fn with_parser_changing_children<R>(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    steps: impl FnOnce(&mut MainThread<'_>) -> R,
) -> R {
    if !is_script_element_class(parent.class_id()) {
        return steps(main_thread);
    }
    let core = script_core(main_thread, parent);
    let was_changing_children = core.has(SCRIPT_PARSER_IS_CHANGING_CHILDREN);
    core.set(SCRIPT_PARSER_IS_CHANGING_CHILDREN, true);
    let result = steps(main_thread);
    core.set(SCRIPT_PARSER_IS_CHANGING_CHILDREN, was_changing_children);
    result
}

/// Whether `element` is in the shadow tree of a use element, or of an element in such a tree.
fn is_in_a_use_element_shadow_tree(element: NodeRef) -> bool {
    let mut root = element.root();
    while let Some(host) = root.host() {
        if host.class_id() == NodeClassId::SVGUseElement {
            return true;
        }
        root = host.root();
    }
    false
}

/// Whether the script element `element` has a src content attribute, or for an SVG script element, an href attribute.
fn has_source_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let is_html_script_element = element.class_id() == NodeClassId::HTMLScriptElement;
    let element = as_element(main_thread, element);
    if is_html_script_element {
        return attribute_in_no_namespace(element, ak::fly_string_raw!("src")).is_some();
    }
    has_attribute(element, ak::fly_string_raw!("href")) || xlink_href_value(element).is_some()
}

/// The value of the src attribute of the script element `element`, or for an SVG script element, of its href attribute.
fn source_attribute_value(main_thread: &MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    let is_html_script_element = element.class_id() == NodeClassId::HTMLScriptElement;
    let element = as_element(main_thread, element);
    let value = if is_html_script_element {
        attribute_in_no_namespace(element, ak::fly_string_raw!("src"))
    } else {
        // NB: This is the base value of the href IDL attribute, which reflects the href attribute and additionally the
        //     deprecated xlink:href attribute.
        attribute_in_no_namespace(element, ak::fly_string_raw!("href")).or_else(|| xlink_href_value(element))
    };
    value.map(StringField::to_utf16_string).unwrap_or_default()
}

/// https://www.w3.org/TR/trusted-types/#prepare-script-text
/// NB: Returns whether this threw no exception, which the caller drops.
fn prepare_script_text(main_thread: &mut MainThread<'_>, element: NodeRef, core: &ScriptCore) -> bool {
    // 1. Let sink be "HTMLScriptElement text" if script is an HTMLScriptElement; otherwise "SVGScriptElement text".
    let sink_is_html = element.class_id() == NodeClassId::HTMLScriptElement;

    // 2. If script’s script text value is not equal to its child text content,
    //    set script’s script text to the result of executing get Trusted Type compliant string, with the following arguments:
    //      TrustedScriptURL as expectedType,
    //      script’s Document’s relevant global object as global,
    //      script’s child text content attribute value as input,
    //      sink,
    //      'script' as sinkGroup.
    let text = child_text_content(main_thread, element);
    if *core.script_text.borrow() != text {
        // INTEROP: Step 2 currently names TrustedScriptURL, but script bodies use the createScript policy callback
        //          in other engines, consistently with the script text setters.
        let mut compliant_string = 0;
        // SAFETY: The element is live, and the string is lent for the call.
        if !unsafe {
            web_html_script_element_get_trusted_type_compliant_text(
                element.cell().into(),
                text.raw_identity(),
                sink_is_html,
                &mut compliant_string,
            )
        } {
            return false;
        }
        // SAFETY: The reference to the string passed to the caller.
        core.script_text
            .replace(unsafe { ak::Utf16String::from_raw_owned(compliant_string) });
    }
    true
}

/// The script fetch options of a script element, as C++ takes them.
/// https://html.spec.whatwg.org/multipage/webappapis.html#script-fetch-options
#[repr(C)]
pub struct FfiScriptFetchOptions {
    pub cryptographic_nonce: usize,
    pub integrity_metadata: usize,
    /// The state of the crossorigin attribute that the credentials mode is that of, an HTML::CORSSettingAttribute.
    pub cors_setting: u8,
    pub is_parser_inserted: bool,
    pub is_render_blocking: bool,
    /// The value of the referrerpolicy attribute, which names the referrer policy.
    pub referrer_policy: usize,
    /// The value of the fetchpriority attribute, which names the fetch priority.
    pub fetch_priority: usize,
}

/// The script fetch options of a script element.
/// https://html.spec.whatwg.org/multipage/webappapis.html#script-fetch-options
struct ScriptFetchOptions {
    cryptographic_nonce: ak::Utf16String,
    integrity_metadata: Option<ak::Utf16String>,
    cors_setting: u8,
    referrer_policy: ak::Utf16String,
    fetch_priority: ak::Utf16String,
    is_parser_inserted: bool,
    is_render_blocking: bool,
}

impl ScriptFetchOptions {
    /// Runs `steps` with the options as C++ takes them.
    fn with_ffi<R>(&self, steps: impl FnOnce(&FfiScriptFetchOptions) -> R) -> R {
        let empty = ak::Utf16String::default();
        steps(&FfiScriptFetchOptions {
            cryptographic_nonce: self.cryptographic_nonce.raw_identity(),
            integrity_metadata: self.integrity_metadata.as_ref().unwrap_or(&empty).raw_identity(),
            cors_setting: self.cors_setting,
            is_parser_inserted: self.is_parser_inserted,
            is_render_blocking: self.is_render_blocking,
            referrer_policy: self.referrer_policy.raw_identity(),
            fetch_priority: self.fetch_priority.raw_identity(),
        })
    }
}

/// Steps 25 to 31 of preparing the script element `element`, whose core is `core`.
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
fn script_element_fetch_options(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    core: &ScriptCore,
) -> ScriptFetchOptions {
    // 26. Let cryptographic nonce be el's [[CryptographicNonce]] internal slot's value.
    // AD-HOC: A script element that is not nonceable gets no nonce. Content Security Policy only checks this for inline
    //         scripts, which lets dangling markup take the nonce of a following element to load an external script.
    // SAFETY: The element is live, and the reference to the string passes to the caller.
    let cryptographic_nonce = unsafe {
        ak::Utf16String::from_raw_owned(web_html_script_element_cryptographic_nonce_if_nonceable(
            element.cell().into(),
        ))
    };

    let is_html_script_element = element.class_id() == NodeClassId::HTMLScriptElement;
    let element = as_element(main_thread, element);
    let content_attribute = |name| {
        if is_html_script_element {
            attribute_in_no_namespace(element, name)
        } else {
            attribute(element, name)
        }
    };

    // 25. Let module script credentials mode be the CORS settings attribute credentials mode for el's crossorigin
    //     content attribute.
    // NB: C++ works the credentials mode out from the state of the attribute.
    let cors_setting = cors_setting_attribute_from_keyword(
        content_attribute(ak::fly_string_raw!("crossorigin")).map(StringField::units),
    );

    // 27. If el has an integrity attribute, then let integrity metadata be that attribute's value.
    //     Otherwise, let integrity metadata be the empty string.
    // NB: Only HTML script elements have an integrity attribute.
    let integrity_metadata = is_html_script_element
        .then(|| content_attribute(ak::fly_string_raw!("integrity")))
        .flatten()
        .map(StringField::to_utf16_string);

    // 28. Let referrer policy be the current state of el's referrerpolicy content attribute.
    let referrer_policy = content_attribute(ak::fly_string_raw!("referrerpolicy"))
        .map(StringField::to_utf16_string)
        .unwrap_or_default();

    // 29. Let fetch priority be the current state of el's fetchpriority content attribute.
    // NB: Only HTML script elements have a fetchpriority attribute.
    let fetch_priority = is_html_script_element
        .then(|| attribute(element, ak::fly_string_raw!("fetchpriority")))
        .flatten()
        .map(StringField::to_utf16_string)
        .unwrap_or_default();

    // 30. Let parser metadata be "parser-inserted" if el is parser-inserted, and "not-parser-inserted" otherwise.
    let is_parser_inserted = core.parser_document().is_some();

    // 31. Let options be a script fetch options whose cryptographic nonce is cryptographic nonce,
    //     integrity metadata is integrity metadata, parser metadata is parser metadata,
    //     credentials mode is module script credentials mode, referrer policy is referrer policy,
    //     and fetch priority is fetch priority.
    ScriptFetchOptions {
        cryptographic_nonce,
        integrity_metadata,
        cors_setting,
        referrer_policy,
        fetch_priority,
        is_parser_inserted,
        is_render_blocking: false,
    }
}

/// The name of the encoding that the charset attribute of `element` labels, if it labels one.
/// https://encoding.spec.whatwg.org/#concept-encoding-get
fn encoding_of_charset_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> Option<ak::Utf16String> {
    // NB: Only HTML script elements have a charset attribute.
    if element.class_id() != NodeClassId::HTMLScriptElement {
        return None;
    }
    let charset = attribute(as_element(main_thread, element), ak::fly_string_raw!("charset"))?;
    let label = match charset.units() {
        Utf16StringUnits::Ascii(bytes) => standardized_encoding(bytes),
        Utf16StringUnits::Latin1(bytes) if bytes.is_ascii() => standardized_encoding(bytes),
        Utf16StringUnits::Utf16(units) => {
            let bytes: Option<Vec<u8>> = units
                .iter()
                .map(|&unit| u8::try_from(unit).ok().filter(u8::is_ascii))
                .collect();
            standardized_encoding(&bytes?)
        }
        Utf16StringUnits::Latin1(_) => None,
    };
    Some(ak::Utf16String::from_ascii(label?.as_bytes()))
}

/// Steps 23 to 32, and the steps of step 33 from step 5 on, of preparing the script element `element`, whose core is
/// `core`. Returns false where the URL of the script is failure.
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
fn fetch_external_script(main_thread: &mut MainThread<'_>, element: NodeRef, core: &ScriptCore) -> bool {
    let document = element.document();

    // 23. If el has a charset attribute, then let encoding be the result of getting an encoding from the value of the
    //     charset attribute.
    //     If el does not have a charset attribute, or if getting an encoding failed, then let encoding be el's node
    //     document's the encoding.
    let encoding = encoding_of_charset_attribute(main_thread, element).unwrap_or_else(|| {
        // SAFETY: The document is live, and the reference to the string passes to the caller.
        unsafe { ak::Utf16String::from_raw_owned(web_dom_document_encoding_or_default(document.cell().into())) }
    });

    // 24. Let classic script CORS setting be the current state of el's crossorigin content attribute.
    // NB: The options hold it.

    // 25-31. Let options be a script fetch options for el.
    let mut options = script_element_fetch_options(main_thread, element, core);

    // 32. Let settings object be el's node document's relevant settings object.
    // NB: The fetches take that of the node document of the element.

    // 33. If el has a src content attribute, then:
    // 2. Let src be the value of el's src attribute.
    let src = source_attribute_value(main_thread, element);

    // 5. Let url be the result of encoding-parsing a URL given src, relative to el's node document.
    // 6. If url is failure, then queue an element task on the DOM manipulation task source given el to fire an event
    //    named error at el, and return.
    // SAFETY: The element is live, and the string is lent for the call.
    let Some(url) = (unsafe { web_html_script_element_encoding_parse_url(element.cell().into(), src.raw_identity()) })
    else {
        return false;
    };

    // 7. If el is potentially render-blocking, then block rendering on el.
    // SAFETY: The element is live.
    if unsafe { web_dom_element_is_potentially_render_blocking(element.cell().into()) } {
        // SAFETY: As above.
        unsafe { web_dom_element_block_rendering(element.cell().into()) };
    }

    // 8. Set el's delaying the load event to true.
    core.begin_delaying_document_load_event(
        core.preparation_time_document()
            .expect("an element that is being prepared has a preparation-time document"),
    );

    // 9. If el is currently render-blocking, then set options's render-blocking to true.
    // SAFETY: The element is live.
    if unsafe { web_dom_element_is_render_blocking(element.cell().into()) } {
        options.is_render_blocking = true;
    }

    // 10. Let onComplete given result be the following steps:
    //     1. Mark as ready el given result.
    // NB: The fetches call rust_html_mark_script_element_as_ready() once they are complete.

    // 11. Switch on el's type:
    match core.script_type.get() {
        // -> "classic"
        ScriptType::Classic => {
            // Fetch a classic script given url, settings object, options, classic script CORS setting, encoding, and
            // onComplete.
            // SAFETY: The element is live, the options and the strings live for the call, which takes over the URL.
            options.with_ffi(|ffi_options| unsafe {
                web_html_script_element_fetch_a_classic_script(
                    element.cell().into(),
                    url,
                    ffi_options,
                    options.cors_setting,
                    encoding.raw_identity(),
                );
            });
        }
        // -> "module"
        ScriptType::Module => {
            // If el does not have an integrity attribute, then set options's integrity metadata to the result of
            // resolving a module integrity metadata with url and settings object.
            let resolve_integrity_metadata = options.integrity_metadata.is_none();

            // Fetch an external module script graph given url, settings object, options, and onComplete.
            // SAFETY: The element is live, the options live for the call, which takes over the URL.
            options.with_ffi(|ffi_options| unsafe {
                web_html_script_element_fetch_an_external_module_script_graph(
                    element.cell().into(),
                    url,
                    ffi_options,
                    resolve_integrity_metadata,
                );
            });
        }
        ScriptType::Null | ScriptType::ImportMap => unreachable!("only classic and module scripts are fetched"),
    }
    true
}

/// The "module" case of step 34 of preparing the script element `element`, whose core is `core`.
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
fn fetch_inline_module_script(main_thread: &mut MainThread<'_>, element: NodeRef, core: &ScriptCore) {
    let mut options = script_element_fetch_options(main_thread, element, core);

    // 34. If el does not have a src content attribute:
    // -> "module"
    // 1. Set el's delaying the load event to true.
    core.begin_delaying_document_load_event(
        core.preparation_time_document()
            .expect("an element that is being prepared has a preparation-time document"),
    );

    // 2. If el is potentially render-blocking:
    // SAFETY: The element is live.
    if unsafe { web_dom_element_is_potentially_render_blocking(element.cell().into()) } {
        // 1. Block rendering on el.
        // SAFETY: As above.
        unsafe { web_dom_element_block_rendering(element.cell().into()) };

        // 2. Set options's render-blocking to true.
        options.is_render_blocking = true;
    }

    // 3. Fetch an inline module script graph, given source text, base URL, settings object, options, and with the
    //    following steps given result:
    //    1. Queue an element task on the networking task source given el to perform the following steps:
    //       1. Mark as ready el given result.
    let source_text = core.script_text.borrow().clone();
    let document_line = core.document_source_line();
    // SAFETY: The element is live, and the string and the options live for the call.
    options.with_ffi(|options| unsafe {
        web_html_script_element_fetch_an_inline_module_script_graph(
            element.cell().into(),
            source_text.raw_identity(),
            document_line.unwrap_or(1),
            document_line.is_some(),
            options,
        );
    });
}

/// https://html.spec.whatwg.org/multipage/scripting.html#mark-as-ready
fn mark_as_ready(main_thread: &mut MainThread<'_>, element: NodeRef, result: ScriptResult) {
    let core = script_core(main_thread, element);
    let preparation_time_document = core.preparation_time_document();
    let scripts = || {
        preparation_time_document
            .and_then(document_scripts)
            .expect("the preparation-time document has the element among its scripts")
    };

    // 1. Set el's result to result.
    core.set_result(result);

    // 2. If el's steps to run when the result is ready are not null, then run them.
    // 3. Set el's steps to run when the result is ready to null.
    match core
        .steps_to_run_when_the_result_is_ready
        .replace(StepsToRunWhenTheResultIsReady::Null)
    {
        StepsToRunWhenTheResultIsReady::Null => {}
        StepsToRunWhenTheResultIsReady::ExecuteAsSoonAsPossible
        | StepsToRunWhenTheResultIsReady::ExecuteInOrderAsSoonAsPossible
            if script_waits_for_parsing(scripts()) =>
        {
            scripts().scripts_waiting_for_parsing.push(element);
        }
        StepsToRunWhenTheResultIsReady::ExecuteAsSoonAsPossible => {
            // 1. Execute the script element el.
            execute_script(main_thread, element);

            // 2. Remove el from scripts.
            let scripts = &scripts().scripts_to_execute_as_soon_as_possible;
            if let Some(index) = scripts.position(element) {
                scripts.remove(index);
            }
        }
        StepsToRunWhenTheResultIsReady::ExecuteInOrderAsSoonAsPossible => {
            let scripts = &scripts().scripts_to_execute_in_order_as_soon_as_possible;

            // 1. If scripts[0] is not el, then abort these steps.
            if scripts.get(0) == element {
                execute_ready_scripts_in_order(main_thread, scripts);
            }
        }
        StepsToRunWhenTheResultIsReady::SetReadyToBeParserExecuted => {
            // set el's ready to be parser-executed to true. (The parser will handle executing the script.)
            core.set(SCRIPT_READY_TO_BE_PARSER_EXECUTED, true);
        }
    }

    // 4. Set el's delaying the load event to false.
    core.stop_delaying_document_load_event();

    if let Some(document) = core.preparation_time_document() {
        // SAFETY: The document is live.
        unsafe { web_dom_document_schedule_html_parser_end_check(document.cell().into()) };
    }
}

/// Marks the script element `element` as ready given `script`, the script that a fetch for it resulted in, or null.
/// https://html.spec.whatwg.org/multipage/scripting.html#mark-as-ready
///
/// # Safety
///
/// The element must be a live script element, the script a live HTML::Script if it is not null, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_mark_script_element_as_ready(element: &NodeCell, script: Option<NonNull<c_void>>) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    mark_as_ready(
        &mut main_thread,
        element,
        script.map_or(ScriptResult::Null, ScriptResult::Script),
    );
}

/// Whether the script element `element` is parser-inserted.
/// https://html.spec.whatwg.org/multipage/scripting.html#parser-inserted
///
/// # Safety
///
/// The element must be a live script element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_script_element_is_parser_inserted(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    script_core(&mut main_thread, element).parser_document().is_some()
}

/// https://html.spec.whatwg.org/multipage/scripting.html#ready-to-be-parser-executed
///
/// # Safety
///
/// The element must be a live script element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_script_element_is_ready_to_be_parser_executed(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    is_ready_to_be_parser_executed(&mut main_thread, element)
}

/// Whether `element`, an HTML script element, is implicitly potentially render-blocking.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#implicitly-potentially-render-blocking
///
/// # Safety
///
/// The element must be a live HTML script element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_script_is_implicitly_potentially_render_blocking(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let core = script_core(&mut main_thread, element);

    // A script element el is implicitly potentially render-blocking if el's type is "classic", el is parser-inserted,
    // and el does not have an async or defer attribute.
    core.script_type.get() == ScriptType::Classic
        && core.parser_document().is_some()
        && !has_content_attribute(&main_thread, element, ak::fly_string_raw!("async"))
        && !has_content_attribute(&main_thread, element, ak::fly_string_raw!("defer"))
}

fn has_content_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    let element = as_element(main_thread, element);
    has_attribute(element, name)
}

/// `units`, with leading and trailing ASCII whitespace stripped.
fn strip_leading_and_trailing_ascii_whitespace(units: Utf16StringUnits<'_>) -> Utf16StringUnits<'_> {
    match units {
        Utf16StringUnits::Ascii(bytes) => {
            Utf16StringUnits::Ascii(infra::strings::strip_leading_and_trailing_ascii_whitespace(bytes))
        }
        Utf16StringUnits::Latin1(bytes) => {
            Utf16StringUnits::Latin1(infra::strings::strip_leading_and_trailing_ascii_whitespace(bytes))
        }
        Utf16StringUnits::Utf16(code_units) => {
            Utf16StringUnits::Utf16(infra::strings::strip_leading_and_trailing_ascii_whitespace(code_units))
        }
    }
}

/// The code points of `units`, with a U+FFFD in place of each lone surrogate.
fn code_points(units: Utf16StringUnits<'_>) -> Vec<char> {
    match units {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => {
            bytes.iter().map(|&byte| char::from(byte)).collect()
        }
        Utf16StringUnits::Utf16(units) => char::decode_utf16(units.iter().copied())
            .map(|code_point| code_point.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
    }
}

fn is_ascii_case_insensitive_match(units: Utf16StringUnits<'_>, ascii: &str) -> bool {
    equals_ignoring_ascii_case(units, Utf16StringUnits::Ascii(ascii.as_bytes()))
}

/// Whether the event and for attributes of `element`, an HTML script element whose type is "classic" that has both,
/// keep it from running, as step 22 of preparing a script element says.
fn event_and_for_attributes_block_script(element: NodeRef, main_thread: &mut MainThread<'_>) -> Option<bool> {
    let element = as_element(main_thread, element);
    let event = attribute(element, ak::fly_string_raw!("event"))?;
    let for_ = attribute(element, ak::fly_string_raw!("for"))?;

    // 1. Let for be the value of el's' for attribute.
    // 2. Let event be the value of el's event attribute.
    // 3. Strip leading and trailing ASCII whitespace from event and for.
    let for_ = strip_leading_and_trailing_ascii_whitespace(for_.units());
    let event = strip_leading_and_trailing_ascii_whitespace(event.units());

    // 4. If for is not an ASCII case-insensitive match for the string "window", then return.
    if !is_ascii_case_insensitive_match(for_, "window") {
        return Some(true);
    }

    // 5. If event is not an ASCII case-insensitive match for either the string "onload" or the string "onload()", then
    //    return.
    if !is_ascii_case_insensitive_match(event, "onload") && !is_ascii_case_insensitive_match(event, "onload()") {
        return Some(true);
    }

    Some(false)
}

/// The type of `element` that steps 8 to 13 of preparing a script element determine, or none where they return.
fn determine_the_type(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<ScriptType> {
    let is_html_script_element = element.class_id().is_a(NodeClassId::HTMLScriptElement);
    let element_data = as_element(main_thread, element);
    let type_attribute = attribute_in_no_namespace(element_data, ak::fly_string_raw!("type"));
    // NB: Only HTML script elements have a language attribute.
    let language_attribute = if is_html_script_element {
        attribute(element_data, ak::fly_string_raw!("language"))
    } else {
        None
    };

    // 8. If any of the following are true:
    //    - el has a type attribute whose value is the empty string;
    //    - el has no type attribute but it has a language attribute and that attribute's value is the empty string; or
    //    - el has neither a type attribute nor a language attribute
    enum ScriptBlockType<'a> {
        TextJavaScript,
        TypeAttribute(Utf16StringUnits<'a>),
        TextSlashLanguage(Vec<char>),
    }
    let script_block_type = match (type_attribute, language_attribute) {
        (Some(type_attribute), _) if type_attribute.is_empty() => ScriptBlockType::TextJavaScript,
        (None, Some(language_attribute)) if language_attribute.is_empty() => ScriptBlockType::TextJavaScript,
        (None, None) => ScriptBlockType::TextJavaScript,
        // Otherwise, if el has a type attribute,
        // then let the script block's type string be the value of that attribute.
        (Some(type_attribute), _) => ScriptBlockType::TypeAttribute(type_attribute.units()),
        // Otherwise, el has a non-empty language attribute;
        // let the script block's type string be the concatenation of "text/" and the value of el's language attribute.
        (None, Some(language_attribute)) => {
            let mut string: Vec<char> = "text/".chars().collect();
            string.extend(code_points(language_attribute.units()));
            ScriptBlockType::TextSlashLanguage(string)
        }
    };

    // 9. If the script block's type string is a JavaScript MIME type essence match, or el has a type attribute whose
    //    value with leading and trailing ASCII whitespace stripped is a JavaScript MIME type essence match,
    // NB: "text/javascript" is a JavaScript MIME type essence match.
    let is_javascript = match &script_block_type {
        ScriptBlockType::TextJavaScript => true,
        ScriptBlockType::TypeAttribute(units) => {
            is_javascript_mime_type_essence_match(&code_points(*units))
                || is_javascript_mime_type_essence_match(&code_points(strip_leading_and_trailing_ascii_whitespace(
                    *units,
                )))
        }
        ScriptBlockType::TextSlashLanguage(string) => is_javascript_mime_type_essence_match(string),
    };
    if is_javascript {
        // then set el's type to "classic".
        return Some(ScriptType::Classic);
    }

    // NB: A type string that starts with "text/" matches neither "module" nor "importmap".
    let ScriptBlockType::TypeAttribute(type_units) = script_block_type else {
        return None;
    };

    // 10. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string "module",
    if equals_ignoring_ascii_case(type_units, Utf16StringUnits::Ascii(b"module")) {
        // then set el's type to "module".
        return Some(ScriptType::Module);
    }

    // 11. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string "importmap",
    if equals_ignoring_ascii_case(type_units, Utf16StringUnits::Ascii(b"importmap")) {
        // then set el's type to "importmap".
        return Some(ScriptType::ImportMap);
    }

    // FIXME: 12. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string
    //            "speculationrules", then set el's type to "speculationrules".
    // 13. Otherwise, return. (No script is executed, and el's type is left as null.)
    None
}

/// https://w3c.github.io/trusted-types/dist/spec/#slot-value-verification
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-a-script
pub(crate) fn prepare_script(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let core = script_core(main_thread, element);

    // 1. If el's already started is true, then return.
    if core.has(SCRIPT_ALREADY_STARTED) {
        return;
    }

    // AD-HOC: Scripts that a use element copies into its shadow tree are inert, matching other engines.
    //         See https://github.com/w3c/svgwg/issues/876
    if is_in_a_use_element_shadow_tree(element) {
        return;
    }

    // 2. Let parser document be el's parser document.
    let parser_document = core.parser_document();

    // 3. Set el's parser document to null.
    core.set_parser_document(None);

    // 4. If parser document is non-null and el does not have an async attribute, then set el's force async to true.
    if parser_document.is_some() && !has_content_attribute(main_thread, element, ak::fly_string_raw!("async")) {
        core.set(SCRIPT_FORCE_ASYNC, true);
    }

    // NB: The Trusted Types integration prepares the cached script text value before the HTML source-text step.
    if !prepare_script_text(main_thread, element, core) {
        return;
    }

    // 5. Let source text be el's child text content.
    // NB: The Trusted Types integration supplies this through the cached script text value.

    // 6. If el has no src attribute, and source text is the empty string, then return.
    if !has_source_attribute(main_thread, element) && core.script_text.borrow().is_empty() {
        return;
    }

    // 7. If el is not connected, then return.
    if !element.is_connected() {
        return;
    }

    // 8.-13.
    let Some(script_type) = determine_the_type(main_thread, element) else {
        assert_eq!(core.script_type.get(), ScriptType::Null);
        return;
    };
    core.script_type.set(script_type);

    // 14. If parser document is non-null, then set el's parser document back to parser document and set el's force
    //     async to false.
    if let Some(parser_document) = parser_document {
        core.set_parser_document(Some(parser_document));
        core.set(SCRIPT_FORCE_ASYNC, false);
    }

    // 15. Set el's already started to true.
    core.set(SCRIPT_ALREADY_STARTED, true);

    // 16. Set el's preparation-time document to its node document.
    let preparation_time_document = element.document();
    core.preparation_time_document
        .set(Some(preparation_time_document.pointer()));

    // 17. If parser document is non-null, and parser document is not equal to el's preparation-time document, then
    //     return.
    if parser_document.is_some_and(|parser_document| parser_document != preparation_time_document) {
        return;
    }

    // 18. If scripting is disabled for el, then return.
    if hooks::scripting_is_disabled(main_thread, element) {
        return;
    }

    // 19. If el has a nomodule content attribute and its type is "classic", then return.
    // NB: Only HTML script elements have a nomodule content attribute.
    if script_type == ScriptType::Classic
        && element.class_id().is_a(NodeClassId::HTMLScriptElement)
        && has_content_attribute(main_thread, element, ak::fly_string_raw!("nomodule"))
    {
        return;
    }

    // FIXME: 20. Let cspType be "script speculationrules" if el's type is "speculationrules"; otherwise, "script".

    // 21. If el does not have a src content attribute, and the Should element's inline behavior be blocked by Content
    //     Security Policy? algorithm returns "Blocked" when given el, cspType, and source text, then return [CSP]
    if !has_source_attribute(main_thread, element) {
        let source_text = core.script_text.borrow().clone();
        // SAFETY: The element is live, and the string lives for the call.
        if unsafe {
            web_html_script_element_inline_behavior_is_blocked_by_csp(element.cell().into(), source_text.raw_identity())
        } {
            return;
        }
    }

    // 22. If el has an event attribute and a for attribute, and el's type is "classic", then:
    // NB: Only HTML script elements have event and for attributes.
    if script_type == ScriptType::Classic
        && element.class_id().is_a(NodeClassId::HTMLScriptElement)
        && event_and_for_attributes_block_script(element, main_thread) == Some(true)
    {
        return;
    }

    // 23. If el has a charset attribute, then let encoding be the result of getting an encoding from the value of the
    //     charset attribute.
    //     If el does not have a charset attribute, or if getting an encoding failed, then let encoding be el's node
    //     document's the encoding.
    // 24. Let classic script CORS setting be the current state of el's crossorigin content attribute.
    // 25.-31. Let options be a script fetch options for el.
    // 32. Let settings object be el's node document's relevant settings object.
    // NB: The steps that fetch or create the script take these.

    // 33. If el has a src content attribute, then:
    if has_source_attribute(main_thread, element) {
        // 1. If el's type is "importmap" or "speculationrules", then queue an element task on the DOM manipulation
        //    task source given el to fire an event named error at el, and return.
        // FIXME: Add "speculationrules" support.
        if script_type == ScriptType::ImportMap {
            queue_error_event_task(element);
            return;
        }

        // 2. Let src be the value of el's src attribute.
        // 3. If src is the empty string, then queue an element task on the DOM manipulation task source given el to
        //    fire an event named error at el, and return.
        if source_attribute_value(main_thread, element).is_empty() {
            queue_error_event_task(element);
            return;
        }

        // 4. Set el's from an external file to true.
        core.set(SCRIPT_FROM_AN_EXTERNAL_FILE, true);

        // 5.-11.
        if !fetch_external_script(main_thread, element, core) {
            // 6. If url is failure, then queue an element task on the DOM manipulation task source given el to fire an
            //    event named error at el, and return.
            queue_error_event_task(element);
            return;
        }
    }

    // 34. If el does not have a src content attribute:
    if !has_source_attribute(main_thread, element) {
        // 1. Let base URL be el's node document's document base URL.
        // 2. Switch on el's type:
        match script_type {
            // -> "classic"
            ScriptType::Classic => {
                // 1. Let script be the result of creating a classic script using source text, settings object, base
                //    URL, and options.
                let source_text = core.script_text.borrow().clone();
                let options = script_element_fetch_options(main_thread, element, core);
                let document_line = core.document_source_line();
                // SAFETY: The element is live, and the string and the options live for the call.
                let script = options.with_ffi(|options| unsafe {
                    web_html_script_element_create_a_classic_script(
                        element.cell().into(),
                        source_text.raw_identity(),
                        document_line.unwrap_or(1),
                        document_line.is_some(),
                        options,
                    )
                });

                // 2. Mark as ready el given script.
                mark_as_ready(main_thread, element, ScriptResult::Script(script));
            }
            // -> "module"
            ScriptType::Module => fetch_inline_module_script(main_thread, element, core),
            // -> "importmap"
            ScriptType::ImportMap => {
                // 1. Let result be the result of creating an import map parse result given source text and base URL.
                let source_text = core.script_text.borrow().clone();
                // SAFETY: The element is live, and the string lives for the call.
                let result = unsafe {
                    web_html_script_element_create_an_import_map_parse_result(
                        element.cell().into(),
                        source_text.raw_identity(),
                    )
                };

                // 2. Mark as ready el given result.
                mark_as_ready(main_thread, element, ScriptResult::ImportMapParseResult(result));
            }
            // FIXME: -> "speculationrules"
            ScriptType::Null => unreachable!("the element has a type"),
        }
    }

    // 35. If el's type is "classic" and el has a src attribute, or el's type is "module":
    if (script_type == ScriptType::Classic && has_source_attribute(main_thread, element))
        || script_type == ScriptType::Module
    {
        // 1. Assert: el's result is "uninitialized".
        // FIXME: I believe this step to be a spec bug, and it should be removed: https://github.com/whatwg/html/issues/8534

        // 2. If el has an async attribute or el's force async is true:
        if has_content_attribute(main_thread, element, ak::fly_string_raw!("async")) || core.has(SCRIPT_FORCE_ASYNC) {
            // 1. Let scripts be el's preparation-time document's set of scripts that will execute as soon as possible.
            // 2. Append el to scripts.
            ensure_document_scripts(main_thread, preparation_time_document)
                .scripts_to_execute_as_soon_as_possible
                .push(element);

            // 3. Set el's steps to run when the result is ready to the following:
            //    1. Execute the script element el.
            //    2. Remove el from scripts.
            core.steps_to_run_when_the_result_is_ready
                .set(StepsToRunWhenTheResultIsReady::ExecuteAsSoonAsPossible);
        }
        // 3. Otherwise, if el is not parser-inserted:
        else if parser_document.is_none() {
            // 1. Let scripts be el's preparation-time document's list of scripts that will execute in order as soon as
            //    possible.
            // 2. Append el to scripts.
            ensure_document_scripts(main_thread, preparation_time_document)
                .scripts_to_execute_in_order_as_soon_as_possible
                .push(element);

            // 3. Set el's steps to run when the result is ready to the following:
            //    1. If scripts[0] is not el, then abort these steps.
            //    2. While scripts is not empty, and scripts[0]'s result is not "uninitialized":
            //       1. Execute the script element scripts[0].
            //       2. Remove scripts[0].
            core.steps_to_run_when_the_result_is_ready
                .set(StepsToRunWhenTheResultIsReady::ExecuteInOrderAsSoonAsPossible);
        }
        // 4. Otherwise, if el has a defer attribute or el's type is "module":
        else if (element.class_id().is_a(NodeClassId::HTMLScriptElement)
            && has_content_attribute(main_thread, element, ak::fly_string_raw!("defer")))
            || script_type == ScriptType::Module
        {
            // 1. Append el to its parser document's list of scripts that will execute when the document has finished
            //    parsing.
            ensure_document_scripts(main_thread, parser_document.expect("el is parser-inserted"))
                .scripts_to_execute_when_parsing_has_finished
                .push(element);

            // 2. Set el's steps to run when the result is ready to the following: set el's ready to be
            //    parser-executed to true. (The parser will handle executing the script.)
            core.steps_to_run_when_the_result_is_ready
                .set(StepsToRunWhenTheResultIsReady::SetReadyToBeParserExecuted);
        }
        // 5. Otherwise:
        else {
            // 1. Set el's parser document's pending parsing-blocking script to el.
            set_pending_parsing_blocking_script(
                main_thread,
                parser_document.expect("el is parser-inserted"),
                Some(element),
            );

            // 2. Block rendering on el.
            // SAFETY: The element is live.
            unsafe { web_dom_element_block_rendering(element.cell().into()) };

            // 3. Set el's steps to run when the result is ready to the following: set el's ready to be
            //    parser-executed to true. (The parser will handle executing the script.)
            core.steps_to_run_when_the_result_is_ready
                .set(StepsToRunWhenTheResultIsReady::SetReadyToBeParserExecuted);
        }
        return;
    }

    // 36. Otherwise:
    // 1. Assert: el's result is not "uninitialized".
    assert!(core.result() != ScriptResult::Uninitialized);

    // 2. If all of the following are true:
    //    - el's type is "classic";
    //    - el is parser-inserted;
    //    - el's parser document has a style sheet that is blocking scripts; and
    //    FIXME: - either the parser that created el is an XML parser, or it's an HTML parser whose script nesting
    //             level is not greater than one,
    //    then:
    if script_type == ScriptType::Classic && parser_document.is_some_and(has_a_style_sheet_that_is_blocking_scripts) {
        // 1. Set el's parser document's pending parsing-blocking script to el.
        set_pending_parsing_blocking_script(
            main_thread,
            parser_document.expect("el is parser-inserted"),
            Some(element),
        );

        // 2. Set el's ready to be parser-executed to true. (The parser will handle executing the script.)
        core.set(SCRIPT_READY_TO_BE_PARSER_EXECUTED, true);
    }
    // 3. Otherwise,
    else {
        // immediately execute the script element el, even if other scripts are already executing.
        execute_script(main_thread, element);
    }
}

/// https://html.spec.whatwg.org/multipage/scripting.html#execute-the-script-element
pub(crate) fn execute_script(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let core = script_core(main_thread, element);

    // 1. Let document be el's node document.
    let document = element.document();

    // 2. If el's preparation-time document is not equal to document, then return.
    if core.preparation_time_document() != Some(document) {
        return;
    }

    // 3. Unblock rendering on el.
    // SAFETY: The element is live.
    unsafe { web_dom_element_unblock_rendering(element.cell().into()) };

    // 3. If el's result is null, then fire an event named error at el, and return.
    let result = core.result();
    if result == ScriptResult::Null {
        fire_an_event(main_thread, element, ERROR, 0);
        return;
    }

    // 5. If el's from an external file is true, or el's type is "module", then increment document's
    //    ignore-destructive-writes counter.
    let script_type = core.script_type.get();
    let incremented_destructive_writes_counter =
        core.has(SCRIPT_FROM_AN_EXTERNAL_FILE) || script_type == ScriptType::Module;
    if incremented_destructive_writes_counter {
        let counter = &ensure_document_scripts(main_thread, document).ignore_destructive_writes_counter;
        counter.set(counter.get() + 1);
    }

    // 5. Switch on el's type:
    match (script_type, result) {
        // -> "classic"
        (ScriptType::Classic, ScriptResult::Script(script)) => {
            // 1. Let oldCurrentScript be the value to which document's currentScript object was most recently set.
            let old_current_script = document.document_core().current_script();

            // 2. If el's root is not a shadow root, then set document's currentScript attribute to el. Otherwise, set
            //    it to null.
            document
                .document_core()
                .set_current_script((!element.root().is_shadow_root()).then_some(element));

            // 3. Run the classic script given by el's result.
            // SAFETY: The element keeps the script alive.
            unsafe { web_html_script_element_run_the_classic_script(script) };

            // 4. Set document's currentScript attribute to oldCurrentScript.
            document.document_core().set_current_script(old_current_script);
        }
        // -> "module"
        (ScriptType::Module, ScriptResult::Script(script)) => {
            // 1. Assert: document's currentScript attribute is null.
            assert!(document.document_core().current_script().is_none());

            // 2. Run the module script given by el's result.
            // SAFETY: The element keeps the script alive.
            unsafe { web_html_script_element_run_the_module_script(script) };
        }
        // -> "importmap"
        (ScriptType::ImportMap, ScriptResult::ImportMapParseResult(result)) => {
            // 1. Register an import map given el's relevant global object and el's result.
            // SAFETY: The element is live, and keeps its result alive.
            unsafe { web_html_script_element_register_an_import_map(element.cell().into(), result) };
        }
        _ => unreachable!("the result of a script element is one of its type"),
    }

    // 7. Decrement the ignore-destructive-writes counter of document, if it was incremented in the earlier step.
    if incremented_destructive_writes_counter {
        let counter = &ensure_document_scripts(main_thread, document).ignore_destructive_writes_counter;
        counter.set(counter.get() - 1);
    }

    // 8. If el's from an external file is true, then fire an event named load at el.
    if core.has(SCRIPT_FROM_AN_EXTERNAL_FILE) {
        fire_an_event(main_thread, element, LOAD, 0);
    }
}

/// Queues an element task on the DOM manipulation task source given `element` to fire an event named error at it.
fn queue_error_event_task(element: NodeRef) {
    // SAFETY: The element is live.
    unsafe { web_html_script_element_queue_error_event_task(element.cell().into()) };
}

/// The attribute change steps of an HTML script element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("src") {
        // https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:concept-element-attributes-change-ext
        // 1. If namespace is not null, then return.
        if name.namespace().is_some() {
            return;
        }

        // 2. If localName is src, value is not null, and element is connected, then run the script HTML element
        //    post-connection steps, given element.
        if changed_attribute_value(main_thread, element, name, |_| ()).is_some() && element.is_connected() {
            post_connection_steps(main_thread, element);
        }
    }

    // https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:script-force-async
    // When an async attribute is added to a script element el, the user agent must set el's force async to false.
    if local_name == ak::fly_string_raw!("async") {
        set_force_async(main_thread, element, false);
    }
}

/// The attribute change steps of an SVG script element.
pub(crate) fn svg_attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("href")
        && name
            .namespace()
            .is_none_or(|namespace| namespace.raw_identity() == crate::namespace::XLINK.raw_identity())
        && changed_attribute_value(main_thread, element, name, |_| ()).is_some()
        && element.is_connected()
    {
        post_connection_steps(main_thread, element);
    }

    // https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:script-force-async
    // When an async attribute is added to a script element el, the user agent must set el's force async to false.
    if local_name == ak::fly_string_raw!("async") {
        set_force_async(main_thread, element, false);
    }
}

/// The script HTML element post-connection steps, given `inserted_node`, a script element.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:html-element-post-connection-steps
pub(crate) fn post_connection_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    // 1. If insertedNode is parser-inserted, then return.
    if script_core(main_thread, inserted_node).parser_document().is_some() {
        return;
    }

    // 2. Prepare the script element given insertedNode.
    prepare_script(main_thread, inserted_node);
}

/// The children changed steps of a script element.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:children-changed-steps
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    kind: ChildrenChangeKind,
    _removed_child: Option<NodeRef>,
) {
    let core = script_core(main_thread, element);
    if !core.has(SCRIPT_PARSER_IS_CHANGING_CHILDREN) {
        core.set(SCRIPT_CHILDREN_CHANGED_BY_API, true);
        // INTEROP: The policies of a page do not govern the text that script of a wrapper world other than the main one
        //          gives a script element, as they do not in other browsers. Its text is then the script text, which
        //          the element does not check when it is prepared, unless script of the main world ever changed it.
        // SAFETY: The service only reads the running execution context.
        if !unsafe { web_html_script_element_running_script_is_of_other_world() } {
            core.set(SCRIPT_CHILDREN_CHANGED_BY_MAIN_WORLD, true);
        } else if !core.has(SCRIPT_CHILDREN_CHANGED_BY_MAIN_WORLD) {
            let text = child_text_content(main_thread, element);
            core.script_text.replace(text);
        }
    }
    core.set(SCRIPT_PARSER_IS_CHANGING_CHILDREN, false);

    // AD-HOC: Avoid running script on child removal, matching the behaviour of other browsers.
    //         We also do not run script on child mutation, matching the behaviour of chromium and webkit.
    //         See: https://github.com/whatwg/html/issues/12279
    if kind != ChildrenChangeKind::Inserted {
        return;
    }

    // 1. If the script element is not connected, then return.
    if !element.is_connected() {
        return;
    }

    // 2. Run the script HTML element post-connection steps, given the script element.
    post_connection_steps(main_thread, element);
}

/// The adopting steps of a script element.
pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, element: NodeRef, _old_document: NodeRef) {
    let core = script_core(main_thread, element);
    if core.document_load_event_delayer.borrow().is_some() {
        core.begin_delaying_document_load_event(element.document());
    }
}

/// The cloning steps of a script element.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:concept-node-clone-ext
#[expect(
    clippy::unnecessary_wraps,
    reason = "the element steps table takes cloning steps that can fail"
)]
pub(crate) fn cloning_steps(
    main_thread: &mut MainThread<'_>,
    _cloning: &mut Cloning<'_>,
    node: NodeRef,
    copy: NodeRef,
    _subtree: bool,
    _copies: &mut RootedNodes<'_>,
) -> Result<(), CloneError> {
    // The cloning steps for script elements given node, copy, and subtree are to set copy's already started to node's
    // already started.
    let already_started = script_core(main_thread, node).has(SCRIPT_ALREADY_STARTED);
    set_already_started(main_thread, copy, already_started);

    // NB: The copy remembers whether script of the main world ever changed the children of node, so that the copy that
    //     script of another world makes of text that the main world gave node is checked when it is prepared.
    if script_core(main_thread, node).has(SCRIPT_CHILDREN_CHANGED_BY_MAIN_WORLD) {
        script_core(main_thread, copy).set(SCRIPT_CHILDREN_CHANGED_BY_MAIN_WORLD, true);
    }
    Ok(())
}

#[cfg(test)]
mod ffi_test_stubs {
    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_stop_delaying_the_load_event(_delayer: std::ptr::NonNull<std::ffi::c_void>) {}
}
