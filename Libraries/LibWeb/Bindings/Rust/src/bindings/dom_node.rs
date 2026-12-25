/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOM nodes as the bindings of the members of the node interfaces that are implemented in Rust hold them: the C++
//! object behind a wrapper, found and checked without calling into C++, and handed to libweb_rust's entry points for
//! the bindings, libweb_rust::dom::bindings.

use core::ffi::c_void;
use core::marker::PhantomData;
use core::ops::Deref;
use core::ptr::NonNull;

use ak::Utf16String;
use libgc_api::visitor::EdgeStores;
use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, JS_HOST_OBJECT_WRAPPABLE_OFFSET, NodeClassIds, Object, Realm, Throw, ThrowCompletionOr,
    Trace, Value, Visitor, Vm, wrappable_of,
};
use libweb_rust::dom::bindings::{
    self as dom_bindings, CollectionFilter, HookException, KeptObject, NodeOrString, NodeOrStringKind,
    NodesOrStringsMethod, OnMainThreadByContract, PreInsertValidity,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::{NodeClass, NodeClassId, NodeSubclass, node_classes};
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::qualified_name;

use crate::bindings::conversions::{CppInterface, ToJs};
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::{
    ConstructedCppObject, Interface, InterfaceCell, Ref, SecurityCheckType, cell_from_abi, cell_into_abi,
    perform_a_security_check,
};
use crate::bindings::pending_exception::take_pending_exception;
use crate::bindings::services::web_bindings_take_hook_exception;
use crate::bindings::world::{BrandedCallContext, with_call_context};
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::bindings::{Exception, WebIdlResult};
use crate::webidl::dom_exception::AnyDOMException;
use crate::webidl::promise::{SimpleExceptionType, simple_exception_value};

/// A node that a binding runs on, receives or returns, as the start of its cell.
///
/// NB: A DomNode lives only on the stack, where the conservative scan recognizes the start of the node's cell and
///     keeps the node alive, as it does for a GC::Ref<DOM::Node> in C++. Nothing that the collector does not scan holds
///     one.
#[repr(transparent)]
pub(crate) struct DomNode<Class = node_classes::Node>(NonNull<NodeCell>, PhantomData<Class>);

impl<Class> Clone for DomNode<Class> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<Class> Copy for DomNode<Class> {}

impl<Class> PartialEq for DomNode<Class> {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<Class> Eq for DomNode<Class> {}

impl<Class: NodeSubclass> Deref for DomNode<Class> {
    type Target = DomNode<Class::Parent>;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        // SAFETY: The handles of a node of every class have the same layout, and the node is of the parent class too.
        unsafe { &*core::ptr::from_ref(self).cast() }
    }
}

impl From<&NodeCell> for DomNode {
    /// The node whose cell is `cell`, which is live, as every cell of a node that is borrowed is.
    #[inline(always)]
    fn from(cell: &NodeCell) -> Self {
        Self(NonNull::from(cell), PhantomData)
    }
}

impl From<NodeRef> for DomNode {
    /// The node, which the handle keeps alive as the reference does: both live only on the stack.
    #[inline(always)]
    fn from(node: NodeRef) -> Self {
        Self(NonNull::from(node.cell()), PhantomData)
    }
}

impl DomNode {
    #[inline(always)]
    pub(crate) fn cell(&self) -> &NodeCell {
        // SAFETY: A DomNode holds a live node, see above.
        unsafe { self.0.as_ref() }
    }

    /// The proof that code that holds the node runs on the main thread: a handle to a node is neither Send nor Sync, and
    /// only the main thread has nodes.
    #[inline(always)]
    pub(crate) fn on_main_thread(&self) -> OnMainThreadByContract {
        // SAFETY: See above.
        unsafe { OnMainThreadByContract::new() }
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
        NonNull::new(node.cast()).map(|node| Self(node, PhantomData))
    }

    /// The node of the class `class`, or of one that descends from it, that the object wraps, if it is a wrapper of
    /// one.
    #[inline(always)]
    pub(crate) fn of_wrapper(object: &Object, class: NodeClassId) -> Option<Self> {
        Self::of_wrapper_whose_class_id(object, |class_id| class_id.is_a(class))
    }

    /// Whether the object is a wrapper of a node whose class id is one of the ids.
    #[inline(always)]
    #[cfg_attr(
        not(web_idl_bindings),
        allow(dead_code, reason = "only the generated bindings use the function")
    )]
    pub(crate) fn is_wrapper_with_class_id_in(object: &Object, ids: NodeClassIds) -> bool {
        Self::of_wrapper_whose_class_id(object, |class_id| ids.contains(class_id.index() as u16)).is_some()
    }

    #[inline(always)]
    fn of_wrapper_whose_class_id(object: &Object, test: impl FnOnce(NodeClassId) -> bool) -> Option<Self> {
        let wrappable = wrappable_of(object)?;
        // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, which its wrapper keeps
        //         alive.
        let class_id = unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) };
        test(class_id).then(|| Self(wrappable.cast(), PhantomData))
    }

    #[inline(always)]
    pub(crate) fn downcast<Class: NodeClass>(self) -> Option<DomNode<Class>> {
        // SAFETY: A DomNode holds a live node, see above.
        let class_id = unsafe { dom_bindings::node_class_id_of_wrappable(self.0.cast()) };
        class_id.is_a(Class::ID).then_some(DomNode(self.0, PhantomData))
    }
}

