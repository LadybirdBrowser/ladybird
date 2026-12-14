/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fields of [DirectGetter] attributes and methods, in bytes from the start of the wrapped implementation.
//! The bindings generator looks up Fields::INTERFACE_ATTRIBUTE and supplies the receiver class separately.
//! A declaration can also live next to the field, e.g. for the private fields of EventCore.

use core::mem::offset_of;

use libjs_abi::direct_getter::{ClassIdRange, WrapperLink};
pub use libjs_abi::direct_getter::{DirectGetterField as Field, FieldKind};

use super::attr::AttrCore;
use super::collection::{RARE_DATA_CHILD_NODES_OFFSET, RARE_DATA_CHILDREN_OFFSET};
use super::event::EVENT_TARGET_MEMBER_OFFSET;
use super::node_class::NodeClassId;
use super::node_core::{DocumentCore, NODE_IS_CONNECTED, NodeCore};
use super::prefix::{AttrPrefix, DocumentPrefix, NodePrefix, WrappablePrefix};
use super::range::{RANGE_CORE_OFFSET, RangeCore};
use crate::html::text_control::{INPUT_CHECKED, INPUT_INDETERMINATE, TEXT_CONTROL_CORE_OFFSET, TextControlCore};

/// Fields of C++ implementations, named by interface and attribute.
pub struct Fields;

pub const MAIN_WORLD_WRAPPER_OFFSET: usize = WrappablePrefix::MAIN_WORLD_WRAPPER_OFFSET;
pub const WRAPPABLE_FLAGS_OFFSET: usize = WrappablePrefix::FLAGS_OFFSET;

/// The inclusive range of node class ids that pass the receiver check for `class`, as in NodeClassId::is_a().
pub const fn node_class_id_range(class: NodeClassId) -> ClassIdRange {
    ClassIdRange {
        offset: WrappablePrefix::CLASS_ID_OFFSET as u32,
        first: class.index() as u16,
        last: class.last_descendant().index() as u16,
    }
}

const NODE_CORE: usize = offset_of!(NodePrefix, core);
const FIRST_CHILD_OFFSET: usize = NODE_CORE + NodeCore::FIRST_CHILD_OFFSET;
const NEXT_SIBLING_OFFSET: usize = NODE_CORE + NodeCore::NEXT_SIBLING_OFFSET;
const RARE_DATA: usize = offset_of!(NodePrefix, rare_data);
const INPUT_FLAGS: usize = TEXT_CONTROL_CORE_OFFSET + offset_of!(TextControlCore, flags);

/// A flag in a 16-bit field, read from the byte containing it.
pub const fn flag16(offset: usize, mask: u16) -> Field {
    assert!(mask.is_power_of_two());
    let [first, second] = mask.to_ne_bytes();
    if first != 0 {
        Field::flag(offset, first)
    } else {
        Field::flag(offset + 1, second)
    }
}

pub(super) const fn member(offset: usize) -> Field {
    Field::new(offset, FieldKind::CompressedPointer)
}

const fn lazy_member(offset: usize) -> Field {
    Field {
        link: WrapperLink::Lazy { offset: offset as u32 },
        ..Field::new(RARE_DATA, FieldKind::Pointer)
    }
}

const fn element_link(start: usize, next: Option<usize>) -> Field {
    Field {
        link: WrapperLink::OfClass {
            class: node_class_id_range(NodeClassId::Element),
            next: match next {
                Some(offset) => Some((NODE_CORE + offset) as u32),
                None => None,
            },
        },
        ..member(NODE_CORE + start)
    }
}

impl Fields {
    pub const NODE_LIST_LENGTH: Field = Field::new(
        super::collection::CollectionCore::LENGTH_OFFSET,
        FieldKind::IndexedLength,
    );
    pub const HTML_COLLECTION_LENGTH: Field = Self::NODE_LIST_LENGTH;

    pub const NODE_TYPE: Field = Field::immutable(NODE_CORE + NodeCore::NODE_TYPE_OFFSET, FieldKind::Uint16);
    pub const NODE_IS_CONNECTED: Field = Field::flag(NODE_CORE + NodeCore::FLAGS_OFFSET, NODE_IS_CONNECTED);
    pub const NODE_OWNER_DOCUMENT: Field = Field {
        link: WrapperLink::OtherThanSelf,
        ..member(NODE_CORE + NodeCore::DOCUMENT_OFFSET)
    };
    pub const NODE_PARENT_NODE: Field = member(NODE_CORE + NodeCore::PARENT_OFFSET);
    pub const NODE_PARENT_ELEMENT: Field = element_link(NodeCore::PARENT_OFFSET, None);
    pub const NODE_CHILD_NODES: Field = lazy_member(RARE_DATA_CHILD_NODES_OFFSET);
    pub const NODE_FIRST_CHILD: Field = member(FIRST_CHILD_OFFSET);
    pub const NODE_HAS_CHILD_NODES: Field = Field::new(FIRST_CHILD_OFFSET, FieldKind::HasCompressedPointer);
    pub const NODE_LAST_CHILD: Field = member(NODE_CORE + NodeCore::LAST_CHILD_OFFSET);
    pub const NODE_PREVIOUS_SIBLING: Field = member(NODE_CORE + NodeCore::PREVIOUS_SIBLING_OFFSET);
    pub const NODE_NEXT_SIBLING: Field = member(NEXT_SIBLING_OFFSET);

    pub const NODE_CHILDREN: Field = lazy_member(RARE_DATA_CHILDREN_OFFSET);
    pub const FIRST_ELEMENT_CHILD: Field =
        element_link(NodeCore::FIRST_CHILD_OFFSET, Some(NodeCore::NEXT_SIBLING_OFFSET));
    pub const LAST_ELEMENT_CHILD: Field =
        element_link(NodeCore::LAST_CHILD_OFFSET, Some(NodeCore::PREVIOUS_SIBLING_OFFSET));
    pub const PREVIOUS_ELEMENT_SIBLING: Field = element_link(
        NodeCore::PREVIOUS_SIBLING_OFFSET,
        Some(NodeCore::PREVIOUS_SIBLING_OFFSET),
    );
    pub const NEXT_ELEMENT_SIBLING: Field =
        element_link(NodeCore::NEXT_SIBLING_OFFSET, Some(NodeCore::NEXT_SIBLING_OFFSET));

    pub const DOCUMENT_CURRENT_SCRIPT: Field =
        member(offset_of!(DocumentPrefix, core) + DocumentCore::CURRENT_SCRIPT_OFFSET);
    pub const ATTR_OWNER_ELEMENT: Field = member(offset_of!(AttrPrefix, core) + AttrCore::OWNER_ELEMENT_OFFSET);
    pub const ABSTRACT_RANGE_START_CONTAINER: Field = member(RANGE_CORE_OFFSET + RangeCore::START_CONTAINER_OFFSET);
    pub const ABSTRACT_RANGE_END_CONTAINER: Field = member(RANGE_CORE_OFFSET + RangeCore::END_CONTAINER_OFFSET);
    pub const EVENT_TARGET: Field = member(EVENT_TARGET_MEMBER_OFFSET);
    pub const HTML_INPUT_ELEMENT_CHECKED: Field = flag16(INPUT_FLAGS, INPUT_CHECKED);
    pub const HTML_INPUT_ELEMENT_INDETERMINATE: Field = flag16(INPUT_FLAGS, INPUT_INDETERMINATE);
}
