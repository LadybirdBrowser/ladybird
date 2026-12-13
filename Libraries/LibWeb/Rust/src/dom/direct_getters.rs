/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fields of [DirectGetter] attributes, in bytes from the start of the wrapped implementation.
//! The bindings generator looks up INTERFACE_ATTRIBUTE here and supplies the receiver class separately.

use core::mem::offset_of;

use super::attr::AttrCore;
use super::event::EVENT_TARGET_MEMBER_OFFSET;
use super::node_class::NodeClassId;
use super::node_core::{DocumentCore, NodeCore};
use super::prefix::{AttrPrefix, DocumentPrefix, NodePrefix, WrappablePrefix};
use super::range::{RANGE_CORE_OFFSET, RangeCore};

/// How to read the field without calling the getter.
pub enum Field {
    /// A GC::Member, which the bindings return through its wrapper.
    Member(usize),
    /// A 16-bit value that never changes over the lifetime of the receiver.
    ImmutableUint16(usize),
}

pub const MAIN_WORLD_WRAPPER_OFFSET: usize = WrappablePrefix::MAIN_WORLD_WRAPPER_OFFSET;
pub const NODE_CLASS_ID_OFFSET: usize = WrappablePrefix::CLASS_ID_OFFSET;

/// The inclusive range of node class ids that pass the receiver check for `class`, as in NodeClassId::is_a().
pub const fn node_class_id_range(class: NodeClassId) -> (u16, u16) {
    (class.index() as u16, class.last_descendant().index() as u16)
}

const NODE_CORE: usize = offset_of!(NodePrefix, core);
pub const NODE_TYPE: Field = Field::ImmutableUint16(NODE_CORE + NodeCore::NODE_TYPE_OFFSET);
pub const NODE_PARENT_NODE: Field = Field::Member(NODE_CORE + NodeCore::PARENT_OFFSET);
pub const NODE_FIRST_CHILD: Field = Field::Member(NODE_CORE + NodeCore::FIRST_CHILD_OFFSET);
pub const NODE_LAST_CHILD: Field = Field::Member(NODE_CORE + NodeCore::LAST_CHILD_OFFSET);
pub const NODE_PREVIOUS_SIBLING: Field = Field::Member(NODE_CORE + NodeCore::PREVIOUS_SIBLING_OFFSET);
pub const NODE_NEXT_SIBLING: Field = Field::Member(NODE_CORE + NodeCore::NEXT_SIBLING_OFFSET);
pub const DOCUMENT_CURRENT_SCRIPT: Field =
    Field::Member(offset_of!(DocumentPrefix, core) + DocumentCore::CURRENT_SCRIPT_OFFSET);
pub const ATTR_OWNER_ELEMENT: Field = Field::Member(offset_of!(AttrPrefix, core) + AttrCore::OWNER_ELEMENT_OFFSET);
pub const ABSTRACT_RANGE_START_CONTAINER: Field = Field::Member(RANGE_CORE_OFFSET + RangeCore::START_CONTAINER_OFFSET);
pub const ABSTRACT_RANGE_END_CONTAINER: Field = Field::Member(RANGE_CORE_OFFSET + RangeCore::END_CONTAINER_OFFSET);
pub const EVENT_TARGET: Field = Field::Member(EVENT_TARGET_MEMBER_OFFSET);
