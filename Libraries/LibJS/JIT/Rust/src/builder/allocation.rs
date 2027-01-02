/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Allocation in compiled code.
//!
//! `NewObject` becomes an `AllocateObject` node with the shape the
//! interpreter would give the object: the shape its object literal had the
//! last time (from the executable's object shape cache), or the realm's
//! empty object shape. An object literal with such a shape already has every
//! property it gets, so its `InitObjectLiteralProperty` instructions become
//! `InitializeNamed` stores.
//!
//! Nothing but the literal's own instructions can see its object before the
//! literal is complete (the object is only in the literal's destination
//! register, and the methods it defines cannot run yet), so its shape stays
//! the one it was allocated with until then, whatever runs in between.

use super::GraphBuilder;
use crate::CompileFailure;
use crate::bytecode::Operand;
use crate::code::Repr;
use crate::ir::FrameField;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::snapshot::CellId;
use crate::snapshot::ClosureTemplateSnapshot;
use crate::snapshot::ShapeSnapshot;

impl GraphBuilder<'_, '_> {
    fn cached_object_shape(&self, cache: u32) -> Option<ShapeSnapshot> {
        self.snapshot[self.function.executable.object_shape_caches]
            .get(cache as usize)
            .copied()
            .flatten()
    }

    /// Builds `NewObject` as an `AllocateObject`. Returns false, having built
    /// nothing, if the snapshot does not say which shape the object gets.
    pub(super) fn try_build_new_object(&mut self, dst: Operand, cache: u32) -> Result<bool, CompileFailure> {
        let cached = self.cached_object_shape(cache);
        let Some(ShapeSnapshot {
            shape, property_count, ..
        }) = cached.or(self.function.executable.new_object_shape)
        else {
            return Ok(false);
        };
        let object = self.allocate_object(shape, property_count);
        self.write(dst, object)?;
        Ok(true)
    }

    pub(super) fn allocate_object(&mut self, shape: CellId, property_count: u32) -> NodeId {
        self.embed(shape);
        self.emit(
            Op::AllocateObject {
                shape,
                property_count,
                reserve: property_count,
            },
            &[],
            Some(Repr::Tagged),
        )
    }

    /// Builds `InitObjectLiteralProperty` on an object literal allocated
    /// with its cached shape as a store to the property's offset. Returns
    /// false, having built nothing, otherwise.
    pub(super) fn try_build_init_object_literal_property(
        &mut self,
        object: Operand,
        src: Operand,
        shape_cache_index: u32,
        offset: u32,
    ) -> Result<bool, CompileFailure> {
        let object = self.read(object)?;
        let Some(cached) = self.cached_object_shape(shape_cache_index) else {
            return Ok(false);
        };
        if !matches!(self.graph.node(object).op, Op::AllocateObject { shape, .. } if shape == cached.shape) {
            return Ok(false);
        }
        debug_assert!(offset < cached.property_count);
        let value = self.read(src)?;
        self.initialize_named(object, offset, value);
        Ok(true)
    }

    pub(super) fn initialize_named(&mut self, object: NodeId, offset: u32, value: NodeId) {
        let initialize = Op::InitializeNamed { offset };
        // NB: The allocation stores constants itself, so nothing would use the address.
        if self.graph.constant_value(value).is_some() {
            self.emit(initialize, &[object, value], None);
        } else {
            let address = self.cell_address(object);
            self.emit(initialize, &[object, value, address], None);
        }
    }
}

/// The most elements an array literal built as an `AllocateArray` has; the
/// storage of larger ones is not a cell.
const MAX_ARRAY_LITERAL_ELEMENTS: usize = 1024;

/// An element of an array literal.
pub(super) enum ArrayElement {
    Operand(Operand),
    Constant(u64),
}

impl GraphBuilder<'_, '_> {
    /// Whether compiled code allocates arrays of `count` elements.
    pub(super) fn can_allocate_array(&self, count: usize) -> bool {
        // NB: The runtime always allocates arrays; the codegen tests of slow
        //     path conventions leave its allocation out to run NewArray's.
        count <= MAX_ARRAY_LITERAL_ELEMENTS && self.runtime.array_allocation.slow_path != 0
    }

