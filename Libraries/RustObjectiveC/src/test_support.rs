/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the tests share: the classes of Foundation, and counts of the values that closures and payloads drop.

use crate::runtime::{Class, Id, send};
use crate::sel;
use std::ffi::{CStr, c_void};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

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

/// A new NSNumber of the integer.
pub fn number(value: isize) -> Id {
    // SAFETY: `-initWithInteger:` takes an NSInteger, and answers a number that the caller owns.
    unsafe {
        let allocated: *mut c_void = send(foundation_class(c"NSNumber").as_ptr(), sel!("alloc"), ());
        Id::adopt(send(allocated, sel!("initWithInteger:"), (value,))).expect("a number")
    }
}

/// Counts the tokens that were dropped, on whichever thread they were dropped.
#[derive(Default)]
pub struct DropCount(Arc<(Mutex<usize>, Condvar)>);

/// A value whose drop a [`DropCount`] counts.
pub struct DropToken(Arc<(Mutex<usize>, Condvar)>);

impl DropCount {
    pub fn token(&self) -> DropToken {
        DropToken(self.0.clone())
    }

    pub fn count(&self) -> usize {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the count reaches the number before the timeout.
    pub fn wait_for_count(&self, count: usize, timeout: Duration) -> bool {
        let (dropped, condition) = &*self.0;
        let dropped = dropped.lock().unwrap_or_else(PoisonError::into_inner);
        let (dropped, _) = condition
            .wait_timeout_while(dropped, timeout, |dropped| *dropped < count)
            .unwrap_or_else(PoisonError::into_inner);
        *dropped == count
    }
}

impl Drop for DropToken {
    fn drop(&mut self) {
        let (dropped, condition) = &*self.0;
        *dropped.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        condition.notify_all();
    }
}
