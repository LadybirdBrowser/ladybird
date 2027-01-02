/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that scripts know something of a page by: a node, what an attribute of a node returns, such as its
//! classList, an AbortSignal or an AbortController. The loader makes them as the page did, and the file has what script
//! has changed about them. The one of the document is an object that every realm has, see HIDDEN_OBJECTS.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use libjs_rust::api::snapshot::{KindWithHead, header, next_cell};
use libjs_rust::api::{CellHeader, Gc, Object, PropertyKey, Realm, Vm, host_data_of, wrappable_of};
use libsnapshot_rust::stream::{ByteReader, ByteWriter};
use libsnapshot_rust::{Field, Kind, Loader, Refusal, Rule, Snapshot, SnapshotField, Wire, Writer};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::page_snapshot::saved_node::objects_of_attributes;

use super::abort_signals::as_abort_signal;
use super::{PageLoader, PageWriter, UNKNOWN, kind_to_be_written, name_of_cell, nodes, write_reference};
use crate::bindings::interface::{InterfaceCell, Ref, implementation_if_wrapper, wrap_in_realm};
use crate::bindings::world::on_main_thread;
use crate::bindings::wrapper::{main_world_wrapper, wrap_wrappable_in_realm, wrapped_cell, wrapper_is_preserved};
use crate::css::css_style_properties::CSSStyleProperties;
use crate::dom::abort_controller::AbortController;
use crate::dom::abort_signal::AbortSignal;
use crate::dom::dom_implementation::DOMImplementation;
use crate::dom::dom_token_list::DOMTokenList;
use crate::dom::html_collection::HTMLCollection;
use crate::dom::named_node_map::NamedNodeMap;
use crate::dom::node_list::NodeList;
use crate::html::dom_string_map::DOMStringMap;

pub(super) fn rule_of(page: &PageWriter<'_>, object: Gc<Object>) -> Rule {
    if object.shape().realm() != page.realm {
        return Rule::Refused("an object of another window, or of a script of an extension");
    }
    if Subject::of(page, object).is_some() {
        return Rule::Written(&WRAPPER);
    }
    match implementation_of(object) {
        Some(_) => Rule::Written(&WRAPPER_OF_SOMETHING_ELSE),
        None => Rule::Written(&UNKNOWN),
    }
}

static WRAPPER_OF_SOMETHING_ELSE: Kind = kind_to_be_written("WrapperOfSomethingElse", |cell, writer| {
    let object = header(cell).downcast().expect("it is an object");
    let name = implementation_of(object).map(name_of_cell).unwrap_or_default();
    writer.refuse(format!("the object by which scripts know a {name}"));
});

/// What LibWeb has behind the object.
pub(super) fn implementation_of(object: Gc<Object>) -> Option<Gc<CellHeader>> {
    let cell = host_data_of(&object).or_else(|| wrappable_of(&object))?;
    Some(header(cell))
}

static WRAPPER: Kind = Kind {
    name: "Wrapper",
    fields: || {
        let mut fields = vec![Field::new(SUBJECT, Wire::Reference)];
        Object::fields(&mut fields);
        fields
    },
    write: |cell, writer| {
        let object: Gc<Object> = header(cell).downcast().expect("it is an object");
        let subject = Subject::of(PageWriter::of(writer), object).expect("rule_of() refuses any other");
        writer.enter_field(SUBJECT);
        write_reference(subject.cell(), writer);
        object.write_state(writer);
    },
    holds_weakly: false,
    make: |loader| next_cell(loader, &WRAPPER),
    read: |cell, loader| {
        // NB: The head has said what it is. This only had the writer come to it.
        loader.read_reference()?;
        // SAFETY: The head has made the object.
        unsafe { Object::read_state(cell.cast().as_ptr(), loader) }
    },
    after_load: |_, _| Ok(()),
};

const SUBJECT: &str = "subject";

