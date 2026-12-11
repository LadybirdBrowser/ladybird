/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state of script elements, and the algorithm that prepares them,
//! https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
//!
//! An HTML or SVG script element keeps a ScriptCore, which C++ embeds in HTMLOrSVGScriptElement. C++ keeps the parser
//! document and the preparation-time document of the element, its script text, its result, and the fetching and
//! creating of scripts, which the steps here reach through hooks::script_step().

use crate::dom::dispatch::{ERROR, LOAD, fire_an_event};
use core::cell::Cell;

use ak::Utf16StringUnits;

use crate::dom::hooks;
use crate::dom::hooks::ScriptStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::equals_ignoring_ascii_case;
use crate::dom::strings::units_equal_ascii;
use crate::html::body::changed_attribute_value;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;
use libwebcommon_rust::infra;

crate::stage::main_thread_ffi_entries!(without_host);

/// The state of a script element that libweb_rust keeps, which C++ embeds in HTMLOrSVGScriptElement.
#[repr(C)]
pub struct ScriptCore {
    /// The SCRIPT_* flags of the element.
    pub flags: Cell<u8>,
    /// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-type
    pub script_type: Cell<u8>,
    /// https://html.spec.whatwg.org/multipage/scripting.html#steps-to-run-when-the-result-is-ready
    pub steps_to_run_when_the_result_is_ready: Cell<u8>,
}

/// Where an HTMLScriptElement keeps its core, in bytes from the start of its cell, which HTMLOrSVGScriptElement.cpp
/// asserts.
pub const HTML_SCRIPT_ELEMENT_SCRIPT_CORE_OFFSET: usize = 208;

/// The core of the HTML script element `element`.
#[inline(always)]
pub(crate) fn html_script_element_core(element: &NodeCell) -> &ScriptCore {
    // SAFETY: An HTMLScriptElement embeds its core HTML_SCRIPT_ELEMENT_SCRIPT_CORE_OFFSET bytes into its cell.
    unsafe {
        &*core::ptr::from_ref(element)
            .byte_add(HTML_SCRIPT_ELEMENT_SCRIPT_CORE_OFFSET)
            .cast::<ScriptCore>()
    }
}

/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
#[inline(always)]
pub(crate) fn force_async(element: &NodeCell) -> bool {
    html_script_element_core(element).has(SCRIPT_FORCE_ASYNC)
}

/// Sets the force async of the HTML script element `element` to `value`.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
#[inline(always)]
pub(crate) fn set_force_async(element: &NodeCell, value: bool) {
    html_script_element_core(element).set(SCRIPT_FORCE_ASYNC, value);
}

/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
pub const SCRIPT_FORCE_ASYNC: u8 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/scripting.html#already-started
pub const SCRIPT_ALREADY_STARTED: u8 = 1 << 1;
/// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-external
pub const SCRIPT_FROM_AN_EXTERNAL_FILE: u8 = 1 << 2;
/// https://html.spec.whatwg.org/multipage/scripting.html#ready-to-be-parser-executed
pub const SCRIPT_READY_TO_BE_PARSER_EXECUTED: u8 = 1 << 3;

/// The flags of a script element as it is created.
#[expect(dead_code, reason = "C++ reads the constant")]
pub const SCRIPT_INITIAL_FLAGS: u8 = SCRIPT_FORCE_ASYNC;

/// The types of a script element.
/// https://html.spec.whatwg.org/multipage/scripting.html#concept-script-type
pub const SCRIPT_TYPE_NULL: u8 = 0;
pub const SCRIPT_TYPE_CLASSIC: u8 = 1;
pub const SCRIPT_TYPE_MODULE: u8 = 2;
pub const SCRIPT_TYPE_IMPORT_MAP: u8 = 3;

