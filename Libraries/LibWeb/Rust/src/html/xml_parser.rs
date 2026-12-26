/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The XML parser's tree construction, https://html.spec.whatwg.org/multipage/xhtml.html#xml-parser
//!
//! libxml_rust parses a whole document into a tape of rows in document order, which this walks to build the nodes of a
//! Document, resolving the namespaces of the names. C++ creates the elements, which can be custom elements, and runs
//! the steps of media and script elements.

use crate::dom::entry_node::EntryNode;
use core::ptr::NonNull;

use encoding_rs::UTF_8;
use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;
use libweb_html_tokenizer::entities::named_character_reference_code_points;
use libxml_rust::tape::kind;

use crate::dom::attributes::release_qualified_name;
use crate::dom::attributes::{reserve_attributes, set_an_attribute_value};
use crate::dom::character_data::replace_data;
use crate::dom::element_factory::ElementRegistry;
use crate::dom::element_factory::create_an_element;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DocumentLoadingFlag;
use crate::dom::node_core::DocumentReadyState;
use crate::dom::node_core::NodeType;
use crate::dom::node_objects;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::qualified_name::ValidationContext;
use crate::dom::qualified_name::validate_and_extract;
use crate::dom::queries::for_each_namespace_declaration_in_scope;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_contain_ascii;
use crate::dom::strings::units_equal_ascii;
use crate::dom::xml_serialization::serialize_an_attribute_value;
use crate::html::custom_element_reactions::pop_element_queue_and_invoke_reactions;
use crate::html::custom_element_reactions::push_element_queue;
use crate::html::custom_element_registry::look_up_a_custom_element_definition;
use crate::html::custom_element_registry::set_custom_element_registry;
use crate::html::custom_element_registry::set_keep_custom_element_registry_null;
use crate::html::link;
use crate::html::parser::set_document_source;
use crate::html::parser::utf16_view_from_ffi;
use crate::html::script;
use crate::html::script::with_parser_changing_children;
use crate::html::template::template_contents;
use crate::html::the_end;
use crate::html::the_end::release_service_worker_jobs;
use crate::html::the_end::run_the_end_without_an_html_parser;
use crate::html::the_end::update_the_current_document_readiness;
use crate::stage::MainThread;

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

/// https://html.spec.whatwg.org/multipage/xhtml.html#xml-scripting-support
/// NB: Laid out as C++'s XMLScriptingSupport.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum XmlScriptingSupport {
    Disabled,
    Enabled,
}

unsafe extern "C" {
    /// Sets up the C++ state of `element`, a media element that the parser just created.
    fn web_xml_parser_did_create_media_element(element: &NodeCell);
    /// Runs the steps for `element`, a media element that the parser pops off its stack of open elements.
    fn web_xml_parser_media_element_popped(element: &NodeCell);
    /// Spins the event loop until `document` has no style sheet that is blocking scripts and the "ready to be
    /// parser-executed" flag of `script`, a script element, is set. NB: Can run script.
    fn web_xml_parser_spin_the_event_loop_until_script_is_ready(document: &NodeCell, script: &NodeCell);
    /// https://html.spec.whatwg.org/multipage/webappapis.html#perform-a-microtask-checkpoint
    fn web_xml_parser_perform_a_microtask_checkpoint();
    fn web_html_parser_perform_a_microtask_checkpoint_if_the_javascript_execution_context_stack_is_empty();
}

/// The rows of a parsed document, and the strings they point into.
struct Rows<'a> {
    document: &'a libxml_rust::Document,
    source: &'a [u8],
}

impl<'a> Rows<'a> {
    fn kind(&self, row: usize) -> u8 {
        self.document.tape.kinds()[row] & kind::MASK
    }

    fn is(&self, row: usize, row_kind: u8) -> bool {
        row < self.document.tape.len() && self.kind(row) == row_kind
    }

    fn has_flag(&self, row: usize, flag: u8) -> bool {
        self.document.tape.kinds()[row] & flag != 0
    }

    fn str_at(&self, offset: u32, length: u32) -> &'a str {
        let bytes = self.document.storage(self.source).get(offset, length);
        // SAFETY: The parser has checked that every string of the tape is UTF-8.
        unsafe { core::str::from_utf8_unchecked(bytes) }
    }

    /// The string of a row whose operands are a string.
    fn string(&self, row: usize) -> &'a str {
        self.str_at(self.document.tape.a()[row], self.document.tape.b()[row])
    }

    /// The id of the name of a row whose first operand is a name.
    fn name_id(&self, row: usize) -> usize {
        self.document.tape.a()[row] as usize
    }

    fn name(&self, row: usize) -> &'a str {
        let name = &self.document.names.entries()[self.name_id(row)];
        self.str_at(name.offset, name.length)
    }
}