pub(super) const WRAPPER_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &WRAPPER,
    write_head: |cell, writer, output| {
        let page = PageWriter::of_realm_writer(writer);
        let object = cell.downcast().expect("it is an object");
        let subject = Subject::of(page, object).expect("rule_of() refuses any other");
        subject.write(page, output);
    },
    make: |loader, input| {
        let page = PageLoader::of_realm_loader(loader);
        Ok(Subject::read(page, input)?.wrapper(page)?.upcast())
    },
};

/// What an object is to the scripts of the page.
enum Subject {
    Node(NodeRef),
    /// The object that the attribute of the node returns each time. It only shows something of the node.
    AttributeOfNode(NodeRef, &'static str),
    AbortSignal(Ref<AbortSignal>),
    /// A controller is nothing but a way to its signal.
    AbortControllerOf(Ref<AbortSignal>),
}

impl Subject {
    fn of(page: &PageWriter<'_>, object: Gc<Object>) -> Option<Self> {
        if let Some(node) = wrapped_cell(object).and_then(nodes::as_node) {
            return Some(Self::Node(node));
        }
        if let Some(signal) = implementation_if_wrapper::<AbortSignal>(object) {
            return Some(Self::AbortSignal(signal));
        }
        if let Some(controller) = implementation_if_wrapper::<AbortController>(object) {
            return Some(Self::AbortControllerOf(controller.signal()));
        }
        let (node, attributes) = node_shown_by(object)?;
        // NB: Script can have changed the getters of the page, but not those of the new realm.
        let returns_it = |attribute: &&&str| {
            let returned = object_of_attribute(page.vm, page.new_realm, node, attribute);
            returned.and_then(implementation_of) == implementation_of(object)
        };
        Some(Self::AttributeOfNode(node, attributes.iter().find(returns_it)?))
    }

    /// What has to be in the file for the object.
    fn cell(&self) -> Gc<CellHeader> {
        match self {
            Self::Node(node) | Self::AttributeOfNode(node, _) => nodes::cell_of(node.cell()),
            Self::AbortSignal(signal) | Self::AbortControllerOf(signal) => signal.upcast(),
        }
    }

    fn write(&self, page: &PageWriter<'_>, output: &mut ByteWriter) {
        let (choice, cells) = match self {
            Self::Node(_) => (choice_of_subject::NODE, &page.nodes),
            Self::AttributeOfNode(..) => (choice_of_subject::ATTRIBUTE_OF_NODE, &page.nodes),
            Self::AbortSignal(_) => (choice_of_subject::ABORT_SIGNAL, &page.abort_signals),
            Self::AbortControllerOf(_) => (choice_of_subject::ABORT_CONTROLLER, &page.abort_signals),
        };
        output.byte(choice);
        cells.write(self.cell(), output);
        if let Self::AttributeOfNode(_, attribute) = self {
            output.name(attribute);
        }
    }

    fn read(page: &PageLoader<'_>, input: &mut ByteReader<'_>) -> Result<Self, Refusal> {
        let choice = input.byte()?;
        if matches!(
            choice,
            choice_of_subject::ABORT_SIGNAL | choice_of_subject::ABORT_CONTROLLER
        ) {
            let signal = as_abort_signal(page.abort_signals.read(input)?).expect("it is a signal");
            return Ok(match choice {
                choice_of_subject::ABORT_SIGNAL => Self::AbortSignal(signal),
                _ => Self::AbortControllerOf(signal),
            });
        }
        let node = nodes::as_node(page.nodes.read(input)?).expect("it is a node");
        match choice {
            choice_of_subject::NODE => Ok(Self::Node(node)),
            choice_of_subject::ATTRIBUTE_OF_NODE => {
                let name = input.name()?;
                let attribute = ATTRIBUTES_OF_NODES.iter().copied().flatten().find(|own| **own == name);
                let attribute = attribute.ok_or_else(|| Refusal::damaged("nodes have no such attribute"))?;
                Ok(Self::AttributeOfNode(node, attribute))
            }
            _ => Err(Refusal::unknown_choice()),
        }
    }

