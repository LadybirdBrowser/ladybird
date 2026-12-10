/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The XML serialization of DOM nodes.
//! https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization

use std::collections::HashMap;

use ak::Utf16FlyString;
use ak::Utf16StringUnits;

use super::attributes::HTML_NAMESPACE;
use super::attributes::synchronize_attribute;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::qualified_name::XML_NAMESPACE;
use super::qualified_name::XMLNS_NAMESPACE;
use super::strings::code_units;
use super::strings::equals_ignoring_ascii_case;
use super::strings::units_contain_ascii;
use super::strings::units_contain_ascii_string;
use super::strings::units_equal;
use super::strings::units_equal_ascii;
use crate::html::template::template_contents;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Why the XML serialization of a node throws. Each but the last is an "InvalidStateError" DOMException.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XmlSerializationException {
    /// The serialization threw nothing.
    None,
    /// A TypeError: the node is neither a node nor an Attr object.
    NotANodeOrAttribute,
    /// The local name of an element contains a colon.
    ElementLocalNameContainsColon,
    /// An element has two attributes with the same namespace and local name.
    DuplicateAttribute,
    /// A namespace prefix declaration declares the XMLNS namespace.
    XmlnsNamespaceDeclared,
    /// A namespace prefix declaration has an empty value.
    EmptyNamespacePrefixDeclaration,
    /// The local name of an attribute contains a colon.
    AttributeLocalNameContainsColon,
    /// An attribute in no namespace has the local name "xmlns".
    XmlnsAttributeWithoutNamespace,
    /// The prefix of an element is "xmlns".
    ElementPrefixIsXmlns,
    /// A document has no document element.
    DocumentWithoutDocumentElement,
    /// The data of a comment contains two adjacent hyphens.
    CommentContainsDoubleHyphen,
    /// The data of a comment ends with a hyphen.
    CommentEndsWithHyphen,
    /// The data of a Text node contains a character that the XML Char production does not match.
    TextContainsInvalidCharacter,
    /// The system ID of a doctype contains both a quotation mark and an apostrophe.
    DoctypeSystemIdContainsBothQuotes,
    /// The target of a processing instruction contains a colon.
    ProcessingInstructionTargetContainsColon,
    /// The target of a processing instruction is "xml".
    ProcessingInstructionTargetIsXml,
    /// The data of a processing instruction contains "?>".
    ProcessingInstructionDataContainsTerminator,
    /// The data of a CDATA section contains "]]>".
    CDATASectionDataContainsEndDelimiter,
}

type Result<T = ()> = core::result::Result<T, XmlSerializationException>;

/// A namespace, or a prefix, where none is null.
type Name = Option<Utf16FlyString>;

/// https://w3c.github.io/DOM-Parsing/#dfn-namespace-prefix-map
#[derive(Clone, Default)]
struct NamespacePrefixMap(HashMap<Name, Vec<Name>>);

impl NamespacePrefixMap {
    /// https://w3c.github.io/DOM-Parsing/#dfn-add
    fn add(&mut self, prefix: Name, namespace: Name) {
        // 1. Let candidates list be the result of retrieving a list from map where there exists a key in map that
        //    matches the value of ns or if there is no such key, then let candidates list be null.
        // 2. If candidates list is null, then create a new list with prefix as the only item in the list, and associate
        //    that list with a new key ns in map.
        // 3. Otherwise, append prefix to the end of candidates list.
        self.0.entry(namespace).or_default().push(prefix);
    }

    /// https://w3c.github.io/DOM-Parsing/#dfn-retrieving-a-preferred-prefix-string
    fn retrieve_a_preferred_prefix_string(&self, preferred_prefix: &Name, namespace: &Name) -> Name {
        // 1. Let candidates list be the result of retrieving a list from map where there exists a key in map that
        //    matches the value of ns or if there is no such key, then stop running these steps, and return the null
        //    value.
        let candidates_list = self.0.get(namespace)?;

        // 2. Otherwise, for each prefix value prefix in candidates list, iterating from beginning to end:
        for (index, prefix) in candidates_list.iter().enumerate() {
            // 1. If prefix matches preferred prefix, then stop running these steps and return prefix.
            // 2. If prefix is the last item in the candidates list, then stop running these steps and return prefix.
            if prefix == preferred_prefix || index == candidates_list.len() - 1 {
                return prefix.clone();
            }
        }

        // Spec Note: There will always be at least one prefix value in the list.
        unreachable!("a candidates list holds at least one prefix")
    }

    /// Whether any list of the map holds `prefix`.
    fn binds(&self, prefix: &Name) -> bool {
        self.0.values().any(|list| list.contains(prefix))
    }

    /// https://w3c.github.io/DOM-Parsing/#dfn-found
    fn found(&self, prefix: &Utf16FlyString, namespace: &Name) -> bool {
        // 1. Let candidates list be the result of retrieving a list from map where there exists a key in map that
        //    matches the value of ns or if there is no such key, then stop running these steps, and return false.
        // 2. If the value of prefix occurs at least once in candidates list, return true, otherwise return false.
        self.0
            .get(namespace)
            .is_some_and(|list| list.iter().any(|candidate| candidate.as_ref() == Some(prefix)))
    }

    /// https://w3c.github.io/DOM-Parsing/#dfn-generating-a-prefix
    fn generate_a_prefix(&mut self, new_namespace: &Name, prefix_index: &mut u64) -> Utf16FlyString {
        let mut generated_prefix;
        // AD-HOC: Generate prefixes until one is not already bound in map, so that its declaration doesn't conflict
        //         with one in scope. See https://github.com/w3c/DOM-Parsing/issues/44.
        loop {
            // 1. Let generated prefix be the concatenation of the string "ns" and the current numerical value of prefix
            //    index.
            generated_prefix = Some(Utf16FlyString::from_utf8(&format!("ns{prefix_index}")));

            // 2. Let the value of prefix index be incremented by one.
            *prefix_index += 1;

            if !self.binds(&generated_prefix) {
                break;
            }
        }

        // 3. Add to map the generated prefix given the new namespace namespace.
        self.add(generated_prefix.clone(), new_namespace.clone());

        // 4. Return the value of generated prefix.
        generated_prefix.expect("a generated prefix is a string")
    }
}

/// The local prefixes map of an element, where the null namespace is the empty string.
type LocalPrefixesMap = HashMap<Utf16FlyString, Utf16FlyString>;

/// Whether `name` is the string `ascii`.
#[inline(always)]
fn is(name: &Name, ascii: &str) -> bool {
    name.as_ref()
        .is_some_and(|name| units_equal_ascii(name.as_units(), ascii))
}

/// Appends the code units `units` to `markup`.
#[inline(always)]
fn append(markup: &mut Vec<u16>, units: Utf16StringUnits<'_>) {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            markup.extend(units.iter().map(|&unit| u16::from(unit)));
        }
        Utf16StringUnits::Utf16(units) => markup.extend_from_slice(units),
    }
}

