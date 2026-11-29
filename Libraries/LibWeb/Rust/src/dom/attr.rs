/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Attr nodes, and the NamedNodeMap that holds those of an element's attributes.
//! https://dom.spec.whatwg.org/#interface-attr
//! https://dom.spec.whatwg.org/#interface-namednodemap
//!
//! An element keeps its attributes as names and values in its attribute list, see element_core.rs, and makes an Attr
//! node for one only once script asks for it, through the element's NamedNodeMap. The map holds the Attr nodes it made
//! in a [`NamedNodeMapCore`], which DOM::NamedNodeMap embeds, and the element keeps the map in a field before the header
//! of its attribute list, which only the lists of elements that have a map have. So an element whose attribute is
//! removed or replaced finds the Attr node to detach from it in Rust, where it has one.
//!
//! An Attr node keeps its name, its value and its element in an [`AttrCore`], which DOM::Attr embeds. The value it keeps
//! is the attribute's while it has no element: an Attr node with an element reads its value from the element's
//! attribute list, which is where the value changes.

use core::mem::offset_of;
use core::ptr::NonNull;

use libgc_api::Trace;

use hashbrown::HashSet;

use super::attributes;
use super::hooks;
use super::hooks::HookException;
use super::node::NodeCell;
use super::node_core::ElementMember;
use super::node_core::NodePointer;
use super::node_objects;
use super::node_ref::NodeRef;
use super::node_ref::NullableNodeRef;
use super::qualified_name::QualifiedNameField;
use super::qualified_name::QualifiedNameImpl;
use super::slots::NodeListField;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::strings::StringField;
use super::strings::units_contain_ascii_uppercase;
use super::strings::units_equal_ascii;
use super::strings::units_start_with_ascii;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The state of an Attr node beyond that of every node, which C++ embeds in DOM::Attr as its only storage of it.
/// https://dom.spec.whatwg.org/#concept-attribute
#[derive(Trace)]
#[repr(C)]
pub struct AttrCore {
    /// The attribute's namespace, namespace prefix and local name.
    qualified_name: QualifiedNameField,
    /// https://dom.spec.whatwg.org/#concept-attribute-value, while the Attr node has no element.
    value: StringField,
    /// https://dom.spec.whatwg.org/#concept-attribute-element
    owner_element: ElementMember,
}

impl AttrCore {
    /// The offset of the compressed pointer to the attribute's element in the core, which the engine follows itself
    /// for the direct getter of Attr.ownerElement.
    pub(super) const OWNER_ELEMENT_OFFSET: usize = offset_of!(AttrCore, owner_element);

    /// The core of a new Attr node named `name`, with the value `value` and the element `owner_element`, whose
    /// references pass to it.
    #[inline(always)]
    pub(super) fn new(
        name: NonNull<QualifiedNameImpl>,
        value: ak::Utf16String,
        owner_element: Option<NodePointer>,
    ) -> Self {
        Self {
            qualified_name: QualifiedNameField::from_owned(name),
            value: StringField::from_owned(value),
            owner_element: ElementMember::new(owner_element),
        }
    }

    #[inline(always)]
    pub fn qualified_name(&self) -> &QualifiedNameField {
        &self.qualified_name
    }

    /// https://dom.spec.whatwg.org/#concept-attribute-element
    #[inline(always)]
    pub(super) fn owner_element(&self) -> Option<NodeRef> {
        // SAFETY: An Attr node keeps its element alive.
        self.owner_element
            .get()
            .map(|element| unsafe { NodeRef::from_pointer(element) })
    }

    /// Drops the name and the value of the core, as the node is destroyed.
    ///
    /// # Safety
    ///
    /// The core must be that of a node that is being destroyed, which nothing reads after this.
    #[inline(always)]
    pub(super) unsafe fn release(&self, main_thread: &mut MainThread<'_>) {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            drop(self.value.take());
            attributes::release_qualified_name(main_thread, self.qualified_name.take());
        }
    }
}

