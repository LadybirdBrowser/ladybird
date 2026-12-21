/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calls of the accessors of `DataView.prototype`, like `getInt32`, that
//! compiled code runs inline, or through runtime helpers.

use super::Flow;
use super::GraphBuilder;
use crate::CompileFailure;
use crate::bytecode::Operand;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BranchCondition;
use crate::ir::Builtin;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypedArrayElement;
use crate::passes::simplify::constant_truthiness;
use crate::snapshot::Intrinsic;

/// What an accessor of `DataView.prototype` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataViewElement {
    /// An element compiled code accesses inline.
    Inline(TypedArrayElement),
    /// An element compiled code accesses through the runtime helper of the
    /// intrinsic.
    Helper(Intrinsic),
}

/// The getters of `DataView.prototype` that compiled code runs without a
/// native frame, and what they read.
pub const DATA_VIEW_GETTERS: [(Builtin, DataViewElement); 11] = [
    (
        Builtin::DataViewPrototypeGetInt8,
        DataViewElement::Inline(TypedArrayElement::Int8),
    ),
    (
        Builtin::DataViewPrototypeGetUint8,
        DataViewElement::Inline(TypedArrayElement::Uint8),
    ),
    (
        Builtin::DataViewPrototypeGetInt16,
        DataViewElement::Inline(TypedArrayElement::Int16),
    ),
    (
        Builtin::DataViewPrototypeGetUint16,
        DataViewElement::Inline(TypedArrayElement::Uint16),
    ),
    (
        Builtin::DataViewPrototypeGetInt32,
        DataViewElement::Inline(TypedArrayElement::Int32),
    ),
    (
        Builtin::DataViewPrototypeGetUint32,
        DataViewElement::Inline(TypedArrayElement::Uint32),
    ),
    (
        Builtin::DataViewPrototypeGetFloat32,
        DataViewElement::Inline(TypedArrayElement::Float32),
    ),
    (
        Builtin::DataViewPrototypeGetFloat64,
        DataViewElement::Inline(TypedArrayElement::Float64),
    ),
    (
        Builtin::DataViewPrototypeGetFloat16,
        DataViewElement::Helper(Intrinsic::DataViewPrototypeGetFloat16),
    ),
    (
        Builtin::DataViewPrototypeGetBigInt64,
        DataViewElement::Helper(Intrinsic::DataViewPrototypeGetBigInt64),
    ),
    (
        Builtin::DataViewPrototypeGetBigUint64,
        DataViewElement::Helper(Intrinsic::DataViewPrototypeGetBigUint64),
    ),
];

impl GraphBuilder<'_, '_> {
    /// Builds `dst = view.get<type>(index, littleEndian)`, a `Call` of the
    /// accessor `builtin` of `DataView.prototype`, which reads `element` (see
    /// `start_builtin_call()`). The index must be an int32, and the byte
    /// order absent (big-endian), a constant whose truthiness is known, an
    /// int32 or a boolean. Converting these runs no code. Other operands take the slow
    /// path, as do views whose data offset is not cached (see
    /// `Op::LoadTypedArrayLength`) and indices out of bounds. Elements of one
    /// byte have no byte order, and calls of their accessors convert no
    /// flag.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_data_view_access(
        &mut self,
        builtin: Builtin,
        element: DataViewElement,
        dst: Operand,
        callee: Operand,
        this_value: Operand,
        arguments: &[Operand],
        call_feedback: u16,
    ) -> Result<Flow, CompileFailure> {
        let (_, mut slow_paths) = self.start_builtin_call(builtin, callee, call_feedback)?;
        let view = self.read(this_value)?;
        let index = self.read(arguments[0])?;
        let index = self.int32_or_slow_path(&mut slow_paths, index);
        let has_byte_order = !matches!(
            element,
            DataViewElement::Inline(TypedArrayElement::Int8 | TypedArrayElement::Uint8)
        );
        let little_endian = match arguments.get(1) {
            Some(flag) if has_byte_order => {
                let flag = self.read(*flag)?;
                let repr = self.graph.node(flag).repr;
                match self
                    .graph
                    .constant_value(flag)
                    .zip(repr)
                    .and_then(|(bits, repr)| constant_truthiness(bits, repr))
                {
                    Some(little_endian) => self.int32_constant(i32::from(little_endian)),
                    None => self.int32_of_operand_on_path(&mut slow_paths, flag, false, true),
                }
            }
            _ => self.int32_constant(0),
        };
        let result = match element {
            DataViewElement::Helper(intrinsic) => {
                let result = self.emit(
                    Op::CallIntrinsic { intrinsic },
                    &[view, index, little_endian],
                    Some(Repr::Tagged),
                );
                self.branch_if_empty(&mut slow_paths, result)
            }
            DataViewElement::Inline(element) => {
                let object = self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[view], true);
                let address = self.cell_address(object);
                let checked = self.branch_to_slow_path(&mut slow_paths, BranchCondition::DataView, &[address], true);
                // NB: A DataView has its byte length and data offset where a typed array has its length and data
                //     offset.
                let length = self.emit(Op::LoadTypedArrayLength, &[checked], Some(Repr::Int32));
                let offset = self.emit(Op::LoadTypedArrayDataOffset, &[checked], Some(Repr::Pointer));
                let data = self.emit(Op::TypedArrayDataAddress, &[offset], Some(Repr::Pointer));
                // NB: The first check leaves an index below 2^31, so adding the span to it does not wrap.
                let index =
                    self.branch_to_slow_path(&mut slow_paths, BranchCondition::IndexInBounds, &[index, length], true);
                let last = match element.size() {
                    1 => index,
                    size => {
                        let span = self.int32_constant(i32::from(size) - 1);
                        let last = self.emit(
                            Op::Int32WrappingBinary { op: BinaryOp::Add },
                            &[index, span],
                            Some(Repr::Int32),
                        );
                        self.branch_to_slow_path(&mut slow_paths, BranchCondition::IndexInBounds, &[last, length], true)
                    }
                };
                self.load_data_view_value(element, &[data, last, little_endian, address])
            }
        };
        let result = self
            .join_slow_paths(slow_paths, Some(result))
            .expect("calls have a value");
        self.write(dst, result)?;
        Ok(Flow::Continue)
    }

    /// The tagged `element` that a `LoadDataViewValue` with `inputs` loads.
    fn load_data_view_value(&mut self, element: TypedArrayElement, inputs: &[NodeId]) -> NodeId {
        // OPTIMIZATION: A Uint32 is read as its bits and converted, like the elements of typed arrays.
        if element == TypedArrayElement::Uint32 {
            let bits = self.emit(
                Op::LoadDataViewValue {
                    element: TypedArrayElement::Int32,
                },
                inputs,
                Some(Repr::Int32),
            );
            let number = self.emit(Op::Uint32ToFloat64, &[bits], Some(Repr::Float64));
            return self.emit(Op::BoxFloat64, &[number], Some(Repr::Tagged));
        }
        if element.is_float() {
            let number = self.emit(Op::LoadDataViewValue { element }, inputs, Some(Repr::Float64));
            return self.emit(Op::BoxFloat64, &[number], Some(Repr::Tagged));
        }
        let integer = self.emit(Op::LoadDataViewValue { element }, inputs, Some(Repr::Int32));
        self.emit(Op::BoxInt32, &[integer], Some(Repr::Tagged))
    }
}
