/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! One-shot answers from the UI. A reply is identified by its recipient, the request ID, and the IPC
//! message that can answer it. Late, duplicate and mismatched answers must leave other requests alone.

use crate::browser::IdAllocator;
use crate::connection::Service;
use crate::ipc_types::{hub_client::messages as events, hub_server, hub_server::messages::ViewAnswerPermissionRequest};
use crate::rust_panic::abort_on_panic;
use libipc_rust::EndpointMessage;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;

#[repr(C)]
pub struct Callback {
    object: *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
}

impl Callback {
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.object
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        // SAFETY: The generated registration function supplies the destructor of the function it transfers.
        unsafe { (self.destroy)(self.object) };
    }
}

struct Pending {
    message_id: i32,
    callback: Callback,
    translation_session: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Replies {
    ids: IdAllocator,
    pending: RefCell<HashMap<u64, Pending>>,
    security_key_prompt: Cell<Option<u64>>,
}

impl Replies {
    fn register(&self, message_id: i32, callback: Callback, translation_session: Option<u64>) -> u64 {
        let id = self.ids.next();
        self.pending.borrow_mut().insert(
            id,
            Pending {
                message_id,
                callback,
                translation_session,
            },
        );
        id
    }

    pub(crate) fn take<M: EndpointMessage<Endpoint = hub_server::Endpoint>>(&self, id: u64) -> Option<Callback> {
        let mut pending = self.pending.borrow_mut();
        if pending.get(&id)?.message_id != M::MESSAGE_ID {
            return None;
        }
        if self.security_key_prompt.get() == Some(id) {
            self.security_key_prompt.set(None);
        }
        Some(pending.remove(&id)?.callback)
    }

    fn set_security_key_prompt(&self, id: Option<u64>) {
        // The UI answers only on user cancellation. Superseding or dismissing a prompt gives no answer.
        if let Some(previous) = self.security_key_prompt.replace(id) {
            let removed = self.pending.borrow_mut().remove(&previous);
            drop(removed);
        }
    }

    fn cancel_permission_prompts(&self) {
        // The next document can ask the same question. A late answer must not settle its prompt.
        self.cancel_matching(|reply| reply.message_id == ViewAnswerPermissionRequest::MESSAGE_ID);
    }

    fn close_translation_session(&self, session: u64) {
        self.cancel_matching(|reply| reply.translation_session == Some(session));
    }

    fn cancel_matching(&self, matches: impl Fn(&Pending) -> bool) {
        // Releasing a callback may itself call back into the browser.
        let removed: Vec<_> = self
            .pending
            .borrow_mut()
            .extract_if(|_, reply| matches(reply))
            .collect();
        drop(removed);
    }
}

/// # Safety
///
/// The generated binding must supply the IPC ID corresponding to this callback's signature.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_expect_reply(service: &Service, message_id: i32, callback: Callback) -> u64 {
    abort_on_panic(|| service.replies.register(message_id, callback, None))
}

/// # Safety
///
/// The generated binding must supply the translation result callback and its message ID.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_expect_translation(
    service: &Service,
    message_id: i32,
    session: u64,
    callback: Callback,
) -> u64 {
    abort_on_panic(|| service.replies.register(message_id, callback, Some(session)))
}

