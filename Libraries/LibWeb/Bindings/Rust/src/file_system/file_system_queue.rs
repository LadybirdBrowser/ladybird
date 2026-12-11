/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The file system queue, https://fs.spec.whatwg.org/#file-system-queue, and the exceptions that the interfaces
//! reject with when its steps fail.

use core::cell::Cell;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Realm, Throw, Trace, Value, Visitor, Vm};

use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::in_parallel;
use crate::bindings::world::{BrandedCallContext, StoredPromise, ToWorldValue, with_call_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::file_system::entry::FileSystemError;
use crate::storage_api::storage_manager::queue_a_storage_task;
use crate::webidl::dom_exception::DOMExceptionFields;
use crate::webidl::quota_exceeded_error::{self, QuotaExceededErrorFields};

/// The exception that an interface rejects a promise with, or throws, when an operation on an entry fails.
pub(crate) fn exception_for(cx: &BrandedCallContext<'_>, error: FileSystemError) -> Exception {
    let (name, message) = match error {
        FileSystemError::NotFound => ("NotFoundError", "The file or directory could not be found"),
        FileSystemError::TypeMismatch => ("TypeMismatchError", "The entry is not of the type that was asked for"),
        FileSystemError::InvalidModification => ("InvalidModificationError", "The entry cannot be changed that way"),
        FileSystemError::NoModificationAllowed => (
            "NoModificationAllowedError",
            "The file is locked by an access handle or a writable stream",
        ),
        FileSystemError::Failed => ("UnknownError", "The file system failed"),
        FileSystemError::QuotaExceeded => {
            let fields = QuotaExceededErrorFields {
                dom_exception: DOMExceptionFields {
                    name: Utf16String::from_utf8("QuotaExceededError"),
                    message: Utf16String::from_utf8("The file system has no room for the file"),
                },
                quota: None,
                requested: None,
            };
            return Exception::Thrown(Throw::new(Value::from_object(quota_exceeded_error::create(
                cx.realm(),
                &fields,
            ))));
        }
    };
    Exception::Dom(name, Utf16String::from_utf8(message))
}

/// Steps that are enqueued to the file system queue, with what they are given, and the steps of the storage task
/// that they queue with their result.
struct EnqueuedSteps<I, O, R> {
    promise: StoredPromise,
    /// The realm of the global object.
    global_realm: Gc<Realm>,
    /// What the steps are given, until they run.
    input: Rc<Cell<Option<I>>>,
    steps: fn(&CppEnvironmentSettingsObject, I) -> O,
    task_steps: fn(&BrandedCallContext<'_>, O) -> WebIdlResult<R>,
}

impl<I, O, R> Clone for EnqueuedSteps<I, O, R> {
    fn clone(&self) -> Self {
        Self {
            promise: self.promise,
            global_realm: self.global_realm,
            input: self.input.clone(),
            steps: self.steps,
            task_steps: self.task_steps,
        }
    }
}

// SAFETY: The promise and the realm of the global object are the only cells that the steps hold. What the steps are
//         given holds none.
unsafe impl<I, O, R> Trace for EnqueuedSteps<I, O, R> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.promise.trace(visitor);
        self.global_realm.trace(visitor);
    }
}

/// The steps of a storage task that the steps on the file system queue queued, with their result.
struct TaskSteps<O, R> {
    promise: StoredPromise,
    /// The result of the steps on the file system queue, until the task runs.
    output: Rc<Cell<Option<O>>>,
    steps: fn(&BrandedCallContext<'_>, O) -> WebIdlResult<R>,
}

impl<O, R> Clone for TaskSteps<O, R> {
    fn clone(&self) -> Self {
        Self {
            promise: self.promise,
            output: self.output.clone(),
            steps: self.steps,
        }
    }
}

// SAFETY: The promise is the only cell that the steps hold. The result of the steps on the queue holds none.
unsafe impl<O, R> Trace for TaskSteps<O, R> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.promise.trace(visitor);
    }
}

/// Enqueues steps to the file system queue, https://fs.spec.whatwg.org/#file-system-queue, which then queue a
/// storage task with the global object that runs the task steps with their result. The task resolves the promise
/// with the value that its steps return, or rejects it with the exception that they return.
///
/// The steps on the queue are given the relevant settings object of the global object, whose bucket file system they
/// ask, and `input`, which holds no cells. Their result holds none either: they are the part of an algorithm that
/// works on file system entries, which another process keeps.
pub(crate) fn enqueue_steps<I: 'static, O: 'static, R: ToWorldValue + 'static>(
    vm: &Vm,
    promise: StoredPromise,
    global: Gc<Object>,
    input: I,
    steps: fn(&CppEnvironmentSettingsObject, I) -> O,
    task_steps: fn(&BrandedCallContext<'_>, O) -> WebIdlResult<R>,
) {
    // NB: The steps keep the realm of the global object, from which they take it again, as they keep no object.
    let global_realm = global.shape().realm();
    assert!(global_realm.global_object() == global);
    let enqueued = EnqueuedSteps {
        promise,
        global_realm,
        input: Rc::new(Cell::new(Some(input))),
        steps,
        task_steps,
    };
    // NB: The steps that run in parallel on this thread run in the order in which they were enqueued.
    in_parallel(vm, promise.realm(), enqueued, |vm, enqueued| {
        let input = enqueued.input.take().expect("enqueued steps run once");
        let global = enqueued.global_realm.global_object();
        let environment = relevant_settings_object(global);
        let output = (enqueued.steps)(&environment, input);
        let task = TaskSteps {
            promise: enqueued.promise,
            output: Rc::new(Cell::new(Some(output))),
            steps: enqueued.task_steps,
        };
        queue_a_storage_task(vm, global, task, |vm, task| {
            let realm = task.promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || {
                with_call_context(vm, realm, |cx| {
                    let output = task.output.take().expect("a task runs once");
                    match (task.steps)(cx, output) {
                        Ok(value) => task.promise.resolve(vm, value),
                        Err(exception) => task.promise.reject_with_exception(vm, exception),
                    }
                });
            });
        });
    });
}
