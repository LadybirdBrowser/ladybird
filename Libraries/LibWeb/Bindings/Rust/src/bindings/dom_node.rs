/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOM nodes as the bindings of the members of the node interfaces that are implemented in Rust hold them: the C++
//! object behind a wrapper, found and checked without calling into C++, as the C++ bindings find it with impl_from(),
//! and handed to libweb_rust's entry points for the bindings, libweb_rust::dom::bindings.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, Object, Realm, ThrowCompletionOr, Trace, Value, Visitor, Vm, wrappable_of,
};
use libweb_rust::dom::bindings::{
    self as dom_bindings, CollectionFilter, HookException, NodeOrString, NodeOrStringKind, NodesOrStringsMethod,
    PreInsertValidity,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::qualified_name;

use crate::bindings::conversions::{CppInterface, ToJs};
use crate::bindings::interface::{ConstructedCppObject, SecurityCheckType, perform_a_security_check};
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::services::{
    web_bindings_throw_hook_exception, web_bindings_wrap_wrappable, web_css_realm_document,
};
use crate::bindings::{CallContext, Exception, WebIdlResult};

/// A node that a binding runs on, receives or returns, as the start of its cell.
///
/// NB: A DomNode lives only on the stack, where the conservative scan recognizes the start of the node's cell and
///     keeps the node alive, as it does for a GC::Ref<DOM::Node> in C++. Nothing that the collector does not scan holds
///     one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DomNode(NonNull<NodeCell>);

impl DomNode {
    /// The node whose cell starts at `cell`.
    ///
    /// # Safety
    ///
    /// `cell` must be the start of a live node.
    #[inline(always)]
    pub(crate) unsafe fn from_cell(cell: &NodeCell) -> Self {
        Self(NonNull::from(cell))
    }

    #[inline(always)]
    pub(crate) fn cell(&self) -> &NodeCell {
        // SAFETY: A DomNode holds a live node, see above.
        unsafe { self.0.as_ref() }
    }

    /// The start of the node's cell, the DOM::Node, which the engine functions of LibWeb take.
    #[inline(always)]
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr().cast()
    }

    /// The node whose cell starts at `node`, if it is not null.
    ///
    /// # Safety
    ///
    /// `node` must be null or the start of a live node.
    #[inline(always)]
    pub(crate) unsafe fn from_ptr(node: *mut c_void) -> Option<Self> {
        NonNull::new(node.cast()).map(Self)
    }

    /// The node of the class `class`, or of one that descends from it, that the object wraps, if it is a wrapper of
    /// one.
    #[inline(always)]
    pub(crate) fn of_wrapper(object: &Object, class: NodeClassId) -> Option<Self> {
        let wrappable = wrappable_of(object)?;
        // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, which its wrapper keeps
        //         alive.
        let class_id = unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) };
        class_id.is_a(class).then(|| Self(wrappable.cast()))
    }
}

// SAFETY: Visits the node in place, which keeps it where it is, as the list that holds the handle cannot be rewritten.
//         A sequence of nodes that a binding returns holds them in a MarkedVec while their wrappers are made.
unsafe impl Trace for DomNode {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: A DomNode holds a live node, see above.
        unsafe { visitor.visit_foreign_cell(self.0.cast()) };
    }
}

/// The node an attribute or an operation of a node interface runs on, if the this value is a wrapper of a node of
/// `class`, the class of the interface, with the wrapper's realm. A nullish this value stands for the global object of
/// the current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_node(
    vm: &Vm,
    class: NodeClassId,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomNode, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(node) = DomNode::of_wrapper(&object, class) {
            return Ok((node, object.shape().realm()));
        }
    }
    this_is_not_a_node(vm, this_value, name, identifier, check_type)
}

#[cold]
#[inline(never)]
fn this_is_not_a_node(
    vm: &Vm,
    this_value: Value,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomNode, Gc<Realm>)> {
    // NB: This runs after the check above, which no Window or Location object passes.
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}

