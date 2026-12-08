/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::Promise;
use std::cell::RefCell;
use std::rc::Rc;

type TestPromise = Promise<u32, String>;

#[test]
fn a_handler_set_before_resolution_is_called_when_the_promise_resolves() {
    let promise = TestPromise::construct();
    let results = Rc::new(RefCell::new(Vec::new()));
    let handler_results = Rc::clone(&results);
    promise.when_resolved(move |value| handler_results.borrow_mut().push(*value));
    assert!(results.borrow().is_empty());
    promise.resolve(7);
    assert_eq!(*results.borrow(), [7]);
    assert!(promise.is_resolved());
    assert!(!promise.is_rejected());
}

#[test]
fn a_handler_set_after_settlement_is_called_at_once() {
    let promise = TestPromise::rejected("gone".to_string());
    let errors = Rc::new(RefCell::new(Vec::new()));
    let handler_errors = Rc::clone(&errors);
    promise.when_resolved(|_| panic!("a rejected promise does not resolve"));
    promise.when_rejected(move |error| handler_errors.borrow_mut().push(error.clone()));
    assert_eq!(*errors.borrow(), ["gone"]);
    assert!(promise.is_rejected());
}

#[test]
fn a_handler_may_look_at_its_promise() {
    let promise = TestPromise::construct();
    let seen_resolved = Rc::new(RefCell::new(None));
    let handler_promise = Rc::clone(&promise);
    let handler_seen_resolved = Rc::clone(&seen_resolved);
    promise.when_resolved(move |_| *handler_seen_resolved.borrow_mut() = Some(handler_promise.is_resolved()));
    promise.resolve(1);
    assert_eq!(*seen_resolved.borrow(), Some(true));
}

#[test]
fn a_mapped_promise_settles_with_its_source() {
    let promise = TestPromise::construct();
    let mapped = promise.map(|value| *value * 2);
    let results = Rc::new(RefCell::new(Vec::new()));
    let handler_results = Rc::clone(&results);
    mapped.when_resolved(move |value| handler_results.borrow_mut().push(*value));
    promise.resolve(21);
    assert_eq!(*results.borrow(), [42]);

    let rejected = TestPromise::rejected("no".to_string());
    let mapped = rejected.map(|value| *value);
    assert!(mapped.is_rejected());
}
