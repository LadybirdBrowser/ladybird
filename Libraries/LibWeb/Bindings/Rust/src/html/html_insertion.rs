/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HTML insertion algorithms of the DOM parsing and serialization APIs,
//! https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-parsing-and-serialization

use core::ptr::NonNull;
use std::sync::Arc;

use ak::Utf16String;
use libjs_rust::api::{Utf16View, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, ElementNamePart, TreeLink};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, check_validity, dom_exception};
use crate::bindings::interface::Ref;
use crate::dom::element::relevant_global_object_of_node_document;
use crate::dom::node::node_of;
use crate::html::sanitizer::{SetHTMLOptions, SetHTMLUnsafeOptions};
use crate::html::sanitizer_configuration::{SanitizerOptions, get_a_sanitizer_config_from_options};
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_html_parser_options::{
    SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions, TrustedHTMLParserOptions,
};
use crate::trusted_types::trusted_type_policy::{DocumentType, get_trusted_type_compliant_input};
use crate::trusted_types::trusted_type_policy_factory::{HTML_NAMESPACE, SVG_NAMESPACE};

unsafe extern "C" {
    /// The result of the HTML fragment parsing algorithm given `target`, `markup`, `allow_declarative_shadow_roots`,
    /// `scripting_mode` and `configuration`, a reference to a sanitizer configuration that C++ takes, or null.
    fn web_html_insertion_parse_html_fragment(
        target: &NodeCell,
        markup: usize,
        allow_declarative_shadow_roots: bool,
        scripting_mode: ParserScriptingMode,
        configuration: *const core::ffi::c_void,
    ) -> NonNull<NodeCell>;
    fn web_html_insertion_node_document_is_xml_document(node: &NodeCell) -> bool;
}

/// https://html.spec.whatwg.org/multipage/parsing.html#parser-scripting-mode
/// NB: The modes that the HTML insertion algorithms use, with the values of ParserScriptingMode in
///     HTML/Parser/ParserScriptingMode.h, which HTML/HTMLInsertion.cpp asserts.
#[repr(u8)]
#[derive(Clone, Copy)]
enum ParserScriptingMode {
    Inert = 2,
    Fragment = 3,
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-parser-mode
/// NB: The legacy sinks, which C++ implements, are the only users of Legacy mode, see HTML/HTMLInsertion.cpp.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FragmentParserMode {
    Safe,
    Unsafe,
}

/// The options that the HTML insertion algorithms take: a SetHTMLOptions, SetHTMLUnsafeOptions or
/// TrustedHTMLParserOptions.
pub(crate) enum InsertionOptions {
    SetHTML(SetHTMLOptions),
    SetHTMLUnsafe(SetHTMLUnsafeOptions),
    Trusted(Ref<TrustedHTMLParserOptions>),
}

impl From<SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions> for InsertionOptions {
    fn from(options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions) -> Self {
        match options {
            SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::SetHTMLUnsafeOptions(options) => {
                Self::SetHTMLUnsafe(options)
            }
            SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options) => {
                Self::Trusted(trusted_options)
            }
        }
    }
}

impl InsertionOptions {
    /// options's runScripts if options is a TrustedHTMLParserOptions; otherwise options["runScripts"] with default
    /// false.
    fn run_scripts(&self) -> bool {
        match self {
            Self::Trusted(trusted_options) => trusted_options.run_scripts(),
            Self::SetHTMLUnsafe(options) => options.run_scripts,
            Self::SetHTML(_) => false,
        }
    }

    fn into_sanitizer_options(self) -> SanitizerOptions {
        match self {
            Self::SetHTML(options) => SanitizerOptions::Dictionary(Some(options.sanitizer)),
            Self::SetHTMLUnsafe(options) => SanitizerOptions::Dictionary(options.sanitizer),
            Self::Trusted(trusted_options) => SanitizerOptions::Trusted(trusted_options),
        }
    }
}

fn is_element(node: &DomNode) -> bool {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::node_is_a(node.cell(), NodeClassId::Element) }
}

fn is_html_html_element(node: &DomNode) -> bool {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::node_is_a(node.cell(), NodeClassId::HTMLHtmlElement) }
}

fn is_template_element(node: &DomNode) -> bool {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::node_is_a(node.cell(), NodeClassId::HTMLTemplateElement) }
}

