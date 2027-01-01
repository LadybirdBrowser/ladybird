/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the code that a compile job compiled leaves for the functions nested in it, which get compiled later: how the
//! names that they capture resolve.

use crate::ast::Name;
use crate::ast::Resolution;
use libjs_parser::columns::NONE;
use libjs_parser::token::N_DOT_UNBOUND;
use std::sync::Arc;

/// What a name means from inside a function that a tree did not hold the code of, by function row and name.
struct OuterResolutions {
    entries: Box<[(u64, Resolution)]>,
}

impl OuterResolutions {
    /// The resolutions of `entries`, which get sorted, and of which the first for a name is the one that counts.
    fn new(entries: &mut [(u64, Resolution)]) -> Self {
        if !entries.is_sorted_by_key(|&(key, _)| key) {
            entries.sort_by_key(|&(key, _)| key);
        }
        let mut count = 0;
        for index in 0..entries.len() {
            if count == 0 || entries[count - 1].0 != entries[index].0 {
                entries[count] = entries[index];
                count += 1;
            }
        }
        Self {
            entries: Box::from(&entries[..count]),
        }
    }

    fn get(&self, row: u32, name: Name) -> Option<Resolution> {
        let key = outer_key(row, name);
        let position = self.entries.binary_search_by_key(&key, |&(key, _)| key).ok()?;
        Some(self.entries[position].1)
    }
}

/// The key of the resolution of `name` for the function at `row`.
fn outer_key(row: u32, name: Name) -> u64 {
    u64::from(row) << 32 | u64::from(name.0)
}

/// An entry of the resolutions for the function at `row`.
pub(crate) fn outer_entry(row: u32, name: Name, resolution: Resolution) -> (u64, Resolution) {
    (outer_key(row, name), resolution)
}

/// Code that a compile job compiled, as seen by the functions nested in it, which get compiled later.
pub struct EnclosingCode {
    /// The row of the function, or NONE for a program.
    row: u32,
    /// What the functions nested in this code see of it. Of a program that is only what its blocks bind.
    resolutions: OuterResolutions,
    parent: Option<Arc<EnclosingCode>>,
    /// Whether what this code leaves unbound can go through a direct `eval` of its own.
    has_direct_eval: bool,
}

impl EnclosingCode {
    /// The top level of a program, for the functions that are in no block.
    pub(crate) fn of_program() -> Arc<Self> {
        Self::new(NONE, &mut [], None, false)
    }

    /// The code of the function at `row`, or of a program if that is NONE, from what it found out about what is nested
    /// in it itself.
    pub(crate) fn new(
        row: u32,
        entries: &mut [(u64, Resolution)],
        parent: Option<Arc<Self>>,
        has_direct_eval: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            row,
            resolutions: OuterResolutions::new(entries),
            parent,
            has_direct_eval,
        })
    }

    /// The rows of the functions that this code is in, from the inside out, starting with its own.
    #[cfg(not(test))]
    pub(crate) fn rows(&self) -> impl Iterator<Item = u32> {
        let codes = core::iter::successors(Some(self), |code| code.parent.as_deref());
        codes.map(|code| code.row).filter(|&row| row != NONE)
    }

    /// What `name` means in the function at `row`, nested in this code, if it is free there.
    pub(crate) fn resolution_in_function(
        self: &Arc<Self>,
        script: &super::ScriptData,
        row: u32,
        name: Name,
    ) -> Resolution {
        let mut enclosing = self;
        let mut function = row;
        let mut is_inside_scope_with_eval = false;
        let mut resolution = loop {
            if let Some(resolution) = enclosing.resolutions.get(function, name) {
                break resolution;
            }
            // NB: The name goes through all the scopes of this code that are around the function.
            let Some(parent) = &enclosing.parent else {
                break script.resolution_in_program(name);
            };
            if enclosing.has_direct_eval {
                is_inside_scope_with_eval |= enclosing
                    .resolutions
                    .get(function, Name(N_DOT_UNBOUND))
                    .expect("the code around a function resolved what it does not bind")
                    .is_inside_tree_scope_with_eval();
            }
            function = enclosing.row;
            enclosing = parent;
        };
        if is_inside_scope_with_eval {
            resolution.set_is_inside_scope_with_eval();
        }
        resolution
    }
}
