/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "derive")]

use liballocator::{Domain, Element, NativeObject, ObjectField, Storage};
use std::cell::{Cell, OnceCell};
use std::ptr::NonNull;

#[test]
fn classification_includes_every_field_and_variant() {
    #[derive(Element)]
    struct Color([u8; 4]);

    #[derive(Element)]
    enum Token<'a> {
        Byte(u8),
        Text { text: &'a str },
    }

    assert_eq!(Color::STORAGE.domain(), Domain::Data);
    assert_eq!(<[Color; 2]>::STORAGE, Storage::Data);
    assert_eq!(Token::STORAGE.domain(), Domain::Records);

    let token = Cell::new(Token::Byte(Color([1, 2, 3, 4]).0[2]));
    assert!(matches!(token.replace(Token::Text { text: "hello" }), Token::Byte(3)));
    assert!(matches!(token.into_inner(), Token::Text { text: "hello" }));
    assert_eq!(<Cell<Token>>::STORAGE, Storage::Records);
    assert_eq!(<OnceCell<&u32>>::STORAGE, Storage::Pointers);
    assert_eq!(<Option<(u8, NonNull<u8>)>>::STORAGE, Storage::Records);
}

#[test]
fn classify_field_types_without_inspecting_pointees() {
    struct Opaque;

    #[derive(Element)]
    struct Handles<T: ?Sized>([Option<NonNull<T>>; 4]);

    assert_eq!(Handles::<Opaque>::STORAGE.domain(), Domain::Pointers);
    assert_eq!(Handles::<[u8]>::STORAGE, Storage::Pointers);

    trait Row {
        type Item: Element;
    }
    impl Row for Opaque {
        type Item = u64;
    }
    #[derive(Element)]
    struct Cells<T: Row>([T::Item; 4]);
    assert_eq!(Cells::<Opaque>::STORAGE, Storage::Data);
}

#[test]
fn native_objects_can_refer_to_opaque_and_recursive_types() {
    struct Opaque;

    #[derive(ObjectField)]
    struct Node<T> {
        next: Option<NonNull<Self>>,
        value: *const T,
    }

    // SAFETY: Each node holds two handles and no inline data.
    unsafe impl<T> NativeObject for Node<T> {}

    fn check_object<T: NativeObject>(_: &T) {}
    let opaque = Opaque;
    let node = Node {
        next: None,
        value: &raw const opaque,
    };
    check_object(&node);
    assert!(node.next.is_none());
    assert_eq!(node.value, &raw const opaque);
    assert_eq!(<*const Node<Opaque>>::STORAGE, Storage::Pointers);
}
