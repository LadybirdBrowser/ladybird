/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bindings at static environment coordinates, built as IR.
//!
//! The environment a coordinate starts at is a frame field (see
//! `GraphBuilder::frame_field()`), and `LoadOuterEnvironment` walks the
//! chain, whose links never change. The compiler only emits direct assignments
//! to mutable bindings, so reads and writes have the same initialization check.

use super::Flow;
use super::GraphBuilder;
use crate::CompileFailure;
use crate::bytecode::EnvironmentCoordinate;
use crate::bytecode::Operand;
use crate::code::Dependency;
use crate::code::Repr;
use crate::ir::BranchCondition;
use crate::ir::FrameField;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;

#[derive(PartialEq, Eq)]
pub(super) enum InitializationCheck {
    Required,
    Elided,
}

#[derive(PartialEq, Eq)]
pub(super) enum BindingRead {
    Checked,
    Initialized,
    Immutable,
}

impl GraphBuilder<'_, '_> {
    /// `field` of the running execution context. Inlined callees need no
    /// function environment and never change their environments, so their
    /// execution contexts are constants.
    pub(super) fn frame_field(&mut self, field: FrameField) -> Result<NodeId, CompileFailure> {
        // NB: The compiled function loads a field once per path, until an
        //     instruction may replace it.
        if !self.function.is_virtual() {
            if let Some(value) = self.frame.field(field) {
                return Ok(value);
            }
            let executable = self.function.executable;
            let from_function = match field {
                FrameField::PrivateEnvironment => executable.frames_read_private_environment_from_function,
                _ => false,
            };
            let value = if from_function {
                let function = self.frame_field(FrameField::Function)?;
                self.emit(
                    Op::LoadFunctionEnvironment {
                        private: field == FrameField::PrivateEnvironment,
                    },
                    &[function],
                    Some(Repr::Pointer),
                )
            } else {
                self.emit(Op::LoadFrameField { field }, &[], Some(Repr::Pointer))
            };
            self.frame.set_field(field, value);
            return Ok(value);
        }
        // NB: Frames of inlined closures have the environments the closure
        //     was created with.
        if let Some(closure) = self.function.inline.as_ref().and_then(|call| call.closure) {
            let private = match field {
                FrameField::LexicalEnvironment => Some(false),
                FrameField::PrivateEnvironment => Some(true),
                FrameField::Realm | FrameField::Executable | FrameField::Function => None,
            };
            if let Some(private) = private {
                // NB: A closure the code creates itself has the environments
                //     it was created with as inputs.
                if let Op::AllocateFunction { .. } = self.graph.node(closure).op {
                    return Ok(self.graph.node(closure).inputs[usize::from(private)]);
                }
                let address = self.cell_address(closure);
                return Ok(self.emit(Op::LoadFunctionEnvironment { private }, &[address], Some(Repr::Pointer)));
            }
        }
        let executable = self.function.executable;
        let missing = CompileFailure::InvalidBytecode {
            pc: self.function.pc,
            reason: "inlined executable without a function",
        };
        let cell = match field {
            FrameField::LexicalEnvironment => executable
                .function_fields
                .map(|fields| fields.environment)
                .filter(|cell| !cell.is_null()),
            FrameField::PrivateEnvironment => executable.private_environment,
            FrameField::Realm => executable.function.map(|function| function.realm),
            FrameField::Executable => Some(executable.cell),
            FrameField::Function => executable.function.map(|function| function.function),
        }
        .ok_or(missing)?;
        self.embed(cell);
        // SAFETY: Code holds pointer constants that are cells it embeds as cells (see `Codegen::constant_cell()`), and
        //         this one is.
        Ok(self.typed_constant(unsafe { cell.address() }, Repr::Pointer))
    }

    /// Only static coordinates reach these instructions. Dynamic binding
    /// accesses have separate opcodes and resolve their coordinates at runtime.
    fn coordinate_environment(&mut self, coordinate: EnvironmentCoordinate) -> Result<NodeId, CompileFailure> {
        let mut environment = self.frame_field(FrameField::LexicalEnvironment)?;
        for _ in 0..coordinate.hops {
            environment = self.emit(Op::LoadOuterEnvironment, &[environment], Some(Repr::Pointer));
        }
        Ok(environment)
    }

    /// GetBinding, GetInitializedBinding and GetImmutableBinding: the binding at `coordinate` from
    /// the lexical environment in `dst`.
    pub(super) fn build_get_binding(
        &mut self,
        dst: Operand,
        coordinate: EnvironmentCoordinate,
        read: BindingRead,
    ) -> Result<Flow, CompileFailure> {
        let pc = self.function.pc;
        let has_own_environment = self.snapshot[self.function.executable.own_environment_ranges]
            .iter()
            .any(|&(start, end)| start <= pc && pc < end);
        let final_binding = self.snapshot[self.function.executable.final_bindings]
            .iter()
            .find(|binding| !has_own_environment && binding.coordinate == coordinate)
            .copied();
        if let Some(binding) = final_binding {
            if !binding.is_immutable {
                self.graph.depend_on(Dependency::CapturedBindingUnassigned {
                    environment: binding.environment,
                    index: coordinate.index,
                });
            }
            self.assume(Dependency::OnlyClosure(binding.shared_data));
            let value = self.global_constant(binding.value);
            self.write(dst, value)?;
            return Ok(Flow::Continue);
        }
        let environment = self.coordinate_environment(coordinate)?;
        let index = coordinate.index;
        let load = match read {
            BindingRead::Immutable => Op::LoadImmutableEnvironmentBinding { index },
            _ => Op::LoadEnvironmentBinding { index },
        };
        let binding = self.emit(load, &[environment], Some(Repr::Tagged));
        let captured = self.snapshot[self.function.executable.captured_bindings]
            .iter()
            .find(|(captured, _)| !has_own_environment && *captured == coordinate)
            .map(|(_, value)| *value);
        let binding = if let Some(constant) = captured.and_then(|value| self.speculate_binding_value(binding, value)) {
            // NB: An uninitialized binding fails the check for the constant, so it needs no check of its own.
            constant
        } else if read == BindingRead::Checked {
            // NB: Reading an uninitialized binding of a declarative environment
            //     throws a ReferenceError, so the instruction continues with the
            //     binding's value only.
            self.check_initialized(binding)?
        } else {
            binding
        };
        self.write(dst, binding)?;
        Ok(Flow::Continue)
    }

    pub(super) fn build_store_binding(
        &mut self,
        src: Operand,
        coordinate: EnvironmentCoordinate,
        check: InitializationCheck,
    ) -> Result<Flow, CompileFailure> {
        let environment = self.coordinate_environment(coordinate)?;
        let value = self.read(src)?;
        if check == InitializationCheck::Required {
            let binding = self.emit(
                Op::LoadEnvironmentBinding {
                    index: coordinate.index,
                },
                &[environment],
                Some(Repr::Tagged),
            );
            let empty = self.constant(value::EMPTY);
            self.build_throwing_check(BranchCondition::TaggedEquals { equal: false }, &[binding, empty], false)?;
        }
        self.emit(
            Op::StoreEnvironmentBinding {
                index: coordinate.index,
            },
            &[environment, value],
            None,
        );
        Ok(Flow::Continue)
    }
}
