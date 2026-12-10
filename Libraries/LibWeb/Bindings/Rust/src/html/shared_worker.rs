/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SharedWorker, https://html.spec.whatwg.org/multipage/workers.html#shared-workers-and-the-sharedworker-interface
//!
//! A SharedWorker keeps its port and the WorkerAgentParent that runs its worker, which stays in C++ along with the
//! rest of "run a worker".

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, GcRefCell, Realm, Trace};
use liburl_rust::RustUrl;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::fetch::request::RequestCredentials;
use crate::html::message_port::MessagePort;
use crate::html::worker::{WorkerOptions, WorkerType, web_html_run_a_worker};
use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

// https://html.spec.whatwg.org/multipage/workers.html#sharedworkeroptions
pub(crate) struct SharedWorkerOptions {
    pub(crate) parent: WorkerOptions,
    pub(crate) extended_lifetime: bool,
}

/// The union (DOMString or SharedWorkerOptions) that the constructor takes, whose members the bindings convert.
pub(crate) enum DOMStringOrSharedWorkerOptions {
    DOMString(Utf16String),
    SharedWorkerOptions(SharedWorkerOptions),
}

// https://html.spec.whatwg.org/multipage/workers.html#sharedworker
#[derive(Trace)]
pub(crate) struct SharedWorker {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    // https://html.spec.whatwg.org/multipage/workers.html#concept-sharedworker-port
    port: Ref<MessagePort>,
    /// The WorkerAgentParent that runs the worker.
    agent: GcRefCell<Option<CppCell>>,
}

impl Wrappable for SharedWorker {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for SharedWorker {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl SharedWorker {
    // https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworker
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        script_url: TrustedScriptURLOrUSVString,
        options: DOMStringOrSharedWorkerOptions,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();
        let realm = cx.realm();
        let global = realm.global_object();

        // 1. Let compliantScriptURL be the result of invoking the get trusted type compliant string algorithm with
        //    TrustedScriptURL, this's relevant global object, scriptURL, "SharedWorker constructor", and "script".
        let compliant_script_url = get_trusted_type_compliant_string(
            vm,
            TrustedTypeName::TrustedScriptURL,
            global,
            &TrustedTypeOrString::from(script_url),
            &Utf16String::from_utf8("SharedWorker constructor"),
            &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
        )?;

        // 2. If options is a DOMString, set options to a new SharedWorkerOptions dictionary whose name member is set to
        //    the value of options and whose other members are set to their default values.
        let options = match options {
            DOMStringOrSharedWorkerOptions::DOMString(name) => SharedWorkerOptions {
                parent: WorkerOptions {
                    name,
                    r#type: WorkerType::Classic,
                    credentials: RequestCredentials::SameOrigin,
                },
                extended_lifetime: false,
            },
            DOMStringOrSharedWorkerOptions::SharedWorkerOptions(options) => options,
        };

        // 3. Let outsideSettings be this's relevant settings object.
        let outside_settings = relevant_settings_object(global);

        // 4. Let urlRecord be the result of encoding-parsing a URL given compliantScriptURL, relative to
        //    outsideSettings.
        // 5. If urlRecord is failure, then throw a "SyntaxError" DOMException.
        let Some(url_record) = outside_settings.encoding_parse_url(&compliant_script_url) else {
            return Err(dom_exception(
                "SyntaxError",
                "SharedWorker constructed with invalid URL",
            ));
        };

        // 6. Let outsidePort be a new MessagePort in outsideSettings's realm.
        let outside_port = MessagePort::create(vm, outside_settings.realm());

        // 7. Set this's port to outsidePort.
        // 10. Let worker be this.
        let worker = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            port: outside_port,
            agent: GcRefCell::new(None),
        });
        worker.event_target.set_owner(worker);

        // 11. Enqueue the following steps to the shared worker manager:
        // NB: The actual shared worker manager is owned by the UI process. It will either start a new worker agent or
        //     transfer this port to an existing same-key SharedWorkerGlobalScope.
        // SAFETY: The EventTarget, the settings object and the port are live, the URL is lent for the call, and LibWeb
        //         returns a live WorkerAgentParent.
        let agent = unsafe {
            CppCell::from_raw(web_html_run_a_worker(
                worker.event_target.as_ptr(),
                true,
                options.extended_lifetime,
                &RustUrl::from_url(&url_record),
                outside_settings.as_ptr(),
                cell_into_abi(outside_port),
                options.parent.name,
                options.parent.r#type,
                options.parent.credentials,
            ))
        };
        *worker.agent.borrow_mut(vm) = Some(agent);
        Ok(worker)
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworker-port
    pub(crate) fn port(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MessagePort>> {
        // The port getter steps are to return this's port.
        Ok(self.port)
    }
}
