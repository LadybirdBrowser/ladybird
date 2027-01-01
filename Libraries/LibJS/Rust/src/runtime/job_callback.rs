/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::foreign::ForeignCellSlot;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::Member;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::call_function_object;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::function_object::FunctionObject;
use crate::snapshot::HostDefined;

// 9.5.1 JobCallback Records, https://tc39.es/ecma262/#sec-jobcallback-records
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "JobCallback")]
pub struct JobCallback {
    header: CellHeader,
    #[snapshot("[[Callback]]")]
    callback: Member<FunctionObject>, // [[Callback]]
    #[snapshot("[[HostDefined]]")]
    custom_data: HostDefined<Self>, // [[HostDefined]]
}

const _: () = assert!(size_of::<JobCallback>() == 24);

define_cell!(JobCallback, Other);

impl JobCallback {
    pub fn create(vm: &Vm, callback: Gc<FunctionObject>, custom_data: ForeignCellSlot) -> Gc<JobCallback> {
        vm.heap().allocate(|_| JobCallback {
            header: CellHeader::for_class(Self::CLASS),
            callback: Member::new(callback),
            custom_data: HostDefined::new(custom_data),
        })
    }

    pub fn callback(&self) -> Gc<FunctionObject> {
        self.callback.get()
    }

    pub fn custom_data(&self) -> Option<NonNull<c_void>> {
        self.custom_data.get()
    }
}

// 9.5.2 HostMakeJobCallback ( callback ), https://tc39.es/ecma262/#sec-hostmakejobcallback
pub fn make_job_callback(vm: &Vm, callback: Gc<FunctionObject>) -> Gc<JobCallback> {
    // 1. Return the JobCallback Record { [[Callback]]: callback, [[HostDefined]]: empty }.
    JobCallback::create(vm, callback, ForeignCellSlot::empty())
}

// 9.5.3 HostCallJobCallback ( jobCallback, V, argumentsList ), https://tc39.es/ecma262/#sec-hostcalljobcallback
pub fn call_job_callback(
    vm: &Vm,
    job_callback: Gc<JobCallback>,
    this_value: Value,
    arguments_list: &[Value],
) -> ThrowCompletionOr<Value> {
    // 1. Assert: IsCallable(jobCallback.[[Callback]]) is true.

    // 2. Return ? Call(jobCallback.[[Callback]], V, argumentsList).
    call_function_object(vm, job_callback.callback(), this_value, arguments_list)
}

#[inline]
pub(super) fn uses_default_job_callbacks(vm: &Vm) -> bool {
    core::ptr::fn_addr_eq(
        vm.host_make_job_callback(),
        make_job_callback as crate::interpreter::vm::HostMakeJobCallback,
    ) && core::ptr::fn_addr_eq(
        vm.host_call_job_callback(),
        call_job_callback as crate::interpreter::vm::HostCallJobCallback,
    )
}