/// Where DOM::NamedNodeMap embeds its core, in bytes from the start of the map's cell, which NamedNodeMap.cpp asserts.
pub const NAMED_NODE_MAP_CORE_OFFSET: usize = 32;

/// The state of a NamedNodeMap beyond its element, which C++ embeds in DOM::NamedNodeMap as its only storage of it.
#[derive(Trace)]
#[repr(C)]
pub struct NamedNodeMapCore {
    /// The Attr nodes the map made for the attributes of its element, which they are the attributes of. C++ has Rust
    /// free the list as it destroys the map.
    attribute_nodes: NodeListField,
}

const _: () = assert!(size_of::<NamedNodeMapCore>() == 16 && align_of::<NamedNodeMapCore>() == 8);
const _: () = assert!(offset_of!(NamedNodeMapCore, attribute_nodes) == 0);

/// Whether the names `a` and `b` have the same namespace and local name, which their interned strings tell.
#[inline(always)]
pub(super) fn same_namespace_and_local_name(a: &QualifiedNameImpl, b: &QualifiedNameImpl) -> bool {
    a.local_name().raw_identity() == b.local_name().raw_identity()
        && a.namespace().map(FlyStringField::raw_identity) == b.namespace().map(FlyStringField::raw_identity)
}

/// The value of the Attr node whose core is `core`.
/// https://dom.spec.whatwg.org/#concept-attribute-value
pub(super) fn attr_value(main_thread: &mut MainThread<'_>, core: &AttrCore) -> ak::Utf16String {
    let Some(element) = core.owner_element.get() else {
        return core.value.to_utf16_string();
    };
    // SAFETY: An Attr node keeps its element alive.
    let element = unsafe { NodeRef::from_pointer(element) };
    let name = core.qualified_name.parts();
    attributes::synchronize_attribute(main_thread, element, || {
        name.namespace().is_none() && units_equal_ascii(name.local_name().units(), "style")
    });
    let attribute = element
        .element_core()
        .expect("an Attr node's element is an element")
        .attributes()
        .iter()
        .find(|attribute| same_namespace_and_local_name(attribute.name().parts(), name))
        .expect("the element of an Attr node has its attribute");
    attribute.value().to_utf16_string()
}

/// Sets the element of the Attr node that `element`'s attribute named `name` has, if it has one, to null, and gives
/// it the value `value`, which was the attribute's, as removing or replacing the attribute does.
pub(super) fn detach_attribute_node(element: NodeRef, name: &QualifiedNameImpl, value: &ak::Utf16String) {
    let Some(map) = element.attribute_map_core() else {
        return;
    };
    let nodes = &map.attribute_nodes;
    for index in 0..nodes.len() {
        let attr = nodes.get(index);
        let core = attr.attr_core().expect("a NamedNodeMap holds Attr nodes");
        if !same_namespace_and_local_name(core.qualified_name.parts(), name) {
            continue;
        }
        // SAFETY: Nothing borrows the Attr node's value.
        drop(unsafe { core.value.replace(value.clone()) });
        core.owner_element.set(None);
        nodes.remove(index);
        return;
    }
}

/// "Append an attribute", for the Attr node `attr`, which has no element, and `element`, which has a NamedNodeMap.
/// https://dom.spec.whatwg.org/#concept-element-attributes-append
fn append_attribute_node(main_thread: &mut MainThread<'_>, element: NodeRef, attr: NodeRef) {
    let core = attr.attr_core().expect("an Attr node has an Attr core");
    let name = attributes::hold_qualified_name(core.qualified_name.parts());
    let value = core.value.to_utf16_string();
    // NB: The value is held for the steps, which can take the attribute out of the list.
    let new_value = value.clone();

    // 1. Append attribute to element's attribute list.
    // NB: The list takes a reference to the name of its own.
    attributes::append_to_attribute_list(
        element,
        attributes::hold_qualified_name(core.qualified_name.parts()),
        value,
    );

    // 2. Set attribute's element to element.
    core.owner_element.set(Some(element.pointer()));

    // 3. Set attribute's node document to element's node document.
    attr.core().set_document_of_attr(element.document().pointer());
    element
        .attribute_map_core()
        .expect("an element that is appended an Attr node has a NamedNodeMap")
        .attribute_nodes
        .push(attr);

    // 4. Handle attribute changes for attribute with element, null, and attribute's value.
    attributes::handle_attribute_changes(main_thread, element, name, None, Some(new_value.raw_identity()));
    attributes::release_qualified_name(main_thread, name);
}

