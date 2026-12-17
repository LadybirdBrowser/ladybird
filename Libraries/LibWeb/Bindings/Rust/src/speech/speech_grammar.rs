/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SpeechGrammar, https://wicg.github.io/speech-api/#speechgrammar

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;

#[derive(Trace)]
pub(crate) struct SpeechGrammar {
    #[gc(untraced)]
    src: RefCell<Utf16String>,
    weight: Cell<f32>,
}

impl Wrappable for SpeechGrammar {}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the bindings call every method of an implementation for its WebIDL result, whether or not it can fail"
)]
impl SpeechGrammar {
    pub(super) fn new(src: Utf16String, weight: f32) -> Self {
        Self {
            src: RefCell::new(src),
            weight: Cell::new(weight),
        }
    }

    pub(crate) fn construct(_: &BrandedCallContext<'_>) -> WebIdlResult<Self> {
        Ok(Self::new(Utf16String::default(), 1.0))
    }

    // https://wicg.github.io/speech-api/#dom-speechgrammar-src
    pub(crate) fn src(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.src.borrow().clone())
    }

    pub(crate) fn set_src(&self, _: &BrandedCallContext<'_>, src: Utf16String) -> WebIdlResult<()> {
        *self.src.borrow_mut() = src;
        Ok(())
    }

    // https://wicg.github.io/speech-api/#dom-speechgrammar-weight
    pub(crate) fn weight(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        Ok(self.weight.get())
    }

    pub(crate) fn set_weight(&self, _: &BrandedCallContext<'_>, weight: f32) -> WebIdlResult<()> {
        self.weight.set(weight);
        Ok(())
    }
}
