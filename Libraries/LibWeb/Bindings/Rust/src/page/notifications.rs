/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The part of the list of notifications, https://notifications.spec.whatwg.org/#list-of-notifications, that the
//! documents of a page have asked the UI process to show, by the ID that names each one across the bridge.

use core::cell::Cell;
use std::collections::HashMap;

use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};
use libsnapshot_rust::field::AtRest;

use super::state::PageState;
use crate::bindings::interface::Ref;
use crate::dom::document::CppDocument;
use crate::notifications_api::notification::Notification;

#[derive(Default, Trace)]
pub(super) struct Notifications {
    list: GcRefCell<HashMap<u64, Ref<Notification>>>,
    next_id: Cell<u64>,
}

impl AtRest for Notifications {
    fn is_at_rest(&self) -> bool {
        self.list.borrow().is_empty()
    }
}

impl PageState {
    /// Adds the notification to the list, which keeps it alive, and answers its ID.
    pub(crate) fn register_notification(&self, vm: &Vm, notification: Ref<Notification>) -> u64 {
        let id = self.notifications.next_id.replace(self.notifications.next_id.get() + 1);
        self.notifications.list.borrow_mut(vm).insert(id, notification);
        id
    }

    pub(crate) fn unregister_notification(&self, vm: &Vm, id: u64) {
        self.notifications.list.borrow_mut(vm).remove(&id);
    }

    pub(super) fn notification_with_id(&self, id: u64) -> Option<Ref<Notification>> {
        self.notifications.list.borrow().get(&id).copied()
    }

    /// The UI process has shown the notification, or could not.
    pub(crate) fn did_handle_request_to_show_notification(&self, id: u64, shown: bool) {
        let vm = Vm::of_this_thread();
        let Some(notification) = self.notification_with_id(id) else {
            return;
        };
        if shown {
            Notification::did_show(notification, vm);
        } else {
            Notification::did_fail_to_show(notification, vm);
        }
    }
}

/// The document, whose script created notifications, is gone: Their objects can't get events any more, and the UI
/// process hears that, so a later click opens the site instead.
pub(crate) fn abandon_notifications_of(vm: &Vm, document: &CppDocument) {
    let abandoned = MarkedVec::new(vm);
    for notification in PageState::of_document(document).notifications.list.borrow().values() {
        if notification.is_of_document(document) {
            abandoned.push(*notification);
        }
    }
    while let Some(notification) = abandoned.pop() {
        notification.abandon(vm);
    }
}
