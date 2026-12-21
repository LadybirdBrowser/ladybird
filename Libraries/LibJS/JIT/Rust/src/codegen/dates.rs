/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the checks for Date objects and of the loads of their time
//! values.

use super::Codegen;
use crate::asm::{Address, Condition, Gpr, Label, PortableMacroAssembler};
use crate::ir::{NodeId, value};

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Continues where `value` is a Date object, with its address in
    /// `object`, and branches to `fail` otherwise. Date objects are the
    /// cells of one class, which has no subclasses.
    fn branch_unless_date(&mut self, value: Gpr, object: Gpr, fail: Label) {
        let scratch = self.pinned.scratch;
        self.branch_on_tag(Condition::NotEqual, value, value::OBJECT_TAG, scratch, fail);
        self.emit_unbox_cell(object, value);
        self.emit_load_class(scratch, object);
        self.masm.branch64_imm(
            Condition::NotEqual,
            scratch,
            self.runtime.layout.date_class as i64,
            fail,
        );
    }

    /// A `CheckDate` node.
    pub(super) fn emit_check_date(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let (value, object) = (self.input(node, 0), self.temp(node, 0));
        self.branch_unless_date(value, object, exit);
    }

    /// A branch on `BranchCondition::Date`: to `target` where it holds, or
    /// where it does not, with `invert`.
    pub(super) fn emit_branch_on_date(&mut self, node: NodeId, target: Label, invert: bool) {
        let (value, object) = (self.input(node, 0), self.temp(node, 0));
        if invert {
            self.branch_unless_date(value, object, target);
            return;
        }
        let other = self.masm.new_label();
        self.branch_unless_date(value, object, other);
        self.masm.jump(target);
        self.masm.bind(other);
    }

    /// A `LoadDateValue` node.
    pub(super) fn emit_load_date_value(&mut self, node: NodeId) {
        let (date, output) = (self.input(node, 0), self.float_output(node));
        self.masm
            .load_double(output, &Address::new(date, self.runtime.layout.date_value as i32));
    }
}