/// A namespace and the prefix that an element declares for it, none for the default namespace.
struct NamespaceDeclaration<'a> {
    namespace: ak::Utf16FlyString,
    prefix: Option<&'a str>,
}

struct NamespaceStackEntry<'a> {
    namespaces: Vec<NamespaceDeclaration<'a>>,
    depth: usize,
}

/// Validates and extracts `namespace` and `qualified_name` for an element, or none if that throws. Gives the parts of the
/// name, with a reference to them that passes to the caller.
/// https://dom.spec.whatwg.org/#validate-and-extract
fn validate_and_extract_element_name(
    main_thread: &mut MainThread<'_>,
    namespace: Option<&ak::Utf16FlyString>,
    qualified_name: &ak::Utf16FlyString,
) -> Option<NonNull<QualifiedNameImpl>> {
    // SAFETY: The strings are live for the call.
    let extracted = unsafe {
        validate_and_extract(
            main_thread,
            namespace.map_or(0, ak::Utf16FlyString::raw_identity),
            qualified_name.raw_identity(),
            ValidationContext::Element,
        )
    };
    if extracted.error != 0 {
        return None;
    }
    Some(extracted.name.expect("a name that validates has parts"))
}

// https://html.spec.whatwg.org/multipage/xhtml.html#templateTagXML
// When an XML parser would append a node to a template element, it must instead append it to the template
// element's template contents (a DocumentFragment node).
fn insertion_target(node: NodeRef) -> NodeRef {
    if node.class_id() == NodeClassId::HTMLTemplateElement {
        template_contents(node)
    } else {
        node
    }
}

struct XmlDocumentBuilder<'a> {
    document: NodeRef,
    scripting_enabled: bool,
    has_error: bool,
    namespace_stack: Vec<NamespaceStackEntry<'a>>,
    /// OPTIMIZATION: A document has few distinct names and uses each of them many times, so a name becomes an interned
    ///               string the first time a row uses it, and every later row takes another reference to it.
    names: Vec<Option<ak::Utf16FlyString>>,
    /// The registry the document element is created with, which the XML fragment parsing algorithm looks up from its
    /// target, rather than from the new document.
    context_registry: Option<ElementRegistry>,
}

impl<'a> XmlDocumentBuilder<'a> {
    fn name(&mut self, rows: &Rows<'a>, row: usize) -> ak::Utf16FlyString {
        self.names[rows.name_id(row)]
            .get_or_insert_with(|| ak::Utf16FlyString::from_utf8(rows.name(row)))
            .clone()
    }

    fn current_node(&self, open_elements: &RootedNodes<'_>) -> NodeRef {
        if open_elements.is_empty() {
            return self.document;
        }
        open_elements.last()
    }

    fn namespace_for_name(&self, name: &str) -> Option<ak::Utf16FlyString> {
        let mut prefix = None;
        if let Some(colon) = name.find(':') {
            if name[colon + 1..].contains(':') {
                return None;
            }
            if colon == 0 || colon == name.len() - 1 {
                return None;
            }
            prefix = Some(&name[..colon]);
        }

        // NB: The xml prefix is bound to the XML namespace by definition (Namespaces in XML 1.0 §3), whether or not
        //     anything declares it, and a declaration of it can only say the same.
        if prefix == Some("xml") {
            return Some(crate::namespace::XML.clone());
        }

        self.namespace_stack
            .iter()
            .rev()
            .flat_map(|entry| entry.namespaces.iter())
            .find(|declaration| declaration.prefix == prefix)
            .map(|declaration| declaration.namespace.clone())
    }

    fn set_doctype(&mut self, main_thread: &mut MainThread<'_>, rows: &Rows<'a>, row: usize) {
        let mut child = self.document.first_child();
        while let Some(node) = child {
            if node.node_type() == NodeType::DOCUMENT_TYPE_NODE {
                return;
            }
            child = node.next_sibling();
        }

        let id = |row: usize| {
            if rows.has_flag(row, kind::ABSENT) {
                return ak::Utf16String::from_utf8("");
            }
            ak::Utf16String::from_utf8(rows.string(row))
        };
        let document_type = node_objects::create_document_type(
            main_thread,
            self.document,
            ak::Utf16FlyString::from_utf8(rows.name(row)),
            id(row + 1),
            id(row + 2),
        );
        Self::append(main_thread, self.document, document_type);
    }

