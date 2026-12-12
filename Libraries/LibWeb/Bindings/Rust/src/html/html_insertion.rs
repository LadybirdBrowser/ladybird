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
use libjs_rust::api::{Gc, Realm, Utf16View, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, ElementNamePart, HookException, TreeLink, XmlSerializationException,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, check_validity, dom_exception, hook_exception_in_realm};
use crate::bindings::interface::Ref;
use crate::bindings::{Exception, WebIdlResult};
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
        allow_fast_path: bool,
        configuration: *const core::ffi::c_void,
    ) -> NonNull<NodeCell>;
    fn web_html_insertion_parse_xml_fragment(
        exception: *mut HookException,
        target: &NodeCell,
        markup: usize,
        result: *mut *const NodeCell,
    ) -> bool;
    fn web_html_insertion_node_document_is_xml_document(node: &NodeCell) -> bool;
    fn web_html_insertion_create_body_element(
        exception: *mut HookException,
        node: &NodeCell,
        result: *mut *const NodeCell,
    ) -> bool;
    fn web_html_insertion_insert(parent: &NodeCell, node: &NodeCell, child: Option<&NodeCell>);
    fn web_html_insertion_replace_all_with_fast_parsed_html(element: &NodeCell, markup: usize) -> bool;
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
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FragmentParserMode {
    Safe,
    Unsafe,
    Legacy,
}

/// Whether the HTML fragment parser may try its fast path, which only the innerHTML setter skips, having tried it
/// already.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FragmentFastPath {
    Allow,
    Skip,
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
    /// The compliantOptions of a legacy HTML sink: the TrustedHTMLParserOptions that a Trusted Types default policy
    /// gave, or else a new SetHTMLUnsafeOptions dictionary whose runScripts member is runScripts.
    pub(crate) fn legacy(trusted_options: Option<Ref<TrustedHTMLParserOptions>>, run_scripts: bool) -> Self {
        match trusted_options {
            Some(trusted_options) => Self::Trusted(trusted_options),
            None => Self::SetHTMLUnsafe(SetHTMLUnsafeOptions {
                sanitizer: None,
                run_scripts,
            }),
        }
    }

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
    filter_and_set_html_with_fast_path(target, html, options, mode, FragmentFastPath::Allow)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#set-and-filter-html
pub(crate) fn filter_and_set_html_with_fast_path(
    target: &DomNode,
    html: &Utf16String,
    options: InsertionOptions,
    mode: FragmentParserMode,
    fast_path: FragmentFastPath,
) -> WebIdlResult<()> {
    // 1. Let fragment be the result of parsing HTML for insertion given target, html, options, and mode.
    let fragment = parse_html_for_insertion(target, html, options, mode, fast_path)?;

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
    let fragment = parse_html_for_insertion(parent, html, options, mode, FragmentFastPath::Allow)?;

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
    let fragment = parse_html_for_insertion(parent, html, options, mode, FragmentFastPath::Allow)?;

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
    fast_path: FragmentFastPath,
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
    fragment_parsing_algorithm_steps(target, html, options, mode, fast_path).map(Some)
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
pub(crate) fn fragment_parsing_algorithm_steps(
    target: &DomNode,
    markup: &Utf16String,
    options: InsertionOptions,
    mode: FragmentParserMode,
    fast_path: FragmentFastPath,
) -> WebIdlResult<DomNode> {
    // 1. If mode is Legacy and target's node document is an XML document, then return the result of invoking the XML
    //    fragment parsing algorithm given target and markup.
    // NOTE: Sanitization is not supported for XML documents.
    if mode == FragmentParserMode::Legacy && is_in_xml_document(target) {
        let mut exception = HookException::new();
        let mut fragment = core::ptr::null();
        // SAFETY: The target is live, the slot holds no exception, and the bindings run on the main thread.
        if !unsafe {
            web_html_insertion_parse_xml_fragment(
                &raw mut exception,
                target.cell(),
                markup.raw_identity(),
                &raw mut fragment,
            )
        } {
            return Err(hook_exception_in_realm(realm_for_exceptions(target), &mut exception));
        }
        // SAFETY: C++ gives a live DocumentFragment node.
        return Ok(node_of(unsafe { &*fragment }));
    }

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
    let allow_declarative_shadow_roots = mode != FragmentParserMode::Legacy;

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
            fast_path == FragmentFastPath::Allow,
            configuration,
        )
    };
    // SAFETY: C++ gives a live DocumentFragment node.
    Ok(node_of(unsafe { fragment.as_ref() }))
}

pub(crate) fn is_in_xml_document(node: &DomNode) -> bool {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { web_html_insertion_node_document_is_xml_document(node.cell()) }
}

/// The realm that an exception of C++ is thrown in: the current realm of a call of the bindings, or else, for C++ that
/// runs a legacy HTML sink, the relevant realm of the node.
fn realm_for_exceptions(node: &DomNode) -> Gc<Realm> {
    Vm::of_this_thread()
        .current_realm()
        .unwrap_or_else(|| relevant_global_object_of_node_document(node).shape().realm())
}

/// The result of creating an element given node's node document, "body", and the HTML namespace.
pub(crate) fn create_body_element(node: &DomNode) -> WebIdlResult<DomNode> {
    let mut exception = HookException::new();
    let mut element = core::ptr::null();
    // SAFETY: The node is live, the slot holds no exception, and the bindings run on the main thread.
    if !unsafe { web_html_insertion_create_body_element(&raw mut exception, node.cell(), &raw mut element) } {
        return Err(hook_exception_in_realm(realm_for_exceptions(node), &mut exception));
    }
    // SAFETY: C++ gives a live element.
    Ok(node_of(unsafe { &*element }))
}

