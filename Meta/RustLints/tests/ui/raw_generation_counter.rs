/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unused, clippy::all)]

use std::cell::Cell;

pub struct Cache {
    generation: u32,
    layout_epoch: Cell<u16>,
    stamp: u64,
    signed_epoch: i32,
    long_signed_epoch: i64,
    count: u32,
    rtp_timestamp: u32,
}

impl Cache {
    fn layout_epoch(&self) -> &Cell<u16> {
        &self.layout_epoch
    }

    pub fn advance(&mut self) {
        self.generation = self.generation.wrapping_add(1); //~ ERROR 'generation' is counted by hand in the bits of 'u32'
        self.generation += 1; //~ ERROR 'generation' is counted by hand in the bits of 'u32'
        self.signed_epoch += 1; //~ ERROR 'signed_epoch' is counted by hand in the bits of 'i32'
        self.layout_epoch.set(self.layout_epoch.get() + 1); //~ ERROR 'layout_epoch' is counted by hand in the bits of 'u16'
        let next = self.layout_epoch().get().wrapping_add(1); //~ ERROR 'layout_epoch' is counted by hand in the bits of 'u16'
    }

    pub fn advance_reference(last_serial: &mut u32) {
        *last_serial += 1; //~ ERROR 'last_serial' is counted by hand in the bits of 'u32'
    }

    pub fn count(&mut self) {
        self.stamp += 1;
        self.long_signed_epoch += 1;
        self.count += 1;
        self.generation += self.count;
        self.rtp_timestamp = self.rtp_timestamp.wrapping_add(1);
    }

    pub fn explain(&mut self) {
        #[cfg_attr(ladybird_gc_lints, expect(raw_generation_counter, reason = "the cache lives for one pass"))]
        {
            self.generation += 1;
        }
    }
}