/// Appends the ASCII string `ascii` to `markup`.
#[inline(always)]
fn append_ascii(markup: &mut Vec<u16>, ascii: &str) {
    markup.extend(ascii.bytes().map(u16::from));
}

/// The state that the XML serialization algorithm passes along as it serializes the nodes of a tree.
struct Serializer<'a, 'm> {
    main_thread: &'a mut MainThread<'m>,
    /// The generated namespace prefix index.
    prefix_index: u64,
    /// The require well-formed flag.
    require_well_formed: bool,
    /// The markup produced so far.
    markup: &'a mut Vec<u16>,
}

/// https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization
fn xml_serialization(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    require_well_formed: bool,
    markup: &mut Vec<u16>,
) -> Result {
    // 1. Let namespace be a context namespace with value null. The context namespace tracks the XML serialization
    //    algorithm's current default namespace. The context namespace is changed when either an Element Node has a
    //    default namespace declaration, or the algorithm generates a default namespace declaration for the Element Node
    //    to match its own namespace. The algorithm assumes no namespace (null) to start.
    let mut namespace = None;

    // 2. Let prefix map be a new namespace prefix map.
    let mut prefix_map = NamespacePrefixMap::default();

    // 3. Add the XML namespace with prefix value "xml" to prefix map.
    prefix_map.add(
        Some(Utf16FlyString::from_utf8("xml")),
        Some(Utf16FlyString::from_utf8(XML_NAMESPACE)),
    );

    // 4. Let prefix index be a generated namespace prefix index with value 1. The generated namespace prefix index is
    //    used to generate a new unique prefix value when no suitable existing namespace prefix is available to
    //    serialize a node's namespaceURI (or the namespaceURI of one of node's attributes).
    let mut serializer = Serializer {
        main_thread,
        prefix_index: 1,
        require_well_formed,
        markup,
    };

    // 5. Return the result of running the XML serialization algorithm on node passing the context namespace namespace,
    //    namespace prefix map prefix map, generated namespace prefix index reference to prefix index, and the flag
    //    require well-formed. If an exception occurs during the execution of the algorithm, then catch that exception
    //    and throw an "InvalidStateError" DOMException.
    // NB: The exceptions are "InvalidStateError" DOMExceptions as they are made, each with a message of its own.
    serializer.serialize(node, &mut namespace, &mut prefix_map)
}

/// An unprefixed "xmlns" attribute in no namespace, as made by setAttribute("xmlns", ...).
fn is_null_namespace_xmlns_attribute(namespace: &Name, prefix: &Name, local_name: &Utf16FlyString) -> bool {
    namespace.is_none() && prefix.is_none() && units_equal_ascii(local_name.as_units(), "xmlns")
}

/// https://w3c.github.io/DOM-Parsing/#dfn-recording-the-namespace-information
fn record_namespace_information(
    element: NodeRef,
    map: &mut NamespacePrefixMap,
    local_prefixes_map: &mut LocalPrefixesMap,
) -> Name {
    // 1. Let default namespace attr value be null.
    let mut default_namespace_attribute_value = None;

    // 2. Main: For each attribute attr in element's attributes, in the order they are specified in the element's
    //    attribute list:
    let core = element.element_core().expect("only an element has attributes");
    for attribute in core.attributes() {
        let name = attribute.name().parts();

        // 1. Let attribute namespace be the value of attr's namespaceURI value.
        let attribute_namespace = name.namespace();

        // 2. Let attribute prefix be the value of attr's prefix.
        let attribute_prefix = name.prefix();

        // INTEROP: The spec only looks at attributes in the XMLNS namespace here. An unprefixed "xmlns" attribute in no
        //          namespace is written out as xmlns="..." all the same, and a parser reads that as a default namespace
        //          declaration, so it is recorded as one.
        //          https://github.com/w3c/DOM-Parsing/issues/47
        if attribute_namespace.is_none()
            && attribute_prefix.is_none()
            && units_equal_ascii(name.local_name().units(), "xmlns")
        {
            default_namespace_attribute_value = Some(attribute.value().to_fly_string());
            continue;
        }

        // 3. If the attribute namespace is the XMLNS namespace, then:
        if attribute_namespace.is_some_and(|namespace| units_equal_ascii(namespace.units(), XMLNS_NAMESPACE)) {
            // 1. If attribute prefix is null, then attr is a default namespace declaration. Set the default namespace
            //    attr value to attr's value and stop running these steps, returning to Main to visit the next
            //    attribute.
            if attribute_prefix.is_none() {
                default_namespace_attribute_value = Some(attribute.value().to_fly_string());
                continue;
            }

            // 2. Otherwise, the attribute prefix is not null and attr is a namespace prefix definition. Run the
            //    following steps:
            // 1. Let prefix definition be the value of attr's localName.
            let prefix_definition = name.local_name().to_fly_string();

            // 2. Let namespace definition be the value of attr's value.
            let mut namespace_definition = Some(attribute.value().to_fly_string());

            // 3. If namespace definition is the XML namespace, then stop running these steps, and return to Main to
            //    visit the next attribute.
            if is(&namespace_definition, XML_NAMESPACE) {
                continue;
            }

            // 4. If namespace definition is the empty string (the declarative form of having no namespace), then let
            //    namespace definition be null instead.
            if is(&namespace_definition, "") {
                namespace_definition = None;
            }

            // 5. If prefix definition is found in map given the namespace namespace definition, then stop running
            //    these steps, and return to Main to visit the next attribute.
            if map.found(&prefix_definition, &namespace_definition) {
                continue;
            }

            // 6. Add the prefix prefix definition to map given namespace namespace definition.
            map.add(Some(prefix_definition.clone()), namespace_definition.clone());

            // 7. Add the value of prefix definition as a new key to the local prefixes map, with the namespace
            //    definition as the key's value replacing the value of null with the empty string if applicable.
            local_prefixes_map.insert(prefix_definition, namespace_definition.unwrap_or_default());
        }
    }

    // 3. Return the value of default namespace attr value.
    default_namespace_attribute_value
}

/// https://w3c.github.io/DOM-Parsing/#dfn-serializing-an-attribute-value
fn serialize_an_attribute_value(markup: &mut Vec<u16>, attribute_value: Utf16StringUnits<'_>) {
    // FIXME: 1. If require well-formed is true, and attribute value contains characters that are not matched by the
    //           XML Char production, then throw an exception. The serialization of attribute value would not be
    //           well-formed.

    // 3. Otherwise, return attribute value, first replacing any occurrences of the following:
    for code_unit in code_units(attribute_value).1 {
        match code_unit {
            // - "&" with "&amp;"
            0x26 => append_ascii(markup, "&amp;"),
            // - """ with "&quot;"
            0x22 => append_ascii(markup, "&quot;"),
            // - "<" with "&lt;"
            0x3C => append_ascii(markup, "&lt;"),
            // AD-HOC: The spec's list leaves out ">", though its note says it is replaced, and all engines replace it.
            0x3E => append_ascii(markup, "&gt;"),
            // - U+0009 CHARACTER TABULATION with "&#9;"
            0x09 => append_ascii(markup, "&#9;"),
            // - U+000A LINE FEED (LF) with "&#xA;"
            0x0A => append_ascii(markup, "&#xA;"),
            // - U+000D CARRIAGE RETURN (CR) with "&#xD;"
            0x0D => append_ascii(markup, "&#xD;"),
            _ => markup.push(code_unit),
        }
    }
}