    /// Builds `NewArray` or `NewPrimitiveArray` as an `AllocateArray` and
    /// the stores of its elements. Returns false, having built nothing that
    /// matters, for arrays with too many elements or with holes.
    pub(super) fn try_build_new_array(
        &mut self,
        dst: Operand,
        elements: &[ArrayElement],
    ) -> Result<bool, CompileFailure> {
        if !self.can_allocate_array(elements.len()) {
            return Ok(false);
        }
        let mut values = self.node_list();
        for element in elements {
            values.push(match element {
                ArrayElement::Operand(operand) => self.read(*operand)?,
                ArrayElement::Constant(bits) => self.constant(*bits),
            });
        }
        // NB: Holes (the empty value) make the elements holey, not packed.
        if values
            .iter()
            .any(|value| self.graph.constant_value(*value) == Some(crate::ir::value::EMPTY))
        {
            self.release_node_list(values);
            return Ok(false);
        }
        let array = self.allocate_array(&values);
        self.release_node_list(values);
        self.write(dst, array)?;
        Ok(true)
    }

    /// A new array with its own or shared storage in this realm.
    pub(super) fn allocate_array_storage(&mut self, count: u32, shared: Option<CellId>) -> NodeId {
        let shape = self.runtime.array_allocation.shape;
        if !shape.is_null() {
            self.embed(shape);
        }
        self.emit(Op::AllocateArray { count, shared }, &[], Some(Repr::Tagged))
    }

    /// Build a packed array literal or the pair produced by an entries iterator.
    pub(super) fn allocate_array(&mut self, values: &[NodeId]) -> NodeId {
        debug_assert!(self.can_allocate_array(values.len()));
        let count = u32::try_from(values.len()).expect("array literals have fewer than 2^32 elements");
        let array = self.allocate_array_storage(count, None);
        for (index, value) in (0u32..).zip(values.iter().copied()) {
            self.emit(Op::InitializeElement { index }, &[array, value], None);
        }
        array
    }
}

impl GraphBuilder<'_, '_> {
    /// Builds `NewFunction` of the compiled function or an inlined one as an
    /// `AllocateFunction`, if it has a closure template and creates no
    /// method. Returns false, having built nothing, otherwise.
    pub(super) fn try_build_new_function(
        &mut self,
        dst: Operand,
        shared_function_data_index: u32,
        has_home_object: bool,
    ) -> Result<bool, CompileFailure> {
        if has_home_object {
            return Ok(false);
        }
        let Some(&ClosureTemplateSnapshot {
            sample_slot,
            shape,
            shared_data,
            inline_executable,
            ..
        }) = self.snapshot[self.function.executable.closure_templates]
            .get(shared_function_data_index as usize)
            .and_then(Option::as_ref)
        else {
            return Ok(false);
        };
        // NB: Only frames of inlined calls of the closure show it, so the closure of a function that is never inlined
        //     is no frame's legacy caller. Closure templates are of normal functions, which are legacy callers when
        //     they are not strict, arrow functions and methods included.
        let legacy_caller =
            inline_executable.is_some_and(|index| self.snapshot.executables[index as usize].is_non_strict_function());
        self.embed(shape);
        self.embed(shared_data);
        let environment = self.frame_field(FrameField::LexicalEnvironment)?;
        // NB: Only inlined functions without a private environment have closure templates, but the frames of inlined
        //     closures have the environments of the closure.
        let inlined_closure = self.function.inline.as_ref().is_some_and(|call| call.closure.is_some());
        let private_environment = if self.function.is_virtual() && !inlined_closure {
            self.typed_constant(0, Repr::Pointer)
        } else {
            self.frame_field(FrameField::PrivateEnvironment)?
        };
        let function = self.emit(
            Op::AllocateFunction {
                executable: self.function.index,
                shared_function_data_index,
                sample_slot,
                legacy_caller,
            },
            &[environment, private_environment],
            Some(Repr::Tagged),
        );
        self.write(dst, function)?;
        Ok(true)
    }
}

impl GraphBuilder<'_, '_> {
    /// Both environment instructions allocate the same record. CreateVariableEnvironment
    /// takes its parent from the frame and replaces both of the frame's environments.
    pub(super) fn try_build_create_environment(
        &mut self,
        dst: Operand,
        parent: Option<Operand>,
        layout: u32,
    ) -> Result<bool, CompileFailure> {
        if self.function.is_virtual() {
            return Ok(false);
        }
        let (parent, install) = match parent {
            Some(parent) => (self.read(parent)?, Op::SetLexicalEnvironment),
            None => {
                let address = self.frame_field(FrameField::LexicalEnvironment)?;
                let parent = self.emit(Op::BoxCell, &[address], Some(Repr::Tagged));
                (parent, Op::SetLexicalAndVariableEnvironment)
            }
        };
        self.try_build_create_environment_in(dst, parent, None, layout, install)
    }