    /// The object of the page that is loaded, as its first script would have got it.
    fn wrapper(&self, page: &PageLoader<'_>) -> Result<Gc<Object>, Refusal> {
        let PageLoader { vm, realm, .. } = *page;
        match *self {
            Self::Node(node) => Ok(wrapper_of_node(vm, realm, node)),
            Self::AttributeOfNode(node, attribute) => object_of_attribute(vm, realm, node, attribute)
                .filter(|&object| node_shown_by(object).is_some())
                .ok_or_else(|| Refusal::damaged("a node has no such attribute")),
            Self::AbortSignal(signal) => Ok(wrap_in_realm(vm, realm, signal)),
            Self::AbortControllerOf(signal) => Ok(wrap_in_realm(vm, realm, AbortController::of_signal(vm, signal))),
        }
    }
}

mod choice_of_subject {
    pub(super) const NODE: u8 = 0;
    pub(super) const ATTRIBUTE_OF_NODE: u8 = 1;
    pub(super) const ABORT_SIGNAL: u8 = 2;
    pub(super) const ABORT_CONTROLLER: u8 = 3;
}

const ATTRIBUTES_OF_TYPE_DOM_TOKEN_LIST: &[&str] = &["classList", "relList", "part", "blocking"];
const ATTRIBUTES_OF_TYPE_HTML_COLLECTION: &[&str] = &[
    "children", "rows", "cells", "tBodies", "areas", "forms", "images", "links", "scripts", "anchors", "embeds",
    "applets",
];
const ATTRIBUTES_OF_NODES: &[&[&str]] = &[
    ATTRIBUTES_OF_TYPE_DOM_TOKEN_LIST,
    ATTRIBUTES_OF_TYPE_HTML_COLLECTION,
    &["attributes"],
    &["childNodes"],
    &["dataset"],
    &["implementation"],
    &["style"],
];

/// The node of an object that only shows something of one, and the attributes of nodes that can return such an object.
fn node_shown_by(object: Gc<Object>) -> Option<(NodeRef, &'static [&'static str])> {
    let node_of = |node: &NodeCell| nodes::as_node(nodes::cell_of(node));
    if let Some(list) = implementation_if_wrapper::<DOMTokenList>(object) {
        return Some((node_of(list.element())?, ATTRIBUTES_OF_TYPE_DOM_TOKEN_LIST));
    }
    if let Some(collection) = implementation_if_wrapper::<HTMLCollection>(object) {
        let root = collection.collection().root_unless_static()?;
        return Some((root, ATTRIBUTES_OF_TYPE_HTML_COLLECTION));
    }
    if let Some(attributes) = implementation_if_wrapper::<NamedNodeMap>(object) {
        return Some((node_of(attributes.element())?, &["attributes"]));
    }
    if let Some(list) = implementation_if_wrapper::<NodeList>(object) {
        return Some((list.collection().root_unless_static()?, &["childNodes"]));
    }
    if let Some(map) = implementation_if_wrapper::<DOMStringMap>(object) {
        return Some((node_of(map.element())?, &["dataset"]));
    }
    if let Some(implementation) = implementation_if_wrapper::<DOMImplementation>(object) {
        return Some((node_of(implementation.document().cell())?, &["implementation"]));
    }
    let style = implementation_if_wrapper::<CSSStyleProperties>(object)?;
    Some((node_of(style.declared()?.owner_node()?)?, &["style"]))
}

fn wrapper_of_node(vm: &Vm, realm: Gc<Realm>, node: NodeRef) -> Gc<Object> {
    // SAFETY: A node is a live wrappable.
    unsafe { wrap_wrappable_in_realm(vm, realm, NonNull::from(node.cell()).cast()) }
}

