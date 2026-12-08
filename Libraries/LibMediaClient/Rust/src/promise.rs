/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2021, Kyle Pereira <hey@xylepereira.me>
 * Copyright (c) 2022, kleines Filmröllchen <filmroellchen@serenityos.org>
 * Copyright (c) 2021-2023, Ali Mohammad Pur <mpfard@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

type ResolutionHandler<T> = Box<dyn FnMut(&mut T)>;
type RejectionHandler<E> = Box<dyn FnMut(&mut E)>;

struct PromiseState<T, E> {
    result_or_rejection: Option<Result<T, E>>,
    on_resolution: Option<ResolutionHandler<T>>,
    on_rejection: Option<RejectionHandler<E>>,
}

// A value or an error that is settled later, on the thread of the promise, as Core::Promise is. A handler is called
// with a copy of what the promise holds, so that it may look at the promise again.
pub struct Promise<T, E> {
    state: RefCell<PromiseState<T, E>>,
}

impl<T: Clone + 'static, E: Clone + 'static> Promise<T, E> {
    pub fn construct() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(PromiseState {
                result_or_rejection: None,
                on_resolution: None,
                on_rejection: None,
            }),
        })
    }

    pub fn resolved(result: T) -> Rc<Self> {
        let promise = Self::construct();
        promise.resolve(result);
        promise
    }

    pub fn rejected(error: E) -> Rc<Self> {
        let promise = Self::construct();
        promise.reject(error);
        promise
    }

    pub fn resolve(self: &Rc<Self>, result: T) {
        let protector = Rc::clone(self);
        let mut result_for_handler = result.clone();
        protector.state.borrow_mut().result_or_rejection = Some(Ok(result));
        protector.call_resolution_handler(&mut result_for_handler);
    }

    pub fn reject(self: &Rc<Self>, error: E) {
        let protector = Rc::clone(self);
        let mut error_for_handler = error.clone();
        protector.state.borrow_mut().result_or_rejection = Some(Err(error));
        protector.call_rejection_handler(&mut error_for_handler);
    }

    pub fn is_rejected(&self) -> bool {
        matches!(self.state.borrow().result_or_rejection, Some(Err(_)))
    }

    pub fn is_resolved(&self) -> bool {
        matches!(self.state.borrow().result_or_rejection, Some(Ok(_)))
    }

    pub fn when_resolved(self: &Rc<Self>, handler: impl FnMut(&mut T) + 'static) -> Rc<Self> {
        self.state.borrow_mut().on_resolution = Some(Box::new(handler));
        let result = match &self.state.borrow().result_or_rejection {
            Some(Ok(result)) => Some(result.clone()),
            _ => None,
        };
        if let Some(mut result) = result {
            self.call_resolution_handler(&mut result);
        }
        Rc::clone(self)
    }

    pub fn when_rejected(self: &Rc<Self>, handler: impl FnMut(&mut E) + 'static) -> Rc<Self> {
        self.state.borrow_mut().on_rejection = Some(Box::new(handler));
        let error = match &self.state.borrow().result_or_rejection {
            Some(Err(error)) => Some(error.clone()),
            _ => None,
        };
        if let Some(mut error) = error {
            self.call_rejection_handler(&mut error);
        }
        Rc::clone(self)
    }

    // Converts a Promise<A> to a Promise<B> using a function func: A -> B
    pub fn map<U: Clone + 'static>(self: &Rc<Self>, func: impl Fn(&mut T) -> U + 'static) -> Rc<Promise<U, E>> {
        let new_promise = Promise::<U, E>::construct();
        let func = Rc::new(func);

        let result_or_rejection = self.state.borrow().result_or_rejection.clone();
        match result_or_rejection {
            Some(Ok(mut result)) => new_promise.resolve(func(&mut result)),
            Some(Err(error)) => new_promise.reject(error),
            None => {}
        }

        let resolved_promise = Rc::clone(&new_promise);
        self.state.borrow_mut().on_resolution = Some(Box::new(move |result| {
            resolved_promise.resolve(func(result));
        }));
        let rejected_promise = Rc::clone(&new_promise);
        self.state.borrow_mut().on_rejection = Some(Box::new(move |error| {
            rejected_promise.reject(error.clone());
        }));
        new_promise
    }

    fn call_resolution_handler(&self, result: &mut T) {
        let handler = self.state.borrow_mut().on_resolution.take();
        if let Some(mut handler) = handler {
            handler(result);
            let mut state = self.state.borrow_mut();
            if state.on_resolution.is_none() {
                state.on_resolution = Some(handler);
            }
        }
    }

    fn call_rejection_handler(&self, error: &mut E) {
        let handler = self.state.borrow_mut().on_rejection.take();
        if let Some(mut handler) = handler {
            handler(error);
            let mut state = self.state.borrow_mut();
            if state.on_rejection.is_none() {
                state.on_rejection = Some(handler);
            }
        }
    }
}

#[cfg(test)]
mod tests;