/// "Replace an attribute", for the Attr node `old_attr`, the attribute at `index` of `element`'s attribute list, and
/// `new_attr`, which has no element.
/// https://dom.spec.whatwg.org/#concept-element-attributes-replace
fn replace_attribute_node(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    old_attr: NodeRef,
    new_attr: NodeRef,
    index: usize,
) {
    let old_core = old_attr.attr_core().expect("an Attr node has an Attr core");
    assert!(old_core.owner_element.get() == Some(element.pointer()));
    let new_core = new_attr.attr_core().expect("an Attr node has an Attr core");

    // 1. Let element be oldAttribute's element.
    // 2. Replace oldAttribute by newAttribute in element's attribute list.
    let new_name = attributes::hold_qualified_name(new_core.qualified_name.parts());
    let new_value = new_core.value.to_utf16_string();
    let core = element.element_core().expect("only an element has attributes");
    // SAFETY: Nothing borrows an attribute of the list. The list takes references to the name and value of its own.
    let (old_name, old_value) = unsafe {
        core.attribute_list().replace(
            index,
            attributes::hold_qualified_name(new_name.as_ref()),
            new_value.clone(),
        )
    };

    // 3. Set newAttribute's element to element.
    new_core.owner_element.set(Some(element.pointer()));

    // 4. Set newAttribute's node document to element's node document.
    new_attr.core().set_document_of_attr(element.document().pointer());

    // 5. Set oldAttribute's element to null.
    // SAFETY: The list held a reference to the name, which passed to this function.
    detach_attribute_node(element, unsafe { old_name.as_ref() }, &old_value);
    element
        .attribute_map_core()
        .expect("an element whose attribute is replaced by an Attr node has a NamedNodeMap")
        .attribute_nodes
        .push(new_attr);

    // 6. Handle attribute changes for oldAttribute with element, oldAttribute's value, and newAttribute's value.
    attributes::handle_attribute_changes(
        main_thread,
        element,
        new_name,
        Some(old_value.raw_identity()),
        Some(new_value.raw_identity()),
    );
    attributes::release_qualified_name(main_thread, new_name);
    attributes::release_qualified_name(main_thread, old_name);
}

/// The value of the Attr node `attr`, whose reference passes to the caller, for DOM::Attr.
/// https://dom.spec.whatwg.org/#concept-attribute-value
///
/// # Safety
///
/// `attr` must be a live Attr node, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_attr_value(attr: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let attr = unsafe { NodeRef::from_cell(attr, &main_thread) };
    attr_value(
        &mut main_thread,
        attr.attr_core().expect("an Attr node has an Attr core"),
    )
    .into_raw()
}

/// The core of the Attr node `attr`.
#[inline(always)]
fn core_of(attr: &NodeRef) -> &AttrCore {
    attr.attr_core().expect("an Attr node has an Attr core")
}

/// The Attr node that `element`'s NamedNodeMap holds for the attribute at `index` of `element`'s attribute list, which
/// it makes first where it holds none.
fn ensure_attribute_node_at(main_thread: &mut MainThread<'_>, element: NodeRef, index: usize) -> NodeRef {
    let core = element.element_core().expect("only an element has attributes");
    let name = attributes::hold_qualified_name(core.attributes()[index].name().parts());
    let nodes = &element
        .attribute_map_core()
        .expect("an element whose Attr nodes are asked for has a NamedNodeMap")
        .attribute_nodes;
    for index in 0..nodes.len() {
        let attr = nodes.get(index);
        // SAFETY: The reference to the name is held.
        if same_namespace_and_local_name(core_of(&attr).qualified_name.parts(), unsafe { name.as_ref() }) {
            attributes::release_qualified_name(main_thread, name);
            return attr;
        }
    }
    // NB: The new node's value is the attribute's, which it reads from the element while it has one.
    let attr = node_objects::create_attr(
        main_thread,
        element.document(),
        name,
        ak::Utf16String::default(),
        Some(element.pointer()),
    );
    nodes.push(attr);
    attr
}

