/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "collections")]

use liballocator::{BoxedSlice, BoxedValue, Element, NativeBox, NativeObject, ObjectField, Storage, Vector};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(ObjectField)]
struct Node {
    drops: Arc<AtomicUsize>,
    text: BoxedSlice<u8>,
}

// SAFETY: Each node contains only handles to separate allocations.
unsafe impl NativeObject for Node {}

impl Drop for Node {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn raw_transfer_preserves_ownership_across_threads() {
    let drops = Arc::new(AtomicUsize::new(0));
    let native = NativeBox::new(Node {
        drops: drops.clone(),
        text: BoxedSlice::from([42; size_of::<Node>()]),
    });
    let p = NativeBox::into_raw(native);
    // SAFETY: No one else has taken ownership or modified p.
    let handles = Vector::from([unsafe { NativeBox::from_raw(p) }]);
    assert_eq!(NativeBox::<Node>::STORAGE, Storage::Pointers);
    std::thread::spawn(move || {
        let node = NativeBox::into_inner(handles.into_iter().next().unwrap());
        assert_eq!(node.text[0], 42);
    })
    .join()
    .unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn value_owners_keep_only_a_handle_inline() {
    let mut value = BoxedValue::new([1u8; 64]);
    let copy = value.clone();
    value[0] = 2;
    assert_ne!(value, copy);
    assert_eq!(BoxedValue::into_inner(copy)[0], 1);
    assert_eq!(BoxedValue::<[u8; 64]>::STORAGE, Storage::Pointers);
    assert_eq!(size_of::<BoxedValue<[u8; 64]>>(), size_of::<usize>());
}

#[test]
fn native_objects_can_refer_to_other_instances_of_the_same_type() {
    #[derive(ObjectField)]
    struct Request<T: Element> {
        next: Option<NativeBox<Self>>,
        items: Vector<T>,
    }

    // SAFETY: Each request owns only handles. Its elements live in a separate typed buffer.
    unsafe impl<T: Element> NativeObject for Request<T> {}

    let first = NativeBox::new(Request {
        next: None,
        items: Vector::from([1_u16, 2]),
    });
    let second = NativeBox::new(Request {
        next: Some(first),
        items: Vector::from([3_u16, 4]),
    });
    let first = second.next.as_deref().unwrap();
    assert_eq!(&*first.items, &[1, 2]);
    assert_eq!(&*second.items, &[3, 4]);
}

#[cfg(ladybird_native_heap)]
#[test]
fn equal_size_objects_pointers_and_bytes_have_disjoint_reservations() {
    use liballocator::{Domain, process};

    let node = NativeBox::new(Node {
        drops: Arc::new(AtomicUsize::new(0)),
        text: BoxedSlice::from([1; size_of::<Node>()]),
    });
    let address = (&raw const *node).cast::<u8>();
    let entries = Vector::from([node]);
    assert_eq!(process::reserved_domain(address), Some(Domain::Object));
    assert_eq!(
        process::reserved_domain(entries.as_ptr().cast()),
        Some(Domain::Pointers)
    );
    assert_eq!(process::reserved_domain(entries[0].text.as_ptr()), Some(Domain::Data));

    drop(entries);
    process::collect();
    let buffer = BoxedValue::new([0u8; size_of::<Node>()]);
    let handles = BoxedValue::new([&1u32; size_of::<Node>() / size_of::<usize>()]);
    assert_eq!(process::reserved_domain(address), Some(Domain::Object));
    assert_eq!(process::reserved_domain(buffer.as_ptr()), Some(Domain::Data));
    assert_eq!(
        process::reserved_domain(handles.as_ptr().cast()),
        Some(Domain::Pointers)
    );
}