/// What the attribute of the node returns to the first script of the realm. Runs no script.
fn object_of_attribute(vm: &Vm, realm: Gc<Realm>, node: NodeRef, attribute: &str) -> Option<Gc<Object>> {
    let value = wrapper_of_node(vm, realm, node).get(vm, &PropertyKey::from_utf8(attribute));
    let value = value.ok().filter(|value| value.is_object())?;
    Some(value.as_object())
}

/// An object of the WRAPPER kind.
#[derive(Clone, Copy)]
pub(super) struct ReferenceToWrapper(Gc<CellHeader>);

impl ReferenceToWrapper {
    /// The object of a node, if it stays as long as the node because a script has changed it.
    pub(super) fn of_preserving_node(page: &PageWriter<'_>, node: NodeRef) -> Option<Self> {
        // SAFETY: A node is a live wrappable.
        let wrapper = unsafe { main_world_wrapper(NonNull::from(node.cell()).cast()) };
        let wrapper = wrapper.filter(|&wrapper| wrapper_is_preserved(page.vm, wrapper));
        wrapper.map(|wrapper| Self(wrapper.upcast()))
    }

    /// The object of an object that an interface of LibWeb implements in Rust, which keeps it.
    pub(super) fn of_interface_cell(cell: &InterfaceCell) -> Option<Self> {
        cell.main_world_wrapper().map(|wrapper| Self(wrapper.upcast()))
    }

    /// The objects that attributes of the node have returned to script, and return again each time.
    pub(super) fn of_attributes_of_node(page: &PageWriter<'_>, node: NodeRef) -> Vec<Self> {
        let objects = objects_of_attributes(on_main_thread(page.vm), node.cell());
        let wrapper_of = |object: &NonNull<c_void>| {
            // SAFETY: The node keeps the object, and the bindings implement its interface.
            let wrapper = Self::of_interface_cell(unsafe { InterfaceCell::from_raw(object.as_ptr()) });
            if wrapper.is_none() {
                let mut without_an_object = page.kept_by_nodes_without_an_object.borrow_mut();
                without_an_object.insert(header(object.cast()));
            }
            wrapper
        };
        objects.iter().filter_map(wrapper_of).collect()
    }

    pub(super) fn cell(self) -> Gc<CellHeader> {
        self.0
    }

    pub(super) fn object(self) -> Gc<Object> {
        self.0.downcast().expect("it is an object")
    }
}

impl SnapshotField for ReferenceToWrapper {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        write_reference(self.0, writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (cell, kind) = loader.read_reference()?;
        match *kind == WRAPPER {
            true => Ok(Self(header(cell))),
            false => Err(Refusal::damaged("a field has an object of another kind")),
        }
    }
}

/// The cells of a kind by the number that the head of an object says what it is of. Their own heads come before those of
/// the objects, so the loader has made them by then.
#[derive(Default)]
pub(super) struct NumberedCells {
    numbers: RefCell<HashMap<Gc<CellHeader>, u64>>,
    cells: RefCell<Vec<Gc<CellHeader>>>,
}

impl NumberedCells {
    pub(super) fn starting_with(cell: Gc<CellHeader>) -> Self {
        let cells = Self::default();
        cells.add(cell);
        cells
    }

    /// To be called in the order in which the cells of the kind are in the file.
    pub(super) fn add(&self, cell: Gc<CellHeader>) {
        let mut cells = self.cells.borrow_mut();
        self.numbers.borrow_mut().insert(cell, cells.len() as u64);
        cells.push(cell);
    }

    fn write(&self, cell: Gc<CellHeader>, output: &mut ByteWriter) {
        output.unsigned(self.numbers.borrow()[&cell]);
    }

    fn read(&self, input: &mut ByteReader<'_>) -> Result<Gc<CellHeader>, Refusal> {
        let number = input.index()? as usize;
        let cell = self.cells.borrow().get(number).copied();
        cell.ok_or_else(|| Refusal::damaged("an object is of something that the file does not have"))
    }
}
