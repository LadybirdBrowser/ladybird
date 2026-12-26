/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Opening and stepping a for-in loop, built as IR.

use super::Flow;
use super::GraphBuilder;
use crate::CompileFailure;
use crate::bytecode::Operand;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BranchCondition;
use crate::ir::Op;
use crate::ir::value;

impl GraphBuilder<'_, '_> {
    /// Reuse a valid snapshot of the receiver's keys. The slow path boxes
    /// primitives and collects the keys when the shape has no usable snapshot.
    pub(super) fn build_get_object_property_iterator(&mut self, object: Operand) -> Result<Flow, CompileFailure> {
        let receiver = self.read(object)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        let keys = self.emit(Op::OpenPropertyIteration, &[receiver], Some(Repr::Tagged));
        let keys = self.branch_if_empty(&mut slow_paths, keys);
        let outputs = self.join_paths(slow_paths, &[keys, receiver], |_, _| {});
        self.write_joined_outputs(outputs)
    }

    /// Builds `ObjectPropertyIteratorNext`, the next key of a for-in loop
    /// over `receiver`: while the property iterator cache `keys` still holds
    /// the receiver's keys and the cursor is an int32, the key at the cursor,
    /// or done once there are no more. The instruction's slow path, in cold
    /// blocks, handles everything else.
    pub(super) fn build_object_property_iterator_next(
        &mut self,
        dst_value: Operand,
        receiver: Operand,
        keys: Operand,
        cursor: Operand,
    ) -> Result<Flow, CompileFailure> {
        let receiver = self.read(receiver)?;
        let keys = self.read(keys)?;
        let cursor_value = self.read(cursor)?;
        // NB: Once there are no more keys, the value stays what it was. It is dead before the instruction, which
        //     writes it, so where the walk does not know its value it is undefined (see `AbstractFrame::slots`), as
        //     the slow path writes it once done.
        let old_value = self.read(dst_value)?;
        let mut slow_paths = self.start_slow_paths(Some(Repr::Tagged))?;
        // NB: The cache stops holding the receiver's keys only where the loop changes the receiver's shape, which is
        //     rare. Exiting there, until an exit was taken, makes the key the cache's key wherever the loop's body
        //     reads it, which keyed accesses of the key rely on to read the property at its known place.
        self.exit_instead_of_slow_path(&mut slow_paths);
        // NB: The receiver stays the same in the whole loop, which a check of it can move out of.
        let receiver = if self.may_speculate(ExitKind::SlowPath) && self.may_speculate(ExitKind::NotObject) {
            self.check_object(receiver)
        } else {
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Object, &[receiver], true)
        };
        let receiver = self.cell_address(receiver);
        let keys = self.cell_address(keys);
        self.branch_to_slow_path(
            &mut slow_paths,
            BranchCondition::PropertyIteratorCacheValid,
            &[receiver, keys],
            true,
        );
        let cursor_index =
            self.branch_to_slow_path(&mut slow_paths, BranchCondition::Int32Value, &[cursor_value], true);
        let index = self.emit(Op::UnboxInt32, &[cursor_index], Some(Repr::Int32));
        // NB: Valid caches have at most i32::MAX keys, so an index below their number has room for the increment.
        let count = self.emit(Op::LoadPropertyIteratorKeyCount, &[keys], Some(Repr::Int32));
        let (more, finished) = self.branch_both_ways(BranchCondition::IndexInBounds, &[index, count]);

        self.block = more;
        let index = self.refine(BranchCondition::IndexInBounds, true, &[index, count]);
        let key = self.emit(Op::LoadPropertyIteratorKey, &[keys, index], Some(Repr::Tagged));
        let one = self.int32_constant(1);
        let next = self.emit(
            Op::Int32WrappingBinary { op: BinaryOp::Add },
            &[index, one],
            Some(Repr::Int32),
        );
        let next = self.emit(Op::BoxInt32, &[next], Some(Repr::Tagged));
        let not_done = self.constant(value::FALSE);

        let done = self.constant(value::TRUE);
        self.join_blocks(&[more, finished]);
        let value = self.add_phi(&[key, old_value]);
        let is_done = self.add_phi(&[not_done, done]);
        let new_cursor = self.add_phi(&[next, cursor_value]);

        let outputs = self.join_paths(slow_paths, &[value, is_done, new_cursor], |_, _| {});
        self.write_joined_outputs(outputs)
    }
}
