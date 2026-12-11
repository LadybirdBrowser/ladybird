/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Property additions to objects compiled code allocated.
//!
//! A `PutById` whose property cache saw the property added to objects of a
//! shape becomes an `AddNamed` when its object is an `AllocateObject` of the
//! graph (such as `this` in an inlined construct): after checking the
//! object's shape and, if the cache entry needs it, that the prototype chain
//! still has nothing the addition would set, it stores the value and gives
//! the object the shape the entry transitions to, like the property cache
//! does. With entries for several shapes (additions, and writes of existing
//! properties), it switches on the object's shape, which check elimination
//! usually knows, so that one case remains. The allocation makes room for the property inline, so the addition
//! never grows the object's storage.
//!
//! Preventing extensions changes an object's shape, so the shape check covers it.

use super::GraphBuilder;
use super::caches::Action;
use super::caches::Holder;
use crate::CompileFailure;
use crate::bytecode::Operand;
use crate::code::ExitKind;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::snapshot::PropertyCacheEntryType;
use ak::ZoneVec;

impl GraphBuilder<'_, '_> {
    /// Reserve room for additions in the allocation itself, when the object fits inline.
    pub(super) fn try_reserve_properties(&mut self, object: NodeId, count: u32) -> bool {
        let allocation = self.graph.unrefined(object);
        let Op::AllocateObject { reserve, .. } = &mut self.graph.nodes[allocation.index()].op else {
            return false;
        };
        let needed = count.max(*reserve);
        if self
            .runtime
            .object_allocation
            .size_class_for(self.snapshot, needed)
            .is_none()
        {
            return false;
        }
        *reserve = needed;
        true
    }

    /// A keyed store may add a different property on every iteration. Use the offsets
    /// seen by the cache as a size hint. The store still checks capacity as usual.
    pub(super) fn reserve_for_keyed_store(&mut self, object: NodeId, cache: u32) {
        let Some(cache) = self.snapshot[self.function.executable.property_caches].get(cache as usize) else {
            return;
        };
        let Some(offset) = self.snapshot[cache.entries]
            .iter()
            .filter(|entry| entry.entry_type == PropertyCacheEntryType::AddOwnProperty)
            .map(|entry| entry.property_offset)
            .max()
        else {
            return;
        };
        let count = offset + 1;
        let object = self.graph.unrefined(object);
        if self.graph.node(object).op == Op::Phi {
            // A loop may also enter from the interpreter. Reserve only on paths that allocate here.
            for index in 0..self.graph.node(object).inputs.len() {
                self.try_reserve_properties(self.graph.node(object).inputs[index], count);
            }
        } else {
            self.try_reserve_properties(object, count);
        }
    }

    /// Builds `base.property = src` as `AddNamed` and `StoreNamed` nodes, if
    /// its property cache saw additions (and writes of existing own data
    /// properties) on shapes that are no dictionaries, and its object is an
    /// allocation of the graph that can make room for the properties. With
    /// several shapes, it switches on the object's shape, which is usually
    /// known. Returns false, having built nothing that matters, otherwise.
    pub(super) fn try_build_add_named(
        &mut self,
        base: Operand,
        src: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some(entries) = self.cache_entries(cache) else {
            return Ok(false);
        };
        if !self.may_speculate(ExitKind::BadShape) {
            return Ok(false);
        }
        let mut added_count = None;
        for (index, entry) in entries.iter().enumerate() {
            match entry.action {
                Action::Add { offset, .. } => added_count = added_count.max(Some(offset + 1)),
                Action::Set {
                    holder: Holder::Receiver,
                    ..
                } if entry.is_data_access() && entry.shape.dictionary_generation.is_none() => {}
                _ => return Ok(false),
            }
            if entries[..index].iter().any(|other| other.shape == entry.shape) {
                return Ok(false);
            }
        }
        // NB: An addition appends the property to the shape's properties.
        let Some(added_count) = added_count else {
            return Ok(false);
        };
        let object = self.read(base)?;
        if !self.try_reserve_properties(object, added_count) {
            return Ok(false);
        }
        let value = self.read(src)?;

        let entries = self.entries_for_known_shape(object, entries);
        let shapes = ZoneVec::from_iter_in(entries.iter().map(|entry| entry.shape), self.work);
        self.dispatch_on_shapes(
            object,
            entries,
            &shapes,
            entries.len() == 1,
            |builder, entry, object| {
                match entry.action {
                    Action::Add {
                        offset,
                        shape,
                        prototype_chain,
                    } => {
                        if let Some((validity, valid)) = prototype_chain {
                            builder.check_prototype_chain(validity, valid);
                        }
                        builder.embed(shape);
                        let address = builder.cell_address(object);
                        builder.emit(
                            Op::AddNamed {
                                offset,
                                shape,
                                property_count: offset + 1,
                            },
                            &[object, value, address],
                            None,
                        );
                    }
                    Action::Set { offset, .. } => {
                        builder.store_named_holding(object, offset, value, entry.property_holds_data);
                    }
                    Action::Get { .. } | Action::GetMissing { .. } => unreachable!("additions only add and set"),
                }
                None
            },
        );
        Ok(true)
    }
}
