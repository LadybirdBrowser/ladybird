/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// Storage roles shared by the browser and the allocation trace format.
/// Append new domains here and in AK/kmalloc.h. Never recycle an ID.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Domain {
    General = 0,
    ArrayBuffer = 1,
    Data = 2,
    Layout = 3,
    String = 4,
    Pointers = 5,
    Records = 6,
    HashTable = 7,
    Opaque = 8,
    Object = 9,
    OpaqueLowAlignment = 10,
    Callable = 11,
    Bytecode = 12,
    ThirdParty = 13,
    Bitmap = 14,
}

pub const PARTITIONS: usize = Domain::Bitmap as usize + 1;

impl Domain {
    pub const ALL: [Self; PARTITIONS] = [
        Self::General,
        Self::ArrayBuffer,
        Self::Data,
        Self::Layout,
        Self::String,
        Self::Pointers,
        Self::Records,
        Self::HashTable,
        Self::Opaque,
        Self::Object,
        Self::OpaqueLowAlignment,
        Self::Callable,
        Self::Bytecode,
        Self::ThirdParty,
        Self::Bitmap,
    ];

    /// A Layout cannot prove that storage is free of pointers. Keep both
    /// kinds of unknown allocation outside every classified domain.
    pub const fn opaque(layout: core::alloc::Layout) -> Self {
        if layout.align() < align_of::<usize>() {
            Self::OpaqueLowAlignment
        } else {
            Self::Opaque
        }
    }
}

impl TryFrom<u8> for Domain {
    type Error = ();

    fn try_from(id: u8) -> Result<Self, Self::Error> {
        // OPTIMIZATION: Every allocation comes through here. This compiles to a range check, while looking the domain up
        //               in ALL would load it from memory.
        Ok(match id {
            0 => Self::General,
            1 => Self::ArrayBuffer,
            2 => Self::Data,
            3 => Self::Layout,
            4 => Self::String,
            5 => Self::Pointers,
            6 => Self::Records,
            7 => Self::HashTable,
            8 => Self::Opaque,
            9 => Self::Object,
            10 => Self::OpaqueLowAlignment,
            11 => Self::Callable,
            12 => Self::Bytecode,
            13 => Self::ThirdParty,
            14 => Self::Bitmap,
            _ => return Err(()),
        })
    }
}

const _: () = {
    let mut i = 0;
    while i < PARTITIONS {
        assert!(Domain::ALL[i] as usize == i);
        i += 1;
    }
};

#[cfg(test)]
mod tests {
    use super::*;
    use core::alloc::Layout;

    #[test]
    fn only_assigned_ids_are_valid() {
        for id in 0..=u8::MAX {
            assert_eq!(Domain::try_from(id).ok(), Domain::ALL.get(id as usize).copied());
        }
    }

    #[test]
    fn layout_alone_never_selects_a_typed_domain() {
        assert_eq!(Domain::opaque(Layout::new::<[u8; 64]>()), Domain::OpaqueLowAlignment);
        assert_eq!(Domain::opaque(Layout::new::<*mut u8>()), Domain::Opaque);
        assert_eq!(Domain::opaque(Layout::new::<usize>()), Domain::Opaque);
        assert_eq!(
            Domain::opaque(Layout::from_size_align(1, 4096).unwrap()),
            Domain::Opaque
        );
    }
}
