/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SpeechRecognition, https://wicg.github.io/speech-api/#speechrecognition

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{RecordedCell, Trace};

use super::speech_grammar_list::SpeechGrammarList;
use super::speech_recognition_error_event::{
    SpeechRecognitionErrorCode, SpeechRecognitionErrorEvent, SpeechRecognitionErrorEventInit,
};
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::Event;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Starting,
    Stopping,
}

#[derive(Trace)]
pub(crate) struct SpeechRecognition {
    event_target: CppEventTarget,
    #[gc(untraced)]
    state: Cell<State>,
    grammars: RecordedCell<Ref<SpeechGrammarList>>,
    #[gc(untraced)]
    lang: RefCell<Utf16String>,
    continuous: Cell<bool>,
    interim_results: Cell<bool>,
    max_alternatives: Cell<u32>,
}

impl Wrappable for SpeechRecognition {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for SpeechRecognition {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the bindings call every method of an implementation for its WebIDL result, whether or not it can fail"
)]
impl SpeechRecognition {
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        let grammars = allocate(cx.vm(), SpeechGrammarList::new);
        let recognition = allocate(cx.vm(), |_| Self {
            event_target: CppEventTarget::new(),
            state: Cell::new(State::Idle),
            grammars: RecordedCell::new(grammars),
            lang: RefCell::new(Utf16String::default()),
            continuous: Cell::new(false),
            interim_results: Cell::new(false),
            max_alternatives: Cell::new(1),
        });
        recognition.event_target.set_owner(recognition);
        Ok(recognition)
    }

    // https://wicg.github.io/speech-api/#dom-speechrecognition-grammars
    pub(crate) fn grammars(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SpeechGrammarList>> {
        Ok(self.grammars.get())
    }

    pub(crate) fn set_grammars(
        &self,
        _: &BrandedCallContext<'_>,
        grammars: Ref<SpeechGrammarList>,
    ) -> WebIdlResult<()> {
        self.grammars.set(grammars);
        Ok(())
    }

    // https://wicg.github.io/speech-api/#dom-speechrecognition-lang
    pub(crate) fn lang(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.lang.borrow().clone())
    }

    pub(crate) fn set_lang(&self, _: &BrandedCallContext<'_>, lang: Utf16String) -> WebIdlResult<()> {
        *self.lang.borrow_mut() = lang;
        Ok(())
    }

    // https://wicg.github.io/speech-api/#dom-speechrecognition-continuous
    pub(crate) fn continuous(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.continuous.get())
    }

    pub(crate) fn set_continuous(&self, _: &BrandedCallContext<'_>, continuous: bool) -> WebIdlResult<()> {
        self.continuous.set(continuous);
        Ok(())
    }

    // https://wicg.github.io/speech-api/#dom-speechrecognition-interimresults
    pub(crate) fn interim_results(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.interim_results.get())
    }

    pub(crate) fn set_interim_results(&self, _: &BrandedCallContext<'_>, interim_results: bool) -> WebIdlResult<()> {
        self.interim_results.set(interim_results);
        Ok(())
    }

    // https://wicg.github.io/speech-api/#dom-speechrecognition-maxalternatives
    pub(crate) fn max_alternatives(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.max_alternatives.get())
    }

    pub(crate) fn set_max_alternatives(&self, _: &BrandedCallContext<'_>, max_alternatives: u32) -> WebIdlResult<()> {
        self.max_alternatives.set(max_alternatives);
        Ok(())
    }

    // https://webaudio.github.io/web-speech-api/#start-session-algorithm
    pub(crate) fn start(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. If the current settings object's relevant global object's associated Document is NOT fully active,
        //    throw an InvalidStateError and abort these steps.
        let realm = cx.realm();
        let window =
            window_from_global_object(realm.global_object()).expect("SpeechRecognition is exposed only on Window");
        if !window.associated_document().is_fully_active() {
            return Err(dom_exception("InvalidStateError", "Document is not fully active"));
        }

        // 2. If [[started]] is true and no error event or end event has fired on it, throw an InvalidStateError
        //    and abort these steps.
        if this.state.get() != State::Idle {
            return Err(dom_exception(
                "InvalidStateError",
                "Speech recognition is already active",
            ));
        }

        // 5. Set [[started]] to true.
        this.state.set(State::Starting);

        // AD-HOC: Step 6 requests microphone permission. Without a recognition service, always deny speech input.
        // 6.1. Queue a task to fire an event named error at this using SpeechRecognitionErrorEvent with its error
        //      attribute initialized to not-allowed and its message attribute set to an implementation-defined string
        //      detailing the reason.
        queue_a_global_task(
            cx.vm(),
            realm.global_object(),
            TaskSource::Permissions,
            (*this, realm),
            |vm, (this, realm)| {
                if this.state.replace(State::Idle) == State::Starting {
                    let error = SpeechRecognitionErrorEvent::create(
                        vm,
                        realm,
                        &Utf16String::from_utf8("error"),
                        SpeechRecognitionErrorEventInit {
                            parent: Default::default(),
                            error: SpeechRecognitionErrorCode::NotAllowed,
                            message: Utf16String::from_utf8("Speech recognition is unavailable"),
                        },
                    );
                    this.event_target.dispatch_event(error);
                }

                let end = Event::create(realm, "end", false, false, false);
                this.event_target.dispatch_event(end);
            },
        );
        Ok(())
    }

    // https://webaudio.github.io/web-speech-api/#dom-speechrecognition-stop
    pub(crate) fn stop(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        if self.state.get() == State::Starting {
            self.state.set(State::Stopping);
        }
        Ok(())
    }

    // https://webaudio.github.io/web-speech-api/#dom-speechrecognition-abort
    pub(crate) fn abort(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        self.stop(cx)
    }
}