/// Serializes the namespace `namespace` as an attribute value, where null is the empty string.
fn serialize_a_namespace_as_attribute_value(markup: &mut Vec<u16>, namespace: &Name) {
    if let Some(namespace) = namespace {
        serialize_an_attribute_value(markup, namespace.as_units());
    }
}

/// Whether the XML Char production matches the code point `code_point`.
/// https://www.w3.org/TR/xml/#charsets
fn is_valid_xml_char(code_point: u32) -> bool {
    // #x9 | #xA | #xD | [#x20-#xD7FF] | [#xE000-#xFFFD] | [#x10000-#x10FFFF]
    matches!(code_point, 0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF)
}

/// Whether the XML Char production matches each code point of `units`, where an unpaired surrogate is a code point of
/// its own.
fn is_made_of_valid_xml_chars(units: Utf16StringUnits<'_>) -> bool {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().all(|&unit| is_valid_xml_char(u32::from(unit)))
        }
        Utf16StringUnits::Utf16(units) => {
            let mut index = 0;
            while index < units.len() {
                let unit = units[index];
                let is_pair = (0xD800..=0xDBFF).contains(&unit)
                    && units
                        .get(index + 1)
                        .is_some_and(|next| (0xDC00..=0xDFFF).contains(next));
                if is_pair {
                    // NB: A surrogate pair makes a code point of U+10000 or above, which the production matches.
                    index += 2;
                    continue;
                }
                if !is_valid_xml_char(u32::from(unit)) {
                    return false;
                }
                index += 1;
            }
            true
        }
    }
}

/// https://w3c.github.io/DOM-Parsing/#dfn-serialization-of-the-id
fn serialization_of_the_id(markup: &mut Vec<u16>, id: Utf16StringUnits<'_>) {
    // 1. If id contains """ (U+0022 QUOTATION MARK), let q be "'" (U+0027 APOSTROPHE), and let q be """ (U+0022
    //    QUOTATION MARK) otherwise.
    let q = if units_contain_ascii(id, b'"') {
        u16::from(b'\'')
    } else {
        u16::from(b'"')
    };

    // 2. Return the concatenation of q, id, and q.
    markup.push(q);
    append(markup, id);
    markup.push(q);
}

/// Whether `units` ends with the ASCII code unit `ascii`.
fn units_end_with_ascii(units: Utf16StringUnits<'_>, ascii: u8) -> bool {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.last() == Some(&ascii),
        Utf16StringUnits::Utf16(units) => units.last() == Some(&u16::from(ascii)),
    }
}

/// Whether `local_name` is one of the local names of the void elements of the XML serialization of an element.
fn is_void_local_name(local_name: Utf16StringUnits<'_>) -> bool {
    [
        "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input", "keygen", "link",
        "menuitem", "meta", "param", "source", "track", "wbr",
    ]
    .iter()
    .any(|name| units_equal_ascii(local_name, name))
}

impl Serializer<'_, '_> {
    /// https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization-algorithm
    fn serialize(&mut self, node: NodeRef, namespace: &mut Name, prefix_map: &mut NamespacePrefixMap) -> Result {
        // Each of the following algorithms for producing an XML serialization of a DOM node take as input a node to
        // serialize and the following arguments:
        // - A context namespace namespace
        // - A namespace prefix map prefix map
        // - A generated namespace prefix index prefix index
        // - The require well-formed flag

        // The XML serialization algorithm produces an XML serialization of an arbitrary DOM node node based on the
        // node's interface type. Each referenced algorithm is to be passed the arguments as they were received by the
        // caller and return their result to the caller. Re-throw any exceptions.
        // If node's interface is:
        match node.node_type() {
            // -> Element
            //    Run the algorithm for XML serializing an Element node node.
            NodeType::ELEMENT_NODE => self.serialize_element(node, namespace, prefix_map),
            // -> Document
            //    Run the algorithm for XML serializing a Document node node.
            NodeType::DOCUMENT_NODE => self.serialize_document(node, namespace, prefix_map),
            // -> Comment
            //    Run the algorithm for XML serializing a Comment node node.
            NodeType::COMMENT_NODE => self.serialize_comment(node),
            // -> CDATASection
            //    Run the algorithm for XML serializing a CDATASection node given node and require well-formed.
            NodeType::CDATA_SECTION_NODE => self.serialize_cdata_section(node),
            // -> Text
            //    Run the algorithm for XML serializing a Text node node.
            NodeType::TEXT_NODE => self.serialize_text(node),
            // -> DocumentFragment
            //    Run the algorithm for XML serializing a DocumentFragment node node.
            NodeType::DOCUMENT_FRAGMENT_NODE => self.serialize_document_fragment(node, namespace, prefix_map),
            // -> DocumentType
            //    Run the algorithm for XML serializing a DocumentType node node.
            NodeType::DOCUMENT_TYPE_NODE => self.serialize_document_type(node),
            // -> ProcessingInstruction
            //    Run the algorithm for XML serializing a ProcessingInstruction node node.
            NodeType::PROCESSING_INSTRUCTION_NODE => self.serialize_processing_instruction(node),
            // -> An Attr object
            //    Return an empty string.
            NodeType::ATTRIBUTE_NODE => Ok(()),
            // -> Anything else
            //    Throw a TypeError. Only Nodes and Attr objects can be serialized by this algorithm.
            _ => Err(XmlSerializationException::NotANodeOrAttribute),
        }
    }

