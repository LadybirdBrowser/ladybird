/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;

// Holds a callback that may replace or clear itself while it runs, so callers take a clone out to call.
pub(crate) struct CallbackSlot<Callback> {
    callback: RefCell<Option<Callback>>,
}

impl<Callback: Clone> CallbackSlot<Callback> {
    pub(crate) const fn new() -> Self {
        Self {
            callback: RefCell::new(None),
        }
    }

    pub(crate) fn set(&self, callback: Option<Callback>) {
        *self.callback.borrow_mut() = callback;
    }

    pub(crate) fn replace(&self, callback: Option<Callback>) -> Option<Callback> {
        std::mem::replace(&mut *self.callback.borrow_mut(), callback)
    }

    pub(crate) fn get(&self) -> Option<Callback> {
        self.callback.borrow().clone()
    }

    pub(crate) fn is_set(&self) -> bool {
        self.callback.borrow().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::CallbackSlot;
    use std::cell::Cell;
    use std::rc::Rc;

    type Callback = Rc<dyn Fn()>;

    #[test]
    fn starts_unset() {
        let slot = CallbackSlot::<Callback>::new();
        assert!(!slot.is_set());
        assert!(slot.get().is_none());
    }

    #[test]
    fn a_callback_can_clear_its_slot_while_it_runs() {
        let slot = Rc::new(CallbackSlot::<Callback>::new());
        let call_count = Rc::new(Cell::new(0));
        slot.set(Some(Rc::new({
            let slot = Rc::downgrade(&slot);
            let call_count = call_count.clone();
            move || {
                call_count.set(call_count.get() + 1);
                slot.upgrade().unwrap().set(None);
            }
        })));
        assert!(slot.is_set());

        let callback = slot.get().unwrap();
        callback();
        assert_eq!(call_count.get(), 1);
        assert!(!slot.is_set());
        assert_eq!(Rc::strong_count(&callback), 1);
    }

    #[test]
    fn replace_hands_back_the_previous_callback() {
        let slot = CallbackSlot::<Callback>::new();
        let first: Callback = Rc::new(|| {});
        let second: Callback = Rc::new(|| {});
        assert!(slot.replace(Some(first.clone())).is_none());
        let previous = slot.replace(Some(second.clone())).unwrap();
        assert!(Rc::ptr_eq(&previous, &first));
        assert!(Rc::ptr_eq(&slot.get().unwrap(), &second));
    }
}
