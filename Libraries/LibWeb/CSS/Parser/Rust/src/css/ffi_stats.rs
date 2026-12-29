/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! C++ releases that the style core defers until a complete style update ends, and, in unit tests, counts of the
//! callbacks the core makes into C++.

use std::cell::RefCell;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static CPP_CALLBACK_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static THREAD_UNSAFE_CPP_CALLBACK_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
thread_local! {
    static COMPLETE_STYLE_UPDATE_STATE: RefCell<CompleteStyleUpdateState> = const { RefCell::new(CompleteStyleUpdateState::new()) };
}

struct CompleteStyleUpdateState {
    depth: u32,
    /// The raw identities of the fly strings to release.
    releases: Vec<usize>,
}

impl CompleteStyleUpdateState {
    const fn new() -> Self {
        Self {
            depth: 0,
            releases: Vec::new(),
        }
    }
}

unsafe extern "C" {
    fn ladybird_utf16_fly_string_unref(raw: usize);
}

pub(crate) fn release_utf16_fly_string(raw: usize) {
    let deferred = COMPLETE_STYLE_UPDATE_STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.depth == 0 {
            return false;
        }
        state.releases.push(raw);
        true
    });
    if deferred {
        return;
    }
    #[cfg(any(test, feature = "test-support"))]
    CPP_CALLBACK_COUNT.set(CPP_CALLBACK_COUNT.get() + 1);
    unsafe { ladybird_utf16_fly_string_unref(raw) };
}

/// Defers the releases made on this thread until as many calls of end_complete_style_update() follow.
pub fn begin_complete_style_update() {
    COMPLETE_STYLE_UPDATE_STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.depth = state
            .depth
            .checked_add(1)
            .expect("complete style update depth overflow");
    });
}

pub fn end_complete_style_update() {
    let releases = COMPLETE_STYLE_UPDATE_STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.depth = state
            .depth
            .checked_sub(1)
            .expect("unbalanced complete style update scope");
        match state.depth {
            0 => std::mem::take(&mut state.releases),
            _ => Vec::new(),
        }
    });
    for raw in releases {
        // SAFETY: The deferred release owns the reference it drops.
        unsafe { ladybird_utf16_fly_string_unref(raw) };
    }
}