    /// https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization-of-the-attributes
    fn serialize_element_attributes(
        &mut self,
        element: NodeRef,
        map: &mut NamespacePrefixMap,
        local_prefixes_map: &mut LocalPrefixesMap,
        ignore_namespace_definition_attribute: bool,
        start_tag_declared_default_namespace: bool,
    ) -> Result {
        let require_well_formed = self.require_well_formed;

        // 1. Let result be the empty string.
        // NB: The result is appended to markup as it is made.

        // 2. Let localname set be a new empty namespace localname set. This localname set will contain tuples of unique
        //    attribute namespaceURI and localName pairs, and is populated as each attr is processed.
        // Spec Note: This set is used to [optionally] enforce the well-formed constraint that an element cannot have
        //            two attributes with the same namespaceURI and localName. This can occur when two otherwise
        //            identical attributes on the same element differ only by their prefix values.
        // OPTIMIZATION: Only the require well-formed flag reads the set, so it is only populated with the flag set.
        let mut local_name_set: Vec<(Option<usize>, usize)> = Vec::new();

        // 3. Loop: For each attribute attr in element's attributes, in the order they are specified in the element's
        //    attribute list:
        let mut index = 0;
        loop {
            // NB: Reading the value of the style attribute can write it first, so the attribute list is read again for
            //     each attribute.
            let core = element.element_core().expect("only an element has attributes");
            let Some(attribute) = core.attributes().get(index) else {
                break;
            };
            index += 1;
            let name = attribute.name().parts();
            let attribute_namespace: Name = name.namespace().map(|namespace| namespace.to_fly_string());
            let attribute_prefix: Name = name.prefix().map(|prefix| prefix.to_fly_string());
            let local_name = name.local_name().to_fly_string();

            if require_well_formed {
                // 1. If the require well-formed flag is set (its value is true), and the localname set contains a tuple
                //    whose values match those of a new tuple consisting of attr's namespaceURI attribute and localName
                //    attribute, then throw an exception; the serialization of this attr would fail to produce a
                //    well-formed element serialization.
                let tuple = (
                    attribute_namespace.as_ref().map(Utf16FlyString::raw_identity),
                    local_name.raw_identity(),
                );
                if local_name_set.contains(&tuple) {
                    return Err(XmlSerializationException::DuplicateAttribute);
                }

                // 2. Create a new tuple consisting of attr's namespaceURI attribute and localName attribute, and add it
                //    to the localname set.
                local_name_set.push(tuple);
            }

            // 3. Let attribute namespace be the value of attr's namespaceURI value.
            // NB: attribute_namespace is read above.

            // INTEROP: The spec only skips default namespace declarations in the XMLNS namespace. An unprefixed "xmlns"
            //          attribute in no namespace is skipped as well when the start tag already got a declaration, or
            //          when the attribute declares another namespace than the one the element is in (with "" standing
            //          for none). Writing it out in either case would not round-trip. With the require well-formed flag
            //          set, the attribute is left for step 8 to throw on.
            //          WPT expects this in domparsing/XMLSerializer-serializeToString.html.
            //          https://github.com/w3c/DOM-Parsing/issues/47
            if ignore_namespace_definition_attribute
                && !require_well_formed
                && is_null_namespace_xmlns_attribute(&attribute_namespace, &attribute_prefix, &local_name)
            {
                let attribute_value = attribute.value().units();
                let declares_element_namespace = match core.qualified_name().namespace() {
                    Some(element_namespace) => units_equal(attribute_value, element_namespace.units()),
                    None => attribute_value.is_empty(),
                };
                if start_tag_declared_default_namespace || !declares_element_namespace {
                    continue;
                }
            }

            // 4. Let candidate prefix be null.
            let mut candidate_prefix: Name = None;

            // 5. If attribute namespace is not null, then run these sub-steps:
            if attribute_namespace.is_some() {
                // 1. Let candidate prefix be the result of retrieving a preferred prefix string from map given
                //    namespace attribute namespace with preferred prefix being attr's prefix value.
                candidate_prefix = map.retrieve_a_preferred_prefix_string(&attribute_prefix, &attribute_namespace);

                // 2. If the value of attribute namespace is the XMLNS namespace, then run these steps:
                if is(&attribute_namespace, XMLNS_NAMESPACE) {
                    let attribute_value = attribute.value();
                    let attribute_value_namespace = attribute_value.to_fly_string();

                    // 1. If any of the following are true, then stop running these steps and goto Loop to visit the
                    //    next attribute:
                    // - the attr's value is the XML namespace;
                    if units_equal_ascii(attribute_value_namespace.as_units(), XML_NAMESPACE) {
                        continue;
                    }

                    // - the attr's prefix is null and the ignore namespace definition attribute flag is true (the
                    //   Element's default namespace attribute is to be skipped);
                    if attribute_prefix.is_none() && ignore_namespace_definition_attribute {
                        continue;
                    }

                    // - the attr's prefix is not null and either
                    if attribute_prefix.is_some() {
                        // - the attr's localName is not a key contained in the local prefixes map, or
                        // - the attr's localName is present in the local prefixes map but the value of the key does
                        //   not match attr's value
                        let is_not_local_prefix_definition = local_prefixes_map
                            .get(&local_name)
                            .is_none_or(|value| *value != attribute_value_namespace);

                        // and furthermore that the attr's localName (as the prefix to find) is found in the namespace
                        // prefix map given the namespace consisting of the attr's value (the current namespace prefix
                        // definition was exactly defined previously--on an ancestor element not the current element
                        // whose attributes are being processed).
                        if is_not_local_prefix_definition && map.found(&local_name, &Some(attribute_value_namespace)) {
                            continue;
                        }
                    }

                    // 2. If the require well-formed flag is set (its value is true), and the value of attr's value
                    //    attribute matches the XMLNS namespace, then throw an exception; the serialization of this
                    //    attribute would produce invalid XML because the XMLNS namespace is reserved and cannot be
                    //    applied as an element's namespace via XML parsing.
                    if require_well_formed && units_equal_ascii(attribute_value.units(), XMLNS_NAMESPACE) {
                        return Err(XmlSerializationException::XmlnsNamespaceDeclared);
                    }

                    // 3. If the require well-formed flag is set (its value is true), and the value of attr's value
                    //    attribute is the empty string, then throw an exception; namespace prefix declarations cannot
                    //    be used to undeclare a namespace (use a default namespace declaration instead).
                    if require_well_formed && attribute_value.is_empty() {
                        return Err(XmlSerializationException::EmptyNamespacePrefixDeclaration);
                    }

                    // 4. [If] the attr's prefix matches the string "xmlns", then let candidate prefix be the string
                    //    "xmlns".
                    if is(&attribute_prefix, "xmlns") {
                        candidate_prefix = attribute_prefix.clone();
                    }
                }
                // 3. Otherwise (attribute namespace is not the XMLNS namespace), if candidate prefix is null:
                else if candidate_prefix.is_none() {
                    // 1. If prefix is not null and local prefixes map does not contain prefix, set candidate prefix to
                    //    prefix.
                    // AD-HOC: Nor if map binds prefix to a namespace, so that its declaration doesn't conflict with the
                    //         element's own prefix or shadow a binding that later attributes are serialized with.
                    let prefix = match &attribute_prefix {
                        Some(prefix) if !local_prefixes_map.contains_key(prefix) && !map.binds(&attribute_prefix) => {
                            prefix.clone()
                        }
                        // 2. Otherwise, set candidate prefix to the result of generating a prefix given map, attribute
                        //    namespace, and prefix index.
                        _ => map.generate_a_prefix(&attribute_namespace, &mut self.prefix_index),
                    };
                    candidate_prefix = Some(prefix.clone());

                    // 3. Add candidate prefix to map given attribute namespace.
                    map.add(candidate_prefix.clone(), attribute_namespace.clone());

                    // 4. Let map value be the empty string if attribute namespace is null, and attribute namespace
                    //    otherwise.
                    let map_value = attribute_namespace.clone().unwrap_or_default();

                    // 5. Set local prefixes map[candidate prefix] to map value.
                    local_prefixes_map.insert(prefix.clone(), map_value);

                    // 6. Append the following to result, in the order listed:
                    // 1. " " (U+0020 SPACE);
                    // 2. The string "xmlns:";
                    append_ascii(self.markup, " xmlns:");

                    // 3. The value of candidate prefix;
                    append(self.markup, prefix.as_units());

                    // 4. "="" (U+003D EQUALS SIGN, U+0022 QUOTATION MARK);
                    append_ascii(self.markup, "=\"");

                    // 5. The result of serializing an attribute value given attribute namespace and the require
                    //    well-formed flag as input
                    serialize_a_namespace_as_attribute_value(self.markup, &attribute_namespace);

                    // 6. """ (U+0022 QUOTATION MARK).
                    append_ascii(self.markup, "\"");
                }
            }

            // 6. Append a " " (U+0020 SPACE) to result.
            append_ascii(self.markup, " ");

            // 7. If candidate prefix is not null, then append to result the concatenation of candidate prefix with ":"
            //    (U+003A COLON).
            if let Some(candidate_prefix) = &candidate_prefix {
                append(self.markup, candidate_prefix.as_units());
                append_ascii(self.markup, ":");
            }

            // 8. If the require well-formed flag is set (its value is true), and this attr's localName attribute
            //    contains the character ":" (U+003A COLON) or does not match the XML Name production or equals "xmlns"
            //    and attribute namespace is null, then throw an exception; the serialization of this attr would not
            //    be a well-formed attribute.
            if require_well_formed {
                if units_contain_ascii(local_name.as_units(), b':') {
                    return Err(XmlSerializationException::AttributeLocalNameContainsColon);
                }

                // FIXME: Check attribute's local name against the XML Name production.

                if units_equal_ascii(local_name.as_units(), "xmlns") && attribute_namespace.is_none() {
                    return Err(XmlSerializationException::XmlnsAttributeWithoutNamespace);
                }
            }

            // 9. Append the following strings to result, in the order listed:
            // 1. The value of attr's localName;
            append(self.markup, local_name.as_units());

            // 2. "="" (U+003D EQUALS SIGN, U+0022 QUOTATION MARK);
            append_ascii(self.markup, "=\"");

            // 3. The result of serializing an attribute value given attr's value attribute and the require well-formed
            //    flag as input;
            synchronize_attribute(self.main_thread, element, || {
                attribute_namespace.is_none() && units_equal_ascii(local_name.as_units(), "style")
            });
            let core = element.element_core().expect("only an element has attributes");
            serialize_an_attribute_value(self.markup, core.attributes()[index - 1].value().units());

            // 4. """ (U+0022 QUOTATION MARK).
            append_ascii(self.markup, "\"");
        }

        // 4. Return the value of result.
        Ok(())
    }