/// https://dom.spec.whatwg.org/#concept-node-insert
pub(crate) fn insert(node: &DomNode, parent: &DomNode, child: Option<&DomNode>) {
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    unsafe { web_html_insertion_insert(parent.cell(), node.cell(), child.map(DomNode::cell)) }
}

/// OPTIMIZATION: Markup the fast fragment parser supports needs no fragment. Inserting the parsed nodes directly runs
///               their insertion steps once and skips removing them from a fragment no one can observe. This returns
///               false, having changed nothing, for markup that the fast parser does not support.
pub(crate) fn replace_all_with_fast_parsed_html(element: &DomNode, markup: &Utf16String) -> bool {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { web_html_insertion_replace_all_with_fast_parsed_html(element.cell(), markup.raw_identity()) }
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
    let document_type = match is_in_xml_document(node) {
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

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-serializing-algorithm-steps
/// NB: With outer, LibWeb serializes node itself, which outerHTML returns, rather than a fictional node whose only child
///     is node.
pub(crate) fn fragment_serializing_algorithm_steps(
    node: &DomNode,
    require_well_formed: bool,
    outer: bool,
) -> WebIdlResult<Utf16String> {
    // 1. Let context document be node's node document.
    // 2. If context document is an HTML document, return the result of HTML fragment serialization algorithm with
    //    node, false, and « ».
    if !is_in_xml_document(node) {
        // SAFETY: The node is live, and the bindings run on the main thread.
        return Ok(unsafe { dom_bindings::html_fragment_serialization(node.cell(), false, &[], outer) });
    }

    // 3. Return the XML serialization of node given require well-formed.
    // NB: Without outer, LibWeb concatenates the XML serializations of the children of node.
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::fragment_xml_serialization(node.cell(), require_well_formed, !outer) }
        .map_err(xml_serialization_exception)
}

/// Runs the fragment serializing algorithm steps for C++, with outer as fragment_serializing_algorithm_steps() takes
/// it: false if the steps threw, or else true, with the markup in `result`.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_fragment_serializing_algorithm_steps(
    node: &NodeCell,
    require_well_formed: bool,
    outer: bool,
    result: &mut usize,
) -> bool {
    match fragment_serializing_algorithm_steps(&node_of(node), require_well_formed, outer) {
        Ok(markup) => {
            *result = markup.into_raw();
            true
        }
        Err(_) => false,
    }
}

/// The exception that the XML serialization of a node throws.
#[cold]
#[inline(never)]
fn xml_serialization_exception(exception: XmlSerializationException) -> Exception {
    let message = match exception {
        XmlSerializationException::NotANodeOrAttribute => {
            return Exception::type_error("Can only serialize Nodes or Attributes.");
        }
        XmlSerializationException::ElementLocalNameContainsColon => "Element's local name contains a colon",
        XmlSerializationException::DuplicateAttribute => {
            "Element contains two attributes with identical namespaces and local names"
        }
        XmlSerializationException::XmlnsNamespaceDeclared => {
            "The XMLNS namespace cannot be used as an element's namespace"
        }
        XmlSerializationException::EmptyNamespacePrefixDeclaration => "Attribute's value is empty",
        XmlSerializationException::AttributeLocalNameContainsColon => "Attribute's local name contains a colon",
        XmlSerializationException::XmlnsAttributeWithoutNamespace => {
            "Attribute's local name is 'xmlns' and the attribute has no namespace"
        }
        XmlSerializationException::ElementPrefixIsXmlns => "Elements prefix is 'xmlns'",
        XmlSerializationException::DocumentWithoutDocumentElement => "Document has no document element",
        XmlSerializationException::CommentContainsDoubleHyphen => "Comment data contains two adjacent hyphens",
        XmlSerializationException::CommentEndsWithHyphen => "Comment data ends with a hyphen",
        XmlSerializationException::TextContainsInvalidCharacter => "Text contains characters not allowed in XML",
        XmlSerializationException::DoctypeSystemIdContainsBothQuotes => {
            "Document type system ID contains both a quotation mark and an apostrophe"
        }
        XmlSerializationException::ProcessingInstructionTargetContainsColon => {
            "Processing instruction target contains a colon"
        }
        XmlSerializationException::ProcessingInstructionTargetIsXml => {
            "Processing instruction target is equal to 'xml'"
        }
        XmlSerializationException::ProcessingInstructionDataContainsTerminator => {
            "Processing instruction data contains a terminator"
        }
        XmlSerializationException::CDATASectionDataContainsEndDelimiter => {
            "CDATA section data contains a CDATA section end delimiter"
        }
    };
    dom_exception("InvalidStateError", message)
}

/// The result of the HTML fragment serialization algorithm with node, serializableShadowRoots, and shadowRoots, which
/// the getHTML() method steps of Element and ShadowRoot return.
/// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
pub(crate) fn html_fragment_serialization(
    node: &DomNode,
    serializable_shadow_roots: bool,
    shadow_roots: &[CppInterface],
) -> Utf16String {
    // NB: The bindings checked that each is a ShadowRoot, and its wrapper keeps it alive.
    let shadow_roots: Vec<&NodeCell> = shadow_roots
        .iter()
        // SAFETY: The wrapper of a node wraps its live cell.
        .map(|shadow_root| unsafe { shadow_root.cell_ptr().cast::<NodeCell>().as_ref() })
        .collect();
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    unsafe { dom_bindings::html_fragment_serialization(node.cell(), serializable_shadow_roots, &shadow_roots, false) }
}