/// The steps to run when the result of a script element is ready, which C++ runs.
/// https://html.spec.whatwg.org/multipage/scripting.html#steps-to-run-when-the-result-is-ready
#[expect(dead_code, reason = "C++ reads the constant")]
pub const SCRIPT_READY_STEPS_NONE: u8 = 0;
/// Execute the element, and remove it from the set of scripts that will execute as soon as possible of its
/// preparation-time document.
pub const SCRIPT_READY_STEPS_EXECUTE_AS_SOON_AS_POSSIBLE: u8 = 1;
/// Execute the scripts at the start of the list of scripts that will execute in order as soon as possible of the
/// preparation-time document of the element, where the element is the first of them.
pub const SCRIPT_READY_STEPS_EXECUTE_IN_ORDER_AS_SOON_AS_POSSIBLE: u8 = 2;
/// Set the ready to be parser-executed flag of the element.
pub const SCRIPT_READY_STEPS_SET_READY_TO_BE_PARSER_EXECUTED: u8 = 3;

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
}

#[inline(always)]
fn step(main_thread: &mut MainThread<'_>, element: NodeRef, step: ScriptStep) -> bool {
    hooks::script_step(main_thread, element, step, None, 0)
}

fn has_content_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, name: &str) -> bool {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a script element is an element");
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

fn is_ascii_case_insensitive_match(units: Utf16StringUnits<'_>, ascii: &str) -> bool {
    equals_ignoring_ascii_case(units, Utf16StringUnits::Ascii(ascii.as_bytes()))
}

/// Whether the event and for attributes of `element`, an HTML script element whose type is "classic" that has both,
/// keep it from running, as step 22 of preparing a script element says.
fn event_and_for_attributes_block_script(element: NodeRef, main_thread: &mut MainThread<'_>) -> Option<bool> {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a script element is an element");
    let event = attribute(element, "event")?;
    let for_ = attribute(element, "for")?;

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
fn determine_the_type(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<u8> {
    let is_html_script_element = element.class_id().is_a(NodeClassId::HTMLScriptElement);
    let element_data = element
        .read(main_thread)
        .as_element()
        .expect("a script element is an element");
    let type_attribute = attribute_in_no_namespace(element_data, "type");
    // NB: Only HTML script elements have a language attribute.
    let language_attribute = if is_html_script_element {
        attribute(element_data, "language")
    } else {
        None
    };

    // 8. If any of the following are true:
    //    - el has a type attribute whose value is the empty string;
    //    - el has no type attribute but it has a language attribute and that attribute's value is the empty string; or
    //    - el has neither a type attribute nor a language attribute
    enum ScriptBlockType {
        TextJavaScript,
        TypeAttribute(usize),
        TextSlashLanguage(ak::Utf16String),
    }
    let script_block_type = match (type_attribute, language_attribute) {
        (Some(type_attribute), _) if type_attribute.is_empty() => ScriptBlockType::TextJavaScript,
        (None, Some(language_attribute)) if language_attribute.is_empty() => ScriptBlockType::TextJavaScript,
        (None, None) => ScriptBlockType::TextJavaScript,
        // Otherwise, if el has a type attribute,
        // then let the script block's type string be the value of that attribute.
        (Some(type_attribute), _) => ScriptBlockType::TypeAttribute(type_attribute.raw()),
        // Otherwise, el has a non-empty language attribute;
        // let the script block's type string be the concatenation of "text/" and the value of el's language attribute.
        (None, Some(language_attribute)) => {
            let mut code_units: Vec<u16> = b"text/".iter().map(|&byte| u16::from(byte)).collect();
            match language_attribute.units() {
                Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => {
                    code_units.extend(bytes.iter().map(|&byte| u16::from(byte)));
                }
                Utf16StringUnits::Utf16(units) => code_units.extend_from_slice(units),
            }
            ScriptBlockType::TextSlashLanguage(ak::Utf16String::from_utf16(&code_units))
        }
    };
    let type_attribute = type_attribute.map(|type_attribute| type_attribute.raw());

    // 9. If the script block's type string is a JavaScript MIME type essence match, or el has a type attribute whose
    //    value with leading and trailing ASCII whitespace stripped is a JavaScript MIME type essence match,
    // NB: "text/javascript" is a JavaScript MIME type essence match.
    let script_block_type_string = match &script_block_type {
        ScriptBlockType::TextJavaScript => None,
        ScriptBlockType::TypeAttribute(raw) => Some(*raw),
        ScriptBlockType::TextSlashLanguage(string) => Some(string.raw_identity()),
    };
    let is_javascript = match script_block_type_string {
        None => true,
        Some(string) => {
            hooks::script_step(
                main_thread,
                element,
                ScriptStep::IsJavaScriptMimeTypeEssenceMatch,
                None,
                string,
            ) || type_attribute.is_some_and(|type_attribute| {
                hooks::script_step(
                    main_thread,
                    element,
                    ScriptStep::IsJavaScriptMimeTypeEssenceMatchOnceStripped,
                    None,
                    type_attribute,
                )
            })
        }
    };
    if is_javascript {
        // then set el's type to "classic".
        return Some(SCRIPT_TYPE_CLASSIC);
    }

    // NB: A type string that starts with "text/" matches neither "module" nor "importmap".
    let ScriptBlockType::TypeAttribute(_) = script_block_type else {
        return None;
    };
    let element_data = element
        .read(main_thread)
        .as_element()
        .expect("a script element is an element");
    let type_units = attribute_in_no_namespace(element_data, "type")
        .expect("the type attribute is still there")
        .units();

    // 10. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string "module",
    if equals_ignoring_ascii_case(type_units, Utf16StringUnits::Ascii(b"module")) {
        // then set el's type to "module".
        return Some(SCRIPT_TYPE_MODULE);
    }

    // 11. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string "importmap",
    if equals_ignoring_ascii_case(type_units, Utf16StringUnits::Ascii(b"importmap")) {
        // then set el's type to "importmap".
        return Some(SCRIPT_TYPE_IMPORT_MAP);
    }

    // FIXME: 12. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string
    //            "speculationrules", then set el's type to "speculationrules".
    // 13. Otherwise, return. (No script is executed, and el's type is left as null.)
    None
}

/// https://w3c.github.io/trusted-types/dist/spec/#slot-value-verification
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-a-script
fn prepare_script(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    core: &ScriptCore,
    parser_document: Option<NodeRef>,
) {
    // 1. If el's already started is true, then return.
    if core.has(SCRIPT_ALREADY_STARTED) {
        return;
    }

    // AD-HOC: Scripts that a use element copies into its shadow tree are inert, matching other engines.
    //         See https://github.com/w3c/svgwg/issues/876
    if step(main_thread, element, ScriptStep::IsInAUseElementShadowTree) {
        return;
    }

    // 2. Let parser document be el's parser document.
    // 3. Set el's parser document to null.
    hooks::script_step(main_thread, element, ScriptStep::SetParserDocument, None, 0);

    // 4. If parser document is non-null and el does not have an async attribute, then set el's force async to true.
    if parser_document.is_some() && !has_content_attribute(main_thread, element, "async") {
        core.set(SCRIPT_FORCE_ASYNC, true);
    }

    // NB: The Trusted Types integration prepares the cached script text value before the HTML source-text step.
    if !step(main_thread, element, ScriptStep::PrepareScriptText) {
        return;
    }

    // 5. Let source text be el's child text content.
    // NB: The Trusted Types integration supplies this through the cached script text value, which C++ keeps.

    // 6. If el has no src attribute, and source text is the empty string, then return.
    if !step(main_thread, element, ScriptStep::HasSourceAttribute)
        && step(main_thread, element, ScriptStep::ScriptTextIsEmpty)
    {
        return;
    }

    // 7. If el is not connected, then return.
    if !element.is_connected() {
        return;
    }

    // 8.-13.
    let Some(script_type) = determine_the_type(main_thread, element) else {
        assert_eq!(core.script_type.get(), SCRIPT_TYPE_NULL);
        return;
    };
    core.script_type.set(script_type);

    // 14. If parser document is non-null, then set el's parser document back to parser document and set el's force
    //     async to false.
    if let Some(parser_document) = parser_document {
        hooks::script_step(
            main_thread,
            element,
            ScriptStep::SetParserDocument,
            Some(parser_document),
            0,
        );
        core.set(SCRIPT_FORCE_ASYNC, false);
    }

    // 15. Set el's already started to true.
    core.set(SCRIPT_ALREADY_STARTED, true);

    // 16. Set el's preparation-time document to its node document.
    let preparation_time_document = element.document();
    hooks::script_step(
        main_thread,
        element,
        ScriptStep::SetPreparationTimeDocument,
        Some(preparation_time_document),
        0,
    );

    // 17. If parser document is non-null, and parser document is not equal to el's preparation-time document, then
    //     return.
    if parser_document.is_some_and(|parser_document| parser_document != preparation_time_document) {
        return;
    }

    // 18. If scripting is disabled for el, then return.
    if step(main_thread, element, ScriptStep::IsScriptingDisabled) {
        return;
    }

    // 19. If el has a nomodule content attribute and its type is "classic", then return.
    // NB: Only HTML script elements have a nomodule content attribute.
    if script_type == SCRIPT_TYPE_CLASSIC
        && element.class_id().is_a(NodeClassId::HTMLScriptElement)
        && has_content_attribute(main_thread, element, "nomodule")
    {
        return;
    }

    // FIXME: 20. Let cspType be "script speculationrules" if el's type is "speculationrules"; otherwise, "script".

    // 21. If el does not have a src content attribute, and the Should element's inline behavior be blocked by Content
    //     Security Policy? algorithm returns "Blocked" when given el, cspType, and source text, then return [CSP]
    if !step(main_thread, element, ScriptStep::HasSourceAttribute)
        && step(
            main_thread,
            element,
            ScriptStep::InlineBehaviorIsBlockedByContentSecurityPolicy,
        )
    {
        return;
    }

    // 22. If el has an event attribute and a for attribute, and el's type is "classic", then:
    // NB: Only HTML script elements have event and for attributes.
    if script_type == SCRIPT_TYPE_CLASSIC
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
    // NB: The steps of C++ that fetch or create the script take these.

    // 33. If el has a src content attribute, then:
    if step(main_thread, element, ScriptStep::HasSourceAttribute) {
        // 1. If el's type is "importmap" or "speculationrules", then queue an element task on the DOM manipulation
        //    task source given el to fire an event named error at el, and return.
        // FIXME: Add "speculationrules" support.
        if script_type == SCRIPT_TYPE_IMPORT_MAP {
            step(main_thread, element, ScriptStep::QueueErrorEventTask);
            return;
        }

        // 2. Let src be the value of el's src attribute.
        // 3. If src is the empty string, then queue an element task on the DOM manipulation task source given el to
        //    fire an event named error at el, and return.
        if step(main_thread, element, ScriptStep::SourceAttributeIsEmpty) {
            step(main_thread, element, ScriptStep::QueueErrorEventTask);
            return;
        }

        // 4. Set el's from an external file to true.
        core.set(SCRIPT_FROM_AN_EXTERNAL_FILE, true);

        // 5.-11.
        if !step(main_thread, element, ScriptStep::FetchExternalScript) {
            // 6. If url is failure, then queue an element task on the DOM manipulation task source given el to fire an
            //    event named error at el, and return.
            step(main_thread, element, ScriptStep::QueueErrorEventTask);
            return;
        }
    }

    // 34. If el does not have a src content attribute:
    if !step(main_thread, element, ScriptStep::HasSourceAttribute) {
        // 1. Let base URL be el's node document's document base URL.
        // 2. Switch on el's type:
        match script_type {
            // -> "classic"
            SCRIPT_TYPE_CLASSIC => step(main_thread, element, ScriptStep::CreateInlineClassicScript),
            // -> "module"
            SCRIPT_TYPE_MODULE => step(main_thread, element, ScriptStep::FetchInlineModuleScriptGraph),
            // -> "importmap"
            SCRIPT_TYPE_IMPORT_MAP => step(main_thread, element, ScriptStep::CreateImportMapParseResult),
            // FIXME: -> "speculationrules"
            _ => unreachable!(),
        };
    }

    // 35. If el's type is "classic" and el has a src attribute, or el's type is "module":
    if (script_type == SCRIPT_TYPE_CLASSIC && step(main_thread, element, ScriptStep::HasSourceAttribute))
        || script_type == SCRIPT_TYPE_MODULE
    {
        // 1. Assert: el's result is "uninitialized".
        // FIXME: I believe this step to be a spec bug, and it should be removed: https://github.com/whatwg/html/issues/8534

        // 2. If el has an async attribute or el's force async is true:
        if has_content_attribute(main_thread, element, "async") || core.has(SCRIPT_FORCE_ASYNC) {
            // 1. Let scripts be el's preparation-time document's set of scripts that will execute as soon as possible.
            // 2. Append el to scripts.
            step(
                main_thread,
                element,
                ScriptStep::AppendToScriptsThatWillExecuteAsSoonAsPossible,
            );

            // 3. Set el's steps to run when the result is ready to the following:
            //    1. Execute the script element el.
            //    2. Remove el from scripts.
            core.steps_to_run_when_the_result_is_ready
                .set(SCRIPT_READY_STEPS_EXECUTE_AS_SOON_AS_POSSIBLE);
        }
        // 3. Otherwise, if el is not parser-inserted:
        else if parser_document.is_none() {
            // 1. Let scripts be el's preparation-time document's list of scripts that will execute in order as soon as
            //    possible.
            // 2. Append el to scripts.
            step(
                main_thread,
                element,
                ScriptStep::AppendToScriptsThatWillExecuteInOrderAsSoonAsPossible,
            );

            // 3. Set el's steps to run when the result is ready to the following:
            //    1. If scripts[0] is not el, then abort these steps.
            //    2. While scripts is not empty, and scripts[0]'s result is not "uninitialized":
            //       1. Execute the script element scripts[0].
            //       2. Remove scripts[0].
            core.steps_to_run_when_the_result_is_ready
                .set(SCRIPT_READY_STEPS_EXECUTE_IN_ORDER_AS_SOON_AS_POSSIBLE);
        }
        // 4. Otherwise, if el has a defer attribute or el's type is "module":
        else if (element.class_id().is_a(NodeClassId::HTMLScriptElement)
            && has_content_attribute(main_thread, element, "defer"))
            || script_type == SCRIPT_TYPE_MODULE
        {
            // 1. Append el to its parser document's list of scripts that will execute when the document has finished
            //    parsing.
            step(
                main_thread,
                element,
                ScriptStep::AppendToScriptsThatWillExecuteWhenParsingHasFinished,
            );

            // 2. Set el's steps to run when the result is ready to the following: set el's ready to be
            //    parser-executed to true. (The parser will handle executing the script.)
            core.steps_to_run_when_the_result_is_ready
                .set(SCRIPT_READY_STEPS_SET_READY_TO_BE_PARSER_EXECUTED);
        }
        // 5. Otherwise:
        else {
            // 1. Set el's parser document's pending parsing-blocking script to el.
            step(main_thread, element, ScriptStep::SetPendingParsingBlockingScript);

            // 2. Block rendering on el.
            step(main_thread, element, ScriptStep::BlockRendering);

            // 3. Set el's steps to run when the result is ready to the following: set el's ready to be
            //    parser-executed to true. (The parser will handle executing the script.)
            core.steps_to_run_when_the_result_is_ready
                .set(SCRIPT_READY_STEPS_SET_READY_TO_BE_PARSER_EXECUTED);
        }
        return;
    }

    // 36. Otherwise:
    // 1. Assert: el's result is not "uninitialized".
    assert!(!step(main_thread, element, ScriptStep::ResultIsUninitialized));

    // 2. If all of the following are true:
    //    - el's type is "classic";
    //    - el is parser-inserted;
    //    - el's parser document has a style sheet that is blocking scripts; and
    //    FIXME: - either the parser that created el is an XML parser, or it's an HTML parser whose script nesting
    //             level is not greater than one,
    //    then:
    if script_type == SCRIPT_TYPE_CLASSIC
        && parser_document.is_some()
        && step(
            main_thread,
            element,
            ScriptStep::ParserDocumentHasAStyleSheetThatIsBlockingScripts,
        )
    {
        // 1. Set el's parser document's pending parsing-blocking script to el.
        step(main_thread, element, ScriptStep::SetPendingParsingBlockingScript);

        // 2. Set el's ready to be parser-executed to true. (The parser will handle executing the script.)
        core.set(SCRIPT_READY_TO_BE_PARSER_EXECUTED, true);
    }
    // 3. Otherwise,
    else {
        // immediately execute the script element el, even if other scripts are already executing.
        execute_script(main_thread, element, core);
    }
}

/// https://html.spec.whatwg.org/multipage/scripting.html#execute-the-script-element
fn execute_script(main_thread: &mut MainThread<'_>, element: NodeRef, core: &ScriptCore) {
    // 1. Let document be el's node document.
    let document = element.document();
    let document_step = |main_thread: &mut MainThread<'_>, step: ScriptStep| {
        hooks::script_step(main_thread, element, step, Some(document), 0)
    };

    // 2. If el's preparation-time document is not equal to document, then return.
    if !document_step(main_thread, ScriptStep::PreparationTimeDocumentIs) {
        return;
    }

    // 3. Unblock rendering on el.
    step(main_thread, element, ScriptStep::UnblockRendering);

    // 3. If el's result is null, then fire an event named error at el, and return.
    if step(main_thread, element, ScriptStep::ResultIsNull) {
        fire_an_event(main_thread, element, ERROR, 0);
        return;
    }

    // 5. If el's from an external file is true, or el's type is "module", then increment document's
    //    ignore-destructive-writes counter.
    let script_type = core.script_type.get();
    let incremented_destructive_writes_counter =
        core.has(SCRIPT_FROM_AN_EXTERNAL_FILE) || script_type == SCRIPT_TYPE_MODULE;
    if incremented_destructive_writes_counter {
        document_step(main_thread, ScriptStep::IncrementIgnoreDestructiveWritesCounter);
    }

    // 5. Switch on el's type:
    match script_type {
        // -> "classic"
        SCRIPT_TYPE_CLASSIC => document_step(main_thread, ScriptStep::RunClassicScript),
        // -> "module"
        SCRIPT_TYPE_MODULE => document_step(main_thread, ScriptStep::RunModuleScript),
        // -> "importmap"
        SCRIPT_TYPE_IMPORT_MAP => document_step(main_thread, ScriptStep::RegisterImportMap),
        _ => false,
    };

    // 7. Decrement the ignore-destructive-writes counter of document, if it was incremented in the earlier step.
    if incremented_destructive_writes_counter {
        document_step(main_thread, ScriptStep::DecrementIgnoreDestructiveWritesCounter);
    }

    // 8. If el's from an external file is true, then fire an event named load at el.
    if core.has(SCRIPT_FROM_AN_EXTERNAL_FILE) {
        fire_an_event(main_thread, element, LOAD, 0);
    }
}

/// Executes the script element `element`, whose core is `core`.
/// https://html.spec.whatwg.org/multipage/scripting.html#execute-the-script-element
///
/// # Safety
///
/// The node must be live, an HTML or SVG script element whose core is `core`, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_execute_script(element: &NodeCell, core: &ScriptCore) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    execute_script(&mut main_thread, element, core);
}

/// The attribute change steps of an HTML script element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().units();
    if units_equal_ascii(local_name, "src") {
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
    if units_equal_ascii(local_name, "async") {
        set_force_async(element.cell(), false);
    }
}

/// The script HTML element post-connection steps, given `inserted_node`, an HTML script element.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:html-element-post-connection-steps
fn post_connection_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    // 1. If insertedNode is parser-inserted, then return.
    if step(main_thread, inserted_node, ScriptStep::IsParserInserted) {
        return;
    }

    // 2. Prepare the script element given insertedNode.
    // NB: An element that is not parser-inserted has no parser document.
    prepare_script(
        main_thread,
        inserted_node,
        html_script_element_core(inserted_node.cell()),
        None,
    );
}

/// Prepares the script element `element`, whose core is `core` and whose parser document is `parser_document`.
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
///
/// # Safety
///
/// The nodes must be live, `element` an HTML or SVG script element whose core is `core`, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_prepare_script(
    element: &NodeCell,
    core: &ScriptCore,
    parser_document: Option<&NodeCell>,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The node is live.
    let parser_document = parser_document.map(|document| unsafe { NodeRef::from_cell(document, &main_thread) });
    prepare_script(&mut main_thread, element, core, parser_document);
}
