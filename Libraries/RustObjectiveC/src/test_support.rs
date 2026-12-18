/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the tests share: the classes of Foundation.

use crate::runtime::{Class, Id, send};
use crate::sel;
use std::ffi::{CStr, c_void};

// The runtime has the classes of Foundation only once Foundation is loaded.
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    static NSFoundationVersionNumber: f64;
}

pub fn foundation_class(name: &CStr) -> Class {
    // SAFETY: The constant is a double that Foundation exports, which links it.
    assert!(unsafe { NSFoundationVersionNumber } > 0.0);
    Class::named(name).expect("a class of Foundation")
}

/// A new NSString of the text.
pub fn string(text: &CStr) -> Id {
    // SAFETY: `-initWithUTF8String:` takes a C string, and answers a string that the caller owns.
    unsafe {
        let allocated: *mut c_void = send(foundation_class(c"NSString").as_ptr(), sel!("alloc"), ());
        Id::adopt(send(allocated, sel!("initWithUTF8String:"), (text.as_ptr(),))).expect("a string")
    }
}