impl<Class: NodeClass> DomNode<Class> {
    /// The node that a wrapper wraps, whose class the caller has checked, read without checking it again.
    ///
    /// # Safety
    ///
    /// `object` must be a wrapper of a node of the class or of a class that descends from it, as the receiver check of
    /// a host member finds it (see bindings/host_member.rs). Only the generated entries of members call this.
    #[inline(always)]
    #[cfg_attr(
        not(web_idl_bindings),
        allow(dead_code, reason = "only the generated bindings use the function")
    )]
    pub(crate) unsafe fn of_checked_wrapper(object: &Object) -> Self {
        // SAFETY: A wrapper of a node is a host object, whose wrappable slot holds the node, as the caller guarantees.
        let wrappable = unsafe {
            core::ptr::from_ref(object)
                .byte_add(JS_HOST_OBJECT_WRAPPABLE_OFFSET)
                .cast::<*mut c_void>()
                .read()
        };
        // SAFETY: The wrappable slot of a wrapper of a node is not empty, as the caller guarantees.
        Self(unsafe { NonNull::new_unchecked(wrappable.cast()) }, PhantomData)
    }
}

// SAFETY: Visits the node in place, which keeps it where it is, as the list that holds the handle cannot be rewritten.
//         A sequence of nodes that a binding returns holds them in a MarkedVec while their wrappers are made.
unsafe impl<Class> Trace for DomNode<Class> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: A DomNode holds a live node, see above.
        unsafe { visitor.visit_foreign_cell(self.0.cast()) };
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: Nothing changes the node of a DomNode.
        unsafe { EdgeStores::assume_immutable() }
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

#[inline(always)]
pub(crate) fn this_node_of_class<Class: NodeClass>(
    vm: &Vm,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomNode<Class>, Gc<Realm>)> {
    let (node, realm) = this_node(vm, Class::ID, name, identifier, check_type)?;
    Ok((DomNode(node.0, PhantomData), realm))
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

/// The wrapper of the node in the wrapper world of the realm of the call context, which the first call for that world
/// creates. Only a node without a wrapper in the main world, or one wrapped in another world, takes a call into C++.
#[inline(always)]
pub(crate) fn wrap_node(cx: &BrandedCallContext<'_>, node: DomNode) -> Gc<Object> {
    // SAFETY: A node is a live Bindings::Wrappable.
    unsafe { wrap_wrappable(cx, NonNull::from(node.cell()).cast()) }
}

/// The wrapper of the node in the wrapper world of `realm`, which the first call for that world creates.
pub(crate) fn wrap_node_in_realm(realm: Gc<Realm>, node: &NodeCell) -> Gc<Object> {
    // SAFETY: The realm is live, and a node is a live Bindings::Wrappable.
    unsafe { wrap_wrappable_in_realm(vm_of_cell(realm.as_ptr().cast()), realm, NonNull::from(node).cast()) }
}

/// The HTMLCollection rooted at `this` with the filter `filter`, which `this` keeps, and so returns each time, as the
/// attributes of the HTML elements that return a collection with the [SameObject] extended attribute do. `T` must be the
/// interface of the collections with the filter.
#[inline(always)]
pub(crate) fn kept_collection<T: Interface>(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    filter: CollectionFilter,
) -> Ref<T> {
    let collection = dom_bindings::kept_collection(cx, this.cell(), filter);
    // SAFETY: The node keeps the cell of the collection alive.
    unsafe { cell_from_abi(collection.as_ptr()) }
}

/// The object of `this` that `which` names, which `create` makes the first time it is asked for, and which `this` keeps
/// and so returns each time, as the attributes with the [SameObject] extended attribute do. `T` must be the interface
/// of the objects that `which` names.
pub(crate) fn kept_object<T: Interface>(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    which: KeptObject,
    create: impl FnOnce(&Vm) -> Ref<T>,
) -> Ref<T> {
    // SAFETY: `create` makes an object of the interface of the objects that `which` names.
    let object = unsafe {
        dom_bindings::kept_object(cx, this.cell(), which, || {
            NonNull::new(cell_into_abi(create(cx.vm()))).expect("an object has a cell")
        })
    };
    // SAFETY: The node keeps the cell of the object alive.
    unsafe { cell_from_abi(object.as_ptr()) }
}

/// The wrapper of the Bindings::Wrappable whose cell starts at `wrappable` in the wrapper world of the realm of the
/// call context, which the first call for that world creates. Only a wrappable without a wrapper in the main world, or
/// one wrapped in another world, takes a call into C++.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
#[inline(always)]
pub(crate) unsafe fn wrap_wrappable(cx: &BrandedCallContext<'_>, wrappable: NonNull<c_void>) -> Gc<Object> {
    // SAFETY: Guaranteed by the caller.
    unsafe { wrap_wrappable_in_realm(cx.vm(), cx.realm(), wrappable) }
}

/// The object that LibWeb returned, a Bindings::GCAllocatedWrappable whose cell starts at `wrappable`, as its wrapper in
/// the wrapper world of the realm of the call context, if it is not null.
///
/// # Safety
///
/// `wrappable` must be null or the start of the cell of a live Bindings::GCAllocatedWrappable that implements the
/// interface that the IDL names where the value is used.
#[inline(always)]
pub(crate) unsafe fn wrapped_cpp_object(cx: &BrandedCallContext<'_>, wrappable: *mut c_void) -> Option<CppInterface> {
    let wrappable = NonNull::new(wrappable)?;
    // SAFETY: Guaranteed by the caller.
    Some(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, wrappable)) })
}