    /// https://w3c.github.io/DOM-Parsing/#xml-serializing-an-element-node
    fn serialize_element(&mut self, element: NodeRef, namespace: &Name, prefix_map: &NamespacePrefixMap) -> Result {
        let require_well_formed = self.require_well_formed;

        // NB: Script can have changed the declarations of the inline style without the style attribute having been
        //     written yet, so it is written before the attribute list is read.
        synchronize_attribute(self.main_thread, element, || true);

        let core = element.element_core().expect("the node is an element");
        let element_name = core.qualified_name().parts();
        let local_name = element_name.local_name().to_fly_string();

        // 1. If the require well-formed flag is set (its value is true), and this node's localName attribute contains
        //    the character ":" (U+003A COLON) or does not match the XML Name production, then throw an exception; the
        //    serialization of this node would not be a well-formed element.
        // FIXME: Check element's local name against the XML Char production.
        if require_well_formed && units_contain_ascii(local_name.as_units(), b':') {
            return Err(XmlSerializationException::ElementLocalNameContainsColon);
        }

        // 2. Let markup be the string "<" (U+003C LESS-THAN SIGN).
        append_ascii(self.markup, "<");

        // 3. Let qualified name be an empty string.
        // NB: The qualified name is the range of markup that the steps below append it to.
        let qualified_name_start = self.markup.len();

        // 4. Let skip end tag be a boolean flag with value false.
        let mut skip_end_tag = false;

        // 5. Let ignore namespace definition attribute be a boolean flag with value false.
        let mut ignore_namespace_definition_attribute = false;

        // AD-HOC: Whether the start tag got an xmlns="..." of its own, which the attributes must then not repeat.
        let mut start_tag_declared_default_namespace = false;

        // 6. Given prefix map, copy a namespace prefix map and let map be the result.
        // https://w3c.github.io/DOM-Parsing/#dfn-copy-a-namespace-prefix-map
        // To copy a namespace prefix map map means to copy the map's keys into a new empty namespace prefix map, and to
        // copy each of the values in the namespace prefix list associated with each keys' value into a new list which
        // is associated with the respective key in the new map.
        let mut map = prefix_map.clone();

        // 7. Let local prefixes map be an empty map. The map has unique Node prefix strings as its keys, with
        //    corresponding namespaceURI Node values as the map's key values (in this map, the null namespace is
        //    represented by the empty string).
        let mut local_prefixes_map = LocalPrefixesMap::new();

        // 8. Let local default namespace be the result of recording the namespace information for node given map and
        //    local prefixes map.
        let local_default_namespace = record_namespace_information(element, &mut map, &mut local_prefixes_map);

        // 9. Let inherited ns be a copy of namespace.
        let mut inherited_ns = namespace.clone();

        // 10. Let ns be the value of node's namespaceURI attribute.
        let ns: Name = element_name.namespace().map(|namespace| namespace.to_fly_string());
        let element_prefix: Name = element_name.prefix().map(|prefix| prefix.to_fly_string());
        let qualified_name_end;

        // 11. If inherited ns is equal to ns, then:
        if inherited_ns == ns {
            // 1. If local default namespace is not null, then set ignore namespace definition attribute to true.
            if local_default_namespace.is_some() {
                ignore_namespace_definition_attribute = true;
            }

            // 2. If ns is the XML namespace, then append to qualified name the concatenation of the string "xml:" and
            //    the value of node's localName.
            if is(&ns, XML_NAMESPACE) {
                append_ascii(self.markup, "xml:");
            }

            // 3. Otherwise, append to qualified name the value of node's localName.
            append(self.markup, local_name.as_units());

            // 4. Append the value of qualified name to markup.
            qualified_name_end = self.markup.len();
        }
        // 12. Otherwise, inherited ns is not equal to ns (the node's own namespace is different from the context
        //     namespace of its parent). Run these sub-steps:
        else {
            // 1. Let prefix be the value of node's prefix attribute.
            let mut prefix = element_prefix;

            // 2. Let candidate prefix be the result of retrieving a preferred prefix string prefix from map given
            //    namespace ns.
            let mut candidate_prefix = map.retrieve_a_preferred_prefix_string(&prefix, &ns);

            // 3. If the value of prefix matches "xmlns", then run the following steps:
            if is(&prefix, "xmlns") {
                // 1. If the require well-formed flag is set, then throw an error. An Element with prefix "xmlns" will
                //    not legally round-trip in a conforming XML parser.
                if require_well_formed {
                    return Err(XmlSerializationException::ElementPrefixIsXmlns);
                }

                // 2. Let candidate prefix be the value of prefix.
                candidate_prefix = prefix.clone();
            }

            // 4. Found a suitable namespace prefix: if candidate prefix is not null (a namespace prefix is defined which
            //    maps to ns), then:
            if let Some(candidate_prefix) = &candidate_prefix {
                // 1. Append to qualified name the concatenation of candidate prefix, ":" (U+003A COLON), and node's
                //    localName.
                append(self.markup, candidate_prefix.as_units());
                append_ascii(self.markup, ":");
                append(self.markup, local_name.as_units());

                // 2. If the local default namespace is not null (there exists a locally-defined default namespace
                //    declaration attribute) and its value is not the XML namespace, then let inherited ns get the value
                //    of local default namespace unless the local default namespace is the empty string in which case
                //    let it get null (the context namespace is changed to the declared default, rather than this
                //    node's own namespace).
                if let Some(local_default_namespace) = &local_default_namespace
                    && !units_equal_ascii(local_default_namespace.as_units(), XML_NAMESPACE)
                {
                    inherited_ns = match local_default_namespace.is_empty() {
                        false => Some(local_default_namespace.clone()),
                        true => None,
                    };
                }

                // 3. Append the value of qualified name to markup.
                qualified_name_end = self.markup.len();
            }
            // 5. Otherwise, if prefix is not null, then:
            else if prefix.is_some() {
                // 1. If the local prefixes map contains a key matching prefix, then let prefix be the result of
                //    generating a prefix providing as input map, ns, and prefix index.
                if prefix
                    .as_ref()
                    .is_some_and(|prefix| local_prefixes_map.contains_key(prefix))
                {
                    prefix = Some(map.generate_a_prefix(&ns, &mut self.prefix_index));
                }

                // 2. Add prefix to map given namespace ns.
                map.add(prefix.clone(), ns.clone());

                // 3. Append to qualified name the concatenation of prefix, ":" (U+003A COLON), and node's localName.
                let prefix = prefix.expect("the prefix is not null");
                append(self.markup, prefix.as_units());
                append_ascii(self.markup, ":");
                append(self.markup, local_name.as_units());

                // 4. Append the value of qualified name to markup.
                qualified_name_end = self.markup.len();

                // 5. Append the following to markup, in the order listed:
                // 1. " " (U+0020 SPACE);
                // 2. The string "xmlns:";
                append_ascii(self.markup, " xmlns:");

                // 3. The value of prefix;
                append(self.markup, prefix.as_units());

                // 4. "="" (U+003D EQUALS SIGN, U+0022 QUOTATION MARK);
                append_ascii(self.markup, "=\"");

                // 5. The result of serializing an attribute value given ns and the require well-formed flag as input;
                serialize_a_namespace_as_attribute_value(self.markup, &ns);

                // 6. """ (U+0022 QUOTATION MARK).
                append_ascii(self.markup, "\"");

                // 7. If local default namespace is not null (there exists a locally-defined default namespace
                //    declaration attribute), then let inherited ns get the value of local default namespace unless the
                //    local default namespace is the empty string in which case let it get null.
                if let Some(local_default_namespace) = &local_default_namespace {
                    inherited_ns = match local_default_namespace.is_empty() {
                        false => Some(local_default_namespace.clone()),
                        true => None,
                    };
                }
            }
            // 6. Otherwise, if local default namespace is null, or local default namespace is not null and its value
            //    is not equal to ns, then:
            else if local_default_namespace.is_none() || local_default_namespace != ns {
                // 1. Set the ignore namespace definition attribute flag to true.
                ignore_namespace_definition_attribute = true;
                start_tag_declared_default_namespace = true;

                // 2. Append to qualified name the value of node's localName.
                append(self.markup, local_name.as_units());

                // 3. Let the value of inherited ns be ns.
                inherited_ns = ns.clone();

                // 4. Append the value of qualified name to markup.
                qualified_name_end = self.markup.len();

                // 5. Append the following to markup, in the order listed:
                // 1. " " (U+0020 SPACE);
                // 2. The string "xmlns";
                // 3. "="" (U+003D EQUALS SIGN, U+0022 QUOTATION MARK);
                append_ascii(self.markup, " xmlns=\"");

                // 4. The result of serializing an attribute value given ns and the require well-formed flag as input;
                serialize_a_namespace_as_attribute_value(self.markup, &ns);

                // 5. """ (U+0022 QUOTATION MARK).
                append_ascii(self.markup, "\"");
            }
            // 7. Otherwise, the node has a local default namespace that matches ns. Append to qualified name the value
            //    of node's localName, let the value of inherited ns be ns, and append the value of qualified name to
            //    markup.
            else {
                debug_assert!(local_default_namespace.is_some() && local_default_namespace == ns);
                append(self.markup, local_name.as_units());
                inherited_ns = ns.clone();
                qualified_name_end = self.markup.len();
            }
        }

        // 13. Append to markup the result of the XML serialization of node's attributes given map, prefix index, local
        //     prefixes map, ignore namespace definition attribute flag, and require well-formed flag.
        self.serialize_element_attributes(
            element,
            &mut map,
            &mut local_prefixes_map,
            ignore_namespace_definition_attribute,
            start_tag_declared_default_namespace,
        )?;

        let is_html = is(&ns, HTML_NAMESPACE);
        let has_children = element.first_child().is_some();

        // 14. If ns is the HTML namespace, and the node's list of children is empty, and the node's localName matches
        //     any one of the following void elements: "area", "base", "basefont", "bgsound", "br", "col", "embed",
        //     "frame", "hr", "img", "input", "keygen", "link", "menuitem", "meta", "param", "source", "track", "wbr";
        //     then append the following to markup, in the order listed:
        if is_html && !has_children && is_void_local_name(local_name.as_units()) {
            // 1. " " (U+0020 SPACE);
            // 2. "/" (U+002F SOLIDUS).
            append_ascii(self.markup, " /");

            // and set the skip end tag flag to true.
            skip_end_tag = true;
        }

        // 15. If ns is not the HTML namespace, and the node's list of children is empty, then append "/" (U+002F
        //     SOLIDUS) to markup and set the skip end tag flag to true.
        if !is_html && !has_children {
            append_ascii(self.markup, "/");
            skip_end_tag = true;
        }

        // 16. Append ">" (U+003E GREATER-THAN SIGN) to markup.
        append_ascii(self.markup, ">");

        // 17. If the value of skip end tag is true, then return the value of markup and skip the remaining steps. The
        //     node is a leaf-node.
        if skip_end_tag {
            return Ok(());
        }

        // 18. If ns is the HTML namespace, and the node's localName matches the string "template", then this is a
        //     template element.
        if is_html && units_equal_ascii(local_name.as_units(), "template") {
            // Append to markup the result of XML serializing a DocumentFragment node given the template element's
            // template contents (a DocumentFragment), providing inherited ns, map, prefix index, and the require
            // well-formed flag.
            self.serialize_document_fragment(template_contents(element), &mut inherited_ns, &mut map)?;
        }
        // 19. Otherwise, append to markup the result of running the XML serialization algorithm on each of node's
        //     children, in tree order, providing inherited ns, map, prefix index, and the require well-formed flag.
        else {
            self.serialize_children(element, &mut inherited_ns, &mut map)?;
        }

        // 20. Append the following to markup, in the order listed:
        // 1. "</" (U+003C LESS-THAN SIGN, U+002F SOLIDUS);
        append_ascii(self.markup, "</");

        // 2. The value of qualified name;
        self.markup.extend_from_within(qualified_name_start..qualified_name_end);

        // 3. ">" (U+003E GREATER-THAN SIGN).
        append_ascii(self.markup, ">");

        // 21. Return the value of markup.
        Ok(())
    }