/// The XLink namespace.
/// https://infra.spec.whatwg.org/#xlink-namespace
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// Whether getting the Trusted Type data for an attribute named `name` can find data, on some element: where the name
/// has no namespace and its local name can be that of an event handler content attribute, or the name is in the table
/// of the algorithm.
/// https://w3c.github.io/trusted-types/dist/spec/#get-trusted-type-data-for-attribute
fn trusted_type_data_can_exist(name: &QualifiedNameImpl) -> bool {
    let local_name_is = |ascii: &str| units_equal_ascii(name.local_name().units(), ascii);
    match name.namespace() {
        None => {
            units_start_with_ascii(name.local_name().units(), "on")
                || local_name_is("srcdoc")
                || local_name_is("src")
                || local_name_is("href")
        }
        Some(namespace) => units_equal_ascii(namespace.units(), XLINK_NAMESPACE) && local_name_is("href"),
    }
}

/// Gets the Trusted Types-compliant attribute value for the attribute named `name` of `element`, given `value`, or
/// none where it threw, whose exception `exception` then holds.
/// https://w3c.github.io/trusted-types/dist/spec/#validate-attribute-mutation
///
/// `name` is a name the caller holds a reference to. Can run script.
fn get_trusted_types_compliant_attribute_value(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    element: NodeRef,
    name: NonNull<QualifiedNameImpl>,
    value: ak::Utf16String,
) -> Option<ak::Utf16String> {
    // OPTIMIZATION: Each step returns the value unless getting the Trusted Type data for the attribute finds data,
    //               which it can not for most names, which C++ need not be asked about.
    // SAFETY: The caller holds a reference to the name.
    if !trusted_type_data_can_exist(unsafe { name.as_ref() }) {
        return Some(value);
    }
    hooks::trusted_types_compliant_attribute_value(main_thread, exception, element, name, &value)
}

/// https://dom.spec.whatwg.org/#concept-element-attributes-change
///
/// Changes the attribute of `element` that the Attr node `attribute` is, to `value`.
fn change_attribute_node(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: NodeRef,
    value: ak::Utf16String,
) {
    let name = core_of(&attribute).qualified_name.parts();
    // NB: Script may have changed the declarations of the element's inline style since they were last written to its
    //     style attribute, which they are first, so that changing the attribute replaces what they wrote.
    attributes::synchronize_attribute(main_thread, element, || {
        name.namespace().is_none() && units_equal_ascii(name.local_name().units(), "style")
    });
    let index = element
        .element_core()
        .expect("an Attr node's element is an element")
        .attributes()
        .iter()
        .position(|candidate| same_namespace_and_local_name(candidate.name().parts(), name))
        .expect("the element of an Attr node has its attribute");
    attributes::change_an_attribute(main_thread, element, index, value);
}

