/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "collections")]

use liballocator::{BoxedSlice, Element, Storage, Vector};
use std::cell::Cell;

#[test]
fn classification_follows_the_contents_and_the_handle_separately() {
    assert_eq!(<Vector<u8>>::STORAGE, Storage::Pointers);
    assert_eq!(<BoxedSlice<usize>>::STORAGE, Storage::Pointers);
    assert_eq!(size_of::<Vector<u8>>(), size_of::<Vec<u8>>());
    assert_eq!(size_of::<BoxedSlice<u8>>(), size_of::<Box<[u8]>>());
}

#[test]
fn append_directly_to_reserved_storage() {
    let mut values = Vector::from([1u16, 2]);
    values.reserve(2);
    let len = values.len();
    // SAFETY: There are two spare slots and we initialize both before extending the length.
    unsafe {
        values.as_mut_ptr().add(len).write(3);
        values.as_mut_ptr().add(len + 1).write(4);
        values.set_len(len + 2);
    }
    assert_eq!(values.as_slice(), &[1, 2, 3, 4]);
}

#[test]
fn failed_reserve_leaves_the_allocation_untouched() {
    let mut values = Vector::from([1u32, 2, 3]);
    let saved = values.as_ptr();
    assert!(values.try_reserve(usize::MAX).is_err());
    assert!(values.try_reserve_exact(usize::MAX / 2).is_err());
    assert_eq!(values.as_ptr(), saved);
    assert_eq!(&*values, &[1, 2, 3]);
}

#[test]
fn consuming_iterators_drop_each_element_once() {
    #[derive(Element)]
    struct Item<'a>(&'a Cell<usize>);

    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    let drops = Cell::new(0);
    let mut values = Vector::new();
    for _ in 0..100 {
        values.push(Item(&drops));
    }
    let mut iter = values.into_boxed_slice().into_iter();
    drop(iter.next());
    drop(iter.next_back());
    assert_eq!(iter.len(), 98);
    assert_eq!(drops.get(), 2);
    drop(iter);
    assert_eq!(drops.get(), 100);
}

#[test]
fn zero_sized_elements_need_no_allocation() {
    #[repr(align(512))]
    #[derive(Element)]
    struct Empty;
    let values: BoxedSlice<_> = (0..100).map(|_| Empty).collect();
    assert!(values.as_ptr().is_aligned());
    assert_eq!(values.into_vec().len(), 100);
}

#[test]
fn over_aligned_storage_survives_growth_and_transfer() {
    #[repr(align(256))]
    #[derive(Clone, Element)]
    struct Row(u32);

    let mut values = Vector::new();
    for i in 0..256 {
        values.push(Row(i));
        assert!(values.as_ptr().is_aligned());
    }
    values.truncate(19);
    values.shrink_to_fit();
    let slice = values.into_boxed_slice();
    let p = slice.as_ptr();
    let mut values = slice.into_vec();
    assert_eq!(values.as_ptr(), p);
    values.resize(100, Row(7));
    assert_eq!(values[18].0, 18);
    assert_eq!(values[19].0, 7);
    assert!(values.as_ptr().is_aligned());
}

#[cfg(ladybird_native_heap)]
#[test]
fn domain_is_preserved_through_moves_growth_and_mutation() {
    use liballocator::{Domain, process::reserved_domain};

    #[derive(Clone, Element)]
    enum Value {
        Byte(u8),
        Bytes(Vector<u8>),
    }

    let mut values = Vector::from([Value::Byte(4)]);
    assert!(matches!(values[0], Value::Byte(4)));
    assert_eq!(reserved_domain(values.as_ptr().cast()), Some(Domain::Records));
    values[0] = Value::Bytes(Vector::from([1, 2, 3]));
    values.reserve(1024);
    let copy = values.clone().into_boxed_slice();
    assert_eq!(reserved_domain(values.as_ptr().cast()), Some(Domain::Records));
    assert_eq!(reserved_domain(copy.as_ptr().cast()), Some(Domain::Records));
    let Value::Bytes(bytes) = &copy[0] else { panic!() };
    assert_eq!(reserved_domain(bytes.as_ptr()), Some(Domain::Data));

    let handles = Vector::from([copy]);
    assert_eq!(reserved_domain(handles.as_ptr().cast()), Some(Domain::Pointers));
    std::thread::spawn(move || {
        assert_eq!(reserved_domain(handles[0].as_ptr().cast()), Some(Domain::Records));
    })
    .join()
    .unwrap();
}

#[test]
fn insert_sequences_with_unknown_lengths() {
    let mut values = Vector::from([1u16, 5]);
    values.insert_many(1, (2..=4).filter(|_| true));
    values.insert_many(0, [0]);
    values.insert_many(2, []);
    values.insert_many(values.len(), [6, 7]);
    assert_eq!(values.as_slice(), &[0, 1, 2, 3, 4, 5, 6, 7]);
}