    /// Runs the XML serialization algorithm on each child of `node`, in tree order, given `namespace` and `prefix_map`.
    fn serialize_children(
        &mut self,
        node: NodeRef,
        namespace: &mut Name,
        prefix_map: &mut NamespacePrefixMap,
    ) -> Result {
        let mut child = node.first_child();
        while let Some(current) = child {
            self.serialize(current, namespace, prefix_map)?;
            child = current.next_sibling();
        }
        Ok(())
    }

    /// https://w3c.github.io/DOM-Parsing/#xml-serializing-a-document-node
    fn serialize_document(
        &mut self,
        document: NodeRef,
        namespace: &mut Name,
        prefix_map: &mut NamespacePrefixMap,
    ) -> Result {
        // If the require well-formed flag is set (its value is true), and this node has no documentElement (the
        // documentElement attribute's value is null), then throw an exception; the serialization of this node would
        // not be a well-formed document.
        if self.require_well_formed
            && !core::iter::successors(document.first_child(), |child| child.next_sibling()).any(NodeRef::is_element)
        {
            return Err(XmlSerializationException::DocumentWithoutDocumentElement);
        }

        // Otherwise, run the following steps:
        // 1. Let serialized document be an empty string.
        // 2. For each child child of node, in tree order, run the XML serialization algorithm on the child passing
        //    along the provided arguments, and append the result to serialized document.
        // 3. Return the value of serialized document.
        self.serialize_children(document, namespace, prefix_map)
    }

