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
use super::caches::CacheEntry;
use super::caches::Holder;
use super::inlining::InlineCall;
use crate::CompileFailure;
use crate::bytecode::Operand;
use crate::code::ExitKind;
use crate::ir::Locations;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use crate::snapshot::CellId;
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

    /// Reserve room for the properties that a copy adds to an object literal. The copy still checks capacity as usual.
    pub(super) fn reserve_for_copy(&mut self, target: Operand) -> Result<(), CompileFailure> {
        let object = self.read(target)?;
        if let Op::AllocateObject { shape: allocated, .. } = self.graph.node(object).op
            && let Some(shape) = self.snapshot[self.function.executable.object_shape_caches]
                .iter()
                .flatten()
                .find(|shape| shape.shape == allocated)
        {
            self.try_reserve_properties(object, shape.property_count_after_additions);
        }
        Ok(())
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
        match self.cache_entries(cache) {
            Some(entries) => self.try_build_addition(base, src, entries),
            None => Ok(false),
        }
    }

    /// Builds `AddPrivateMethods` as the additions its constructor's inlined
    /// construct is known to do (see `ConstructTarget::private_methods`).
    /// Returns false, having built nothing that matters, if it cannot.
    pub(super) fn try_build_add_private_methods(&mut self, object: Operand) -> Result<bool, CompileFailure> {
        let Some(construct) = self.function.inline.as_ref().and_then(InlineCall::base_construct) else {
            return Ok(false);
        };
        let methods = &self.snapshot[construct.private_methods];
        let Some(last) = methods.last() else {
            return Ok(false);
        };
        let object = self.read(object)?;
        if self.fresh_shape(object) != Some(construct.this_shape)
            || !self.try_reserve_properties(object, last.offset + 1)
        {
            return Ok(false);
        }
        for method in methods {
            self.embed(method.cell);
            let value = self.constant(method.value);
            self.add_named(object, method.offset, method.new_shape, value);
        }
        Ok(true)
    }

    /// Builds `DefineField` as the addition its constructor's inlined
    /// construct is known to do (see `ConstructTarget::field_definitions`),
    /// or like `try_build_add_named()`. Returns false, having built nothing
    /// that matters, if it cannot.
    pub(super) fn try_build_define_field(
        &mut self,
        object: Operand,
        index: u32,
        value: Operand,
        cache: u32,
    ) -> Result<bool, CompileFailure> {
        let Some(call) = self.function.inline.as_ref() else {
            return Ok(false);
        };
        let definitions = call
            .base_construct()
            .map(|construct| &self.snapshot[construct.field_definitions]);
        if let Some(definition) = definitions.and_then(|definitions| definitions.get(index as usize)) {
            let object = self.read(object)?;
            if self.fresh_shape(object) == Some(definition.shape)
                && self.try_reserve_properties(object, definition.offset + 1)
            {
                let value = self.read(value)?;
                match definition.new_shape {
                    Some(new_shape) => self.add_named(object, definition.offset, new_shape, value),
                    None => self.store_named_holding(object, definition.offset, value, true),
                }
                return Ok(true);
            }
        }

        let Some(entries) = self.cache_entries(cache) else {
            return Ok(false);
        };
        // NB: The entries of fields whose names differ between evaluations of the class have the constructor as their
        //     key.
        let Some(function) = self.function.executable.function else {
            return Ok(false);
        };
        let constructor = self.boxed_constructor(function.function);
        let entries = ZoneVec::from_iter_in(
            entries
                .iter()
                .copied()
                .filter(|entry| entry.key.is_none_or(|(key, _)| key == constructor)),
            self.work,
        );
        self.try_build_addition(object, value, entries.into_slice())
    }

    /// Define a named property of a freshly allocated object from a
    /// literal data descriptor. DefineOwnProperty ignores inherited setters.
    pub(super) fn try_define_literal(
        &mut self,
        target: Operand,
        key: Operand,
        descriptor: Operand,
    ) -> Result<Option<NodeId>, CompileFailure> {
        let target = self.read(target)?;
        let key = self.read(key)?;
        let descriptor = self.read(descriptor)?;
        let (Some(target_shape), Some(key), Some(shape)) = (
            self.fresh_shape(target),
            self.graph.constant_value(key),
            self.fresh_shape(descriptor),
        ) else {
            return Ok(None);
        };
        let Some(literal) = self.snapshot[self.function.executable.descriptor_literals]
            .iter()
            .find(|literal| literal.shape == shape)
        else {
            return Ok(None);
        };
        let [Some(writable), Some(enumerable), Some(configurable)] =
            literal.flags.map(|offset| self.literal_flag(descriptor, offset))
        else {
            return Ok(None);
        };
        let flags = [writable, enumerable, configurable];
        let Some(property) = self.snapshot[self.function.executable.literal_properties]
            .iter()
            .find(|property| {
                property.key == key
                    && property.target == target_shape
                    && match property.addition {
                        Some((_, attributes)) => flags == attributes,
                        // Absent flags preserve the existing attributes. StoreNamed cannot change them.
                        None => flags
                            .iter()
                            .zip(literal.flags)
                            .all(|(&flag, slot)| flag || slot.is_none()),
                    }
            })
        else {
            return Ok(None);
        };
        if property.addition.is_some() && !self.try_reserve_properties(target, property.offset + 1) {
            return Ok(None);
        }
        self.check_prototype_chain(literal.prototype_chain, true);
        let value = literal
            .value
            .map(|offset| self.load_named_holding(descriptor, offset, true));
        if let Some((shape, _)) = property.addition {
            let value = value.unwrap_or_else(|| self.constant(value::UNDEFINED));
            self.add_named(target, property.offset, shape, value);
        } else if let Some(value) = value {
            self.store_named_holding(target, property.offset, value, true);
        }
        Ok(Some(target))
    }

    /// A missing attribute defaults to false. Only use a constant initializer
    /// in this block if no intervening store could have changed the slot.
    fn literal_flag(&self, descriptor: NodeId, offset: Option<u32>) -> Option<bool> {
        let Some(offset) = offset else { return Some(false) };
        for &id in self.graph.blocks[self.block.index()].body.iter().rev().take(32) {
            let node = self.graph.node(id);
            if let Op::InitializeNamed { offset: initialized } = node.op {
                if initialized == offset && self.graph.unrefined(node.inputs[0]) == self.graph.unrefined(descriptor) {
                    return match self.graph.constant_value(node.inputs[1]) {
                        Some(value::TRUE) => Some(true),
                        Some(value::FALSE) => Some(false),
                        _ => None,
                    };
                }
            } else {
                let properties = node.op.properties();
                if properties.runs_code || properties.writes.intersects(Locations::NAMED) {
                    break;
                }
            }
        }
        None
    }

    /// Adds the property at `offset` with `value` to `object`, which gets
    /// `shape`.
    fn add_named(&mut self, object: NodeId, offset: u32, shape: CellId, value: NodeId) {
        self.embed(shape);
        let address = self.cell_address(object);
        self.emit(
            Op::AddNamed {
                offset,
                shape,
                property_count: offset + 1,
            },
            &[object, value, address],
            None,
        );
    }

    /// Builds the additions and writes of `entries` (see
    /// `try_build_add_named()`).
    fn try_build_addition(
        &mut self,
        base: Operand,
        src: Operand,
        entries: &[CacheEntry],
    ) -> Result<bool, CompileFailure> {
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
                        builder.add_named(object, offset, shape, value);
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
