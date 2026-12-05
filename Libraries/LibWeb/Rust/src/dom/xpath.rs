/*
 * Copyright (c) 2025, Johannes Gustafsson <johannesgu@outlook.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The evaluation of XPath 1.0 expressions over the DOM, https://www.w3.org/TR/1999/REC-xpath-19991116/
//!
//! LibXML's crate compiles an expression into a flat program, which an [`Expression`] holds with the namespaces its
//! prefixes resolved to. Evaluating one walks the program over the tree of the context node.
//!
//! NB: The node-sets of an evaluation hold their nodes in plain vectors. Every node an evaluation reaches is in the
//!     tree of the context node or of its document, which the caller keeps alive and which nothing changes while the
//!     evaluation runs, or is an Attr node of an element of either tree, which the element's NamedNodeMap keeps alive
//!     once it is made. So the nodes stay alive and in place however the Attr nodes the evaluation makes allocate.

use core::cell::Cell;
use core::cmp::Ordering;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use hashbrown::HashMap;
use hashbrown::HashSet;
use libxml_rust::xpath::Program;
use libxml_rust::xpath::Step;
use libxml_rust::xpath::axis;
use libxml_rust::xpath::function;
use libxml_rust::xpath::kind;
use libxml_rust::xpath::test;
use smallvec::SmallVec;

use super::attr::ensure_attribute_node_at;
use super::attributes::HTML_NAMESPACE;
use super::attributes::synchronize_attribute;
use super::hooks;
use super::id_map::for_each_element_with_id;
use super::node::NodeCell;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_core::NodeType;
use super::node_interface::text_content;
use super::node_ref::NodeRef;
use super::qualified_name::XML_NAMESPACE;
use super::qualified_name::XMLNS_NAMESPACE;
use super::queries::DOCUMENT_POSITION_DISCONNECTED;
use super::queries::DOCUMENT_POSITION_FOLLOWING;
use super::queries::DOCUMENT_POSITION_PRECEDING;
use super::queries::compare_document_position;
use super::queries::descendant_text_content;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use super::strings::FlyStringField;
use super::strings::equals_ignoring_ascii_case;
use super::strings::units_equal;
use super::strings::units_equal_ascii;
use super::strings::units_slice;
use super::tree_version;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

// https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult
pub const ANY_TYPE: u16 = 0;
pub const NUMBER_TYPE: u16 = 1;
pub const STRING_TYPE: u16 = 2;
pub const BOOLEAN_TYPE: u16 = 3;
pub const UNORDERED_NODE_ITERATOR_TYPE: u16 = 4;
pub const ORDERED_NODE_ITERATOR_TYPE: u16 = 5;
pub const UNORDERED_NODE_SNAPSHOT_TYPE: u16 = 6;
pub const ORDERED_NODE_SNAPSHOT_TYPE: u16 = 7;
pub const ANY_UNORDERED_NODE_TYPE: u16 = 8;
pub const FIRST_ORDERED_NODE_TYPE: u16 = 9;

/// What a step's node test compares names to.
struct Name {
    local_name: ak::Utf16FlyString,
    namespace: Option<ak::Utf16FlyString>,
}

/// An XPath 1.0 expression, compiled and with its namespace prefixes resolved.
pub struct Expression {
    program: Program,
    /// One per step of the program.
    names: Vec<Name>,
    /// The string literals, by the node they are.
    strings: HashMap<u32, ak::Utf16String>,
}

/// Why an expression did not compile.
pub enum CompileError<E> {
    /// The text is no expression, or one this cannot evaluate, with a message for the SyntaxError to throw.
    Syntax(&'static str),
    /// Resolving the namespace prefix that the string is failed, as the resolver says.
    Prefix(ak::Utf16String, E),
}

/// Why an expression could not be evaluated, with the exception to throw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvaluateError {
    /// A NotSupportedError: a document fragment or a doctype is no node of XPath's data model.
    ContextNodeNotSupported,
    /// A NotSupportedError: the result type is none XPathResult has.
    InvalidResultType,
    /// A SyntaxError: a value that is not a node-set was used as one.
    NotANodeSet,
    /// A TypeError: a result type of nodes was asked of an expression that does not select nodes.
    DoesNotSelectNodes,
}

impl EvaluateError {
    pub fn message(self) -> &'static str {
        match self {
            Self::ContextNodeNotSupported => "The node cannot be the context node of an XPath expression",
            Self::InvalidResultType => "Invalid XPath result type",
            Self::NotANodeSet => "The XPath expression uses a value that is not a node-set as one",
            Self::DoesNotSelectNodes => "The XPath expression does not select nodes",
        }
    }
}

/// What evaluating an expression for a result type gives.
pub enum Outcome {
    Boolean(bool),
    Number(f64),
    String(ak::Utf16String),
    /// Nodes in document order, unless the result type is ANY_UNORDERED_NODE_TYPE, which live in the trees of
    /// `context_root` and `searched_document`, see the module. An iterator over them watches both trees where id()
    /// searched the document from a context node outside it.
    Nodes {
        nodes: Vec<NonNull<NodeCell>>,
        context_root: NonNull<NodeCell>,
        searched_document: Option<NonNull<NodeCell>>,
    },
}

// https://www.w3.org/TR/xml/#NT-S
// Not ASCII whitespace as HTML has it: a form feed is no white space in XML.
fn is_xml_whitespace(code_unit: u16) -> bool {
    matches!(code_unit, 0x20 | 0x09 | 0x0A | 0x0D)
}

/// The bytes of the code units as WTF-8, which is UTF-8 that encodes a lone surrogate as it would encode the code
/// point of the same value, as the XPath compiler reads an expression.
fn wtf8_from_units(units: Utf16StringUnits<'_>) -> Vec<u8> {
    match units {
        Utf16StringUnits::Ascii(bytes) => bytes.to_vec(),
        Utf16StringUnits::Latin1(bytes) => {
            let mut result = Vec::with_capacity(bytes.len() * 2);
            for &byte in bytes {
                let mut buffer = [0; 4];
                result.extend_from_slice(char::from(byte).encode_utf8(&mut buffer).as_bytes());
            }
            result
        }
        Utf16StringUnits::Utf16(units) => {
            let mut result = Vec::with_capacity(units.len() * 3);
            for code_point in char::decode_utf16(units.iter().copied()) {
                let code_point = code_point.map_or_else(|error| u32::from(error.unpaired_surrogate()), u32::from);
                push_wtf8(&mut result, code_point);
            }
            result
        }
    }
}

fn push_wtf8(result: &mut Vec<u8>, code_point: u32) {
    match code_point {
        0..=0x7F => result.push(code_point as u8),
        0x80..=0x7FF => result.extend_from_slice(&[0xC0 | (code_point >> 6) as u8, 0x80 | (code_point & 0x3F) as u8]),
        0x800..=0xFFFF => result.extend_from_slice(&[
            0xE0 | (code_point >> 12) as u8,
            0x80 | ((code_point >> 6) & 0x3F) as u8,
            0x80 | (code_point & 0x3F) as u8,
        ]),
        _ => result.extend_from_slice(&[
            0xF0 | (code_point >> 18) as u8,
            0x80 | ((code_point >> 12) & 0x3F) as u8,
            0x80 | ((code_point >> 6) & 0x3F) as u8,
            0x80 | (code_point & 0x3F) as u8,
        ]),
    }
}

/// The code units of WTF-8 bytes, which are a part of an expression the compiler checked.
fn utf16_from_wtf8(bytes: &[u8]) -> Vec<u16> {
    let mut result = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let lead = bytes[index];
        let (length, initial) = match lead {
            0x00..=0x7F => (1, u32::from(lead)),
            0xC0..=0xDF => (2, u32::from(lead & 0x1F)),
            0xE0..=0xEF => (3, u32::from(lead & 0x0F)),
            _ => (4, u32::from(lead & 0x07)),
        };
        let code_point = bytes[index + 1..(index + length).min(bytes.len())]
            .iter()
            .fold(initial, |code_point, byte| (code_point << 6) | u32::from(byte & 0x3F));
        index += length;
        if code_point >= 0x10000 {
            let offset = code_point - 0x10000;
            result.push(0xD800 | (offset >> 10) as u16);
            result.push(0xDC00 | (offset & 0x3FF) as u16);
        } else {
            result.push(code_point as u16);
        }
    }
    result
}

fn utf16_string_from_wtf8(bytes: &[u8]) -> ak::Utf16String {
    match core::str::from_utf8(bytes) {
        Ok(string) => ak::Utf16String::from_utf8(string),
        Err(_) => ak::Utf16String::from_utf16(&utf16_from_wtf8(bytes)),
    }
}

fn utf16_fly_string_from_wtf8(bytes: &[u8]) -> ak::Utf16FlyString {
    match core::str::from_utf8(bytes) {
        Ok(string) => ak::Utf16FlyString::from_utf8(string),
        Err(_) => ak::Utf16FlyString::from_utf16(&utf16_from_wtf8(bytes)),
    }
}

impl Expression {
    /// Compiles the expression whose code units are `source`, resolving each namespace prefix it uses with `resolve`.
    pub fn compile<E>(
        source: Utf16StringUnits<'_>,
        resolve: impl FnMut(ak::Utf16String) -> Result<ak::Utf16FlyString, E>,
    ) -> Result<Self, CompileError<E>> {
        Self::compile_wtf8(&wtf8_from_units(source), resolve)
    }

    /// Compiles the expression whose text is the WTF-8 `bytes`, resolving each namespace prefix it uses with
    /// `resolve`.
    fn compile_wtf8<E>(
        bytes: &[u8],
        mut resolve: impl FnMut(ak::Utf16String) -> Result<ak::Utf16FlyString, E>,
    ) -> Result<Self, CompileError<E>> {
        let Ok(program) = libxml_rust::xpath::compile(bytes) else {
            return Err(CompileError::Syntax("Invalid XPath expression"));
        };
        let text = |offset: u32, length: u32| &bytes[offset as usize..(offset + length) as usize];

        let mut strings = HashMap::new();
        for (index, &node_kind) in program.kinds.iter().enumerate() {
            if node_kind == kind::VARIABLE {
                return Err(CompileError::Syntax("XPath variable references are not supported"));
            }
            if node_kind == kind::STRING {
                strings.insert(
                    index as u32,
                    utf16_string_from_wtf8(text(program.a[index], program.b[index])),
                );
            }
        }

        // The resolver is script and can tell in what order it is asked, so ask in the order the prefixes are written.
        let mut names = Vec::with_capacity(program.steps.len());
        let mut steps_with_prefix = Vec::new();
        for (index, step) in program.steps.iter().enumerate() {
            names.push(Name {
                local_name: utf16_fly_string_from_wtf8(text(step.local_offset, step.local_length)),
                namespace: None,
            });
            if step.prefix_length != 0 {
                steps_with_prefix.push(index);
            }
        }
        steps_with_prefix.sort_by_key(|&index| program.steps[index].prefix_offset);
        for index in steps_with_prefix {
            let step = &program.steps[index];
            let prefix = utf16_string_from_wtf8(text(step.prefix_offset, step.prefix_length));
            match resolve(prefix.clone()) {
                Ok(namespace) => names[index].namespace = Some(namespace),
                Err(error) => return Err(CompileError::Prefix(prefix, error)),
            }
        }

        Ok(Self {
            program,
            names,
            strings,
        })
    }

    /// Evaluates the expression with `context` as the context node, for the result type `result_type`.
    ///
    /// # Safety
    ///
    /// The node must be live, the caller must keep it alive for as long as it holds the nodes of the outcome, and the
    /// call must be made on the main thread.
    pub unsafe fn evaluate(&self, context: &NodeCell, result_type: u16) -> Result<Outcome, EvaluateError> {
        // SAFETY: Guaranteed by the caller.
        let mut main_thread = unsafe { main_thread() };
        // SAFETY: The node is live.
        let context = unsafe { NodeRef::from_cell(context, &main_thread) };
        self.evaluate_with(&mut main_thread, context, result_type)
    }

    fn evaluate_with(
        &self,
        main_thread: &mut MainThread<'_>,
        context: NodeRef,
        result_type: u16,
    ) -> Result<Outcome, EvaluateError> {
        // A document fragment or a doctype is no node of XPath's data model.
        if matches!(
            context.node_type(),
            NodeType::DOCUMENT_FRAGMENT_NODE | NodeType::DOCUMENT_TYPE_NODE
        ) {
            return Err(EvaluateError::ContextNodeNotSupported);
        }
        if result_type > FIRST_ORDERED_NODE_TYPE {
            return Err(EvaluateError::InvalidResultType);
        }

        let mut evaluator = Evaluator {
            main_thread,
            expression: self,
            had_type_error: false,
            searched_document: false,
        };
        let value = evaluator.evaluate(
            self.program.root,
            &Context {
                node: context,
                position: 1,
                size: 1,
            },
        );
        if evaluator.had_type_error {
            return Err(EvaluateError::NotANodeSet);
        }

        let value = match result_type {
            ANY_TYPE => value,
            NUMBER_TYPE => Value::Number(evaluator.number_of(&value)),
            STRING_TYPE => Value::String(evaluator.string_of(&value)),
            BOOLEAN_TYPE => Value::Boolean(to_boolean(&value)),
            _ => {
                if !matches!(value, Value::NodeSet(_)) {
                    return Err(EvaluateError::DoesNotSelectNodes);
                }
                value
            }
        };

        Ok(match value {
            Value::Boolean(boolean) => Outcome::Boolean(boolean),
            Value::Number(number) => Outcome::Number(number),
            Value::String(string) => Outcome::String(string),
            Value::NodeSet(mut set) => {
                // OPTIMIZATION: A result that only ever gives out one node holds just that node, and one that may give
                //               out any node of the set doesn't have the set sorted to pick it.
                if result_type != ANY_UNORDERED_NODE_TYPE {
                    evaluator.sort_in_document_order(&mut set);
                }
                if matches!(result_type, ANY_UNORDERED_NODE_TYPE | FIRST_ORDERED_NODE_TYPE) {
                    set.nodes.truncate(1);
                }
                Outcome::Nodes {
                    nodes: set.nodes.into_iter().map(|node| NonNull::from(node.cell())).collect(),
                    context_root: NonNull::from(root_of(context).cell()),
                    searched_document: evaluator
                        .searched_document
                        .then(|| NonNull::from(context.document().cell())),
                }
            }
        })
    }
}

/// The version of the tree `root` heads, which moves whenever the tree changes.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
pub unsafe fn version_of_tree(root: &NodeCell) -> u64 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let root = unsafe { NodeRef::from_cell(root, &main_thread) };
    tree_version::later_version(root)
}

/// The outcome of locating nodes with an XPath expression for WebDriver.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocateNodesOutcome {
    Located,
    /// Evaluating the expression threw a "SyntaxError" DOMException.
    SyntaxError,
    /// Evaluating the expression threw another exception.
    OtherError,
}

/// Appends the nodes the expression whose UTF-8 text is the `length` bytes at `selector` selects with `context` as the
/// context node to `result`, in document order, as evaluating it with no resolver for ORDERED_NODE_SNAPSHOT_TYPE does,
/// for WebDriver's locating nodes using XPath.
/// https://w3c.github.io/webdriver-bidi/#locate-nodes-using-xpath
///
/// # Safety
///
/// The node must be live, the bytes live for the call, `result` the core of a DOM::RootedNodeList that lives for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_xpath_locate_nodes(
    context: &NodeCell,
    selector: *const u8,
    length: usize,
    result: &RootedNodeListCore,
) -> LocateNodesOutcome {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let context = unsafe { NodeRef::from_cell(context, &main_thread) };
    // SAFETY: The bytes live for the call.
    let selector = unsafe { ak::slice_from_raw_parts(selector, length) };
    // SAFETY: The list lives for the call, and nothing else uses it.
    let mut result = unsafe { RootedNodes::from_core(result) };

    // A prefix has no namespace without a resolver, which throws a "NamespaceError" DOMException.
    let expression = match Expression::compile_wtf8(selector, |_| Err(())) {
        Ok(expression) => expression,
        Err(CompileError::Syntax(_)) => return LocateNodesOutcome::SyntaxError,
        Err(CompileError::Prefix(..)) => return LocateNodesOutcome::OtherError,
    };
    match expression.evaluate_with(&mut main_thread, context, ORDERED_NODE_SNAPSHOT_TYPE) {
        Ok(Outcome::Nodes { nodes, .. }) => {
            for node in nodes {
                // SAFETY: The nodes of the outcome live in the trees of the context node and of its document, which the
                //         caller keeps alive.
                result.push(unsafe { NodeRef::from_cell_unchecked(node) });
            }
            LocateNodesOutcome::Located
        }
        Ok(_) => unreachable!("a node result type selects nodes"),
        Err(EvaluateError::NotANodeSet) => LocateNodesOutcome::SyntaxError,
        Err(_) => LocateNodesOutcome::OtherError,
    }
}

/// A set of nodes without duplicates. If it isn't sorted, its order means nothing.
struct NodeSet {
    nodes: Vec<NodeRef>,
    is_in_document_order: bool,
}

impl NodeSet {
    fn new() -> Self {
        Self {
            nodes: Vec::new(),
            is_in_document_order: true,
        }
    }

    fn of(node: NodeRef) -> Self {
        Self {
            nodes: vec![node],
            is_in_document_order: true,
        }
    }
}

enum Value {
    Boolean(bool),
    Number(f64),
    String(ak::Utf16String),
    NodeSet(NodeSet),
}

struct Context {
    node: NodeRef,
    position: usize,
    size: usize,
}

/// The node as a key of a set of nodes.
fn key(node: NodeRef) -> usize {
    core::ptr::from_ref(node.cell()).addr()
}

fn is_attribute(node: NodeRef) -> bool {
    node.node_type() == NodeType::ATTRIBUTE_NODE
}

/// The element of the Attr node, or none for any other node.
fn owner_element_of(node: NodeRef) -> Option<NodeRef> {
    node.attr_core()?.owner_element()
}

// An attribute isn't a child of its element, but its element is its parent.
fn parent_of(node: NodeRef) -> Option<NodeRef> {
    if is_attribute(node) {
        return owner_element_of(node);
    }
    node.parent()
}

fn root_of(node: NodeRef) -> NodeRef {
    parent_of(node).map_or(node, NodeRef::root)
}

// The order of `a` and `b` in document order, where an element's attributes come after it and before its children.
fn document_order(a: NodeRef, b: NodeRef) -> Ordering {
    let position = compare_document_position(b, a);
    if position & DOCUMENT_POSITION_DISCONNECTED != 0 {
        return key(root_of(a)).cmp(&key(root_of(b)));
    }
    if position & DOCUMENT_POSITION_PRECEDING != 0 {
        Ordering::Less
    } else if position & DOCUMENT_POSITION_FOLLOWING != 0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// The node after this one in tree order, within the inclusive descendants of `stay_within` where one is given.
fn next_in_pre_order(node: NodeRef, stay_within: Option<NodeRef>) -> Option<NodeRef> {
    if let Some(first_child) = node.first_child() {
        return Some(first_child);
    }
    let mut current = node;
    loop {
        if Some(current) == stay_within {
            return None;
        }
        if let Some(next_sibling) = current.next_sibling() {
            return Some(next_sibling);
        }
        current = current.parent()?;
    }
}

/// The node before this one in tree order.
fn previous_in_pre_order(node: NodeRef) -> Option<NodeRef> {
    let Some(mut current) = node.previous_sibling() else {
        return node.parent();
    };
    while let Some(last_child) = current.last_child() {
        current = last_child;
    }
    Some(current)
}

fn namespace_matches(namespace: Option<&FlyStringField>, name: Option<&ak::Utf16FlyString>) -> bool {
    namespace.map(FlyStringField::raw_identity) == name.map(ak::Utf16FlyString::raw_identity)
}

fn namespace_is(namespace: Option<&FlyStringField>, expected: &str) -> bool {
    namespace.is_some_and(|namespace| units_equal_ascii(namespace.units(), expected))
}

fn to_boolean(value: &Value) -> bool {
    match value {
        Value::Boolean(boolean) => *boolean,
        Value::Number(number) => *number != 0.0 && !number.is_nan(),
        Value::String(string) => !string.is_empty(),
        Value::NodeSet(set) => !set.nodes.is_empty(),
    }
}

/// The number as script writes one, except that it never has an exponent.
fn number_to_string(number: f64) -> ak::Utf16String {
    if number.is_nan() {
        return ak::Utf16String::from_ascii(b"NaN");
    }
    if number == 0.0 {
        return ak::Utf16String::from_ascii(b"0");
    }
    if number.is_infinite() {
        return ak::Utf16String::from_ascii(if number > 0.0 { b"Infinity" } else { b"-Infinity" });
    }
    let ak::DecimalExponentialForm {
        sign,
        fraction,
        exponent,
    } = ak::convert_to_decimal_exponential_form(number, ak::RemoveTrailingZeroes::Yes);
    let digits = fraction.to_string();
    let digits = digits.as_bytes();
    let k = digits.len() as i32;
    let n = exponent + k;
    let mut result = Vec::with_capacity(digits.len() + n.unsigned_abs() as usize + 3);
    if sign {
        result.push(b'-');
    }
    if n >= k {
        result.extend_from_slice(digits);
        result.resize(result.len() + (n - k) as usize, b'0');
    } else if n > 0 {
        result.extend_from_slice(&digits[..n as usize]);
        result.push(b'.');
        result.extend_from_slice(&digits[n as usize..]);
    } else {
        result.extend_from_slice(b"0.");
        result.resize(result.len() + n.unsigned_abs() as usize, b'0');
        result.extend_from_slice(digits);
    }
    ak::Utf16String::from_ascii(&result)
}

fn units_length(units: Utf16StringUnits<'_>) -> usize {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.len(),
        Utf16StringUnits::Utf16(units) => units.len(),
    }
}

fn code_unit_at(units: Utf16StringUnits<'_>, index: usize) -> u16 {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => u16::from(units[index]),
        Utf16StringUnits::Utf16(units) => units[index],
    }
}

fn string_from_units(units: Utf16StringUnits<'_>) -> ak::Utf16String {
    match units {
        Utf16StringUnits::Ascii(units) => ak::Utf16String::from_ascii(units),
        Utf16StringUnits::Latin1(units) => ak::Utf16String::from_latin1(units),
        Utf16StringUnits::Utf16(units) => ak::Utf16String::from_utf16(units),
    }
}

/// The offset of the first occurrence of `needle` in `haystack`.
fn find(haystack: Utf16StringUnits<'_>, needle: Utf16StringUnits<'_>) -> Option<usize> {
    let haystack_length = units_length(haystack);
    let needle_length = units_length(needle);
    if needle_length > haystack_length {
        return None;
    }
    if needle_length == 0 {
        return Some(0);
    }
    // OPTIMIZATION: Only the offsets that hold the first code unit of the needle are compared in full.
    let first_code_unit = code_unit_at(needle, 0);
    (0..=haystack_length - needle_length).find(|&offset| {
        code_unit_at(haystack, offset) == first_code_unit
            && units_equal(units_slice(haystack, offset, offset + needle_length), needle)
    })
}

fn find_code_unit(haystack: Utf16StringUnits<'_>, needle: u16) -> Option<usize> {
    (0..units_length(haystack)).find(|&offset| code_unit_at(haystack, offset) == needle)
}

/// A string made of code units appended one at a time, kept one byte per code unit for as long as that holds them.
struct StringBuilder {
    latin1: Vec<u8>,
    utf16: Option<Vec<u16>>,
}

impl StringBuilder {
    fn new() -> Self {
        Self {
            latin1: Vec::new(),
            utf16: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.latin1.is_empty() && self.utf16.as_ref().is_none_or(Vec::is_empty)
    }

    fn append_code_unit(&mut self, code_unit: u16) {
        if let Some(utf16) = &mut self.utf16 {
            utf16.push(code_unit);
            return;
        }
        if let Ok(byte) = u8::try_from(code_unit) {
            self.latin1.push(byte);
            return;
        }
        let mut utf16: Vec<u16> = self.latin1.iter().map(|&byte| u16::from(byte)).collect();
        utf16.push(code_unit);
        self.utf16 = Some(utf16);
    }

    fn append(&mut self, units: Utf16StringUnits<'_>) {
        for index in 0..units_length(units) {
            self.append_code_unit(code_unit_at(units, index));
        }
    }

    fn to_string(&self) -> ak::Utf16String {
        match &self.utf16 {
            Some(utf16) => ak::Utf16String::from_utf16(utf16),
            None => ak::Utf16String::from_latin1(&self.latin1),
        }
    }
}

// https://www.w3.org/TR/1999/REC-xpath-19991116/#function-number
fn string_to_number(string: Utf16StringUnits<'_>) -> f64 {
    // Number ::= Digits ('.' Digits?)? | '.' Digits, with an optional minus sign before it and white space around it.
    // That is what a number is to Rust's parser too, once exponents and plus signs are out of the way.
    let length = units_length(string);
    let start = (0..length)
        .find(|&index| !is_xml_whitespace(code_unit_at(string, index)))
        .unwrap_or(length);
    let end = (start..length)
        .rfind(|&index| !is_xml_whitespace(code_unit_at(string, index)))
        .map_or(start, |index| index + 1);
    let mut ascii = SmallVec::<[u8; 32]>::new();
    for index in start..end {
        let code_unit = code_unit_at(string, index);
        if !matches!(code_unit, 0x30..=0x39 | 0x2E | 0x2D) {
            return f64::NAN;
        }
        ascii.push(code_unit as u8);
    }
    // SAFETY: The bytes are ASCII digits, full stops and hyphen-minus signs.
    unsafe { core::str::from_utf8_unchecked(&ascii) }
        .parse::<f64>()
        .unwrap_or(f64::NAN)
}

// https://www.w3.org/TR/1999/REC-xpath-19991116/#function-normalize-space
fn normalize_space(string: Utf16StringUnits<'_>) -> ak::Utf16String {
    let mut builder = StringBuilder::new();
    let mut pending_space = false;
    for index in 0..units_length(string) {
        let code_unit = code_unit_at(string, index);
        if is_xml_whitespace(code_unit) {
            pending_space = !builder.is_empty();
            continue;
        }
        if pending_space {
            builder.append_code_unit(u16::from(b' '));
        }
        pending_space = false;
        builder.append_code_unit(code_unit);
    }
    builder.to_string()
}

// https://www.w3.org/TR/1999/REC-xpath-19991116/#function-round
fn round_number(number: f64) -> f64 {
    if !number.is_finite() {
        return number;
    }
    if number.is_sign_negative() && number >= -0.5 {
        return -0.0;
    }
    // Not floor(number + 0.5): the sum is rounded itself, which takes the number just below a half up to one and an
    // odd integer too large to have a fraction up to the next even one.
    let rounded = number.floor();
    if number - rounded >= 0.5 {
        rounded + 1.0
    } else {
        rounded
    }
}

fn compare_numbers(node_kind: u8, left: f64, right: f64) -> bool {
    match node_kind {
        kind::EQUAL => left == right,
        kind::NOT_EQUAL => left != right,
        kind::LESS => left < right,
        kind::LESS_OR_EQUAL => left <= right,
        kind::GREATER => left > right,
        kind::GREATER_OR_EQUAL => left >= right,
        _ => unreachable!("a comparison is one of the comparison kinds"),
    }
}

fn is_equality(node_kind: u8) -> bool {
    node_kind == kind::EQUAL || node_kind == kind::NOT_EQUAL
}

// The comparison with its operands the other way around: a < b is b > a.
fn mirrored(node_kind: u8) -> u8 {
    match node_kind {
        kind::LESS => kind::GREATER,
        kind::LESS_OR_EQUAL => kind::GREATER_OR_EQUAL,
        kind::GREATER => kind::LESS,
        kind::GREATER_OR_EQUAL => kind::LESS_OR_EQUAL,
        _ => node_kind,
    }
}

fn is_reverse_axis(step_axis: u8) -> bool {
    matches!(
        step_axis,
        axis::ANCESTOR | axis::ANCESTOR_OR_SELF | axis::PRECEDING | axis::PRECEDING_SIBLING
    )
}

/// Calls `callback` with each node on `step_axis` of `context`, nearest first: in document order for a forward axis and
/// in reverse document order for a reverse one.
fn for_each_node_on_axis(
    main_thread: &mut MainThread<'_>,
    step_axis: u8,
    context: NodeRef,
    mut callback: impl FnMut(NodeRef),
) {
    let attribute = is_attribute(context);

    match step_axis {
        axis::SELF => callback(context),
        axis::CHILD => {
            let mut child = context.first_child();
            while let Some(node) = child {
                callback(node);
                child = node.next_sibling();
            }
        }
        axis::DESCENDANT | axis::DESCENDANT_OR_SELF => {
            if step_axis == axis::DESCENDANT_OR_SELF {
                callback(context);
            }
            let mut current = context.first_child();
            while let Some(node) = current {
                callback(node);
                current = next_in_pre_order(node, Some(context));
            }
        }
        axis::PARENT => {
            if let Some(parent) = parent_of(context) {
                callback(parent);
            }
        }
        axis::ANCESTOR | axis::ANCESTOR_OR_SELF => {
            if step_axis == axis::ANCESTOR_OR_SELF {
                callback(context);
            }
            let mut current = parent_of(context);
            while let Some(node) = current {
                callback(node);
                current = node.parent();
            }
        }
        axis::FOLLOWING_SIBLING => {
            let mut current = context.next_sibling();
            while let Some(node) = current {
                callback(node);
                current = node.next_sibling();
            }
        }
        axis::PRECEDING_SIBLING => {
            let mut current = context.previous_sibling();
            while let Some(node) = current {
                callback(node);
                current = node.previous_sibling();
            }
        }
        axis::FOLLOWING => {
            let mut current = None;
            if attribute {
                // What follows an attribute starts with its element's children.
                if let Some(element) = owner_element_of(context) {
                    current = next_in_pre_order(element, None);
                }
            } else {
                // What follows a node starts after its last descendant.
                let mut ancestor = Some(context);
                while let Some(node) = ancestor
                    && current.is_none()
                {
                    current = node.next_sibling();
                    ancestor = node.parent();
                }
            }
            while let Some(node) = current {
                callback(node);
                current = next_in_pre_order(node, None);
            }
        }
        axis::PRECEDING => {
            // Everything before the node except its ancestors.
            let Some(mut node) = (if attribute {
                owner_element_of(context)
            } else {
                Some(context)
            }) else {
                return;
            };
            while let Some(parent) = node.parent() {
                let mut current = previous_in_pre_order(node).expect("a node with a parent has a previous node");
                while current != parent {
                    callback(current);
                    current = previous_in_pre_order(current).expect("a descendant has a previous node");
                }
                node = parent;
            }
        }
        axis::ATTRIBUTE => {
            if !context.is_element() {
                return;
            }
            for_each_attribute_node(main_thread, context, |attribute| {
                // A namespace declaration is a namespace node in XPath's data model, not an attribute.
                let core = attribute.attr_core().expect("an attribute is an Attr node");
                if !namespace_is(core.qualified_name().namespace(), XMLNS_NAMESPACE) {
                    callback(attribute);
                }
            });
        }
        // The DOM has no namespace nodes.
        axis::NAMESPACE => {}
        _ => unreachable!("the compiler makes only steps of the axes there are"),
    }
}

/// Calls `callback` with the Attr node of each attribute of `element`, in the order of its attribute list, making those
/// it has none of yet, as the NamedNodeMap of the element gives them out.
fn for_each_attribute_node(main_thread: &mut MainThread<'_>, element: NodeRef, mut callback: impl FnMut(NodeRef)) {
    synchronize_attribute(main_thread, element, || true);
    let attribute_count = |element: NodeRef| {
        element
            .element_core()
            .expect("only an element has attributes")
            .attributes()
            .len()
    };
    if attribute_count(element) == 0 {
        return;
    }
    if element.attribute_map_core().is_none() {
        hooks::ensure_attribute_map(main_thread, element);
    }
    let mut index = 0;
    while index < attribute_count(element) {
        callback(ensure_attribute_node_at(main_thread, element, index));
        index += 1;
    }
}

// Unlike getElementById(), id() selects every element that has the id.
fn for_each_element_with_id_in(root: NodeRef, id: Utf16StringUnits<'_>, mut callback: impl FnMut(NodeRef)) {
    if root.node_type() == NodeType::DOCUMENT_NODE {
        for_each_element_with_id(root, id, callback);
        return;
    }
    let mut current = Some(root);
    while let Some(node) = current {
        if node
            .element_core()
            .and_then(|core| core.id())
            .is_some_and(|element_id| units_equal(element_id.units(), id))
        {
            callback(node);
        }
        current = node.next_in_subtree(root);
    }
}

fn node_matches(step: &Step, name: &Name, node: NodeRef) -> bool {
    match step.test {
        test::NODE => return true,
        test::TEXT => {
            return matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE);
        }
        test::COMMENT => return node.node_type() == NodeType::COMMENT_NODE,
        test::PROCESSING_INSTRUCTION => return node.processing_instruction_core().is_some(),
        test::PROCESSING_INSTRUCTION_WITH_TARGET => {
            return node
                .processing_instruction_core()
                .is_some_and(|core| core.target().raw_identity() == name.local_name.raw_identity());
        }
        test::ANY_NAME | test::ANY_NAME_IN_NAMESPACE | test::NAME => {}
        _ => unreachable!("the compiler makes only the node tests there are"),
    }

    let is_html_document = || node.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0;

    // A name test only matches nodes of its axis' principal type: attributes on the attribute axis and elements
    // on every other.
    let any_name = step.test != test::NAME;
    if step.axis == axis::ATTRIBUTE {
        let qualified_name = node
            .attr_core()
            .expect("the attribute axis has only attributes")
            .qualified_name();
        if any_name {
            return name.namespace.is_none() || namespace_matches(qualified_name.namespace(), name.namespace.as_ref());
        }
        // https://html.spec.whatwg.org/multipage/infrastructure.html#interactions-with-xpath-and-xslt
        // An attribute of an HTML element in an HTML document is matched without regard to ASCII case.
        if name.namespace.is_none() && qualified_name.namespace().is_none() && is_html_document() {
            let element_is_html = owner_element_of(node).is_some_and(|element| {
                let element_core = element.element_core().expect("an Attr node's element is an element");
                namespace_is(element_core.qualified_name().namespace(), HTML_NAMESPACE)
            });
            if element_is_html {
                return equals_ignoring_ascii_case(qualified_name.local_name().units(), name.local_name.as_units());
            }
        }
        return qualified_name.local_name().raw_identity() == name.local_name.raw_identity()
            && namespace_matches(qualified_name.namespace(), name.namespace.as_ref());
    }

    let Some(element_core) = node.element_core() else {
        return false;
    };
    let qualified_name = element_core.qualified_name();
    if any_name {
        return name.namespace.is_none() || namespace_matches(qualified_name.namespace(), name.namespace.as_ref());
    }
    let local_name_is = || qualified_name.local_name().raw_identity() == name.local_name.raw_identity();
    // https://html.spec.whatwg.org/multipage/infrastructure.html#interactions-with-xpath-and-xslt
    // In an HTML document, a name without a prefix is one in the HTML namespace, and it is matched to an HTML
    // element's name without regard to ASCII case.
    if is_html_document() {
        if namespace_is(qualified_name.namespace(), HTML_NAMESPACE) {
            return name
                .namespace
                .as_ref()
                .is_none_or(|namespace| units_equal_ascii(namespace.as_units(), HTML_NAMESPACE))
                && equals_ignoring_ascii_case(qualified_name.local_name().units(), name.local_name.as_units());
        }
        return name.namespace.is_some()
            && local_name_is()
            && namespace_matches(qualified_name.namespace(), name.namespace.as_ref());
    }
    local_name_is() && namespace_matches(qualified_name.namespace(), name.namespace.as_ref())
}

struct Evaluator<'a, 'm> {
    main_thread: &'a mut MainThread<'m>,
    expression: &'a Expression,
    /// Whether a value that isn't a node-set was used where only a node-set makes sense.
    had_type_error: bool,
    /// Whether id() selected in the tree of the context node's document, which the context node is not in.
    searched_document: bool,
}

impl Evaluator<'_, '_> {
    fn program(&self) -> &Program {
        &self.expression.program
    }

    fn list(&self, first: u32, count: u32) -> SmallVec<[u32; 4]> {
        SmallVec::from_slice(&self.program().lists[first as usize..(first + count) as usize])
    }

    fn node_set_of(&mut self, value: Value) -> NodeSet {
        if let Value::NodeSet(set) = value {
            return set;
        }
        self.had_type_error = true;
        NodeSet::new()
    }

    // https://www.w3.org/TR/1999/REC-xpath-19991116/#data-model
    fn string_value(&mut self, node: NodeRef) -> ak::Utf16String {
        // A document's text content is null, but the string-value of a root node is all the text in it.
        if node.node_type() == NodeType::DOCUMENT_NODE {
            return descendant_text_content(self.main_thread, node);
        }
        text_content(self.main_thread, node).unwrap_or_default()
    }

    fn string_of(&mut self, value: &Value) -> ak::Utf16String {
        match value {
            Value::Boolean(boolean) => ak::Utf16String::from_ascii(if *boolean { b"true" } else { b"false" }),
            // A number is written the way script writes one, except that it never has an exponent.
            Value::Number(number) => number_to_string(*number),
            Value::String(string) => string.clone(),
            Value::NodeSet(set) => match first_in_document_order(set) {
                Some(first) => self.string_value(first),
                None => ak::Utf16String::default(),
            },
        }
    }

    fn number_of(&mut self, value: &Value) -> f64 {
        match value {
            Value::Boolean(boolean) => {
                if *boolean {
                    1.0
                } else {
                    0.0
                }
            }
            Value::Number(number) => *number,
            Value::String(string) => string_to_number(string.as_units()),
            Value::NodeSet(_) => {
                let string = self.string_of(value);
                string_to_number(string.as_units())
            }
        }
    }

    fn string_value_number(&mut self, node: NodeRef) -> f64 {
        let string = self.string_value(node);
        string_to_number(string.as_units())
    }

    // Compares two values of which neither is a node-set.
    fn compare_simple_values(&mut self, node_kind: u8, left: &Value, right: &Value) -> bool {
        if is_equality(node_kind) {
            let equal = if matches!(left, Value::Boolean(_)) || matches!(right, Value::Boolean(_)) {
                to_boolean(left) == to_boolean(right)
            } else if matches!(left, Value::Number(_)) || matches!(right, Value::Number(_)) {
                self.number_of(left) == self.number_of(right)
            } else {
                let (Value::String(left), Value::String(right)) = (left, right) else {
                    unreachable!("values that are neither booleans nor numbers are strings");
                };
                left == right
            };
            return equal == (node_kind == kind::EQUAL);
        }
        let left = self.number_of(left);
        let right = self.number_of(right);
        compare_numbers(node_kind, left, right)
    }

    // https://www.w3.org/TR/1999/REC-xpath-19991116/#booleans
    fn compare_values(&mut self, node_kind: u8, left: &Value, right: &Value) -> bool {
        let Value::NodeSet(left_set) = left else {
            if !matches!(right, Value::NodeSet(_)) {
                return self.compare_simple_values(node_kind, left, right);
            }
            return self.compare_values(mirrored(node_kind), right, left);
        };

        // A node-set compares true to a value if one of its nodes does.
        match right {
            Value::Boolean(_) => {
                let left = Value::Boolean(to_boolean(left));
                return self.compare_simple_values(node_kind, &left, right);
            }
            Value::Number(number) => {
                for &node in &left_set.nodes {
                    let node_number = self.string_value_number(node);
                    if compare_numbers(node_kind, node_number, *number) {
                        return true;
                    }
                }
                return false;
            }
            Value::String(_) => {
                for &node in &left_set.nodes {
                    let node_string = Value::String(self.string_value(node));
                    if self.compare_simple_values(node_kind, &node_string, right) {
                        return true;
                    }
                }
                return false;
            }
            Value::NodeSet(_) => {}
        }

        // Two node-sets compare true if a node of one and a node of the other do.
        let Value::NodeSet(right_set) = right else {
            unreachable!("the other values are handled above");
        };
        if left_set.nodes.is_empty() || right_set.nodes.is_empty() {
            return false;
        }
        if node_kind == kind::EQUAL {
            // OPTIMIZATION: Look each string of one set up in the other, which is the common way to join two sets.
            let mut right_strings = HashSet::with_capacity(right_set.nodes.len());
            for &node in &right_set.nodes {
                right_strings.insert(self.string_value(node));
            }
            for &node in &left_set.nodes {
                if right_strings.contains(&self.string_value(node)) {
                    return true;
                }
            }
            return false;
        }
        if node_kind == kind::NOT_EQUAL {
            // OPTIMIZATION: Some two strings differ unless every node of both sets has the same one, so each node is
            //               looked at once, and no pair of them is.
            let first = self.string_value(left_set.nodes[0]);
            for set in [left_set, right_set] {
                for &node in &set.nodes {
                    if self.string_value(node) != first {
                        return true;
                    }
                }
            }
            return false;
        }

        // OPTIMIZATION: Some number of one set is less than some number of the other exactly if its smallest is less
        //               than the other's largest, so each node is looked at once, and no pair of them is. A node that is
        //               no number compares false to everything, and so does a set of nothing but such nodes.
        let mut range_of = |set: &NodeSet| {
            let (mut smallest, mut largest) = (f64::NAN, f64::NAN);
            for &node in &set.nodes {
                let number = self.string_value_number(node);
                if number.is_nan() {
                    continue;
                }
                if smallest.is_nan() || number < smallest {
                    smallest = number;
                }
                if largest.is_nan() || number > largest {
                    largest = number;
                }
            }
            (smallest, largest)
        };
        let (left_smallest, left_largest) = range_of(left_set);
        let (right_smallest, right_largest) = range_of(right_set);
        if node_kind == kind::LESS || node_kind == kind::LESS_OR_EQUAL {
            return compare_numbers(node_kind, left_smallest, right_largest);
        }
        compare_numbers(node_kind, left_largest, right_smallest)
    }

    fn sort_in_document_order(&mut self, set: &mut NodeSet) {
        if set.is_in_document_order {
            return;
        }
        set.is_in_document_order = true;

        // Comparing two nodes costs their depth plus the width of the tree where their paths part, so sorting by
        // comparison is only for sets small enough that walking the tree would cost more.
        const LARGEST_SET_TO_SORT_BY_COMPARING: usize = 16;
        if set.nodes.len() <= LARGEST_SET_TO_SORT_BY_COMPARING {
            set.nodes.sort_unstable_by(|&a, &b| document_order(a, b));
            return;
        }

        // OPTIMIZATION: Walk the trees the nodes are in once, and pick the set's nodes out as they come by.
        let mut members = HashSet::with_capacity(set.nodes.len());
        let mut roots: Vec<NodeRef> = Vec::new();
        let mut has_attributes = false;
        for &node in &set.nodes {
            members.insert(key(node));
            has_attributes |= is_attribute(node);
            let root = root_of(node);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        roots.sort_unstable_by_key(|&root| key(root));

        let remaining = Cell::new(set.nodes.len());
        set.nodes.clear();
        let nodes = &mut set.nodes;
        let mut visit = |node: NodeRef| {
            if members.contains(&key(node)) {
                nodes.push(node);
                remaining.set(remaining.get() - 1);
            }
        };
        for root in roots {
            let mut current = Some(root);
            while let Some(node) = current
                && remaining.get() > 0
            {
                visit(node);
                if has_attributes && node.is_element() {
                    for_each_attribute_node(self.main_thread, node, &mut visit);
                }
                current = next_in_pre_order(node, None);
            }
        }
        assert_eq!(remaining.get(), 0, "the walk finds every node of the set");
    }

    fn predicate_holds(&mut self, predicate: u32, context: &Context) -> bool {
        let value = self.evaluate(predicate, context);
        // A number is short for a test of the position: [3] is [position() = 3].
        if let Value::Number(number) = value {
            return number == context.position as f64;
        }
        to_boolean(&value)
    }

    // Narrows `nodes`, which are in the order their positions count in, to those that each of `predicates` holds for.
    fn apply_predicates(&mut self, predicates: &[u32], nodes: &mut Vec<NodeRef>) {
        for &predicate in predicates {
            let mut kept = 0;
            let size = nodes.len();
            for index in 0..size {
                let context = Context {
                    node: nodes[index],
                    position: index + 1,
                    size,
                };
                if self.predicate_holds(predicate, &context) {
                    nodes[kept] = nodes[index];
                    kept += 1;
                }
            }
            nodes.truncate(kept);
        }
    }

    // https://www.w3.org/TR/1999/REC-xpath-19991116/#location-paths
    fn apply_steps(&mut self, mut input: NodeSet, first_step: u32, step_count: u32) -> NodeSet {
        let expression = self.expression;
        for step_index in first_step..first_step + step_count {
            let step = &expression.program.steps[step_index as usize];
            let name = &expression.names[step_index as usize];
            let step_axis = step.axis;
            let predicates = self.list(step.first_predicate, step.predicate_count);

            // Two context nodes can only reach the same node on an axis that goes past a context node's own children.
            let several_contexts = input.nodes.len() > 1;
            let can_repeat = several_contexts && !matches!(step_axis, axis::SELF | axis::CHILD | axis::ATTRIBUTE);

            let mut output = NodeSet::new();
            let mut seen = HashSet::new();
            let mut matches = Vec::new();
            for &context_node in &input.nodes {
                matches.clear();
                for_each_node_on_axis(self.main_thread, step_axis, context_node, |node| {
                    if node_matches(step, name, node) {
                        matches.push(node);
                    }
                });
                self.apply_predicates(&predicates, &mut matches);
                for &node in &matches {
                    if !can_repeat || seen.insert(key(node)) {
                        output.nodes.push(node);
                    }
                }
            }

            if !several_contexts {
                // OPTIMIZATION: What one context node selects on a reverse axis is in reverse document order, so
                //               turning it around saves sorting it later.
                if is_reverse_axis(step_axis) {
                    output.nodes.reverse();
                }
            } else {
                output.is_in_document_order = output.nodes.len() < 2
                    || (input.is_in_document_order && matches!(step_axis, axis::SELF | axis::ATTRIBUTE));
            }
            input = output;
        }
        input
    }

    fn string_argument(&mut self, arguments: &[u32], index: usize, context: &Context) -> ak::Utf16String {
        if index < arguments.len() {
            let value = self.evaluate(arguments[index], context);
            return self.string_of(&value);
        }
        self.string_value(context.node)
    }

    fn number_argument(&mut self, arguments: &[u32], index: usize, context: &Context) -> f64 {
        let value = self.evaluate(arguments[index], context);
        self.number_of(&value)
    }

    // The node a function like name() is about: the first of its argument, or the context node if it has none.
    fn node_argument(&mut self, arguments: &[u32], context: &Context) -> Option<NodeRef> {
        let Some(&argument) = arguments.first() else {
            return Some(context.node);
        };
        if let Value::NodeSet(set) = self.evaluate(argument, context) {
            return first_in_document_order(&set);
        }
        // Nothing converts a boolean, a number or a string to a node-set.
        self.had_type_error = true;
        None
    }

    // https://www.w3.org/TR/1999/REC-xpath-19991116/#corelib
    fn call_function(&mut self, function: u32, arguments: &[u32], context: &Context) -> Value {
        match function {
            function::LAST => Value::Number(context.size as f64),
            function::POSITION => Value::Number(context.position as f64),
            function::COUNT => {
                let value = self.evaluate(arguments[0], context);
                Value::Number(self.node_set_of(value).nodes.len() as f64)
            }
            function::ID => {
                let value = self.evaluate(arguments[0], context);
                self.function_id(&value, context)
            }
            function::LOCAL_NAME => {
                let node = self.node_argument(arguments, context);
                Value::String(node.map_or_else(ak::Utf16String::default, |node| {
                    if let Some(core) = node.element_core() {
                        return core.qualified_name().local_name().to_fly_string().into();
                    }
                    if let Some(core) = node.attr_core() {
                        return core.qualified_name().local_name().to_fly_string().into();
                    }
                    if let Some(core) = node.processing_instruction_core() {
                        return core.target().to_fly_string().into();
                    }
                    ak::Utf16String::default()
                }))
            }
            function::NAMESPACE_URI => {
                let node = self.node_argument(arguments, context);
                let namespace = node.and_then(|node| {
                    if let Some(core) = node.element_core() {
                        return core.qualified_name().namespace().map(FlyStringField::to_fly_string);
                    }
                    let core = node.attr_core()?;
                    core.qualified_name().namespace().map(FlyStringField::to_fly_string)
                });
                Value::String(namespace.map_or_else(ak::Utf16String::default, Into::into))
            }
            function::NAME => {
                let node = self.node_argument(arguments, context);
                Value::String(node.map_or_else(ak::Utf16String::default, |node| {
                    if let Some(core) = node.element_core() {
                        return core.qualified_name().as_string().to_fly_string().into();
                    }
                    if let Some(core) = node.attr_core() {
                        return core.qualified_name().as_string().to_fly_string().into();
                    }
                    if let Some(core) = node.processing_instruction_core() {
                        return core.target().to_fly_string().into();
                    }
                    ak::Utf16String::default()
                }))
            }
            function::STRING => Value::String(self.string_argument(arguments, 0, context)),
            function::CONCAT => {
                let mut builder = StringBuilder::new();
                for index in 0..arguments.len() {
                    let string = self.string_argument(arguments, index, context);
                    builder.append(string.as_units());
                }
                Value::String(builder.to_string())
            }
            function::STARTS_WITH => {
                let haystack = self.string_argument(arguments, 0, context);
                let needle = self.string_argument(arguments, 1, context);
                let needle_length = needle.length_in_code_units();
                Value::Boolean(
                    needle.is_empty()
                        || (needle_length <= haystack.length_in_code_units()
                            && units_equal(units_slice(haystack.as_units(), 0, needle_length), needle.as_units())),
                )
            }
            function::CONTAINS => {
                let haystack = self.string_argument(arguments, 0, context);
                let needle = self.string_argument(arguments, 1, context);
                Value::Boolean(needle.is_empty() || find(haystack.as_units(), needle.as_units()).is_some())
            }
            function::SUBSTRING_BEFORE => {
                let haystack = self.string_argument(arguments, 0, context);
                let needle = self.string_argument(arguments, 1, context);
                if needle.is_empty() {
                    return Value::String(ak::Utf16String::default());
                }
                let Some(offset) = find(haystack.as_units(), needle.as_units()) else {
                    return Value::String(ak::Utf16String::default());
                };
                Value::String(string_from_units(units_slice(haystack.as_units(), 0, offset)))
            }
            function::SUBSTRING_AFTER => {
                let haystack = self.string_argument(arguments, 0, context);
                let needle = self.string_argument(arguments, 1, context);
                if needle.is_empty() {
                    return Value::String(haystack);
                }
                let Some(offset) = find(haystack.as_units(), needle.as_units()) else {
                    return Value::String(ak::Utf16String::default());
                };
                let length = haystack.length_in_code_units();
                Value::String(string_from_units(units_slice(
                    haystack.as_units(),
                    offset + needle.length_in_code_units(),
                    length,
                )))
            }
            function::SUBSTRING => {
                let source = self.string_argument(arguments, 0, context);
                let start = round_number(self.number_argument(arguments, 1, context));
                let end = start
                    + if arguments.len() == 3 {
                        round_number(self.number_argument(arguments, 2, context))
                    } else {
                        f64::INFINITY
                    };
                if start.is_nan() || end.is_nan() {
                    return Value::String(ak::Utf16String::default());
                }
                // Positions count from one, and the end is the position after the last character.
                let length = source.length_in_code_units() as f64;
                let first = start.clamp(1.0, length + 1.0);
                let last = end.clamp(first, length + 1.0);
                Value::String(string_from_units(units_slice(
                    source.as_units(),
                    first as usize - 1,
                    last as usize - 1,
                )))
            }
            function::STRING_LENGTH => {
                Value::Number(self.string_argument(arguments, 0, context).length_in_code_units() as f64)
            }
            function::NORMALIZE_SPACE => {
                let string = self.string_argument(arguments, 0, context);
                Value::String(normalize_space(string.as_units()))
            }
            function::TRANSLATE => {
                let source = self.string_argument(arguments, 0, context);
                let from = self.string_argument(arguments, 1, context);
                let to = self.string_argument(arguments, 2, context);
                let (source, from, to) = (source.as_units(), from.as_units(), to.as_units());
                let mut builder = StringBuilder::new();
                for index in 0..units_length(source) {
                    let code_unit = code_unit_at(source, index);
                    match find_code_unit(from, code_unit) {
                        None => builder.append_code_unit(code_unit),
                        Some(offset) if offset < units_length(to) => builder.append_code_unit(code_unit_at(to, offset)),
                        Some(_) => {}
                    }
                }
                Value::String(builder.to_string())
            }
            function::BOOLEAN => {
                let value = self.evaluate(arguments[0], context);
                Value::Boolean(to_boolean(&value))
            }
            function::NOT => {
                let value = self.evaluate(arguments[0], context);
                Value::Boolean(!to_boolean(&value))
            }
            function::TRUE => Value::Boolean(true),
            function::FALSE => Value::Boolean(false),
            function::LANG => {
                let language = self.string_argument(arguments, 0, context);
                Value::Boolean(function_lang(&language, context))
            }
            function::NUMBER => {
                if arguments.is_empty() {
                    return Value::Number(self.string_value_number(context.node));
                }
                Value::Number(self.number_argument(arguments, 0, context))
            }
            function::SUM => {
                let value = self.evaluate(arguments[0], context);
                let mut sum = 0.0;
                for node in self.node_set_of(value).nodes {
                    sum += self.string_value_number(node);
                }
                Value::Number(sum)
            }
            function::FLOOR => Value::Number(self.number_argument(arguments, 0, context).floor()),
            function::CEILING => Value::Number(self.number_argument(arguments, 0, context).ceil()),
            function::ROUND => Value::Number(round_number(self.number_argument(arguments, 0, context))),
            _ => unreachable!("the compiler makes only calls of the functions there are"),
        }
    }

    // https://www.w3.org/TR/1999/REC-xpath-19991116/#function-id
    fn function_id(&mut self, argument: &Value, context: &Context) -> Value {
        // The ids are the white space separated words of the argument, or of each node's string-value if it is a
        // node-set.
        let lists: Vec<ak::Utf16String> = match argument {
            Value::NodeSet(set) => set.nodes.iter().map(|&node| self.string_value(node)).collect(),
            _ => vec![self.string_of(argument)],
        };

        let mut result = NodeSet::new();
        result.is_in_document_order = false;
        let mut root = root_of(context.node);
        if root.node_type() != NodeType::DOCUMENT_NODE && !root.is_shadow_root() {
            root = context.node.document();
            self.searched_document = true;
        }
        let mut seen = HashSet::new();
        for ids in lists {
            let normalized = normalize_space(ids.as_units());
            let units = normalized.as_units();
            let length = units_length(units);
            let mut start = 0;
            while start < length {
                let end = (start..length)
                    .find(|&index| code_unit_at(units, index) == u16::from(b' '))
                    .unwrap_or(length);
                if end > start {
                    for_each_element_with_id_in(root, units_slice(units, start, end), |element| {
                        if seen.insert(key(element)) {
                            result.nodes.push(element);
                        }
                    });
                }
                start = end + 1;
            }
        }
        Value::NodeSet(result)
    }

    // The binary operators are the first kinds there are.
    fn is_binary_operator(node_kind: u8) -> bool {
        node_kind <= kind::UNION
    }

    fn evaluate(&mut self, mut index: u32, context: &Context) -> Value {
        // The binary operators associate to the left, so "1 + 1 + 1" is a tree in which each operator is the left
        // operand of the next: as deep as the expression is long, which nothing limits. So the left operands are
        // followed in a loop, and only what the compiler limits the nesting of is evaluated by recursion.
        let mut operators = SmallVec::<[u32; 8]>::new();
        while Self::is_binary_operator(self.program().kinds[index as usize]) {
            operators.push(index);
            index = self.program().a[index as usize];
        }
        let mut value = self.evaluate_operand(index, context);
        while let Some(operator) = operators.pop() {
            value = self.apply_binary_operator(operator, value, context);
        }
        value
    }

    // Evaluates the binary operator at `index`, whose left operand has the value `left`.
    fn apply_binary_operator(&mut self, index: u32, left: Value, context: &Context) -> Value {
        let node_kind = self.program().kinds[index as usize];
        let b = self.program().b[index as usize];

        match node_kind {
            kind::OR => Value::Boolean(
                to_boolean(&left) || {
                    let right = self.evaluate(b, context);
                    to_boolean(&right)
                },
            ),
            kind::AND => Value::Boolean(
                to_boolean(&left) && {
                    let right = self.evaluate(b, context);
                    to_boolean(&right)
                },
            ),
            kind::EQUAL
            | kind::NOT_EQUAL
            | kind::LESS
            | kind::LESS_OR_EQUAL
            | kind::GREATER
            | kind::GREATER_OR_EQUAL => {
                let right = self.evaluate(b, context);
                Value::Boolean(self.compare_values(node_kind, &left, &right))
            }
            kind::ADD | kind::SUBTRACT | kind::MULTIPLY | kind::DIVIDE | kind::MODULO => {
                let left_number = self.number_of(&left);
                let right = self.evaluate(b, context);
                let right_number = self.number_of(&right);
                Value::Number(match node_kind {
                    kind::ADD => left_number + right_number,
                    kind::SUBTRACT => left_number - right_number,
                    kind::MULTIPLY => left_number * right_number,
                    kind::DIVIDE => left_number / right_number,
                    _ => left_number % right_number,
                })
            }
            kind::UNION => {
                let mut result = self.node_set_of(left);
                let right = self.evaluate(b, context);
                let right = self.node_set_of(right);
                if right.nodes.is_empty() {
                    return Value::NodeSet(result);
                }
                let mut seen: HashSet<usize> = result.nodes.iter().map(|&node| key(node)).collect();
                for node in right.nodes {
                    if seen.insert(key(node)) {
                        result.nodes.push(node);
                    }
                }
                result.is_in_document_order = result.nodes.len() < 2;
                Value::NodeSet(result)
            }
            _ => unreachable!("evaluate() takes only binary operators apart"),
        }
    }

    // Evaluates the node at `index`, which is anything but a binary operator.
    fn evaluate_operand(&mut self, index: u32, context: &Context) -> Value {
        let program = self.program();
        let node_kind = program.kinds[index as usize];
        let a = program.a[index as usize];
        let b = program.b[index as usize];
        let c = program.c[index as usize];

        match node_kind {
            kind::NEGATE => {
                let value = self.evaluate(a, context);
                Value::Number(-self.number_of(&value))
            }
            kind::NUMBER => Value::Number(program.numbers[a as usize]),
            kind::STRING => Value::String(
                self.expression
                    .strings
                    .get(&index)
                    .expect("every string literal has its string")
                    .clone(),
            ),
            // An expression with a variable reference doesn't compile, as there is no way to give it a value.
            kind::VARIABLE => unreachable!("an expression with a variable reference does not compile"),
            kind::FUNCTION => {
                let arguments = self.list(b, c);
                self.call_function(a, &arguments, context)
            }
            kind::FILTER => {
                // The positions in a filter's predicates count in document order.
                let value = self.evaluate(a, context);
                let mut set = self.node_set_of(value);
                self.sort_in_document_order(&mut set);
                let predicates = self.list(b, c);
                self.apply_predicates(&predicates, &mut set.nodes);
                Value::NodeSet(set)
            }
            kind::RELATIVE_PATH => Value::NodeSet(self.apply_steps(NodeSet::of(context.node), b, c)),
            // The root is that of the tree the context node is in, which needn't be a document.
            kind::ABSOLUTE_PATH => Value::NodeSet(self.apply_steps(NodeSet::of(root_of(context.node)), b, c)),
            kind::EXPRESSION_PATH => {
                let value = self.evaluate(a, context);
                let set = self.node_set_of(value);
                Value::NodeSet(self.apply_steps(set, b, c))
            }
            // evaluate() takes the binary operators apart.
            _ => unreachable!("evaluate() takes the binary operators apart"),
        }
    }
}

fn first_in_document_order(set: &NodeSet) -> Option<NodeRef> {
    let mut first = *set.nodes.first()?;
    if !set.is_in_document_order {
        for &node in &set.nodes {
            if document_order(node, first).is_lt() {
                first = node;
            }
        }
    }
    Some(first)
}

// https://www.w3.org/TR/1999/REC-xpath-19991116/#function-lang
fn function_lang(language: &ak::Utf16String, context: &Context) -> bool {
    let start = if is_attribute(context.node) {
        parent_of(context.node)
    } else {
        Some(context.node)
    };
    let mut current = start;
    while let Some(node) = current {
        current = node.parent();
        let Some(element_core) = node.element_core() else {
            continue;
        };
        let Some(xml_lang) = element_core.attributes().iter().find(|attribute| {
            let name = attribute.name();
            namespace_is(name.namespace(), XML_NAMESPACE) && units_equal_ascii(name.local_name().units(), "lang")
        }) else {
            continue;
        };
        // The nearest xml:lang decides: it has to be the language, or the language and a suffix that starts with a
        // hyphen.
        let value = xml_lang.value().units();
        let length = language.length_in_code_units();
        if units_length(value) < length {
            return false;
        }
        if !equals_ignoring_ascii_case(units_slice(value, 0, length), language.as_units()) {
            return false;
        }
        return units_length(value) == length || code_unit_at(value, length) == u16::from(b'-');
    }
    false
}