/// A node of `class`, the class of the interface `name`, converted from a JS value,
/// https://webidl.spec.whatwg.org/#js-interface
#[inline(always)]
pub(crate) fn to_dom_node(vm: &Vm, value: Value, class: NodeClassId, name: &str) -> ThrowCompletionOr<DomNode> {
    // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform
    //    object.
    if value.is_object()
        && let Some(node) = DomNode::of_wrapper(&value.as_object(), class)
    {
        return Ok(node);
    }
    // 2. Throw a TypeError.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}

/// The wrapper of the node in the wrapper world of the realm of the call context, as Web::Bindings::wrap() finds or
/// creates it. Only a node without a wrapper in the main world, or one wrapped in another world, takes a call into
/// C++.
#[inline(always)]
pub(crate) fn wrap_node(cx: &CallContext, node: DomNode) -> Gc<Object> {
    // SAFETY: A node is a live Bindings::Wrappable.
    unsafe { wrap_wrappable(cx, NonNull::from(node.cell()).cast()) }
}

/// The wrapper of the node in the wrapper world of `realm`, as Web::Bindings::wrap() finds or creates it there.
pub(crate) fn wrap_node_in_realm(realm: Gc<Realm>, node: &NodeCell) -> Gc<Object> {
    // SAFETY: The realm is live, and a node is a live Bindings::GCAllocatedWrappable.
    let wrapper =
        unsafe { web_bindings_wrap_wrappable(realm.as_ptr().cast(), core::ptr::from_ref(node).cast_mut().cast()) };
    let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("LibWeb returns the wrapper of the wrappable");
    // SAFETY: LibWeb returns a live wrapper.
    unsafe { Gc::from_non_null(wrapper) }
}

/// The HTMLCollection rooted at `this` with the filter `filter`, which `this` keeps, and so returns each time, as the
/// attributes of the HTML elements that return a collection with the [SameObject] extended attribute do.
#[inline(always)]
pub(crate) fn kept_collection(this: &DomNode, cx: &CallContext, filter: CollectionFilter) -> CppInterface {
    // SAFETY: The node is live, a collection with the filter is one a node of its interface keeps, and the bindings
    //         run on the main thread.
    let collection = unsafe { dom_bindings::kept_collection(this.cell(), filter) };
    // SAFETY: The node keeps the collection alive, a Bindings::GCAllocatedWrappable whose wrapper is a wrapper of an
    //         HTMLCollection.
    unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, collection)) }
}

/// The wrapper of the Bindings::Wrappable whose cell starts at `wrappable` in the wrapper world of the realm of the
/// call context, as Web::Bindings::wrap() finds or creates it. Only a wrappable without a wrapper in the main world,
/// or one wrapped in another world, takes a call into C++.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::GCAllocatedWrappable.
#[inline(always)]
pub(crate) unsafe fn wrap_wrappable(cx: &CallContext, wrappable: NonNull<c_void>) -> Gc<Object> {
    // SAFETY: Guaranteed by the caller.
    if let Some(wrapper) = unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable) } {
        // SAFETY: The weak reference holds a live wrapper.
        let wrapper = unsafe { Gc::<Object>::from_non_null(wrapper.cast()) };
        // NB: A wrapper in the main world is in a realm of the main world, so a call in the wrapper's own realm needs
        //     no look at the world of the call's realm.
        if wrapper.shape().realm() == cx.realm() || wrapper_world_of(cx.vm(), cx.realm()).is_main_world() {
            return wrapper;
        }
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { wrap_wrappable_in_cpp(cx, wrappable) }
}

/// The object that LibWeb returned, a Bindings::GCAllocatedWrappable whose cell starts at `wrappable`, as its wrapper in
/// the wrapper world of the realm of the call context, if it is not null.
///
/// # Safety
///
/// `wrappable` must be null or the start of the cell of a live Bindings::GCAllocatedWrappable that implements the
/// interface that the IDL names where the value is used.
#[inline(always)]
pub(crate) unsafe fn wrapped_cpp_object(cx: &CallContext, wrappable: *mut c_void) -> Option<CppInterface> {
    let wrappable = NonNull::new(wrappable)?;
    // SAFETY: Guaranteed by the caller.
    Some(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, wrappable)) })
}

#[inline(never)]
unsafe fn wrap_wrappable_in_cpp(cx: &CallContext, wrappable: NonNull<c_void>) -> Gc<Object> {
    // SAFETY: The realm is live, and the caller passes a live Bindings::GCAllocatedWrappable.
    let wrapper = unsafe { web_bindings_wrap_wrappable(cx.realm().as_ptr().cast(), wrappable.as_ptr()) };
    let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("LibWeb returns the wrapper of the wrappable");
    // SAFETY: LibWeb returns a live wrapper.
    unsafe { Gc::from_non_null(wrapper) }
}

/// The current global object's associated Document, in which the constructors of the node interfaces create their
/// nodes.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
pub(crate) fn current_global_object_associated_document(cx: &CallContext) -> DomNode {
    // SAFETY: The realm is live, and its global object is a Window, as the node interfaces are exposed only to Window.
    let document = unsafe { web_css_realm_document(cx.realm().as_ptr().cast()) };
    // SAFETY: LibWeb returns the live associated Document of the Window.
    unsafe { DomNode::from_ptr(document) }.expect("a Window has an associated Document")
}

