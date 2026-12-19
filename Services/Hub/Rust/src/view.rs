/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::browser::Browser;
use crate::connection::Service;
use crate::replies::Replies;
use crate::rust_panic::abort_on_panic;
use crate::windows::PictureInPictureWindow;
use ak::Span;
use libipc_rust::cpp_connection::RawAttachment;
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

/// cbindgen:ignore
#[repr(C)]
pub struct CppView {
    _private: [u8; 0],
}

/// cbindgen:ignore
#[repr(C)]
pub struct CanonicalTraversable {
    _private: [u8; 0],
}

unsafe extern "C" {
    pub fn hub_initialize_view(view: *mut CppView, traversable: *mut CanonicalTraversable) -> bool;
    pub fn hub_view_accepts_input(view: *const CppView) -> bool;
    pub fn hub_view_has_traversable(view: *const CppView) -> bool;
    pub fn hub_view_needs_beforeunload_check(view: *const CppView) -> bool;
    pub fn hub_view_keep_state_for_discarding(view: *mut CppView, id: *mut u64) -> bool;
    pub fn hub_current_history_step_index(view: *const CppView) -> usize;
    pub fn hub_history_step(view: *const CppView, index: usize, step: *mut i32) -> bool;
    pub fn hub_push_view_state(view: *mut CppView);
}

#[repr(C)]
pub struct NativeView {
    object: *mut CppView,
    destroy: unsafe extern "C" fn(*mut CppView),
    is_tab: bool,
    is_private: bool,
}

impl Drop for NativeView {
    fn drop(&mut self) {
        // SAFETY: The C++ application gives the browser the view and its matching destructor.
        unsafe { (self.destroy)(self.object) };
    }
}

// A command keeps its view alive until it returns, even if a callback removes the view from the browser.
#[derive(Clone)]
pub(crate) struct View(Rc<ViewState>);

struct ViewState {
    replies: Replies,
    native: NativeView,
    closed: Cell<bool>,
    picture_in_picture_window: Cell<Option<NonNull<PictureInPictureWindow>>>,
    last_state: RefCell<Vec<u8>>,
    awaiting_first_frame: Cell<bool>,
    wants_frame_notifications: Cell<bool>,
}

impl View {
    pub(crate) fn new(native: NativeView) -> Self {
        Self(Rc::new(ViewState {
            replies: Replies::default(),
            native,
            closed: Cell::new(false),
            picture_in_picture_window: Cell::new(None),
            last_state: RefCell::default(),
            awaiting_first_frame: Cell::new(false),
            wants_frame_notifications: Cell::new(false),
        }))
    }

    pub(crate) fn set_picture_in_picture_window(&self, window: *mut PictureInPictureWindow) {
        self.0.picture_in_picture_window.set(NonNull::new(window));
    }

    pub(crate) fn picture_in_picture_window(&self) -> Option<NonNull<PictureInPictureWindow>> {
        self.0.picture_in_picture_window.get()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.0.closed.get()
    }

    pub(crate) fn is_tab(&self) -> bool {
        self.0.native.is_tab
    }

    pub(crate) fn is_private(&self) -> bool {
        self.0.native.is_private
    }

    pub(crate) fn replies(&self) -> &Replies {
        &self.0.replies
    }

    pub(crate) fn as_ptr(&self) -> *mut CppView {
        self.0.native.object
    }

    pub(crate) unsafe fn initialize(&self, traversable: *mut CanonicalTraversable) -> bool {
        // SAFETY: The caller registers a fresh view and lends the traversable for this call.
        unsafe { hub_initialize_view(self.as_ptr(), traversable) }
    }

    pub(crate) fn accepts_input(&self) -> bool {
        // SAFETY: This reference keeps the native view alive.
        unsafe { hub_view_accepts_input(self.as_ptr()) }
    }

    pub(crate) fn has_traversable(&self) -> bool {
        // SAFETY: This reference keeps the native view alive.
        unsafe { hub_view_has_traversable(self.as_ptr()) }
    }

    pub(crate) fn needs_beforeunload_check(&self) -> bool {
        // SAFETY: This reference keeps the native view alive.
        unsafe { hub_view_needs_beforeunload_check(self.as_ptr()) }
    }

    pub(crate) fn keep_state_for_discarding(&self) -> Option<u64> {
        let mut id = 0;
        // SAFETY: The view is live and writes an ID on success.
        unsafe { hub_view_keep_state_for_discarding(self.as_ptr(), &raw mut id) }.then_some(id)
    }

    pub(crate) fn history_step_at_delta(&self, delta: i32) -> Option<i32> {
        // SAFETY: The view stays alive while we read its history on the browser thread.
        let current = unsafe { hub_current_history_step_index(self.as_ptr()) };
        let index = current.checked_add_signed(delta as isize)?;
        let mut step = 0;
        // SAFETY: The native history checks the index before writing the step.
        unsafe { hub_history_step(self.as_ptr(), index, &raw mut step) }.then_some(step)
    }