/// The host of a DocumentFragment node.
fn host(fragment: &DomNode) -> Option<DomNode> {
    // SAFETY: The node is a live DocumentFragment node, and the bindings run on the main thread.
    unsafe { dom_bindings::document_fragment_host(fragment.cell()) }.map(node_of)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#target-for-html-insertion
pub(crate) fn target_for_html_insertion(element: &DomNode) -> DomNode {
    // 1. If element is a template element, then return element's template contents.
    if is_template_element(element) {
        // SAFETY: The node is a live template element, and the bindings run on the main thread.
        return node_of(unsafe { dom_bindings::template_contents(element.cell()) });
    }

    // 2. Return element.
    *element
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#parent-for-html-insertion
pub(crate) fn parent_for_html_insertion(node: &DomNode) -> WebIdlResult<Option<DomNode>> {
    // 1. Let parent be node's parent.
    // SAFETY: The node is live, and the bindings run on the main thread.
    let parent = unsafe { dom_bindings::tree_link(node.cell(), TreeLink::Parent) }.map(node_of);

    // 2. If parent is null, then return null.
    let Some(parent) = parent else {
        return Ok(None);
    };

    // 3. If parent is a template element, then throw a "HierarchyRequestError" DOMException.
    if is_template_element(&parent) {
        return Err(dom_exception(
            "HierarchyRequestError",
            "Cannot insert HTML into the children of a template element",
        ));
    }

    // 4. If parent is an Element, or a DocumentFragment with a non-null host, then return parent.
    if is_element(&parent) {
        return Ok(Some(parent));
    }
    // SAFETY: The node is live, and the bindings run on the main thread.
    if unsafe { dom_bindings::node_is_a(parent.cell(), NodeClassId::DocumentFragment) } && host(&parent).is_some() {
        return Ok(Some(parent));
    }

    // 5. Throw a "HierarchyRequestError" DOMException.
    Err(dom_exception(
        "HierarchyRequestError",
        "Cannot insert HTML into this parent",
    ))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#set-and-filter-html
pub(crate) fn filter_and_set_html(
    target: &DomNode,
    html: &Utf16String,
    options: InsertionOptions,
    mode: FragmentParserMode,
) -> WebIdlResult<()> {
    // 1. Let fragment be the result of parsing HTML for insertion given target, html, options, and mode.
    let fragment = parse_html_for_insertion(target, html, options, mode)?;

    // 2. If fragment is non-null, then replace all with fragment within target.
    if let Some(fragment) = fragment {
        // SAFETY: The nodes are live, and the bindings run on the main thread.
        unsafe { dom_bindings::replace_all(target.cell(), Some(fragment.cell())) };
    }

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#filter-and-pre-insert-html
pub(crate) fn filter_and_pre_insert_html(
    parent: &DomNode,
    child: Option<&DomNode>,
    html: &Utf16String,
    options: InsertionOptions,
    mode: FragmentParserMode,
) -> WebIdlResult<()> {
    // 1. If parent is an html element, then throw a "HierarchyRequestError" DOMException.
    if is_html_html_element(parent) {
        return Err(dom_exception(
            "HierarchyRequestError",
            "Cannot insert HTML into an html element",
        ));
    }

    // 2. Let fragment be the result of parsing HTML for insertion given parent, html, options, and mode.
    let fragment = parse_html_for_insertion(parent, html, options, mode)?;

    // 3. If fragment is non-null, then pre-insert fragment into parent before child.
    if let Some(fragment) = fragment {
        // SAFETY: The nodes are live, and the bindings run on the main thread.
        check_validity(unsafe { dom_bindings::pre_insert(parent.cell(), fragment.cell(), child.map(DomNode::cell)) })?;
    }

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#filter-and-replace-with-html
pub(crate) fn filter_and_replace_with_html(
    parent: &DomNode,
    node: &DomNode,
    html: &Utf16String,
    options: InsertionOptions,
    mode: FragmentParserMode,
) -> WebIdlResult<()> {
    // 1. If parent is an html element, then throw a "HierarchyRequestError" DOMException.
    if is_html_html_element(parent) {
        return Err(dom_exception(
            "HierarchyRequestError",
            "Cannot insert HTML into an html element",
        ));
    }

    // 2. Let fragment be the result of parsing HTML for insertion given parent, html, options, and mode.
    let fragment = parse_html_for_insertion(parent, html, options, mode)?;

    // 3. If fragment is non-null, then replace node with fragment within parent.
    if let Some(fragment) = fragment {
        // SAFETY: The nodes are live, and the bindings run on the main thread.
        check_validity(unsafe { dom_bindings::replace_child(parent.cell(), fragment.cell(), node.cell()) })?;
    }

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#parse-html-for-insertion
fn parse_html_for_insertion(
    target: &DomNode,
    html: &Utf16String,
    options: InsertionOptions,
    mode: FragmentParserMode,
) -> WebIdlResult<Option<DomNode>> {
    // 1. If mode is Safe:
    if mode == FragmentParserMode::Safe {
        // 1. Let context be the parser context element given target.
        let context = determine_the_parser_context_element(target);

        // 2. If all of the following are true:
        //    - context's local name is "script"; and
        //    - context's namespace is the HTML namespace or the SVG namespace,
        //    then return null.
        // SAFETY: The node is a live element, and the bindings run on the main thread.
        let (local_name, namespace) = unsafe {
            (
                dom_bindings::element_name_part(context.cell(), ElementNamePart::LocalName)
                    .expect("an element has a local name"),
                dom_bindings::element_name_part(context.cell(), ElementNamePart::Namespace),
            )
        };
        if Utf16View::of_fly_string(&local_name) == "script"
            && namespace.as_ref().is_some_and(|namespace| {
                let namespace = Utf16View::of_fly_string(namespace);
                namespace == HTML_NAMESPACE || namespace == SVG_NAMESPACE
            })
        {
            return Ok(None);
        }
    }

    // 2. Return the result of invoking the fragment parsing algorithm steps given target, html, options, and mode.
    fragment_parsing_algorithm_steps(target, html, options, mode).map(Some)
}

/// https://html.spec.whatwg.org/multipage/parsing.html#determine-the-parser-context-element
fn determine_the_parser_context_element(target: &DomNode) -> DomNode {
    // 1. If target is an Element, then return target.
    if is_element(target) {
        return *target;
    }

    // 2. Assert: target's host is not null.
    // NOTE: Container methods are only exposed on Element and ShadowRoot, and child-node methods validate the parent
    //       via parent for HTML insertion or parent for HTML streaming.
    // 3. Return target's host.
    host(target).expect("the target is an element or has a host")
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-parsing-algorithm-steps
fn fragment_parsing_algorithm_steps(
    target: &DomNode,
    markup: &Utf16String,
    options: InsertionOptions,
    mode: FragmentParserMode,
) -> WebIdlResult<DomNode> {
    // 1. If mode is Legacy and target's node document is an XML document, then return the result of invoking the XML
    //    fragment parsing algorithm given target and markup.
    // NOTE: Sanitization is not supported for XML documents.
    // NB: The mode is not Legacy, see FragmentParserMode.

    // 2. Let safe be true if mode is Safe; otherwise false.
    let safe = mode == FragmentParserMode::Safe;

    // NB: Step 4 reads runScripts from options, which step 3 takes.
    let run_scripts = options.run_scripts();

    // 3. Let sanitizerConfig be the result of getting a sanitizer config from options given options and safe.
    let sanitizer_config = get_a_sanitizer_config_from_options(&options.into_sanitizer_options(), safe)?;

    // 4. Let runScripts be options's runScripts if options is a TrustedHTMLParserOptions; otherwise
    //    options["runScripts"] with default false.
    // 5. Assert: runScripts is false or mode is not Safe.
    assert!(!run_scripts || mode != FragmentParserMode::Safe);

    // 6. Let allowDeclarativeShadowRoots be false if mode is Legacy; otherwise true.
    let allow_declarative_shadow_roots = true;

    // 7. Return the result of invoking the HTML fragment parsing algorithm given target, markup,
    //    allowDeclarativeShadowRoots, runScripts, and sanitizerConfig.
    // NOTE: Scripts in the returned fragment will only execute once they are inserted into a document, and only if
    //       runScripts is true.
    // NB: The HTML fragment parser takes a scripting mode, which is Fragment if runScripts is true and Inert otherwise.
    let scripting_mode = match run_scripts {
        true => ParserScriptingMode::Fragment,
        false => ParserScriptingMode::Inert,
    };
    let configuration = sanitizer_config.map_or(core::ptr::null(), |configuration| {
        Arc::into_raw(Arc::new(configuration)).cast()
    });
    // SAFETY: The target is live, C++ takes the reference to the configuration, and the bindings run on the main
    //         thread.
    let fragment = unsafe {
        web_html_insertion_parse_html_fragment(
            target.cell(),
            markup.raw_identity(),
            allow_declarative_shadow_roots,
            scripting_mode,
            configuration,
        )
    };
    // SAFETY: C++ gives a live DocumentFragment node.
    Ok(node_of(unsafe { fragment.as_ref() }))
}

/// The compliantString and compliantOptions of a legacy HTML sink: the result of invoking the get trusted type
/// compliant input algorithm with node's relevant global object, value, a new SetHTMLUnsafeOptions dictionary whose
/// runScripts member is runScripts, sink, node's node document's type, and false. compliantOptions is none when it is
/// that dictionary.
pub(crate) fn get_trusted_type_compliant_input_for_legacy_sink(
    vm: &Vm,
    node: &DomNode,
    value: TrustedHTMLOrDOMString,
    sink: &str,
    run_scripts: bool,
) -> WebIdlResult<(Utf16String, Option<Ref<TrustedHTMLParserOptions>>)> {
    let options = SetHTMLUnsafeOptions {
        sanitizer: None,
        run_scripts,
    };
    // SAFETY: The node is live, and the bindings run on the main thread.
    let document_type = match unsafe { web_html_insertion_node_document_is_xml_document(node.cell()) } {
        true => DocumentType::Xml,
        false => DocumentType::Html,
    };
    let (compliant_string, compliant_options) = get_trusted_type_compliant_input(
        vm,
        relevant_global_object_of_node_document(node),
        value,
        SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::SetHTMLUnsafeOptions(options),
        sink,
        document_type,
        false,
    )?;
    let trusted_options = match compliant_options {
        SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::SetHTMLUnsafeOptions(_) => None,
        SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options) => {
            Some(trusted_options)
        }
    };
    Ok((compliant_string, trusted_options))
}

/// The TrustedHTMLParserOptions that C++ takes for compliantOptions, or null when compliantOptions is the dictionary.
pub(crate) fn trusted_options_for_cpp(
    trusted_options: Option<&Ref<TrustedHTMLParserOptions>>,
) -> *mut core::ffi::c_void {
    trusted_options.map_or(core::ptr::null_mut(), |trusted_options| trusted_options.as_ptr().cast())
}
