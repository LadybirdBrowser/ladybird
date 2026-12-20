/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "collections")]

use liballocator::{Element, InlineVector, Storage};
use std::cell::Cell;

#[test]
fn short_and_long_slices_are_independent_snapshots() {
    for length in [0, 1, 63, 64, 65, 512] {
        let mut bytes = vec![42u8; length];
        let mut snapshot = InlineVector::<u8, 64>::from(bytes.as_slice());
        bytes.fill(13);
        assert!(snapshot.iter().all(|&b| b == 42));
        snapshot.resize(64, 7);
        let saved = snapshot.clone();
        snapshot.resize(65, 9);
        assert_eq!(&snapshot[..64], &*saved);
        assert_eq!(snapshot[64], 9);
        snapshot.resize(1, 11);
        assert_eq!(snapshot[0], saved[0]);
    }
}

#[test]
fn spilling_moves_non_copy_elements_once() {
    #[derive(Element)]
    struct Item<'a>(&'a Cell<usize>);
    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    fn exercise<const N: usize>() {
        let drops = Cell::new(0);
        let mut items = InlineVector::<_, N>::new();
        for _ in 0..10 {
            items.push(Item(&drops));
        }
        assert_eq!(drops.get(), 0);
        drop(items);
        assert_eq!(drops.get(), 10);
    }

    exercise::<0>();
    exercise::<1>();
    exercise::<10>();
}

#[test]
fn the_owner_accounts_for_both_possible_representations() {
    assert_eq!(InlineVector::<u8, 8>::STORAGE, Storage::Records);
    assert_eq!(InlineVector::<&u8, 8>::STORAGE, Storage::Pointers);
}
