/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What LibWeb keeps with the callback of a job, such as a reaction of a promise.

use libjs_rust::api::{CellHeader, Gc};
use libsnapshot_rust::{Kind, Rule};

use super::{PageWriter, kind_to_be_written};
use crate::html::microtask_queue::is_host_defined_of_job_callback;

pub(super) fn is_host_defined(cell: Gc<CellHeader>) -> bool {
    is_host_defined_of_job_callback(cell)
}

pub(super) fn rule_of(_page: &PageWriter<'_>, _host_defined: Gc<CellHeader>) -> Rule {
    Rule::Written(&JOB_CALLBACK_HOST_DEFINED)
}

/// FIXME: Write these, https://html.spec.whatwg.org/multipage/webappapis.html#hostmakejobcallback. Both the incumbent
///        settings object and the active script are those of the only window of the page.
pub(super) static JOB_CALLBACK_HOST_DEFINED: Kind = kind_to_be_written("JobCallbackHostDefined", |_, writer| {
    writer.refuse("a function that waits for a promise");
});
