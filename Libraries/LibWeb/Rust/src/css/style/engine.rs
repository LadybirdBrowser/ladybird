/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

// The engine may move to whichever thread runs a style stage, and many workers read its retained
// state at once. Every host object it keeps a reference to says by its type whether it may be
// shared between threads, so one that cannot be fails this rather than passing as an opaque pointer.
const _: () = {
    const fn assert_send<T: Send>() {}
    const fn assert_sync<T: Sync + ?Sized>() {}
    assert_send::<StyleEngine>();
    assert_sync::<RetainedState>();
};

impl StyleEngine {
    #[must_use]
    pub fn counters(&self) -> &Counters {
        &self.retained.counters
    }

    /// Mint `out.len()` element identities from the tree's own space, for a test.
    #[cfg(test)]
    pub fn allocate_style_nodes(&mut self, out: &mut [u32]) {
        let nodes = self.retained.tree.mint_test_elements(out.len());
        self.mint_style_elements(&nodes);
        for (slot, node) in out.iter_mut().zip(nodes.iter()) {
            *slot = node.raw();
        }
    }

    /// Mint `out.len()` text identities from the tree's own space, for a test.
    #[cfg(test)]
    pub fn allocate_text_style_nodes(&mut self, out: &mut [u32]) {
        for slot in out.iter_mut() {
            let node = self.retained.tree.mint_test_text();
            self.retained.tree.mint_text(node);
            *slot = node.raw();
        }
    }

    /// Leaves the atom sweep of the transactions taken until the next call to a later one, where `defers`.
    pub(crate) fn defer_atom_sweep(&mut self, defers: bool) {
        self.host.defers_atom_sweep = defers;
    }
}
