/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Releases of fly strings that the style core defers until a complete style update ends.

use std::cell::RefCell;

use ak::Utf16FlyString;

thread_local! {
    static COMPLETE_STYLE_UPDATE_STATE: RefCell<CompleteStyleUpdateState> = const { RefCell::new(CompleteStyleUpdateState::new()) };
}

struct CompleteStyleUpdateState {
    depth: u32,
    releases: Vec<Utf16FlyString>,
}

impl CompleteStyleUpdateState {
    const fn new() -> Self {
        Self {
            depth: 0,
            releases: Vec::new(),
        }
    }
}

/// Releases the reference to a fly string that the caller owns, when the complete style update of the thread ends if
/// there is one.
///
/// # Safety
///
/// `raw` must be a live fly string, and the caller must give up a reference to it.
pub(crate) unsafe fn release_utf16_fly_string(raw: usize) {
    // SAFETY: The caller gives up its reference.
    let string = unsafe { Utf16FlyString::from_raw_owned(raw) };
    COMPLETE_STYLE_UPDATE_STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.depth > 0 {
            state.releases.push(string);
        }
    });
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
    // NB: The strings are released once the state is no longer borrowed.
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
    drop(releases);
}
