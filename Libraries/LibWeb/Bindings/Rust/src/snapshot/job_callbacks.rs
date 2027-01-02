/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What LibWeb keeps with the callback of a job, such as a reaction of a promise, see
//! https://html.spec.whatwg.org/multipage/webappapis.html#hostmakejobcallback.

use libjs_rust::api::snapshot::header;
use libjs_rust::api::{CellHeader, EmbedderCell, Gc, ScriptOrModule};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Rule, Snapshot, SnapshotInParts, Writer};

use super::{PageLoader, PageWriter, SavedCell, kind_of};
use crate::html::microtask_queue::{JobCallbackHostDefined, host_defined_of_job_callback};

pub(super) static JOB_CALLBACK_HOST_DEFINED: Kind = kind_of::<SavedJobCallback>();

pub(super) fn is_host_defined(cell: Gc<CellHeader>) -> bool {
    host_defined_of_job_callback(cell).is_some()
}

pub(super) fn rule_of(page: &PageWriter<'_>, cell: Gc<CellHeader>) -> Rule {
    let is_of_page = host_defined_of_job_callback(cell)
        .is_some_and(|host_defined| host_defined.incumbent_settings().realm() == page.realm);
    match is_of_page {
        true => Rule::Written(&JOB_CALLBACK_HOST_DEFINED),
        false => Rule::Refused("a callback of a job of another window"),
    }
}

/// NB: The incumbent settings object is always that of the page, which has only one window.
#[derive(Snapshot)]
pub(crate) struct SavedJobCallback {
    #[snapshot("active script")]
    pub(crate) active_script: ScriptOrModule,
}

impl SavedCell for SavedJobCallback {
    const NAME: &'static str = "JobCallbackHostDefined";
    type Cell = Gc<EmbedderCell<JobCallbackHostDefined>>;

    fn cell_from(cell: AnyCell) -> Self::Cell {
        host_defined_of_job_callback(header(cell)).expect("rule_of() gives this kind to no other cell")
    }

    fn refuse_what_files_lack(host_defined: Self::Cell, _: &PageWriter<'_>, writer: &mut Writer<'_>) {
        host_defined.refuse_what_files_lack(writer);
    }

    fn of(host_defined: Self::Cell, _: &PageWriter<'_>) -> Self {
        Self {
            active_script: host_defined.active_script_or_module(),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        let page = PageLoader::of(loader);
        let host_defined =
            JobCallbackHostDefined::create(page.vm, page.document.relevant_settings_object(), ScriptOrModule::Empty);
        Ok(host_defined.as_non_null().cast())
    }

    fn restore(self, host_defined: Self::Cell, _: &PageLoader<'_>) -> Result<(), Refusal> {
        host_defined.restore_active_script_or_module(self.active_script);
        Ok(())
    }
}