/// # Safety
///
/// The generated binding must supply the IPC ID corresponding to this view callback's signature.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_expect_answer(service: &Service, id: u64, message_id: i32, callback: Callback) -> u64 {
    abort_on_panic(|| {
        let view = service
            .browser
            .owned_view(id)
            .expect("A view asking the UI must be registered");
        view.replies().register(message_id, callback, None)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_discard_permission_answers(service: &Service, view_id: u64) {
    abort_on_panic(|| {
        if let Some(view) = service.browser.owned_view(view_id) {
            view.replies().cancel_permission_prompts();
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_set_security_key_prompt(service: &Service, id: u64, answer_id: u64) {
    abort_on_panic(|| {
        if let Some(view) = service.browser.owned_view(id) {
            view.replies().set_security_key_prompt(Some(answer_id));
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_dismiss_passkey_prompt(service: &Service, view_id: u64) {
    abort_on_panic(|| {
        if let Some(view) = service.browser.owned_view(view_id) {
            view.replies().set_security_key_prompt(None);
        }
        service.post(events::ViewDismissPasskeyPrompt { view_id });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_close_translation_session(service: &Service, session_id: u64) {
    abort_on_panic(|| {
        service.replies.close_translation_session(session_id);
        service.post(events::TranslatorCloseSession { session_id });
    });
}

#[cfg(test)]
pub(crate) fn counting_callback(destroyed: &std::rc::Rc<Cell<u64>>) -> Callback {
    unsafe extern "C" fn destroy(context: *mut c_void) {
        // SAFETY: Each callback stores its own reference to the counter.
        let destroyed = unsafe { std::rc::Rc::from_raw(context.cast::<Cell<u64>>()) };
        destroyed.set(destroyed.get() + 1);
    }
    Callback {
        object: std::rc::Rc::into_raw(destroyed.clone()).cast_mut().cast(),
        destroy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc_types::hub_server::messages::{TranslatorTranslationFinished, ViewAnswer, ViewAnswerPin};
    use std::rc::Rc;

    #[test]
    fn replies_must_match_the_view_and_the_question_and_can_only_be_taken_once() {
        let first = Replies::default();
        let second = Replies::default();
        let destroyed = Rc::new(Cell::new(0));
        let id = first.register(ViewAnswer::MESSAGE_ID, counting_callback(&destroyed), None);
        assert!(second.take::<ViewAnswer>(id).is_none());
        assert!(first.take::<ViewAnswerPin>(id).is_none());
        let reply = first.take::<ViewAnswer>(id).unwrap();
        assert!(first.take::<ViewAnswer>(id).is_none());
        assert_eq!(destroyed.get(), 0);
        drop(reply);
        assert_eq!(destroyed.get(), 1);
    }

    #[test]
    fn cancelling_permission_prompts_discards_only_the_old_documents_answers() {
        let replies = Replies::default();
        let destroyed = Rc::new(Cell::new(0));
        let ask = || {
            replies.register(
                ViewAnswerPermissionRequest::MESSAGE_ID,
                counting_callback(&destroyed),
                None,
            )
        };
        let first = ask();
        let other = replies.register(ViewAnswer::MESSAGE_ID, counting_callback(&destroyed), None);
        let second = ask();
        replies.cancel_permission_prompts();
        assert_eq!(destroyed.get(), 2);

        let next = ask();
        assert!(replies.take::<ViewAnswerPermissionRequest>(first).is_none());
        assert!(replies.take::<ViewAnswerPermissionRequest>(second).is_none());
        assert!(replies.take::<ViewAnswerPermissionRequest>(next).is_some());
        assert!(replies.take::<ViewAnswer>(other).is_some());
    }

    #[test]
    fn replaced_and_dismissed_prompts_cannot_cancel_another_prompt() {
        let replies = Replies::default();
        let destroyed = Rc::new(Cell::new(0));
        let ask = || replies.register(ViewAnswer::MESSAGE_ID, counting_callback(&destroyed), None);
        let unrelated = ask();
        let first = ask();
        replies.set_security_key_prompt(Some(first));
        let second = ask();
        replies.set_security_key_prompt(Some(second));
        assert!(replies.take::<ViewAnswer>(first).is_none());
        replies.set_security_key_prompt(None);
        assert!(replies.take::<ViewAnswer>(second).is_none());
        assert_eq!(destroyed.get(), 2);
        assert!(replies.take::<ViewAnswer>(unrelated).is_some());
        assert_eq!(destroyed.get(), 3);
    }

    #[test]
    fn closing_a_view_releases_its_pending_callbacks_without_an_answer() {
        let destroyed = Rc::new(Cell::new(0));
        let view = crate::view::View::for_testing({
            let destroyed = destroyed.clone();
            move || assert_eq!(destroyed.get(), 2)
        });
        view.replies()
            .register(ViewAnswerPin::MESSAGE_ID, counting_callback(&destroyed), None);
        view.replies()
            .register(ViewAnswer::MESSAGE_ID, counting_callback(&destroyed), None);
        drop(view);
        assert_eq!(destroyed.get(), 2);
    }

    #[test]
    fn closing_a_translation_session_releases_only_that_sessions_requests() {
        let replies = Replies::default();
        let destroyed = Rc::new(Cell::new(0));
        let translate = |session| {
            replies.register(
                TranslatorTranslationFinished::MESSAGE_ID,
                counting_callback(&destroyed),
                Some(session),
            )
        };
        let first = translate(1);
        let second = translate(2);
        let third = translate(1);
        replies.close_translation_session(1);
        assert_eq!(destroyed.get(), 2);
        assert!(replies.take::<TranslatorTranslationFinished>(first).is_none());
        assert!(replies.take::<TranslatorTranslationFinished>(third).is_none());
        assert!(replies.take::<TranslatorTranslationFinished>(second).is_some());
        assert_eq!(destroyed.get(), 3);
    }
}
