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

use core::ffi::c_void;
use core::ptr::NonNull;

use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;
use libweb_html_tokenizer::entities::named_character_reference_code_points;
use libxml_rust::tape::kind;

use crate::dom::attributes::release_qualified_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::character_data::replace_data;
use crate::dom::insert::insert;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_objects;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::qualified_name::ValidationContext;
use crate::dom::qualified_name::XML_NAMESPACE;
use crate::dom::qualified_name::XMLNS_NAMESPACE;
use crate::dom::qualified_name::validate_and_extract;
use crate::dom::queries::for_each_namespace_declaration_in_scope;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::units_contain_ascii;
use crate::dom::strings::units_equal_ascii;
use crate::html::parser::utf16_view_from_ffi;
use crate::html::parser::with_parser_changing_children;
use crate::html::template::template_contents;
use crate::html::the_end::run_the_end_without_an_html_parser;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

/// https://html.spec.whatwg.org/multipage/xhtml.html#xml-scripting-support
/// NB: Laid out as C++'s XMLScriptingSupport.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code, reason = "C++ passes them")]
pub enum XmlScriptingSupport {
    Disabled,
    Enabled,
}

unsafe extern "C" {
    /// Creates an element given `document`, the local name, namespace, prefix and is value whose raw words are given,
    /// 0 for null, `will_execute_script`, and the custom element registry looked up given `intended_parent` if it is
    /// not null, and `registry` (an HTML::CustomElementRegistry or null) if it is, and sets it up as an XML parser
    /// with XML scripting support enabled if `scripting_enabled` does. Null if that throws. Where `keep_registry_null`,
    /// the registry is null, and the element's keep custom element registry null is set.
    #[allow(clippy::too_many_arguments, reason = "the steps take all of them")]
    fn web_xml_parser_create_element(
        document: &NodeCell,
        intended_parent: Option<&NodeCell>,
        registry: *mut c_void,
        local_name: usize,
        namespace_: usize,
        prefix: usize,
        is: usize,
        will_execute_script: bool,
        scripting_enabled: bool,
        has_disabled_attribute: bool,
        keep_registry_null: bool,
    ) -> Option<NonNull<NodeCell>>;
    /// Runs the steps for a media element or a script element that the parser pops off its stack of open elements,
    /// those of a script element only if `scripting_enabled`. NB: Can run script.
    fn web_xml_parser_element_popped(element: &NodeCell, document: &NodeCell, scripting_enabled: bool);
    /// Sets `registry` to the HTML::CustomElementRegistry that it looked up, or null.
    fn web_html_parser_has_custom_element_definition(
        intended_parent: &NodeCell,
        local_name: usize,
        is: usize,
        registry: &mut *mut c_void,
    ) -> bool;
    fn web_html_parser_perform_a_microtask_checkpoint_if_the_javascript_execution_context_stack_is_empty();
    fn web_bindings_push_element_queue() -> *mut c_void;
    fn web_bindings_pop_element_queue_and_invoke_reactions(reactions_stack: *mut c_void);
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

/// The parts of a qualified name that validating and extracting gave, which the builder holds a reference to.
struct ExtractedParts<'m, 't> {
    main_thread: &'m mut MainThread<'t>,
    parts: NonNull<QualifiedNameImpl>,
}

impl ExtractedParts<'_, '_> {
    fn parts(&self) -> &QualifiedNameImpl {
        // SAFETY: The reference held keeps the parts alive.
        unsafe { self.parts.as_ref() }
    }

    fn raw_parts(&self) -> (usize, usize, usize) {
        let parts = self.parts();
        (
            parts.local_name().raw_identity(),
            parts.prefix().map_or(0, |prefix| prefix.raw_identity()),
            parts.namespace().map_or(0, |namespace| namespace.raw_identity()),
        )
    }
}

impl Drop for ExtractedParts<'_, '_> {
    fn drop(&mut self) {
        release_qualified_name(self.main_thread, self.parts);
    }
}

/// Validates and extracts `namespace` and `qualified_name` for an element, or none if that throws.
/// https://dom.spec.whatwg.org/#validate-and-extract
fn validate_and_extract_element_name<'m, 't>(
    main_thread: &'m mut MainThread<'t>,
    namespace: Option<&ak::Utf16FlyString>,
    qualified_name: &ak::Utf16FlyString,
) -> Option<ExtractedParts<'m, 't>> {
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
    Some(ExtractedParts {
        main_thread,
        parts: extracted.name.expect("a name that validates has parts"),
    })
}

struct XmlDocumentBuilder<'a> {
    document: NodeRef,
    scripting_enabled: bool,
    has_error: bool,
    namespace_stack: Vec<NamespaceStackEntry<'a>>,
    /// OPTIMIZATION: A document has few distinct names and uses each of them many times, so a name becomes an interned
    ///               string the first time a row uses it, and every later row takes another reference to it.
    names: Vec<Option<ak::Utf16FlyString>>,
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
            return Some(ak::Utf16FlyString::from_utf8(XML_NAMESPACE));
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
        let first_child = self.document.first_child();
        insert(
            main_thread,
            document_type,
            &[document_type],
            self.document,
            first_child,
            false,
        );
    }

    /// Appends `node` to `parent`, which the parser inserts it into.
    fn append(main_thread: &mut MainThread<'_>, parent: NodeRef, node: NodeRef) {
        with_parser_changing_children(parent, || {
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
        let Some(qualified_name) = validate_and_extract_element_name(main_thread, namespace.as_ref(), &name) else {
            self.has_error = true;
            return;
        };
        let (local_name, prefix, namespace) = qualified_name.raw_parts();
        let is_html = qualified_name
            .parts()
            .namespace()
            .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE));
        let local_name_has_hyphen = units_contain_ascii(qualified_name.parts().local_name().units(), b'-');

        // INTEROP: The spec doesn't say how an XML parser creates a custom element. Other engines follow the steps of
        //          creating an element for a token in the HTML parser, which construct it synchronously after a microtask
        //          checkpoint. We do the same. There is no throw-on-dynamic-markup-insertion counter to increment, since
        //          document.open() and document.write() throw for an XML document anyway.
        //          https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token
        let is_value = attributes
            .iter()
            .find(|&&(attribute_row, _)| rows.name(attribute_row) == "is")
            .map(|&(_, value)| ak::Utf16FlyString::from_utf8(value));
        let is = is_value.as_ref().map_or(0, ak::Utf16FlyString::raw_identity);
        // NB: An element in the HTML namespace with a customelementregistry attribute gets a null custom element
        //     registry, and keeps it null, as in creating an element for a token.
        //     https://html.spec.whatwg.org/multipage/custom-elements.html#attr-customelementregistry
        let keep_registry_null = is_html
            && attributes
                .iter()
                .any(|&(attribute_row, _)| rows.name(attribute_row) == "customelementregistry");
        let intended_parent = self.current_node(open_elements);
        // NB: XML scripting support is disabled for the XML fragment parsing algorithm, among others.
        // OPTIMIZATION: Only an element in the HTML namespace with an is value or a local name that is a valid custom
        //               element name, which contains a hyphen, can have a definition.
        let may_have_definition =
            self.scripting_enabled && is_html && !keep_registry_null && (is != 0 || local_name_has_hyphen);
        let mut registry: *mut c_void = core::ptr::null_mut();
        let will_execute_script = may_have_definition
            // SAFETY: The node and the strings are live.
            && unsafe {
                web_html_parser_has_custom_element_definition(intended_parent.cell(), local_name, is, &mut registry)
            };
        // NB: Script that runs at the microtask checkpoint below may change which registry intended_parent looks up,
        //     for example by adopting it into another document, and then nothing else may keep this registry alive.
        // SAFETY: C++ gives a live cell of the heap of the main thread, and the root is dropped before this returns.
        let registry_root = NonNull::new(registry).map(|registry| unsafe { libgc_api::ForeignCellRoot::new(registry) });
        let reactions_stack = will_execute_script.then(|| {
            // SAFETY: This is called on the main thread.
            unsafe {
                web_html_parser_perform_a_microtask_checkpoint_if_the_javascript_execution_context_stack_is_empty();
                web_bindings_push_element_queue()
            }
        });

        let has_disabled_attribute = attributes
            .iter()
            .any(|&(attribute_row, _)| rows.name(attribute_row) == "disabled");
        // SAFETY: The nodes and the strings are live.
        let element = unsafe {
            web_xml_parser_create_element(
                self.document.cell(),
                (!may_have_definition).then(|| intended_parent.cell()),
                registry_root
                    .as_ref()
                    .map_or(core::ptr::null_mut(), |root| root.cell().as_ptr()),
                local_name,
                namespace,
                prefix,
                is,
                will_execute_script,
                self.scripting_enabled,
                has_disabled_attribute,
                keep_registry_null,
            )
        };
        drop(qualified_name);

        if let Some(element) = element {
            // SAFETY: C++ gives a live element.
            let element = unsafe { NodeRef::from_cell(element.as_ref(), main_thread) };
            self.insert_element(main_thread, open_elements, rows, element, attributes);
        } else {
            self.has_error = true;
        }

        // NB: The reactions of the element run once it is inserted and has its attributes.
        if let Some(reactions_stack) = reactions_stack {
            // SAFETY: The stack is the one the queue was pushed onto. NB: This can run script.
            unsafe { web_bindings_pop_element_queue_and_invoke_reactions(reactions_stack) };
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
        let current_node = self.current_node(open_elements);
        // When an XML parser would append a node to a template element, it must instead append it to the template
        // element's template contents (a DocumentFragment node).
        let parent = if current_node.class_id() == NodeClassId::HTMLTemplateElement {
            template_contents(current_node)
        } else {
            current_node
        };
        with_parser_changing_children(current_node, || {
            let validity = pre_insert(main_thread, element, parent, None, &[element]);
            assert!(validity == PreInsertValidity::Valid, "the parser appends a valid child");
        });

        let xmlns_namespace = ak::Utf16FlyString::from_utf8(XMLNS_NAMESPACE);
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
                set_an_attribute_value(main_thread, element, name.raw_identity(), value, 0, 0);
                continue;
            };
            let Some(extracted) = namespace
                .as_ref()
                .and_then(|namespace| validate_and_extract_element_name(main_thread, Some(namespace), &name))
            else {
                self.has_error = true;
                continue;
            };
            let (local_name, prefix, namespace) = extracted.raw_parts();
            set_an_attribute_value(extracted.main_thread, element, local_name, value, prefix, namespace);
        }

        open_elements.push(element);
    }

    fn element_end(&mut self, open_elements: &mut RootedNodes<'_>) {
        if self.has_error {
            return;
        }

        let entry = self.namespace_stack.last_mut().expect("the stack has its root entry");
        entry.depth -= 1;
        if entry.depth == 0 {
            self.namespace_stack.pop();
        }

        let element = open_elements.last();
        self.element_popped(element, self.scripting_enabled);
        open_elements.truncate(open_elements.len() - 1);
    }

    fn element_popped(&self, element: NodeRef, scripting_enabled: bool) {
        let class_id = element.class_id();
        if class_id.is_a(NodeClassId::HTMLMediaElement)
            || class_id == NodeClassId::HTMLScriptElement
            || class_id == NodeClassId::SVGScriptElement
        {
            // SAFETY: The nodes are live.
            unsafe { web_xml_parser_element_popped(element.cell(), self.document.cell(), scripting_enabled) };
        }
    }

    fn text(&mut self, main_thread: &mut MainThread<'_>, open_elements: &RootedNodes<'_>, data: &str) {
        if self.has_error {
            return;
        }
        let parent = self.current_node(open_elements);
        // NB: The parser gives no text outside the document element, which a Document would not take.
        if parent == self.document {
            return;
        }
        let data = ak::Utf16String::from_utf8(data);
        with_parser_changing_children(parent, || {
            if let Some(last) = parent
                .last_child()
                .filter(|child| child.class_id().is_a(NodeClassId::Text))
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
        Self::append(main_thread, self.current_node(open_elements), node);
    }

    fn document_end(&mut self, open_elements: &mut RootedNodes<'_>) {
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
                self.element_popped(element, false);
            }
        }

        run_the_end_without_an_html_parser(self.document.cell());
    }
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
    };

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
                            attributes.push((row + 1, rows.string(row + 2)));
                            row += 2;
                        }
                        builder.element_start(main_thread, open_elements, &rows, start, &attributes);
                    }
                    kind::END => builder.element_end(open_elements),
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
                row += 1;
            }
            builder.document_end(open_elements);
        });
    }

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

