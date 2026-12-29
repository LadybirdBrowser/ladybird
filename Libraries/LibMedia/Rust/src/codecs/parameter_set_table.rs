/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::{Error, ErrorOr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredParameterSet<Parameters> {
    pub parameters: Parameters,
    pub nal_unit: Vec<u8>,
}

// The latest definition for each ID of one type of parameter set, in the order in which the IDs were first defined.
#[derive(Clone, Debug)]
pub(crate) struct ParameterSetTable<Parameters, const ID_COUNT: usize> {
    index_by_id: [Option<u16>; ID_COUNT],
    sets: Vec<StoredParameterSet<Parameters>>,
}

impl<Parameters, const ID_COUNT: usize> Default for ParameterSetTable<Parameters, ID_COUNT> {
    fn default() -> Self {
        Self {
            index_by_id: [None; ID_COUNT],
            sets: Vec::new(),
        }
    }
}

impl<Parameters, const ID_COUNT: usize> ParameterSetTable<Parameters, ID_COUNT> {
    pub(crate) fn sets(&self) -> &[StoredParameterSet<Parameters>] {
        &self.sets
    }

    pub(crate) fn get(&self, id: u8) -> Option<&StoredParameterSet<Parameters>> {
        let index = (*self.index_by_id.get(usize::from(id))?)?;
        Some(&self.sets[usize::from(index)])
    }

    // Replace only the matching ID; retain other definitions. Append new IDs without removing or reordering
    // entries, so indices survive vector growth. Returns false for a definition that the table already holds.
    pub(crate) fn store(&mut self, id: u8, parameters: Parameters, nal_unit: &[u8]) -> ErrorOr<bool> {
        if let Some(index) = self.index_by_id[usize::from(id)] {
            let set = &mut self.sets[usize::from(index)];
            if set.nal_unit == nal_unit {
                return Ok(false);
            }
            set.nal_unit = copy_bytes(nal_unit)?;
            set.parameters = parameters;
            return Ok(true);
        }

        let nal_unit = copy_bytes(nal_unit)?;
        let index = self.sets.len() as u16;
        if self.sets.try_reserve(1).is_err() {
            return Err(Error::from_errno(libc::ENOMEM));
        }
        self.sets.push(StoredParameterSet { parameters, nal_unit });
        self.index_by_id[usize::from(id)] = Some(index);
        Ok(true)
    }
}

pub(crate) fn copy_bytes(bytes: &[u8]) -> ErrorOr<Vec<u8>> {
    let mut copy = Vec::new();
    if copy.try_reserve_exact(bytes.len()).is_err() {
        return Err(Error::from_errno(libc::ENOMEM));
    }
    copy.extend_from_slice(bytes);
    Ok(copy)
}
