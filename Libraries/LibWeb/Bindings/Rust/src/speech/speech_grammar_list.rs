/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SpeechGrammarList, https://wicg.github.io/speech-api/#speechgrammarlist

use ak::Utf16String;
use libjs_rust::api::{DeferGc, GcRefCell, Trace};
use liburl_rust::url::utf8_percent_encode_utf16_with_component_set;

use super::speech_grammar::SpeechGrammar;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

#[derive(Trace)]
pub(crate) struct SpeechGrammarList {
    grammars: GcRefCell<Vec<Ref<SpeechGrammar>>>,
}

impl Wrappable for SpeechGrammarList {}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the bindings call every method of an implementation for its WebIDL result, whether or not it can fail"
)]
impl SpeechGrammarList {
    pub(crate) fn new(_: &DeferGc<'_>) -> Self {
        Self {
            grammars: GcRefCell::new(Vec::new()),
        }
    }

    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        Ok(allocate(cx.vm(), Self::new))
    }

    // https://wicg.github.io/speech-api/#dom-speechgrammarlist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.grammars.borrow().len()).expect("a list has fewer than 2^32 grammars"))
    }

    // https://wicg.github.io/speech-api/#dom-speechgrammarlist-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Ref<SpeechGrammar>>> {
        Ok(self.grammars.borrow().get(index as usize).copied())
    }

    // https://webaudio.github.io/web-speech-api/#dom-speechgrammarlist-addfromstring
    pub(crate) fn add_from_string(
        &self,
        cx: &BrandedCallContext<'_>,
        string: Utf16String,
        weight: f32,
    ) -> WebIdlResult<()> {
        let encoded = utf8_percent_encode_utf16_with_component_set(&string.to_utf16());
        let src = Utf16String::from_utf8(&format!("data:application/xml,{encoded}"));
        let grammar = allocate(cx.vm(), |_| SpeechGrammar::new(src, weight));
        self.grammars.borrow_mut(cx.vm()).push(grammar);
        Ok(())
    }
}
