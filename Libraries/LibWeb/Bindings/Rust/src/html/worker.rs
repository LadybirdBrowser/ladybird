/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Worker, https://html.spec.whatwg.org/multipage/workers.html#dedicated-workers-and-the-worker-interface
//!
//! A Worker keeps its outside port and the WorkerAgentParent that runs its worker, which stays in C++ along with the
//! rest of "run a worker", as SharedWorker runs it too.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, GcRefCell, MarkedVec, Realm, Trace};
use liburl_rust::RustUrl;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::fetch::request::RequestCredentials;
use crate::html::message_port::{MessagePort, StructuredSerializeOptions};
use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

unsafe extern "C" {
    /// Runs a worker given the worker's EventTarget, whether it is a SharedWorker, the extendedLifetime of the options
    /// of a SharedWorker, the URL, the outside settings, the outside port and the options, and returns the
    /// WorkerAgentParent that runs it. Takes over the name.
    pub(super) fn web_html_run_a_worker(
        worker: *mut c_void,
        is_shared: bool,
        extended_lifetime: bool,
        url: &RustUrl,
        outside_settings: *mut c_void,
        outside_port: *mut c_void,
        name: Utf16String,
        r#type: WorkerType,
        credentials: RequestCredentials,
    ) -> *mut c_void;
    fn web_html_terminate_worker_agent(agent: *mut c_void);
}

// https://html.spec.whatwg.org/multipage/workers.html#workertype
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerType {
    Classic,
    Module,
}

// https://html.spec.whatwg.org/multipage/workers.html#workeroptions
pub(crate) struct WorkerOptions {
    pub(crate) name: Utf16String,
    pub(crate) r#type: WorkerType,
    pub(crate) credentials: RequestCredentials,
}

// https://html.spec.whatwg.org/multipage/workers.html#worker
#[derive(Trace)]
pub(crate) struct Worker {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    // https://html.spec.whatwg.org/multipage/workers.html#outside-port
    outside_port: Ref<MessagePort>,
    /// The WorkerAgentParent that runs the worker, until the worker is terminated.
    agent: GcRefCell<Option<CppCell>>,
}

impl Wrappable for Worker {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for Worker {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl Worker {
    /// The WorkerAgentParent that runs the worker, until the worker is terminated.
    pub(crate) fn agent(&self) -> Option<CppCell> {
        self.agent.borrow().clone()
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-worker
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        script_url: TrustedScriptURLOrUSVString,
        options: WorkerOptions,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();
        let realm = cx.realm();
        let global = realm.global_object();

        // 1. Let compliantScriptURL be the result of invoking the Get Trusted Type compliant string algorithm with
        //    TrustedScriptURL, this's relevant global object, scriptURL, "Worker constructor", and "script".
        let compliant_script_url = get_trusted_type_compliant_string(
            vm,
            TrustedTypeName::TrustedScriptURL,
            global,
            &TrustedTypeOrString::from(script_url),
            &Utf16String::from_utf8("Worker constructor"),
            &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
        )?;

        // 2. Let outsideSettings be this's relevant settings object.
        let outside_settings = relevant_settings_object(global);

        // 3. Let workerURL be the result of encoding-parsing a URL given compliantScriptURL, relative to
        //    outsideSettings.
        // 4. If workerURL is failure, then throw a "SyntaxError" DOMException.
        let Some(worker_url) = outside_settings.encoding_parse_url(&compliant_script_url) else {
            return Err(dom_exception("SyntaxError", "url is not valid"));
        };

        // 5. Let outsidePort be a new MessagePort in outsideSettings's realm.
        let outside_port = MessagePort::create(vm, outside_settings.realm());

        // 7. Set this's outside port to outsidePort.
        // 8. Let worker be this.
        let worker = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            outside_port,
            agent: GcRefCell::new(None),
        });
        worker.event_target.set_owner(worker);

        // 6. Set outsidePort's message event target to this.
        outside_port.set_message_event_target(worker.event_target.clone());

        // 9. Run this step in parallel:
        //    1. Run a worker given worker, workerURL, outsideSettings, outsidePort, and options.
        // SAFETY: The EventTarget, the settings object and the port are live, the URL is lent for the call, and LibWeb
        //         returns a live WorkerAgentParent.
        let agent = unsafe {
            CppCell::from_raw(web_html_run_a_worker(
                worker.event_target.as_ptr(),
                false,
                false,
                &RustUrl::from_url(&worker_url),
                outside_settings.as_ptr(),
                cell_into_abi(outside_port),
                options.name,
                options.r#type,
                options.credentials,
            ))
        };
        *worker.agent.borrow_mut(vm) = Some(agent);

        Ok(worker)
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-worker-terminate
    pub(crate) fn terminate(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The terminate() method steps are to terminate a worker given this's worker.

        // 1. Set the worker's WorkerGlobalScope object's closing flag to true.
        // 2. If there are any tasks queued in the WorkerGlobalScope object's relevant agent's event loop's task
        //    queues, discard them without processing them.
        // 3. Abort the script currently running in the worker.
        // 4. If the worker's WorkerGlobalScope object is actually a DedicatedWorkerGlobalScope object (i.e. the worker
        //    is a dedicated worker), then empty the port message queue of the port that the worker's implicit port is
        //    entangled with.
        // AD-HOC: Discarding pending messages empties the outside port's message queue. Closing the outside port
        //         prevents any new messages from being delivered to this Worker. Terminating the agent closes the
        //         dedicated worker process, which aborts its script and discards its event loop.
        self.outside_port.discard_pending_messages();
        self.outside_port.close_steps();
        let agent = self.agent.borrow_mut(cx.vm()).take();
        if let Some(agent) = agent {
            // SAFETY: The agent is live.
            unsafe { web_html_terminate_worker_agent(agent.as_ptr()) };
        }
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-worker-postmessage
    pub(crate) fn post_message<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        message: world::Value<'w>,
        transfer: MarkedVec<'_, StoredValue>,
    ) -> WebIdlResult<()> {
        // The postMessage(message, transfer) and postMessage(message, options) methods on Worker objects act as if,
        // when invoked, they immediately invoked the respective postMessage(message, transfer) and
        // postMessage(message, options) on the port, with the same arguments, and returned the same return value.
        MessagePort::post_message(&self.outside_port, cx, message, transfer)
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-worker-postmessage
    pub(crate) fn post_message_with_options<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        message: world::Value<'w>,
        options: StructuredSerializeOptions<'_>,
    ) -> WebIdlResult<()> {
        // The postMessage(message, transfer) and postMessage(message, options) methods on Worker objects act as if,
        // when invoked, they immediately invoked the respective postMessage(message, transfer) and
        // postMessage(message, options) on the port, with the same arguments, and returned the same return value.
        MessagePort::post_message(&self.outside_port, cx, message, options.transfer)
    }
}

/// The WorkerAgentParent that runs the worker, or null once the worker was terminated.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_worker_agent(worker: &InterfaceCell) -> *mut c_void {
    worker
        .implementation::<Worker>()
        .agent()
        .map_or(core::ptr::null_mut(), |agent| agent.as_ptr())
}