/// https://dom.spec.whatwg.org/#set-an-existing-attribute-value
///
/// Answers false where it threw, whose exception `exception` then holds. Can run script.
pub(super) fn set_an_existing_attribute_value(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    attribute: NodeRef,
    value: ak::Utf16String,
) -> bool {
    // To set an existing attribute value, given an attribute attribute and string value, run these steps:

    // 1. If attribute’s element is null, then set attribute’s value to value and return.
    // 2. Let element be attribute’s element.
    let Some(element) = core_of(&attribute).owner_element() else {
        // SAFETY: Nothing borrows the Attr node's value.
        drop(unsafe { core_of(&attribute).value.replace(value) });
        return true;
    };

    // 3. Let verifiedValue be the result of calling get Trusted Types-compliant attribute value with attribute’s local
    //    name, attribute’s namespace, element, and value.
    // NB: The name is held for the callback, which can run script.
    let name = attributes::hold_qualified_name(core_of(&attribute).qualified_name.parts());
    let verified_value = get_trusted_types_compliant_attribute_value(main_thread, exception, element, name, value);
    attributes::release_qualified_name(main_thread, name);
    let Some(verified_value) = verified_value else {
        return false;
    };

    // 4. If attribute’s element is null, then set attribute’s value to verifiedValue, and return.
    let Some(element) = core_of(&attribute).owner_element() else {
        // SAFETY: Nothing borrows the Attr node's value.
        drop(unsafe { core_of(&attribute).value.replace(verified_value) });
        return true;
    };

    // 5. Change attribute to verifiedValue.
    change_attribute_node(main_thread, element, attribute, verified_value);
    true
}

/// How setting an attribute ends.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetAnAttributeResult {
    /// It returned the old attribute, or null.
    Done,
    /// An "InUseAttributeError" DOMException: the attribute's element is neither null nor the element.
    InUseAttribute,
    /// Getting the Trusted Types-compliant attribute value threw, the exception of which the slot holds.
    Thrown,
}

/// https://dom.spec.whatwg.org/#concept-element-attributes-set
///
/// `name` is the name of `attr`, which the caller holds a reference to. Can run script.
fn set_an_attribute(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    attr: NodeRef,
    element: NodeRef,
    name: NonNull<QualifiedNameImpl>,
) -> Result<Option<NodeRef>, SetAnAttributeResult> {
    // To set an attribute given an attr and element:

    // 1. Let verifiedValue be the result of calling get Trusted Types-compliant attribute value with attr’s local name,
    //    attr’s namespace, element, and attr’s value.
    let value = attr_value(main_thread, core_of(&attr));
    let verified_value = get_trusted_types_compliant_attribute_value(main_thread, exception, element, name, value)
        .ok_or(SetAnAttributeResult::Thrown)?;

    // 2. If attr’s element is neither null nor element, throw an "InUseAttributeError" DOMException.
    if core_of(&attr).owner_element().is_some_and(|owner| owner != element) {
        return Err(SetAnAttributeResult::InUseAttribute);
    }

    // 3. Let oldAttr be the result of getting an attribute given attr’s namespace, attr’s local name, and element.
    // SAFETY: The caller holds a reference to the name, which keeps its strings alive.
    let (namespace, local_name) = unsafe {
        let name = name.as_ref();
        (
            name.namespace()
                .map(|namespace| BorrowedString::from_raw(namespace.raw_identity())),
            BorrowedString::from_raw(name.local_name().raw_identity()),
        )
    };
    let index = attributes::get_an_attribute_by_namespace_and_local_name(main_thread, element, namespace, local_name);
    let old_attr = index.map(|index| ensure_attribute_node_at(main_thread, element, index));

    // 4. If oldAttr is attr, return attr.
    if old_attr == Some(attr) {
        return Ok(Some(attr));
    }

    // 5. Set attr’s value to verifiedValue.
    // NB: An Attr node whose element is element is oldAttr, so attr has no element.
    debug_assert!(core_of(&attr).owner_element().is_none());
    // SAFETY: Nothing borrows the Attr node's value.
    drop(unsafe { core_of(&attr).value.replace(verified_value) });

    match (old_attr, index) {
        // 6. If oldAttr is non-null, then replace oldAttr with attr.
        (Some(old_attr), Some(index)) => replace_attribute_node(main_thread, element, old_attr, attr, index),
        // 7. Otherwise, append attr to element.
        _ => append_attribute_node(main_thread, element, attr),
    }

    // 8. Return oldAttr.
    Ok(old_attr)
}