    pub(crate) fn push_state(&self) {
        // SAFETY: The view is kept alive across callbacks from the native view.
        unsafe { hub_push_view_state(self.as_ptr()) };
    }

    pub(crate) fn set_wants_frame_notifications(&self, wants_notifications: bool) {
        self.0.wants_frame_notifications.set(wants_notifications);
    }

    fn did_present_frame(&self) -> bool {
        self.0.awaiting_first_frame.replace(false) || self.0.wants_frame_notifications.get()
    }

    fn state_changed(&self, bytes: &[u8]) -> bool {
        let mut last_state = self.0.last_state.borrow_mut();
        if last_state.as_slice() == bytes {
            return false;
        }
        // A long title or data URL can temporarily add megabytes to a tab's state. Reuse the
        // buffer for similarly sized updates and release the excess when the state shrinks.
        last_state.clear();
        if last_state.capacity() / 2 > bytes.len() {
            last_state.shrink_to(bytes.len());
        }
        last_state.extend_from_slice(bytes);
        true
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_did_close_browsing_context(browser: &Browser, id: u64) {
    abort_on_panic(|| {
        if let Some(view) = browser.owned_view(id) {
            view.0.closed.set(true);
        }
    });
}

// Keep the last backing store visible until the first frame in the new remote layer.
#[unsafe(no_mangle)]
pub extern "C" fn hub_await_first_frame(service: &Service, id: u64, in_remote_layer: bool) {
    abort_on_panic(|| {
        if let Some(view) = service.browser.owned_view(id) {
            view.0.awaiting_first_frame.set(in_remote_layer);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_did_present_frame(service: &Service, id: u64) -> bool {
    abort_on_panic(|| {
        service
            .browser
            .owned_view(id)
            .is_some_and(|view| view.did_present_frame())
    })
}

/// # Safety
///
/// The event includes its header and belongs to the given view. The C++ encoder transfers the attachments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_send_view_state(
    service: &Service,
    id: u64,
    bytes: Span<'_, u8>,
    attachments: Span<'_, RawAttachment>,
) {
    abort_on_panic(|| {
        // SAFETY: The caller released the attachments to this call, including on the unchanged path.
        let attachments = unsafe { RawAttachment::take_all(attachments.as_slice()) };
        let bytes = bytes.as_slice();
        if service
            .browser
            .owned_view(id)
            .is_some_and(|view| view.state_changed(bytes))
        {
            service.post_encoded(bytes, attachments);
        }
    });
}

#[cfg(test)]
impl View {
    pub(crate) fn private_tab_for_testing() -> Self {
        let mut view = Self::for_testing(|| {});
        Rc::get_mut(&mut view.0).unwrap().native.is_private = true;
        view
    }

    pub(crate) fn for_testing<F: FnOnce() + 'static>(on_destroy: F) -> Self {
        unsafe extern "C" fn destroy<F: FnOnce()>(object: *mut CppView) {
            // SAFETY: for_testing stores a box of this exact type for this destructor.
            (unsafe { Box::from_raw(object.cast::<F>()) })();
        }
        Self::new(NativeView {
            object: Box::into_raw(Box::new(on_destroy)).cast(),
            destroy: destroy::<F>,
            is_tab: true,
            is_private: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_change_since_the_last_state_is_sent() {
        let view = View::for_testing(|| {});
        assert!(view.state_changed(b"about:blank"));
        assert!(!view.state_changed(b"about:blank"));
        assert!(view.state_changed(b"elsewhere"));
        assert!(view.state_changed(b"about:blank"));
    }

    #[test]
    fn a_short_view_state_does_not_keep_a_large_allocation_alive() {
        let view = View::for_testing(|| {});
        let large_state = vec![b'x'; 1024 * 1024];
        assert!(view.state_changed(&large_state));
        assert!(view.state_changed(b"about:blank"));
        assert!(view.0.last_state.borrow().capacity() < large_state.len());
        assert!(!view.state_changed(b"about:blank"));
    }

    #[test]
    fn switching_to_a_remote_layer_reports_its_first_frame_even_without_a_subscription() {
        let view = View::for_testing(|| {});
        assert!(!view.did_present_frame());
        view.0.awaiting_first_frame.set(true);
        assert!(view.did_present_frame());
        assert!(!view.did_present_frame());
        view.set_wants_frame_notifications(true);
        view.0.awaiting_first_frame.set(true);
        assert!(view.did_present_frame());
        assert!(view.did_present_frame());
        view.set_wants_frame_notifications(false);
        assert!(!view.did_present_frame());
    }
}