    /// Appends `node` to `parent`, which the parser inserts it into.
    fn append(main_thread: &mut MainThread<'_>, parent: NodeRef, node: NodeRef) {
        with_parser_changing_children(main_thread, parent, |main_thread| {
            let validity = pre_insert(main_thread, node, parent, None, &[node]);
            assert!(validity == PreInsertValidity::Valid, "the parser appends a valid child");
        });
    }

    fn element_start(
        &mut self,
        main_thread: &mut MainThread<'_>,
        open_elements: &mut RootedNodes<'_>,
        rows: &Rows<'a>,
        row: usize,
        attributes: &[(usize, &'a str)],
    ) {
        if self.has_error {
            return;
        }

        let mut namespaces: Vec<NamespaceDeclaration<'a>> = Vec::new();
        for &(attribute_row, value) in attributes {
            let name = rows.name(attribute_row);
            if name == "xmlns" || name.starts_with("xmlns:") {
                let prefix = name.find(':').map(|colon| &name[colon + 1..]);
                if namespaces.iter().any(|declaration| declaration.prefix == prefix) {
                    continue;
                }
                namespaces.push(NamespaceDeclaration {
                    namespace: ak::Utf16FlyString::from_utf8(value),
                    prefix,
                });
            }
        }

        if !namespaces.is_empty() {
            self.namespace_stack.push(NamespaceStackEntry { namespaces, depth: 1 });
        } else {
            self.namespace_stack
                .last_mut()
                .expect("the stack has its root entry")
                .depth += 1;
        }

        let name = self.name(rows, row);
        let namespace = self.namespace_for_name(rows.name(row));
        let Some(held_name) = validate_and_extract_element_name(main_thread, namespace.as_ref(), &name) else {
            self.has_error = true;
            return;
        };
        // SAFETY: The reference held keeps the parts alive until it is released below.
        let qualified_name = unsafe { held_name.as_ref() };
        let is_html = qualified_name
            .namespace()
            .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE));
        let local_name_has_hyphen = units_contain_ascii(qualified_name.local_name().units(), b'-');

        // INTEROP: The spec doesn't say how an XML parser creates a custom element. Other engines follow the steps of
        //          creating an element for a token in the HTML parser, which construct it synchronously after a microtask
        //          checkpoint. We do the same. There is no throw-on-dynamic-markup-insertion counter to increment, since
        //          document.open() and document.write() throw for an XML document anyway.
        //          https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token
        let is_value = attributes
            .iter()
            .find(|&&(attribute_row, _)| rows.name(attribute_row) == "is")
            .map(|&(_, value)| ak::Utf16FlyString::from_utf8(value));
        // NB: An element in the HTML namespace with a customelementregistry attribute gets a null custom element
        //     registry, and keeps it null, as in creating an element for a token.
        //     https://html.spec.whatwg.org/multipage/custom-elements.html#attr-customelementregistry
        let keep_registry_null = is_html
            && attributes
                .iter()
                .any(|&(attribute_row, _)| rows.name(attribute_row) == "customelementregistry");
        // NB: The context element of the XML fragment parsing algorithm only holds the fragment, and is discarded. So it
        //     is created without a registry, which looks up no definition that would upgrade it, and only takes the
        //     registry that the elements inside it look up once it is inserted.
        let context_registry = self.context_registry.filter(|_| open_elements.is_empty());
        let registry = match keep_registry_null || context_registry.is_some() {
            true => ElementRegistry::Other(None),
            false => ElementRegistry::look_up(self.document, self.current_node(open_elements)),
        };
        // NB: XML scripting support is disabled for the XML fragment parsing algorithm, among others.
        // OPTIMIZATION: Only an element in the HTML namespace with an is value or a local name that is a valid custom
        //               element name, which contains a hyphen, can have a definition.
        let may_have_definition = self.scripting_enabled && is_html && (is_value.is_some() || local_name_has_hyphen);
        let definition_registry = may_have_definition.then(|| registry.registry(self.document)).flatten();
        let will_execute_script =
            look_up_a_custom_element_definition(definition_registry, qualified_name, is_value.as_ref()).is_some();
        // NB: Script that runs at the microtask checkpoint below may change which registry the current node looks up,
        //     for example by adopting it into another document, and then nothing else may keep this registry alive.
        // SAFETY: The registry is a live cell of the heap of the main thread, and the root is dropped before this
        //         returns.
        let _registry_root =
            definition_registry.map(|registry| unsafe { libgc_api::ForeignCellRoot::new(registry.cell()) });
        let queue = will_execute_script.then(|| {
            // SAFETY: This is called on the main thread.
            unsafe {
                web_html_parser_perform_a_microtask_checkpoint_if_the_javascript_execution_context_stack_is_empty();
            }
            push_element_queue(main_thread)
        });

        let has_disabled_attribute = attributes
            .iter()
            .any(|&(attribute_row, _)| rows.name(attribute_row) == "disabled");
        let element = create_an_element(
            main_thread,
            self.document,
            qualified_name,
            is_value.as_ref(),
            will_execute_script,
            registry,
        );
        release_qualified_name(main_thread, held_name);
        if keep_registry_null {
            set_keep_custom_element_registry_null(main_thread, element, true);
        }

        let class_id = element.class_id();

        // When an XML parser with XML scripting support enabled creates a script element,
        // it must have its parser document set and its "force async" flag must be unset.
        // FIXME: If the parser was created as part of the XML fragment parsing algorithm, then the element must be
        //        marked as "already started" also.
        // AD-HOC: SVG script elements are processed like HTML script elements, since SVG defines them as equivalent.
        if script::is_script_element_class(class_id) && self.scripting_enabled {
            script::set_parser_document(main_thread, element, self.document, true);
            script::set_force_async(main_thread, element, false);
        }

        // AD-HOC: Let link elements know which document they were originally parsed for.
        //         This is used for the script-blocking and render-blocking logic.
        if class_id == NodeClassId::HTMLLinkElement {
            link::set_parser_document(element, self.document, !has_disabled_attribute);
        }

        if class_id.is_a(NodeClassId::HTMLMediaElement) {
            // SAFETY: The element is live.
            unsafe { web_xml_parser_did_create_media_element(element.cell()) };
        }
        self.insert_element(main_thread, open_elements, rows, element, attributes);
        // NB: It only takes its registry once it is inserted, since becoming connected with one would upgrade it.
        if !keep_registry_null && let Some(context_registry) = context_registry {
            set_custom_element_registry(main_thread, element, context_registry.registry(self.document));
        }

        // NB: The reactions of the element run once it is inserted and has its attributes.
        if let Some(queue) = queue {
            // NB: This can run script.
            pop_element_queue_and_invoke_reactions(main_thread, queue);
        }
    }