/// Sets the attribute `attr` given `element`, for DOM::NamedNodeMap, setting `old_attr` to what it returns where it
/// does not throw.
/// https://dom.spec.whatwg.org/#concept-element-attributes-set
///
/// # Safety
///
/// The nodes must be live, `attr` an Attr node, `element` an element with a NamedNodeMap, `exception`
/// a slot that holds no exception and lives for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_set_an_attribute(
    element: &NodeCell,
    attr: &NodeCell,
    exception: &mut HookException,
    old_attr: &mut NullableNodeRef,
) -> SetAnAttributeResult {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (element, attr) = (reference(element), reference(attr));
    // NB: The name is held for the callback, which can run script.
    let name = attributes::hold_qualified_name(core_of(&attr).qualified_name.parts());
    let result = set_an_attribute(&mut main_thread, exception, attr, element, name);
    attributes::release_qualified_name(&mut main_thread, name);
    match result {
        Ok(node) => {
            *old_attr = NullableNodeRef::from(node);
            SetAnAttributeResult::Done
        }
        Err(result) => result,
    }
}

/// Sets the existing attribute value of the Attr node `attr` to the string whose reference `value` passes to the call,
/// for DOM::Attr, and answers false where it threw, whose exception `exception` then holds.
/// https://dom.spec.whatwg.org/#set-an-existing-attribute-value
///
/// # Safety
///
/// `attr` must be a live Attr node, `value` a reference to a string, `exception` a slot that holds no exception and
/// lives for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_set_an_existing_attribute_value(
    attr: &NodeCell,
    value: usize,
    exception: &mut HookException,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let attr = unsafe { NodeRef::from_cell(attr, &main_thread) };
    // SAFETY: The caller passes its reference to the value.
    let value = unsafe { ak::Utf16String::from_raw_owned(value) };
    set_an_existing_attribute_value(&mut main_thread, exception, attr, value)
}

/// The Attr node for the attribute at `index` of the element's attribute list, if it has one there, for
/// DOM::NamedNodeMap.
/// https://dom.spec.whatwg.org/#dom-namednodemap-item
///
/// # Safety
///
/// `element` must be a live element with a NamedNodeMap, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_named_node_map_item(element: &NodeCell, index: usize) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };

    // NB: Script may have changed the declarations of the element's inline style since they were last written to its
    //     style attribute, which may then have to be appended first.
    attributes::synchronize_attribute(&mut main_thread, element, || true);

    // 1. If index is equal to or greater than this’s attribute list’s size, then return null.
    let length = element
        .element_core()
        .expect("only an element has attributes")
        .attributes()
        .len();
    if index >= length {
        return None;
    }

    // 2. Otherwise, return this’s attribute list[index].
    let attr = ensure_attribute_node_at(&mut main_thread, element, index);
    // SAFETY: The NamedNodeMap of the element holds the node.
    Some(unsafe { &*core::ptr::from_ref(attr.cell()) })
}

/// Whether to remove the attribute that getting an attribute finds, as removing an attribute by name or by namespace
/// and local name does, or to only get it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GetOrRemove {
    Get,
    Remove,
}

/// The Attr node of the attribute at `index` of `element`'s attribute list, if any, which is removed first where
/// `get_or_remove` says to.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-namespace
fn get_or_remove_attribute_node(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    index: Option<usize>,
    get_or_remove: GetOrRemove,
) -> Option<NodeRef> {
    // 1. Let attr be the result of getting an attribute given ... and element.
    let index = index?;
    let attr = ensure_attribute_node_at(main_thread, element, index);

    // 2. If attr is non-null, then remove attr.
    if get_or_remove == GetOrRemove::Remove {
        attributes::remove_an_attribute(main_thread, element, index);
    }

    // 3. Return attr.
    Some(attr)
}

/// The Attr node of the attribute that getting an attribute given the string whose raw word is `qualified_name` and the
/// element finds, which is removed first where `get_or_remove` says to, for DOM::NamedNodeMap and DOM::Element.
/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-name
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
///
/// # Safety
///
/// `element` must be a live element with a NamedNodeMap, `qualified_name` the raw word of a live string, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_named_node_map_attribute_node_by_name(
    element: &NodeCell,
    qualified_name: usize,
    get_or_remove: GetOrRemove,
) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The string is live for the call.
    let qualified_name = unsafe { BorrowedString::from_raw(qualified_name) };
    let index = attributes::get_an_attribute_by_name(&mut main_thread, element, qualified_name);
    let attr = get_or_remove_attribute_node(&mut main_thread, element, index, get_or_remove)?;
    // SAFETY: The node is live, and the caller holds it from here on.
    Some(unsafe { &*core::ptr::from_ref(attr.cell()) })
}