    /// Allocates an environment inside `parent`, which `install` makes the running one. It is the function environment
    /// of the frame if there is a `this_value`.
    pub(super) fn try_build_create_environment_in(
        &mut self,
        dst: Operand,
        parent: NodeId,
        this_value: Option<Operand>,
        layout: u32,
        install: Op<'static>,
    ) -> Result<bool, CompileFailure> {
        if self.function.is_virtual() {
            return Ok(false);
        }
        let Some(template) = self.snapshot[self.function.executable.lexical_environment_templates]
            .get(layout as usize)
            .and_then(Option::as_ref)
        else {
            return Ok(false);
        };
        if template.function_fields.is_some() != this_value.is_some() {
            return Ok(false);
        }
        if let Some(shape) = template.shape {
            self.embed(shape);
        }
        let environment = match this_value {
            Some(this_value) => {
                let this_value = self.read(this_value)?;
                self.emit(
                    Op::AllocateFunctionEnvironment { layout },
                    &[parent, this_value],
                    Some(Repr::Tagged),
                )
            }
            None => self.emit(Op::AllocateEnvironment { layout }, &[parent], Some(Repr::Tagged)),
        };
        let address = self.emit(install, &[environment], Some(Repr::Pointer));
        self.frame.set_field(FrameField::LexicalEnvironment, address);
        self.write(dst, environment)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::snapshot_for;
    use super::*;
    use crate::bytecode::Instruction;
    use crate::bytecode::PropertyKeyTableIndex;
    use crate::bytecode::test_support::*;

    const LITERAL_SHAPE: CellId = CellId::from_address(0x1000);
    const EMPTY_SHAPE: CellId = CellId::from_address(0x2000);
    const NO_OBJECT_SHAPE_CACHE: u32 = u32::MAX;

    /// `return { first: a0, second: 10, first: 10 }` from object shape cache 0, then
    /// `{}` without a cache.
    fn literal_program() -> crate::bytecode::test_support::Program {
        assemble_without_labels(vec![
            Instruction::Enter,
            Instruction::NewObject { dst: r(5), cache: 0 },
            Instruction::InitObjectLiteralProperty {
                object: r(5),
                property: PropertyKeyTableIndex(0),
                src: a(0),
                shape_cache_index: 0,
                property_offset: 0,
                is_last: false,
            },
            Instruction::InitObjectLiteralProperty {
                object: r(5),
                property: PropertyKeyTableIndex(1),
                src: c(1),
                shape_cache_index: 0,
                property_offset: 1,
                is_last: false,
            },
            Instruction::InitObjectLiteralProperty {
                object: r(5),
                property: PropertyKeyTableIndex(0),
                src: c(1),
                shape_cache_index: 0,
                property_offset: 0,
                is_last: true,
            },
            Instruction::NewObject {
                dst: r(6),
                cache: NO_OBJECT_SHAPE_CACHE,
            },
            Instruction::Return { value: r(5) },
        ])
    }

    fn ops<'z>(graph: &crate::ir::Graph<'z>) -> Vec<Op<'z>> {
        graph
            .blocks
            .iter()
            .flat_map(|block| block.body.iter())
            .map(|node| graph.node(*node).op.clone())
            .filter(|op| {
                matches!(
                    op,
                    Op::AllocateObject { .. } | Op::InitializeNamed { .. } | Op::CallSlowPath { .. }
                )
            })
            .collect()
    }

    #[test]
    fn literals_with_a_cached_shape_are_allocated_and_initialized_in_place() {
        let program = literal_program();
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.runtime.object_allocation.slow_path = 1;
        snapshot.executables[0].object_shape_caches = snapshot.add(&[Some(ShapeSnapshot {
            shape: LITERAL_SHAPE,
            property_count: 2,
            property_count_after_additions: 2,
        })]);
        snapshot.executables[0].new_object_shape = Some(ShapeSnapshot {
            shape: EMPTY_SHAPE,
            property_count: 0,
            property_count_after_additions: 0,
        });
        let graph = crate::builder::build_graph(&snapshot, crate::test_zone()).unwrap();
        assert_eq!(
            ops(&graph),
            vec![
                Op::AllocateObject {
                    shape: LITERAL_SHAPE,
                    property_count: 2,
                    reserve: 2
                },
                Op::InitializeNamed { offset: 0 },
                Op::InitializeNamed { offset: 1 },
                Op::InitializeNamed { offset: 0 },
                Op::AllocateObject {
                    shape: EMPTY_SHAPE,
                    property_count: 0,
                    reserve: 0
                },
            ]
        );
        assert!(graph.embedded_cells.contains(&LITERAL_SHAPE));
        assert!(graph.embedded_cells.contains(&EMPTY_SHAPE));
    }

    #[test]
    fn new_object_with_no_prototype_uses_the_null_prototype_shape() {
        let program = assemble_without_labels(vec![
            Instruction::Enter,
            Instruction::NewObjectWithNoPrototype { dst: r(5) },
            Instruction::Return { value: r(5) },
        ]);
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.runtime.object_allocation.slow_path = 1;
        snapshot.executables[0].null_prototype_shape = Some(EMPTY_SHAPE);
        let graph = crate::builder::build_graph(&snapshot, crate::test_zone()).unwrap();
        assert_eq!(
            ops(&graph),
            vec![Op::AllocateObject {
                shape: EMPTY_SHAPE,
                property_count: 0,
                reserve: 0,
            }]
        );
        assert!(graph.embedded_cells.contains(&EMPTY_SHAPE));
    }

    #[test]
    fn environments_with_a_template_are_allocated_in_place() {
        const SHAPE: CellId = CellId::from_address(0x3000);
        let program = assemble_without_labels(vec![
            Instruction::Enter,
            Instruction::CreateVariableEnvironment { dst: r(5), layout: 0 },
            Instruction::CreateLexicalEnvironment {
                dst: r(6),
                parent: r(5),
                layout: 0,
            },
            Instruction::CreateLexicalEnvironment {
                dst: r(7),
                parent: r(6),
                layout: 1,
            },
            Instruction::Return { value: r(7) },
        ]);
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.runtime.create_lexical_environment = 1;
        let template = crate::snapshot::LexicalEnvironmentTemplateSnapshot {
            allocator: 0x5000,
            cell_size: 88,
            words: snapshot.add(&[0; 11]),
            slots: crate::snapshot::List::default(),
            inline_values_offset: 72,
            binding_values_offset: 48,
            outer_offset: 16,
            shape: Some(SHAPE),
            function_fields: None,
        };
        // NB: Layout 1 has no template.
        snapshot.executables[0].lexical_environment_templates = snapshot.add(&[Some(template), None]);
        let graph = crate::builder::build_graph(&snapshot, crate::test_zone()).unwrap();
        let ops = graph
            .blocks
            .iter()
            .flat_map(|block| block.body.iter())
            .map(|node| graph.node(*node).op.clone())
            .filter(|op| {
                matches!(
                    op,
                    Op::AllocateEnvironment { .. }
                        | Op::SetLexicalEnvironment
                        | Op::SetLexicalAndVariableEnvironment
                        | Op::CallSlowPath { .. }
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ops,
            vec![
                Op::AllocateEnvironment { layout: 0 },
                Op::SetLexicalAndVariableEnvironment,
                Op::AllocateEnvironment { layout: 0 },
                Op::SetLexicalEnvironment,
                Op::CallSlowPath {
                    opcode: crate::bytecode::OpCode::CreateLexicalEnvironment,
                    executable: 0,
                    pc: program.offsets[3],
                    saves_registers: false,
                    call: None,
                },
            ]
        );
        assert!(graph.embedded_cells.contains(&SHAPE));
    }

    #[test]
    fn literals_without_a_cached_shape_initialize_through_the_slow_path() {
        let program = literal_program();
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.runtime.object_allocation.slow_path = 1;
        snapshot.executables[0].object_shape_caches = snapshot.add(&[None]);
        snapshot.executables[0].new_object_shape = Some(ShapeSnapshot {
            shape: EMPTY_SHAPE,
            property_count: 0,
            property_count_after_additions: 0,
        });
        let graph = crate::builder::build_graph(&snapshot, crate::test_zone()).unwrap();
        let ops = ops(&graph);
        assert_eq!(
            ops.iter()
                .filter(|op| matches!(op, Op::AllocateObject { shape, .. } if *shape == EMPTY_SHAPE))
                .count(),
            2
        );
        assert_eq!(
            ops.iter()
                .filter(|op| matches!(op, Op::CallSlowPath { opcode, .. } if *opcode == crate::bytecode::OpCode::InitObjectLiteralProperty))
                .count(),
            3
        );
        assert!(!ops.iter().any(|op| matches!(op, Op::InitializeNamed { .. })));
    }
}
