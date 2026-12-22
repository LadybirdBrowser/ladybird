/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stack probes (see `crate::asm::stack_probes`). Reading a guard page commits it just as well as writing it, and
//! keeps what is on the stack.

use super::Address;
use super::AluOp;
use super::Assembler;
use super::Cond;
use super::Gpr;
use super::Width;
use crate::asm::stack_probes::STACK_PROBE_INTERVAL;
use crate::asm::stack_probes::unrolls_stack_probes;

impl Assembler<'_> {
    /// Touches the stack from the address in `top`, which is at most a page below what was touched last, down to the
    /// address in `bottom`: every page in between, then `bottom` itself. `size` is `top - bottom` if it is known when
    /// the code is generated, which keeps small ranges from taking a loop. Clobbers `top` and the flags.
    pub fn probe_stack(&mut self, top: Gpr, bottom: Gpr, size: Option<i32>) {
        match size {
            Some(size) if unrolls_stack_probes(size) => {
                let mut offset = STACK_PROBE_INTERVAL;
                while offset < size {
                    self.touch_stack(&Address::new(top, -offset), top);
                    offset += STACK_PROBE_INTERVAL;
                }
            }
            _ => {
                let (again, done) = (self.new_label(), self.new_label());
                self.bind(again);
                self.sub_ri(Width::W64, top, STACK_PROBE_INTERVAL);
                self.cmp_rr(Width::W64, top, bottom);
                self.jcc(Cond::BelowOrEqual, done);
                self.touch_stack(&Address::new(top, 0), top);
                self.jmp(again);
                self.bind(done);
            }
        }
        self.touch_stack(&Address::new(bottom, 0), top);
    }

    /// Reads the stack at `address` by comparing it with `register`, which keeps every register as it is.
    fn touch_stack(&mut self, address: &Address, register: Gpr) {
        self.alu_rm(AluOp::Cmp, Width::W32, register, address);
    }
}