/// The current global object's associated Document, in which the constructors of the node interfaces create their
/// nodes.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
pub(crate) fn current_global_object_associated_document(cx: &BrandedCallContext<'_>) -> DomNode {
    // NB: The global object is a Window, as the node interfaces are exposed only to Window.
    let document = realm_window_associated_document(cx.realm());
    // SAFETY: LibWeb returns the live associated Document of the Window.
    unsafe { DomNode::from_ptr(document) }.expect("a Window has an associated Document")
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum HTMLElementLocalName {
    Audio = 0,
    Body = 1,
    Head = 2,
    Html = 3,
    Image = 4,
    Option = 5,
    Title = 6,
}

unsafe extern "C" {
    /// Creates an element given the document, the local name of the element, and the HTML namespace.
    fn web_dom_create_an_html_element(document: *mut c_void, element: HTMLElementLocalName) -> *mut c_void;
}

/// https://dom.spec.whatwg.org/#concept-create-element
pub(crate) fn create_an_html_element(document: DomNode, local_name: HTMLElementLocalName) -> DomNode {
    // SAFETY: The document is live.
    let element = unsafe { web_dom_create_an_html_element(document.as_ptr(), local_name) };
    // SAFETY: LibWeb returns a live element.
    unsafe { DomNode::from_ptr(element) }.expect("LibWeb creates an element")
}

/// Sets an attribute value for the element using the local name and the value, as the attribute's local name, which
/// has no namespace and no prefix, is also its qualified name.
/// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
pub(crate) fn set_an_attribute_value(
    element: DomNode,
    cx: &BrandedCallContext<'_>,
    local_name: &str,
    value: Utf16String,
) {
    dom_bindings::set_attribute(cx, element.cell(), &Utf16String::from_utf8(local_name), value);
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
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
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
    cx: &BrandedCallContext<'_>,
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
        unsafe { dom_bindings::insert_nodes_or_strings(cx, this.cell(), method, &arguments[..nodes.len()]) }
    } else {
        let arguments: Vec<NodeOrString> = nodes.iter().map(argument).collect();
        // SAFETY: As above.
        unsafe { dom_bindings::insert_nodes_or_strings(cx, this.cell(), method, &arguments) }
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
    Exception::Thrown(Throw::new(hook_exception_value(realm, exception)))
}

/// Drops the exception that the slot holds, for steps whose caller only needs to know that they threw.
pub(crate) fn discard_hook_exception(exception: &mut HookException) {
    let (mut simple_exception_type, mut message, mut dom_exception) = (0, 0, core::ptr::null_mut());
    // SAFETY: The slot holds an exception, which LibWeb takes.
    let kind = unsafe {
        web_bindings_take_hook_exception(
            core::ptr::from_mut(exception),
            &mut simple_exception_type,
            &mut message,
            &mut dom_exception,
        )
    };
    match kind {
        // SAFETY: LibWeb hands over the message.
        0 => drop(unsafe { Utf16String::from_raw_owned(message) }),
        1 => {}
        _ => drop(take_pending_exception()),
    }
}

#[cold]
#[inline(never)]
fn hook_exception_value(realm: Gc<Realm>, exception: &mut HookException) -> Value {
    debug_assert!(exception.holds_exception());
    let (mut simple_exception_type, mut message, mut dom_exception) = (0, 0, core::ptr::null_mut());
    // SAFETY: The slot holds an exception, which LibWeb takes.
    let kind = unsafe {
        web_bindings_take_hook_exception(
            core::ptr::from_mut(exception),
            &mut simple_exception_type,
            &mut message,
            &mut dom_exception,
        )
    };
    let vm = Vm::of_this_thread();
    match kind {
        // NB: The C++ bindings created the error of a simple exception in the current realm.
        // SAFETY: LibWeb hands over the message.
        0 => simple_exception_value(
            vm,
            vm.current_realm().expect("a native function runs in a realm"),
            SimpleExceptionType::from_raw(simple_exception_type),
            unsafe { Utf16String::from_raw_owned(message) },
        ),
        1 => {
            // SAFETY: LibWeb writes a live DOMException.
            let dom_exception = AnyDOMException::of_cell(unsafe { InterfaceCell::from_raw(dom_exception) });
            Value::from_object(with_call_context(vm, realm, |cx| dom_exception.wrap(cx)))
        }
        _ => take_pending_exception(),
    }
}
