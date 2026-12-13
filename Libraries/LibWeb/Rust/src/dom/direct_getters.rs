/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fields of [DirectGetter] attributes and methods, in bytes from the start of the wrapped implementation.
//! The bindings generator looks up Field::INTERFACE_ATTRIBUTE and supplies the receiver class separately.
//! A declaration can also live next to the field, e.g. for the private fields of EventCore.

use core::mem::offset_of;

use super::attr::AttrCore;
use super::event::EVENT_TARGET_MEMBER_OFFSET;
use super::node_class::NodeClassId;
use super::node_core::{DocumentCore, NODE_IS_CONNECTED, NodeCore};
use super::prefix::{AttrPrefix, DocumentPrefix, NodePrefix, WrappablePrefix};
use super::range::{RANGE_CORE_OFFSET, RangeCore};
use crate::html::text_control::{INPUT_CHECKED, INPUT_INDETERMINATE, TEXT_CONTROL_CORE_OFFSET, TextControlCore};

/// How to read the field without calling the getter.
pub enum Field {
    /// A GC::Member, which the bindings return through its wrapper.
    Member(usize),
    /// Whether a GC::Member holds a cell.
    HasMember(usize),
    /// A full pointer in a C++ implementation.
    Pointer(usize),
    /// Like Member, but return null for a link to the receiver itself.
    MemberOtherThanSelf(usize),
    /// Like Member, but return null for nodes outside the given class.
    MemberOfClass(usize, NodeClassId),
    /// A single bit in a byte.
    Flag(usize, u8),
    Uint8(usize),
    Uint16(usize),
    Uint32(usize),
    /// A 16-bit value that never changes over the lifetime of the receiver.
    ImmutableUint16(usize),
    ImmutableUint32(usize),
    /// A live collection with a versioned cache, or a static list with a fixed size.
    CollectionLength {
        static_length: Option<usize>,
    },
}

pub const MAIN_WORLD_WRAPPER_OFFSET: usize = WrappablePrefix::MAIN_WORLD_WRAPPER_OFFSET;
pub const NODE_CLASS_ID_OFFSET: usize = WrappablePrefix::CLASS_ID_OFFSET;
pub const WRAPPABLE_FLAGS_OFFSET: usize = WrappablePrefix::FLAGS_OFFSET;

/// The inclusive range of node class ids that pass the receiver check for `class`, as in NodeClassId::is_a().
pub const fn node_class_id_range(class: NodeClassId) -> (u16, u16) {
    (class.index() as u16, class.last_descendant().index() as u16)
}

const NODE_CORE: usize = offset_of!(NodePrefix, core);
const INPUT_FLAGS: usize = TEXT_CONTROL_CORE_OFFSET + offset_of!(TextControlCore, flags);

impl Field {
    // StaticNodeList::length() converts the vector's size_t to u32.
    pub const NODE_LIST_LENGTH: Self = Self::CollectionLength {
        static_length: Some(
            super::collection::STATIC_NODE_LIST_LENGTH_OFFSET
                + if cfg!(target_endian = "big") {
                    size_of::<usize>() - size_of::<u32>()
                } else {
                    0
                },
        ),
    };
    pub const HTML_COLLECTION_LENGTH: Self = Self::CollectionLength { static_length: None };

    /// A single flag in a 16-bit field, read from the byte containing it.
    pub const fn flag16(offset: usize, mask: u16) -> Self {
        assert!(mask.is_power_of_two());
        let [first, second] = mask.to_ne_bytes();
        if first != 0 {
            Self::Flag(offset, first)
        } else {
            Self::Flag(offset + 1, second)
        }
    }

    pub const NODE_TYPE: Field = Field::ImmutableUint16(NODE_CORE + NodeCore::NODE_TYPE_OFFSET);
    pub const NODE_IS_CONNECTED: Field = Field::Flag(NODE_CORE + NodeCore::FLAGS_OFFSET, NODE_IS_CONNECTED);
    pub const NODE_OWNER_DOCUMENT: Field = Field::MemberOtherThanSelf(NODE_CORE + NodeCore::DOCUMENT_OFFSET);
    pub const NODE_PARENT_NODE: Field = Field::Member(NODE_CORE + NodeCore::PARENT_OFFSET);
    pub const NODE_PARENT_ELEMENT: Field =
        Field::MemberOfClass(NODE_CORE + NodeCore::PARENT_OFFSET, NodeClassId::Element);
    pub const NODE_FIRST_CHILD: Field = Field::Member(NODE_CORE + NodeCore::FIRST_CHILD_OFFSET);
    pub const NODE_HAS_CHILD_NODES: Field = Field::HasMember(NODE_CORE + NodeCore::FIRST_CHILD_OFFSET);
    pub const NODE_LAST_CHILD: Field = Field::Member(NODE_CORE + NodeCore::LAST_CHILD_OFFSET);
    pub const NODE_PREVIOUS_SIBLING: Field = Field::Member(NODE_CORE + NodeCore::PREVIOUS_SIBLING_OFFSET);
    pub const NODE_NEXT_SIBLING: Field = Field::Member(NODE_CORE + NodeCore::NEXT_SIBLING_OFFSET);
    pub const DOCUMENT_CURRENT_SCRIPT: Field =
        Field::Member(offset_of!(DocumentPrefix, core) + DocumentCore::CURRENT_SCRIPT_OFFSET);
    pub const ATTR_OWNER_ELEMENT: Field = Field::Member(offset_of!(AttrPrefix, core) + AttrCore::OWNER_ELEMENT_OFFSET);
    pub const ABSTRACT_RANGE_START_CONTAINER: Field =
        Field::Member(RANGE_CORE_OFFSET + RangeCore::START_CONTAINER_OFFSET);
    pub const ABSTRACT_RANGE_END_CONTAINER: Field = Field::Member(RANGE_CORE_OFFSET + RangeCore::END_CONTAINER_OFFSET);
    pub const EVENT_TARGET: Field = Field::Member(EVENT_TARGET_MEMBER_OFFSET);
    pub const HTML_INPUT_ELEMENT_CHECKED: Field = Field::flag16(INPUT_FLAGS, INPUT_CHECKED);
    pub const HTML_INPUT_ELEMENT_INDETERMINATE: Field = Field::flag16(INPUT_FLAGS, INPUT_INDETERMINATE);
}