/// The elements that the legacy factory functions of HTML create.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum LegacyFactoryFunctionElement {
    Audio = 0,
    Image = 1,
    Option = 2,
}

unsafe extern "C" {
    /// Creates an element given the document, the local name of the element, and the HTML namespace.
    fn web_dom_create_element_for_legacy_factory_function(
        document: *mut c_void,
        element: LegacyFactoryFunctionElement,
    ) -> *mut c_void;
}

/// The result of creating an element given the document, the local name of the element, and the HTML namespace, as a
/// legacy factory function of HTML creates it. https://dom.spec.whatwg.org/#concept-create-element
pub(crate) fn create_element_for_legacy_factory_function(
    document: DomNode,
    element: LegacyFactoryFunctionElement,
) -> DomNode {
    // SAFETY: The document is live.
    let element = unsafe { web_dom_create_element_for_legacy_factory_function(document.as_ptr(), element) };
    // SAFETY: LibWeb returns a live element.
    unsafe { DomNode::from_ptr(element) }.expect("LibWeb creates an element")
}

/// Sets an attribute value for the element using the local name and the value, as the attribute's local name, which
/// has no namespace and no prefix, is also its qualified name.
/// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
pub(crate) fn set_an_attribute_value(element: DomNode, local_name: &str, value: Utf16String) {
    // SAFETY: The element is live, and the bindings run on the main thread.
    unsafe { dom_bindings::set_attribute(element.cell(), &Utf16String::from_utf8(local_name), value) };
}

impl ConstructedCppObject for DomNode {
    #[inline(always)]
    fn wrappable(&self) -> NonNull<c_void> {
        self.0.cast()
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for DomNode {
    #[inline(always)]
    fn to_js(self, cx: &CallContext) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(wrap_node(cx, self)))
    }
}

/// (Node or DOMString), which the ParentNode and ChildNode mixins name without a typedef. The bindings convert only
/// arguments to it, whose nodes the arguments of the call keep alive.
pub(crate) enum NodeOrDOMString {
    Node(DomNode),
    DOMString(Utf16String),
}

/// Runs `method`, a method of the ParentNode or ChildNode mixin that takes nodes and strings, on `this` with `nodes`.
pub(crate) fn insert_nodes_or_strings(
    this: &DomNode,
    method: NodesOrStringsMethod,
    nodes: &[NodeOrDOMString],
) -> WebIdlResult<()> {
    let argument = |node_or_string: &NodeOrDOMString| match node_or_string {
        NodeOrDOMString::Node(node) => NodeOrString {
            kind: NodeOrStringKind::Node,
            value: core::ptr::from_ref(node.cell()) as usize,
        },
        NodeOrDOMString::DOMString(string) => NodeOrString {
            kind: NodeOrStringKind::String,
            value: string.raw_identity(),
        },
    };
    // NB: The arguments lent to libweb_rust stay on the stack for as few of them as the C++ bindings kept there.
    const INLINE_CAPACITY: usize = 8;
    let validity = if nodes.len() <= INLINE_CAPACITY {
        let mut arguments = [NodeOrString {
            kind: NodeOrStringKind::String,
            value: 0,
        }; INLINE_CAPACITY];
        for (slot, node_or_string) in arguments.iter_mut().zip(nodes) {
            *slot = argument(node_or_string);
        }
        // SAFETY: The node is live, the nodes and strings of the arguments live for the call, and the bindings run on
        //         the main thread.
        unsafe { dom_bindings::insert_nodes_or_strings(this.cell(), method, &arguments[..nodes.len()]) }
    } else {
        let arguments: Vec<NodeOrString> = nodes.iter().map(argument).collect();
        // SAFETY: As above.
        unsafe { dom_bindings::insert_nodes_or_strings(this.cell(), method, &arguments) }
    };
    check_validity(validity)
}

/// Throws the DOMException that libweb_rust's answer `validity` says to throw, if any, as DOM::throw_if_not_valid()
/// does for the C++ callers.
#[inline(always)]
pub(crate) fn check_validity(validity: PreInsertValidity) -> WebIdlResult<()> {
    match validity {
        PreInsertValidity::Valid => Ok(()),
        _ => Err(validity_exception(validity)),
    }
}