    /// https://w3c.github.io/DOM-Parsing/#xml-serializing-a-comment-node
    fn serialize_comment(&mut self, comment: NodeRef) -> Result {
        let data = comment.read(self.main_thread).data().units();

        // If the require well-formed flag is set (its value is true), and node's data contains characters that are not
        // matched by the XML Char production or contains "--" (two adjacent U+002D HYPHEN-MINUS characters) or that
        // ends with a "-" (U+002D HYPHEN-MINUS) character, then throw an exception; the serialization of this node's
        // data would not be well-formed.
        if self.require_well_formed {
            // FIXME: Check comment's data against the XML Char production.

            if units_contain_ascii_string(data, "--") {
                return Err(XmlSerializationException::CommentContainsDoubleHyphen);
            }

            if units_end_with_ascii(data, b'-') {
                return Err(XmlSerializationException::CommentEndsWithHyphen);
            }
        }

        // Otherwise, return the concatenation of "<!--", node's data, and "-->".
        append_ascii(self.markup, "<!--");
        append(self.markup, data);
        append_ascii(self.markup, "-->");
        Ok(())
    }

    /// https://w3c.github.io/DOM-Parsing/#xml-serializing-a-text-node
    fn serialize_text(&mut self, text: NodeRef) -> Result {
        let data = text.read(self.main_thread).data().units();

        // 1. If the require well-formed flag is set (its value is true), and node's data contains characters that are
        //    not matched by the XML Char production, then throw an exception; the serialization of this node's data
        //    would not be well-formed.
        if self.require_well_formed && !is_made_of_valid_xml_chars(data) {
            return Err(XmlSerializationException::TextContainsInvalidCharacter);
        }

        // 2. Let markup be the value of node's data.
        // 3. Replace any occurrences of "&" in markup by "&amp;".
        // 4. Replace any occurrences of "<" in markup by "&lt;".
        // 5. Replace any occurrences of ">" in markup by "&gt;".
        for code_unit in code_units(data).1 {
            match code_unit {
                0x26 => append_ascii(self.markup, "&amp;"),
                0x3C => append_ascii(self.markup, "&lt;"),
                0x3E => append_ascii(self.markup, "&gt;"),
                _ => self.markup.push(code_unit),
            }
        }

        // 6. Return the value of markup.
        Ok(())
    }

    /// https://w3c.github.io/DOM-Parsing/#xml-serializing-a-documentfragment-node
    fn serialize_document_fragment(
        &mut self,
        document_fragment: NodeRef,
        namespace: &mut Name,
        prefix_map: &mut NamespacePrefixMap,
    ) -> Result {
        // 1. Let markup the empty string.
        // 2. For each child child of node, in tree order, run the XML serialization algorithm on the child given
        //    namespace, prefix map, a reference to prefix index, and flag require well-formed. Concatenate the result
        //    to markup.
        // 3. Return the value of markup.
        self.serialize_children(document_fragment, namespace, prefix_map)
    }