    fn insert_element(
        &mut self,
        main_thread: &mut MainThread<'_>,
        open_elements: &mut RootedNodes<'_>,
        rows: &Rows<'a>,
        element: NodeRef,
        attributes: &[(usize, &'a str)],
    ) {
        self.append_node(main_thread, open_elements, element);

        reserve_attributes(element, attributes.len());
        let xmlns_namespace = crate::namespace::XMLNS.clone();
        for &(attribute_row, value) in attributes {
            let name_string = rows.name(attribute_row);
            let name = self.name(rows, attribute_row);
            let value = ak::Utf16String::from_utf8(value);
            let namespace = if name_string == "xmlns" || name_string.starts_with("xmlns:") {
                // The prefix xmlns is used only to declare namespace bindings and is by definition bound to the
                // namespace name http://www.w3.org/2000/xmlns/.
                (name_string != "xmlns:" && name_string != "xmlns:xmlns").then(|| xmlns_namespace.clone())
            } else if name_string.contains(':') {
                self.namespace_for_name(name_string)
            } else {
                set_an_attribute_value(main_thread, element, BorrowedString::of(&name), value, None, None);
                continue;
            };
            let Some(extracted) = namespace
                .as_ref()
                .and_then(|namespace| validate_and_extract_element_name(main_thread, Some(namespace), &name))
            else {
                self.has_error = true;
                continue;
            };
            // SAFETY: The reference held keeps the parts alive until it is released below.
            let parts = unsafe { extracted.as_ref() };
            let local_name = BorrowedString::of(parts.local_name());
            let prefix = parts.prefix().map(BorrowedString::of);
            let namespace = parts.namespace().map(BorrowedString::of);
            set_an_attribute_value(main_thread, element, local_name, value, prefix, namespace);
            release_qualified_name(main_thread, extracted);
        }

        open_elements.push(element);
    }

    fn element_end(&mut self, main_thread: &mut MainThread<'_>, open_elements: &mut RootedNodes<'_>) {
        if self.has_error {
            return;
        }

        let entry = self.namespace_stack.last_mut().expect("the stack has its root entry");
        entry.depth -= 1;
        if entry.depth == 0 {
            self.namespace_stack.pop();
        }

        let element = open_elements.last();
        self.element_popped(main_thread, element);
        open_elements.truncate(open_elements.len() - 1);
    }

    fn was_aborted(&self) -> bool {
        self.document
            .document_core()
            .has_loading_flag(DocumentLoadingFlag::ActiveParserWasAborted)
    }

    fn element_popped(&self, main_thread: &mut MainThread<'_>, element: NodeRef) {
        // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
        // When a media element is popped off the stack of open elements of an HTML parser or XML parser, the user agent
        // must honor user preferences for automatic text track selection, populate the list of pending text tracks, and
        // set the element's blocked-on-parser flag to false.
        if element.class_id().is_a(NodeClassId::HTMLMediaElement) {
            // SAFETY: The element is live.
            unsafe { web_xml_parser_media_element_popped(element.cell()) };
        }

        // When an XML parser with XML scripting support enabled creates a script element, [...]
        // When the element's end tag is subsequently parsed,
        if !script::is_script_element_class(element.class_id()) || !self.scripting_enabled {
            return;
        }

        // the user agent must perform a microtask checkpoint,
        // SAFETY: The parser runs on the main thread.
        unsafe { web_xml_parser_perform_a_microtask_checkpoint() };
        if self.was_aborted() {
            return;
        }

        // and then prepare the script element.
        // AD-HOC: Set the script text value for Trusted Types as the HTML parser does, matching other engines.
        script::set_script_text_from_parser(main_thread, element);
        script::prepare_script(main_thread, element);
        if self.was_aborted() {
            return;
        }

        // If this causes there to be a pending parsing-blocking script, then the user agent must run the following
        // steps:
        let Some(pending_parsing_blocking_script) = script::pending_parsing_blocking_script(self.document) else {
            return;
        };

        // 1. Block this instance of the XML parser, such that the event loop will not run tasks that invoke it.
        // NOTE: Noop.

        // 2. Spin the event loop until the parser's Document has no style sheet that is blocking scripts and the
        //    pending parsing-blocking script's "ready to be parser-executed" flag is set.
        if script::has_a_style_sheet_that_is_blocking_scripts(self.document)
            || !script::is_ready_to_be_parser_executed(main_thread, pending_parsing_blocking_script)
        {
            // SAFETY: The nodes are live.
            unsafe {
                web_xml_parser_spin_the_event_loop_until_script_is_ready(
                    self.document.cell(),
                    pending_parsing_blocking_script.cell(),
                );
            }
        }

        // 3. Unblock this instance of the XML parser, such that tasks that invoke it can again be run.
        // NOTE: Noop.

        if self.was_aborted() {
            return;
        }

        // 4. Execute the script element given by the pending parsing-blocking script.
        script::execute_script(main_thread, pending_parsing_blocking_script);

        // 5. Set the pending parsing-blocking script to null.
        script::set_pending_parsing_blocking_script(main_thread, self.document, None);
    }

    fn text(&mut self, main_thread: &mut MainThread<'_>, open_elements: &RootedNodes<'_>, data: &str) {
        if self.has_error {
            return;
        }
        let parent = insertion_target(self.current_node(open_elements));
        // NB: The parser gives no text outside the document element, which a Document would not take.
        if parent == self.document {
            return;
        }
        let data = ak::Utf16String::from_utf8(data);
        with_parser_changing_children(main_thread, parent, |main_thread| {
            if let Some(last) = parent
                .last_child()
                .filter(|child| child.node_type() == NodeType::TEXT_NODE)
            {
                let length = last.read(main_thread).data().units().len();
                replace_data(main_thread, last, length, 0, data.as_units(), None);
            } else if !data.is_empty() {
                let text = node_objects::create_text(main_thread, self.document, data);
                let validity = pre_insert(main_thread, text, parent, None, &[text]);
                assert!(validity == PreInsertValidity::Valid, "the parser appends a valid child");
            }
        });
    }

    fn append_node(&mut self, main_thread: &mut MainThread<'_>, open_elements: &RootedNodes<'_>, node: NodeRef) {
        Self::append(main_thread, insertion_target(self.current_node(open_elements)), node);
    }

    fn pop_open_elements(&self, open_elements: &mut RootedNodes<'_>) {
        // When an XML parser reaches the end of its input, it must stop parsing, following the same rules as the HTML
        // parser.
        // NB: Stopping parsing pops every element off the stack of open elements, which includes the ones that a fatal
        //     error left open.
        while !open_elements.is_empty() {
            let element = open_elements.last();
            open_elements.truncate(open_elements.len() - 1);
            // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
            // When a media element is popped off the stack of open elements of an HTML parser or XML parser, the user
            // agent must honor user preferences for automatic text track selection, populate the list of pending text
            // tracks, and set the element's blocked-on-parser flag to false.
            if element.class_id().is_a(NodeClassId::HTMLMediaElement) {
                // SAFETY: The element is live.
                unsafe { web_xml_parser_media_element_popped(element.cell()) };
            }
        }
    }
}

pub(super) fn abort_parser(document: &NodeCell) {
    the_end::abort(document);
    update_the_current_document_readiness(document, DocumentReadyState::Interactive);
    update_the_current_document_readiness(document, DocumentReadyState::Complete);
    release_service_worker_jobs(document);
}

/// Resolves the name of an HTML character entity as libxml_rust asks for it.
fn resolve_html_entity(name: &[u8], out: &mut Vec<u8>) -> bool {
    let Some((first, second)) = named_character_reference_code_points(name) else {
        return false;
    };
    let mut buffer = [0u8; 4];
    for code_point in [first, second] {
        if code_point == 0 {
            continue;
        }
        let Some(character) = char::from_u32(code_point) else {
            return false;
        };
        out.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
    }
    true
}

/// What parsing a document with an XML parser answers when it fails.
enum XmlParseFailure {
    /// The message of the first XML well-formedness or namespace well-formedness error the parser found.
    ParseError(String),
    /// The document is not namespace-well-formed, as building its tree found.
    NotNamespaceWellFormed,
}

/// Parses `source`, which is UTF-8, into `document` with an XML parser.
fn parse_xml_document(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    source: &[u8],
    scripting_support: XmlScriptingSupport,
    preserve_comments: bool,
    context_registry: Option<ElementRegistry>,
) -> Result<(), XmlParseFailure> {
    let parsed = libxml_rust::parse(
        source,
        libxml_rust::Options {
            preserve_comments,
            preserve_cdata: true,
            resolve_html_entity: Some(&resolve_html_entity),
        },
    );
    let rows = Rows {
        document: &parsed,
        source,
    };
    let mut builder = XmlDocumentBuilder {
        document,
        scripting_enabled: scripting_support == XmlScriptingSupport::Enabled,
        has_error: false,
        namespace_stack: vec![NamespaceStackEntry {
            namespaces: Vec::new(),
            depth: 1,
        }],
        names: vec![None; parsed.names.len()],
        context_registry,
    };

    document
        .document_core()
        .set_loading_flag(DocumentLoadingFlag::XmlParserActive, true);

    // SAFETY: The list roots the open elements for as long as the walk lasts.
    unsafe {
        with_rooted_node_list(|open_elements| {
            let mut attributes = Vec::new();
            let row_count = parsed.tape.len();
            let mut row = 0;
            while row < row_count {
                match rows.kind(row) {
                    kind::START => {
                        attributes.clear();
                        let start = row;
                        while rows.is(row + 1, kind::ATTR) {
                            let attribute = row + 1;
                            // INTEROP: Chromium and WebKit omit declarations of the predeclared xml prefix from the DOM.
                            if !rows.has_flag(attribute, kind::NAMESPACE_DECLARATION)
                                || rows.name(attribute) != "xmlns:xml"
                            {
                                attributes.push((attribute, rows.string(row + 2)));
                            }
                            row += 2;
                        }
                        builder.element_start(main_thread, open_elements, &rows, start, &attributes);
                    }
                    kind::END => builder.element_end(main_thread, open_elements),
                    kind::TEXT => {
                        // OPTIMIZATION: Text with references in it is a row for each piece, which the Text node takes
                        //               at once.
                        if rows.is(row + 1, kind::TEXT) {
                            let mut text = String::from(rows.string(row));
                            while rows.is(row + 1, kind::TEXT) {
                                row += 1;
                                text.push_str(rows.string(row));
                            }
                            builder.text(main_thread, open_elements, &text);
                        } else {
                            builder.text(main_thread, open_elements, rows.string(row));
                        }
                    }
                    kind::CDATA | kind::COMMENT if builder.has_error => {}
                    kind::CDATA => {
                        let data = ak::Utf16String::from_utf8(rows.string(row));
                        let node = node_objects::create_cdata_section(main_thread, document, data);
                        builder.append_node(main_thread, open_elements, node);
                    }
                    kind::COMMENT => {
                        let data = ak::Utf16String::from_utf8(rows.string(row));
                        let node = node_objects::create_comment(main_thread, document, data);
                        builder.append_node(main_thread, open_elements, node);
                    }
                    kind::PI => {
                        if !builder.has_error {
                            let target = builder.name(&rows, row);
                            let data = ak::Utf16String::from_utf8(rows.string(row + 1));
                            let node = node_objects::create_processing_instruction(main_thread, document, data, target);
                            builder.append_node(main_thread, open_elements, node);
                        }
                        row += 1;
                    }
                    kind::DOCTYPE => {
                        builder.set_doctype(main_thread, &rows, row);
                        row += 2;
                    }
                    _ => unreachable!("attribute and value rows follow the row they belong to"),
                }
                if builder.was_aborted() {
                    break;
                }
                row += 1;
            }
            builder.pop_open_elements(open_elements);
        });
    }

    if builder.was_aborted() {
        return Ok(());
    }
    run_the_end_without_an_html_parser(document.cell());

    if let Some(error) = parsed.errors.first() {
        return Err(XmlParseFailure::ParseError(format!(
            "{} at line: {}, col: {} (offset {})",
            error.message, error.line, error.column, error.offset
        )));
    }
    if builder.has_error {
        return Err(XmlParseFailure::NotNamespaceWellFormed);
    }
    Ok(())
}

/// Parses `source`, which is UTF-8, into `document` with an XML parser, and records it as the source of the document.
/// On failure, returns a description of the error.
pub(crate) fn parse_document(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    source: &[u8],
    scripting_support: XmlScriptingSupport,
    preserve_comments: bool,
) -> Result<(), String> {
    update_the_current_document_readiness(document.cell(), DocumentReadyState::Loading);
    let (recorded_source, _) = UTF_8.decode_with_bom_removal(source);
    set_document_source(document, &ak::Utf16String::from_utf8(&recorded_source));

    parse_xml_document(
        main_thread,
        document,
        source,
        scripting_support,
        preserve_comments,
        None,
    )
    .map_err(|failure| match failure {
        XmlParseFailure::ParseError(message) => message,
        XmlParseFailure::NotNamespaceWellFormed => String::from("not namespace-well-formed"),
    })
}

/// Parses the `source` that C++ lends, which is UTF-8, into `document` with an XML parser, keeping comments if
/// `preserve_comments` says so. On failure, returns false and passes C++ a reference to a description of the error in
/// `error`.
///
/// # Safety
///
/// `document` must be a live document and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_xml_parse_document(
    document: EntryNode<'_>,
    source: ak::Span<'_, u8>,
    scripting_support: XmlScriptingSupport,
    preserve_comments: bool,
    error: &mut usize,
) -> bool {
    let (mut main_thread, document) = document.enter();
    match parse_document(
        &mut main_thread,
        document,
        source.as_slice(),
        scripting_support,
        preserve_comments,
    ) {
        Ok(()) => true,
        Err(message) => {
            *error = ak::Utf16String::from_utf8(&message).into_raw();
            false
        }
    }
}

/// Appends the code units `units` to `feed` as UTF-8.
/// NB: An unmatched surrogate is not an XML character, so a feed that would hold one is not well-formed, and step 7
///     of the XML fragment parsing algorithm throws. It has no UTF-8 form for the feed, so this fails instead.
fn push_units(feed: &mut String, units: ak::Utf16StringUnits<'_>) -> Result<(), String> {
    match units {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => {
            feed.extend(units.iter().map(|&unit| char::from(unit)));
        }
        ak::Utf16StringUnits::Utf16(units) => {
            for c in char::decode_utf16(units.iter().copied()) {
                feed.push(c.map_err(|_| String::from("Input contains an unmatched surrogate"))?);
            }
        }
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-fragments
/// NB: Steps 3 to 12, given its `target`, the context element `context` and the new Document `document` of the parser.
///     On failure, returns none and the message of the "SyntaxError" DOMException to throw.
fn parse_xml_fragment(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    context: NodeRef,
    document: NodeRef,
    input: ak::Utf16View<'_>,
) -> Result<NodeRef, String> {
    // 3. Create a new XML parser.
    // NB: The feed is what the parser parses below.
    let mut qualified_name = String::new();
    let name = context
        .element_core()
        .expect("the context is an element")
        .qualified_name()
        .parts();
    if let Some(prefix) = name.prefix().filter(|prefix| !prefix.is_empty()) {
        push_units(&mut qualified_name, prefix.units())?;
        qualified_name.push(':');
    }
    push_units(&mut qualified_name, name.local_name().units())?;

    // 4. Feed the parser just created the string corresponding to the start tag of context, declaring all the
    //    namespace prefixes that are in scope on that element in the DOM, as well as declaring the default namespace
    //    (if any) that is in scope on that element in the DOM.
    //    A namespace prefix is in scope if the DOM lookupNamespaceURI() method on the element would return a non-null
    //    value for that prefix.
    //    The default namespace is the namespace for which the DOM isDefaultNamespace() method on the element would
    //    return true.
    let mut feed = format!("<{qualified_name}");
    let mut declarations = Ok(());
    let mut serialized_namespace = Vec::new();
    for_each_namespace_declaration_in_scope(context, |prefix, namespace| {
        feed.push_str(" xmlns");
        if let Some(prefix) = prefix {
            feed.push(':');
            if declarations.is_ok() {
                declarations = push_units(&mut feed, prefix);
            }
        }
        feed.push_str("=\"");
        if declarations.is_ok() {
            serialized_namespace.clear();
            serialize_an_attribute_value(&mut serialized_namespace, namespace);
            declarations = push_units(&mut feed, ak::Utf16StringUnits::Utf16(&serialized_namespace));
        }
        feed.push('"');
    });
    declarations?;
    feed.push('>');

    // 5. Feed the parser just created the string input.
    match input {
        ak::Utf16View::Latin1(units) => push_units(&mut feed, ak::Utf16StringUnits::Latin1(units))?,
        ak::Utf16View::Utf16(units) => push_units(&mut feed, ak::Utf16StringUnits::Utf16(units))?,
    }

    // 6. Feed the parser just created the string corresponding to the end tag of context.
    feed.push_str("</");
    feed.push_str(&qualified_name);
    feed.push('>');

    // 7. If there is an XML well-formedness or XML namespace well-formedness error, then throw a "SyntaxError"
    //    DOMException.
    let result = parse_xml_document(
        main_thread,
        document,
        feed.as_bytes(),
        XmlScriptingSupport::Disabled,
        true,
        // INTEROP: The spec doesn't say which custom element registry the elements an XML fragment parser creates get.
        //          Like the root of the HTML fragment parser, its context element takes the one looked up from the
        //          target, which the elements inside it then look up from it, as in other engines.
        Some(ElementRegistry::look_up(document, target)),
    );

    // NB: The context element stays behind in the new document, which a scoped registry may still upgrade the elements
    //     of once it defines the name of the context element. So once parsing is over, whatever the outcome, the
    //     context element drops the registry it lent the elements inside it.
    let mut child = document.first_child();
    while let Some(node) = child {
        if node.is_element() {
            set_custom_element_registry(main_thread, node, None);
            break;
        }
        child = node.next_sibling();
    }

    match result {
        Ok(()) => {}
        Err(XmlParseFailure::ParseError(message)) => return Err(message),
        Err(XmlParseFailure::NotNamespaceWellFormed) => {
            return Err(String::from("Document is not namespace-well-formed"));
        }
    }

    let mut child = document.first_child();
    let document_element = loop {
        let node = child.expect("a document that parsed has a document element");
        if node.is_element() {
            break node;
        }
        child = node.next_sibling();
    };

    // 8. If the document element of the resulting Document has any sibling nodes, then throw a "SyntaxError"
    //    DOMException.
    if document_element.previous_sibling().is_some() || document_element.next_sibling().is_some() {
        return Err(String::from("Document element has sibling nodes"));
    }

    // 9. Let newChildren be the resulting Document node's document element's children, in tree order.
    // INTEROP: When the wrapper is a template, browsers take the parsed children from its template contents.
    let parent = insertion_target(document_element);

    // 10. Let fragment be a new DocumentFragment whose node document is context's node document.
    let fragment = node_objects::create_document_fragment(main_thread, context.document());

    // 11. For each node of newChildren, in tree order: append node to fragment.
    // NB: Appending a child moves it out of its parent, which takes the next one first.
    while let Some(child) = parent.first_child() {
        XmlDocumentBuilder::append(main_thread, fragment, child);
    }

    // 12. Return fragment.
    Ok(fragment)
}

/// Runs steps 3 to 12 of the XML fragment parsing algorithm, given its `target`, the context element `context`, the new
/// XML Document `document` for the parser, and the `input` that C++ lends. On failure, returns null and passes C++ a
/// reference to the message of the "SyntaxError" DOMException to throw in `error`.
/// https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-fragments
///
/// # Safety
///
/// The nodes must be live, the input live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_xml_parse_fragment(
    target: EntryNode<'_>,
    context: &NodeCell,
    document: &NodeCell,
    input: RustFfiHtmlUtf16View,
    error: &mut usize,
) -> Option<NonNull<NodeCell>> {
    let (mut main_thread, target) = target.enter();
    // SAFETY: The nodes are live, and C++ lends the input for the call.
    let (target, context, document, input) = unsafe {
        (
            target,
            NodeRef::from_cell(context, &main_thread),
            NodeRef::from_cell(document, &main_thread),
            utf16_view_from_ffi(input),
        )
    };
    match parse_xml_fragment(&mut main_thread, target, context, document, input) {
        Ok(fragment) => Some(NonNull::from(fragment.cell())),
        Err(message) => {
            *error = ak::Utf16String::from_utf8(&message).into_raw();
            None
        }
    }
}