/// The Attr node of the attribute that getting an attribute given the interned strings whose raw words are
/// `namespace_uri` (0 for null) and `local_name`, and the element finds, which is removed first where `get_or_remove`
/// says to, for DOM::NamedNodeMap and DOM::Element.
/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-namespace
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-namespace
///
/// # Safety
///
/// `element` must be a live element with a NamedNodeMap, `namespace_uri` the raw word of a live interned string or 0,
/// `local_name` that of a live interned string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_named_node_map_attribute_node_by_namespace_and_local_name(
    element: &NodeCell,
    namespace_uri: usize,
    local_name: usize,
    get_or_remove: GetOrRemove,
) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The strings are live for the call.
    let (namespace_uri, local_name) = unsafe {
        (
            (namespace_uri != 0).then(|| BorrowedString::from_raw(namespace_uri)),
            BorrowedString::from_raw(local_name),
        )
    };
    let index =
        attributes::get_an_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace_uri, local_name);
    let attr = get_or_remove_attribute_node(&mut main_thread, element, index, get_or_remove)?;
    // SAFETY: The node is live, and the caller holds it from here on.
    Some(unsafe { &*core::ptr::from_ref(attr.cell()) })
}

/// Writes the raw words of the supported property names of the NamedNodeMap of the element to `names`, which has room
/// for as many names as the element has attributes, and answers how many it wrote. The words are those of the names
/// the attribute list holds, which the caller takes references to of its own before it changes the list.
/// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names%E2%91%A0
///
/// # Safety
///
/// `element` must be a live element, `names` must point to room for as many words as it has attributes, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_named_node_map_supported_property_names(
    element: &NodeCell,
    names: *mut usize,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let attributes = element
        .element_core()
        .expect("only an element has attributes")
        .attributes();

    // 1. Let names be the qualified names of the attributes in this NamedNodeMap object’s attribute list, with
    //    duplicates omitted, in order.
    // 2. If this NamedNodeMap object’s element is in the HTML namespace and its node document is an HTML document, then
    //    for each name of names:
    //    1. Let lowercaseName be name, in ASCII lowercase.
    //    2. If lowercaseName is not equal to name, remove name from names.
    let lowercases = attributes::lowercases_qualified_names(element);
    let mut seen = HashSet::with_capacity(attributes.len());
    let mut count = 0;
    for attribute in attributes {
        let name = attribute.name().as_string();
        if !seen.insert(name.raw_identity()) || (lowercases && units_contain_ascii_uppercase(name.units())) {
            continue;
        }
        // SAFETY: The caller has room for a word for each attribute.
        unsafe { names.add(count).write(name.raw_identity()) };
        count += 1;
    }

    // 3. Return names.
    count
}

/// Gives the attribute list of `element` a field for the element's NamedNodeMap, and answers it, laid out as a
/// GC::Member<DOM::NamedNodeMap>, for C++ to store the map it makes in.
///
/// # Safety
///
/// `element` must be a live element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_ensure_attribute_map_slot(element: &NodeCell) -> NonNull<u32> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let slot = element
        .element_core()
        .expect("only an element has a NamedNodeMap")
        .attribute_list()
        .ensure_attribute_map();
    NonNull::new(slot.as_ptr()).expect("a field is never null")
}

/// Frees the storage of a NamedNodeMap's core, for DOM::NamedNodeMap as it is destroyed.
///
/// # Safety
///
/// `map` must be the core of a NamedNodeMap that is being destroyed, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_named_node_map_core_destroy(map: &NamedNodeMapCore) {
    map.attribute_nodes.free();
}