    /// https://w3c.github.io/DOM-Parsing/#xml-serializing-a-documenttype-node
    fn serialize_document_type(&mut self, document_type: NodeRef) -> Result {
        let core = document_type.document_type_core().expect("the node is a doctype");
        let public_id = core.public_id().units();
        let system_id = core.system_id().units();

        if self.require_well_formed {
            // FIXME: 1. If the require well-formed flag is true and the node's publicId attribute contains characters
            //           that are not matched by the XML PubidChar production, then throw an exception; the
            //           serialization of this node would not be a well-formed document type declaration.

            // 2. If the require well-formed flag is true and the node's systemId attribute contains characters that are
            //    not matched by the XML Char production or that contains both a """ (U+0022 QUOTATION MARK) and a "'"
            //    (U+0027 APOSTROPHE), then throw an exception; the serialization of this node would not be a
            //    well-formed document type declaration.
            // FIXME: Check systemId against the XML Char production.
            if units_contain_ascii(system_id, b'"') && units_contain_ascii(system_id, b'\'') {
                return Err(XmlSerializationException::DoctypeSystemIdContainsBothQuotes);
            }
        }

        // 3. Let markup be an empty string.
        // 4. Append the string "<!DOCTYPE" to markup.
        // 5. Append " " (U+0020 SPACE) to markup.
        append_ascii(self.markup, "<!DOCTYPE ");

        // 6. Append the value of the node's name attribute to markup. For a node belonging to an HTML document, the
        //    value will be all lowercase.
        append(self.markup, core.name().units());

        // 7. If the node's publicId is not the empty string then append the following, in the order listed, to markup:
        if !public_id.is_empty() {
            // 1. " " (U+0020 SPACE);
            // 2. The string "PUBLIC";
            // 3. " " (U+0020 SPACE);
            append_ascii(self.markup, " PUBLIC ");

            // 4. the serialization of the ID node's public ID.
            serialization_of_the_id(self.markup, public_id);
        }

        // 8. If the node's systemId is not the empty string and the node's publicId is set to the empty string, then
        //    append the following, in the order listed, to markup:
        if !system_id.is_empty() && public_id.is_empty() {
            // 1. " " (U+0020 SPACE);
            // 2. The string "SYSTEM".
            append_ascii(self.markup, " SYSTEM");
        }

        // 9. If the node's systemId is not the empty string then append the following, in the order listed, to markup:
        if !system_id.is_empty() {
            // 1. " " (U+0020 SPACE);
            append_ascii(self.markup, " ");

            // 2. the serialization of the ID node's system ID.
            serialization_of_the_id(self.markup, system_id);
        }

        // 10. Append ">" (U+003E GREATER-THAN SIGN) to markup.
        append_ascii(self.markup, ">");

        // 11. Return the value of markup.
        Ok(())
    }

    /// https://w3c.github.io/DOM-Parsing/#dfn-xml-serializing-a-processinginstruction-node
    fn serialize_processing_instruction(&mut self, processing_instruction: NodeRef) -> Result {
        let target = processing_instruction
            .processing_instruction_core()
            .expect("the node is a processing instruction")
            .target()
            .units();
        let data = processing_instruction.read(self.main_thread).data().units();

        if self.require_well_formed {
            // 1. If the require well-formed flag is set (its value is true), and node's target contains a ":" (U+003A
            //    COLON) character or is an ASCII case-insensitive match for the string "xml", then throw an exception;
            //    the serialization of this node's target would not be well-formed.
            if units_contain_ascii(target, b':') {
                return Err(XmlSerializationException::ProcessingInstructionTargetContainsColon);
            }

            if equals_ignoring_ascii_case(target, Utf16StringUnits::Ascii(b"xml")) {
                return Err(XmlSerializationException::ProcessingInstructionTargetIsXml);
            }

            // 2. If the require well-formed flag is set (its value is true), and node's data contains characters that
            //    are not matched by the XML Char production or contains the string "?>" (U+003F QUESTION MARK, U+003E
            //    GREATER-THAN SIGN), then throw an exception; the serialization of this node's data would not be
            //    well-formed.
            // FIXME: Check data against the XML Char production.
            if units_contain_ascii_string(data, "?>") {
                return Err(XmlSerializationException::ProcessingInstructionDataContainsTerminator);
            }
        }

        // 3. Let markup be the concatenation of the following, in the order listed:
        // 1. "<?" (U+003C LESS-THAN SIGN, U+003F QUESTION MARK);
        append_ascii(self.markup, "<?");

        // 2. The value of node's target;
        append(self.markup, target);

        // 3. " " (U+0020 SPACE);
        append_ascii(self.markup, " ");

        // 4. The value of node's data;
        append(self.markup, data);

        // 5. "?>" (U+003F QUESTION MARK, U+003E GREATER-THAN SIGN).
        append_ascii(self.markup, "?>");

        // 4. Return the value of markup.
        Ok(())
    }

    /// https://w3c.github.io/DOM-Parsing/#xml-serializing-a-cdatasection-node
    fn serialize_cdata_section(&mut self, cdata_section: NodeRef) -> Result {
        let data = cdata_section.read(self.main_thread).data().units();

        // AD-HOC: Data containing "]]>" would end the section early, so it isn't well-formed.
        if self.require_well_formed && units_contain_ascii_string(data, "]]>") {
            return Err(XmlSerializationException::CDATASectionDataContainsEndDelimiter);
        }

        // 1. Let markup be the concatenation of "<![CDATA[", node's data, and "]]>".
        append_ascii(self.markup, "<![CDATA[");
        append(self.markup, data);
        append_ascii(self.markup, "]]>");

        // 2. Return markup.
        Ok(())
    }
}

/// The XML serialization of `node` given `require_well_formed`, or with `children_only`, the concatenation of the XML
/// serializations of each of its children, which the fragment serializing algorithm steps produce for innerHTML.
/// Returns the raw word of the markup, owned, or 0 where it threw, which `exception` then names. Runs no script.
/// https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_xml_serialization(
    node: &NodeCell,
    require_well_formed: bool,
    children_only: bool,
    exception: &mut XmlSerializationException,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    let mut markup = Vec::new();
    let serialized = match children_only {
        // AD-HOC: XML serialization algorithm returns the "outer" XML serialization of the node.
        //         For inner, concatenate the serialization of all children.
        true => core::iter::successors(node.first_child(), |child| child.next_sibling())
            .try_for_each(|child| xml_serialization(&mut main_thread, child, require_well_formed, &mut markup)),
        false => xml_serialization(&mut main_thread, node, require_well_formed, &mut markup),
    };
    match serialized {
        Ok(()) => {
            *exception = XmlSerializationException::None;
            ak::Utf16String::from_utf16(&markup).into_raw()
        }
        Err(error) => {
            *exception = error;
            0
        }
    }
}

/// The XML serialization of each child of `node` given `require_well_formed`, concatenated, as the fragment serializing
/// algorithm steps take it for a node of an XML document.
/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-serializing-algorithm-steps
pub(crate) fn xml_serialization_of_children(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    require_well_formed: bool,
) -> core::result::Result<Vec<u16>, XmlSerializationException> {
    let mut markup = Vec::new();
    core::iter::successors(node.first_child(), |child| child.next_sibling())
        .try_for_each(|child| xml_serialization(main_thread, child, require_well_formed, &mut markup))?;
    Ok(markup)
}

/// The XML serialization of `node`, the root that serializeToString() is given.
/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-xmlserializer-serializetostring
pub(crate) fn serialize_to_string(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
) -> core::result::Result<ak::Utf16String, XmlSerializationException> {
    // 1. Return the XML serialization of root given false.
    let mut markup = Vec::new();
    xml_serialization(main_thread, node, false, &mut markup)?;
    Ok(ak::Utf16String::from_utf16(&markup))
}