/// Parses the `source` that C++ lends, which is UTF-8, into `document` with an XML parser, keeping comments if
/// `preserve_comments` says so. On failure, returns false and passes C++ a reference to a description of the error in
/// `error`.
///
/// # Safety
///
/// `document` must be a live document and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_xml_parse_document(
    document: &NodeCell,
    source: ak::Span<'_, u8>,
    scripting_support: XmlScriptingSupport,
    preserve_comments: bool,
    error: &mut usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let failure = match parse_xml_document(
        &mut main_thread,
        document,
        source.as_slice(),
        scripting_support,
        preserve_comments,
    ) {
        Ok(()) => return true,
        Err(XmlParseFailure::ParseError(message)) => message,
        Err(XmlParseFailure::NotNamespaceWellFormed) => String::from("not namespace-well-formed"),
    };
    *error = ak::Utf16String::from_utf8(&failure).into_raw();
    false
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
/// NB: Steps 3 to 12, given the context element `context` and the new Document `document` of the parser. On failure,
///     returns none and the message of the "SyntaxError" DOMException to throw.
fn parse_xml_fragment(
    main_thread: &mut MainThread<'_>,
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
            declarations = push_units(&mut feed, namespace);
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
    match parse_xml_document(
        main_thread,
        document,
        feed.as_bytes(),
        XmlScriptingSupport::Disabled,
        true,
    ) {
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
    // 10. Let fragment be a new DocumentFragment whose node document is context's node document.
    let fragment = node_objects::create_document_fragment(main_thread, context.document());

    // 11. For each node of newChildren, in tree order: append node to fragment.
    // NB: Appending a child moves it out of the document element, which takes the next one first.
    while let Some(child) = document_element.first_child() {
        XmlDocumentBuilder::append(main_thread, fragment, child);
    }

    // 12. Return fragment.
    Ok(fragment)
}

/// Runs steps 3 to 12 of the XML fragment parsing algorithm, given the context element `context`, the new XML Document
/// `document` for the parser, and the `input` that C++ lends. On failure, returns null and passes C++ a reference to the
/// message of the "SyntaxError" DOMException to throw in `error`.
/// https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-fragments
///
/// # Safety
///
/// The nodes must be live, the input live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_xml_parse_fragment(
    context: &NodeCell,
    document: &NodeCell,
    input: RustFfiHtmlUtf16View,
    error: &mut usize,
) -> Option<NonNull<NodeCell>> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live, and C++ lends the input for the call.
    let (context, document, input) = unsafe {
        (
            NodeRef::from_cell(context, &main_thread),
            NodeRef::from_cell(document, &main_thread),
            utf16_view_from_ffi(input),
        )
    };
    match parse_xml_fragment(&mut main_thread, context, document, input) {
        Ok(fragment) => Some(NonNull::from(fragment.cell())),
        Err(message) => {
            *error = ak::Utf16String::from_utf8(&message).into_raw();
            None
        }
    }
}
