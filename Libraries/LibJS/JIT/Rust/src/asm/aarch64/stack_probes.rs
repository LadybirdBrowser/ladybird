/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stack probes (see `crate::asm::stack_probes`).

use super::Assembler;
use super::Cond;
use super::Extend;
use super::Gpr;
use super::MemOperand;
use super::SP;
use super::Width;
use super::XZR;
use crate::asm::stack_probes::STACK_PROBE_INTERVAL;
use crate::asm::stack_probes::unrolls_stack_probes;

impl Assembler<'_> {
    /// Moves the stack pointer, which is at most a page below what was touched last, down to the address in `bottom`,
    /// touching every page in between, then `bottom` itself. `size` is how far that is if it is known when the code is
    /// generated, which keeps small ranges from taking a loop. Clobbers the flags.
    pub fn move_stack_pointer_down_to(&mut self, bottom: Gpr, size: Option<i32>) {
        match size {
            Some(size) if unrolls_stack_probes(size) => {
                let mut offset = STACK_PROBE_INTERVAL;
                while offset < size {
                    self.take_stack_page();
                    self.touch_stack_pointer();
                    offset += STACK_PROBE_INTERVAL;
                }
            }
            _ => {
                let (again, done) = (self.new_label(), self.new_label());
                self.bind(again);
                self.take_stack_page();
                self.subs_extended(Width::W64, XZR, SP, bottom, Extend::Uxtx, 0);
                self.b_cond(Cond::Ls, done);
                self.touch_stack_pointer();
                self.b(again);
                self.bind(done);
            }
        }
        self.mov_sp(SP, bottom);
        self.touch_stack_pointer();
    }

    fn take_stack_page(&mut self) {
        const { assert!(STACK_PROBE_INTERVAL == 1 << 12) };
        self.sub_imm(Width::W64, SP, SP, 1, true);
    }

    /// Reads the stack where the stack pointer is, which keeps what is there.
    pub fn touch_stack_pointer(&mut self) {
        self.ldr(Width::W32, XZR, MemOperand::Offset(SP, 0));
    }
}
