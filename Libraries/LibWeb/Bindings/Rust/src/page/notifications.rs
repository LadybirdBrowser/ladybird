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

use super::state::{PageState, PageStateRef};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::interface::Ref;
use crate::dom::document::CppDocument;
use crate::notifications_api::notification::Notification;

/// What the UI process reports about a notification. Laid out as Page::NotificationReport.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
pub enum NotificationReport {
    Shown,
    FailedToShow,
    Clicked,
    Closed,
}

#[derive(Default, Trace)]
pub(super) struct Notifications {
    list: GcRefCell<HashMap<u64, Ref<Notification>>>,
    next_id: Cell<u64>,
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
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_receive_notification_report(page: PageStateRef, id: u64, report: NotificationReport) {
    let vm = Vm::of_this_thread();
    let Some(notification) = page.notifications.list.borrow().get(&id).copied() else {
        return;
    };
    match report {
        NotificationReport::Shown => Notification::did_show(notification, vm),
        NotificationReport::FailedToShow => Notification::did_fail_to_show(notification, vm),
        NotificationReport::Clicked => Notification::did_click(notification, vm),
        NotificationReport::Closed => Notification::did_close(notification, vm),
    }
}

/// The document, whose script created notifications, is gone: Their objects can't get events any more, and the UI
/// process hears that, so a later click opens the site instead.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_abandon_notifications_of(document: &LentCppCell<cpp_class::Document>) {
    let vm = Vm::of_this_thread();
    let document = CppDocument::from_lent(document);
    let abandoned = MarkedVec::new(vm);
    for notification in PageState::of_document(&document).notifications.list.borrow().values() {
        if notification.is_of_document(&document) {
            abandoned.push(*notification);
        }
    }
    while let Some(notification) = abandoned.pop() {
        notification.abandon(vm);
    }
}