/// The DOMException that libweb_rust's answer `validity`, which is not PreInsertValidity::Valid, says to throw.
#[cold]
#[inline(never)]
pub(crate) fn validity_exception(validity: PreInsertValidity) -> Exception {
    // FIXME: The "Invalid node type for insertion" messages could be more descriptive.
    let (name, message) = match validity {
        PreInsertValidity::Valid => unreachable!("a valid insertion throws nothing"),
        PreInsertValidity::ParentCannotHaveChildren => (
            "HierarchyRequestError",
            "Can only insert into a document, document fragment or element",
        ),
        PreInsertValidity::NodeIsAnAncestorOfParent => {
            ("HierarchyRequestError", "New node is an ancestor of this node")
        }
        PreInsertValidity::ChildIsNotAChildOfParent => {
            ("NotFoundError", "This node is not the parent of the given child")
        }
        PreInsertValidity::InvalidNodeType => ("HierarchyRequestError", "Invalid node type for insertion"),
        PreInsertValidity::InvalidAdjacentPosition => (
            "SyntaxError",
            "Unknown position. Must be one of 'beforebegin', 'afterbegin', 'beforeend' or 'afterend'",
        ),
    };
    Exception::Dom(name, Utf16String::from_utf8(message))
}

/// The DOMException that validating and extracting a namespace and a qualified name throws for `error`, one of the
/// VALIDATE_AND_EXTRACT_* values.
#[cold]
#[inline(never)]
pub(crate) fn validate_and_extract_exception(error: u8) -> Exception {
    let (name, message) = match error {
        qualified_name::VALIDATE_AND_EXTRACT_INVALID_NAMESPACE_PREFIX => {
            ("InvalidCharacterError", "Prefix not a valid namespace prefix.")
        }
        qualified_name::VALIDATE_AND_EXTRACT_INVALID_ATTRIBUTE_LOCAL_NAME => {
            ("InvalidCharacterError", "Local name not a valid attribute local name.")
        }
        qualified_name::VALIDATE_AND_EXTRACT_INVALID_ELEMENT_LOCAL_NAME => {
            ("InvalidCharacterError", "Local name not a valid element local name.")
        }
        qualified_name::VALIDATE_AND_EXTRACT_PREFIX_WITH_NULL_NAMESPACE => {
            ("NamespaceError", "Prefix is non-null and namespace is null.")
        }
        qualified_name::VALIDATE_AND_EXTRACT_XML_PREFIX_WITH_NON_XML_NAMESPACE => (
            "NamespaceError",
            "Prefix is 'xml' and namespace is not the XML namespace.",
        ),
        qualified_name::VALIDATE_AND_EXTRACT_XMLNS_PREFIX_WITH_NON_XMLNS_NAMESPACE => (
            "NamespaceError",
            "Either qualifiedName or prefix is 'xmlns' and namespace is not the XMLNS namespace.",
        ),
        qualified_name::VALIDATE_AND_EXTRACT_XMLNS_NAMESPACE_WITHOUT_XMLNS_PREFIX => (
            "NamespaceError",
            "Namespace is the XMLNS namespace and neither qualifiedName nor prefix is 'xmlns'.",
        ),
        _ => unreachable!("{error} is not an error of validating and extracting"),
    };
    dom_exception(name, message)
}

/// A DOMException with the name and the message, made only as it is thrown.
#[cold]
#[inline(never)]
pub(crate) fn dom_exception(name: &'static str, message: &str) -> Exception {
    Exception::Dom(name, Utf16String::from_utf8(message))
}

/// The exception that a step of a DOM algorithm that C++ runs threw, which `exception` holds, as the exception to
/// throw in the current realm. The slot holds none afterwards.
#[cold]
#[inline(never)]
pub(crate) fn hook_exception(vm: &Vm, exception: &mut HookException) -> Exception {
    let realm = vm.current_realm().expect("a native function runs in a realm");
    hook_exception_in_realm(realm, exception)
}

/// The exception that the slot holds, which LibWeb gives up, thrown in the realm, as the C++ bindings throw a
/// WebIDL::Exception.
#[cold]
#[inline(never)]
pub(crate) fn hook_exception_in_realm(realm: Gc<Realm>, exception: &mut HookException) -> Exception {
    debug_assert!(exception.holds_exception());
    // SAFETY: The realm is live, and the slot holds an exception, which LibWeb takes.
    let completion =
        unsafe { web_bindings_throw_hook_exception(realm.as_ptr().cast(), core::ptr::from_mut(exception)) };
    match completion.into_completion() {
        Err(throw) => Exception::Thrown(throw),
        Ok(_) => unreachable!("throwing an exception throws"),
    }
}
