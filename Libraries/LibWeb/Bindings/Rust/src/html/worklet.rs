/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, Realm, RecordedCell, Trace, Vm, utf16_formatted,
};

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::{Ref, Wrappable, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{BrandedCallContext, StoredPromise, StoredValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::fetch::infrastructure::http::requests::Destination;
use crate::fetch::request::RequestCredentials;
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::{OnFetchScriptComplete, fetch_a_worklet_module_worker_script_graph};
use crate::html::running_scripts::run_a_module_script;
use crate::html::scripts::javascript_state_of;
use crate::web_audio::audio_worklet::AudioWorklet;

// https://html.spec.whatwg.org/multipage/worklets.html#worklet
#[derive(Trace)]
pub(crate) struct Worklet {
    realm: Gc<Realm>,
    this: RecordedCell<Option<AnyWorklet>>,
}

impl Wrappable for Worklet {}

#[derive(Clone, Copy, Trace)]
pub(crate) enum AnyWorklet {
    AudioWorklet(Ref<AudioWorklet>),
}

impl AnyWorklet {
    fn inside_settings(self, vm: &Vm) -> CppEnvironmentSettingsObject {
        match self {
            Self::AudioWorklet(worklet) => AudioWorklet::ensure_global_scope(worklet, vm).settings_object().clone(),
        }
    }

    // https://html.spec.whatwg.org/multipage/worklets.html#worklet-destination-type
    fn destination(self) -> Destination {
        match self {
            Self::AudioWorklet(_) => Destination::AudioWorklet,
        }
    }
}

// https://html.spec.whatwg.org/multipage/worklets.html#workletoptions
pub(crate) struct WorkletOptions {
    pub(crate) credentials: RequestCredentials,
}

impl Worklet {
    pub(crate) fn new(realm: Gc<Realm>) -> Self {
        Self {
            realm,
            this: RecordedCell::new(None),
        }
    }

    pub(crate) fn set_this(&self, this: AnyWorklet) {
        self.this.set(Some(this));
    }

    pub(crate) fn relevant_settings_object(&self, vm: &Vm) -> CppEnvironmentSettingsObject {
        settings_object_of_realm(vm, self.realm)
    }

    // https://html.spec.whatwg.org/multipage/worklets.html#dom-worklet-addmodule
    pub(crate) fn add_module(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        module_url: UsvString,
        options: WorkletOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. Let outsideSettings be the relevant settings object of this.
        let outside_settings = self.relevant_settings_object(vm);

        // 2. Let moduleURLRecord be the result of encoding-parsing a URL given moduleURL, relative to outsideSettings.
        let module_url = module_url.as_utf16_string();
        let Some(module_url_record) = outside_settings.encoding_parse_url(module_url) else {
            // 3. If moduleURLRecord is failure, then return a promise rejected with a "SyntaxError" DOMException.
            return Err(Exception::syntax_error(utf16_formatted(
                "addModule: '{}' is not a valid URL",
                &[module_url],
            )));
        };

        // 4. Let promise be a new promise.
        // NB: The bindings create the promise.

        // 5. Let workletInstance be this.
        let worklet_instance = self.this.get().expect("a worklet knows itself after allocation");

        // 6. Run the following steps in parallel:
        // NB: Creating a global scope is synchronous, and fetching the script graph is already asynchronous.
        //     1. If workletInstance's global scopes is empty:
        //         1. Create a worklet global scope given workletInstance.
        //         2. Optionally, create additional global scope instances given workletInstance, depending on the
        //            specific worklet in question and its specification.
        //         3. Wait for all steps of the creation process(es) — including those taking place within the worklet
        //            agents — to complete, before moving on.
        let inside_settings = worklet_instance.inside_settings(vm);

        //     2. Let pendingTasks be workletInstance's global scopes's size.
        // NB: A worklet has one global scope, so pendingTasks is 1.
        // FIXME: 3. Let addedSuccessfully be false.

        //     4. For each workletGlobalScope of workletInstance's global scopes, queue a global task on the networking
        //        task source given workletGlobalScope to fetch a worklet script graph given moduleURLRecord,
        //        outsideSettings, workletInstance's worklet destination type, options["credentials"],
        //        workletGlobalScope's relevant settings object, workletInstance's module responses map, and the
        //        following steps given script:
        // FIXME: Queue a global task, and use the module responses map.
        let steps = ADD_MODULE_CLASS.allocate(vm, |_| AddModule {
            promise,
            outside_settings: outside_settings.clone(),
        });
        fetch_a_worklet_module_worker_script_graph(
            vm,
            module_url_record,
            &FetchClient::SettingsObject(outside_settings),
            worklet_instance.destination(),
            options.credentials,
            &inside_settings,
            None,
            OnFetchScriptComplete::AddModule(steps),
        );

        // 7. Return promise.
        Ok(())
    }
}

#[derive(Trace)]
pub(crate) struct AddModule {
    promise: StoredPromise,
    outside_settings: CppEnvironmentSettingsObject,
}

static ADD_MODULE_CLASS: EmbedderClass<AddModule> = EmbedderClass::new("HTMLWorkletAddModule");

impl EmbedderValue for AddModule {
    const CLASS: &'static EmbedderClass<Self> = &ADD_MODULE_CLASS;
}

impl AddModule {
    pub(crate) fn run(steps: Gc<EmbedderCell<Self>>, vm: &Vm, script: Option<&CppCell>) {
        let promise = steps.promise;
        with_temporary_execution_context_and_callbacks(steps.outside_settings.realm(), || {
            // 1. If script is null:
            let Some(script) = script else {
                // FIXME: 1. Queue a global task on the networking task source given workletInstance's relevant global
                //           object to perform the following steps:
                //     1. If pendingTasks is not −1:
                //         1. Set pendingTasks to −1.
                //         2. Reject promise with an "AbortError" DOMException.
                promise.reject_with_exception(
                    vm,
                    Exception::Dom(
                        "AbortError",
                        ak::Utf16String::from_ascii(b"Failed to fetch worklet module script"),
                    ),
                );

                // 2. Abort these steps.
                return;
            };

            // 2. If script's error to rethrow is not null:
            let error_to_rethrow = javascript_state_of(script.non_null()).error_to_rethrow();
            if !error_to_rethrow.is_null() {
                // FIXME: 1. Queue a global task on the networking task source given workletInstance's relevant global
                //           object to perform the following steps:
                //     1. If pendingTasks is not −1:
                //         1. Set pendingTasks to −1.
                //         2. Reject promise with script's error to rethrow.
                promise.reject(vm, StoredValue::from(error_to_rethrow));

                // 2. Abort these steps.
                return;
            }

            // FIXME: 3. If addedSuccessfully is false:
            //     1. Append moduleURLRecord to workletInstance's added modules list.
            //     2. Set addedSuccessfully to true.

            // 4. Run a module script given script.
            // NB: This reports an exception that the script throws, which does not reject promise.
            run_a_module_script(vm, script.non_null(), false);

            // 5. Queue a global task on the networking task source given workletInstance's relevant global object to
            //    perform the following steps:
            queue_a_global_task(
                vm,
                steps.outside_settings.global_object(),
                TaskSource::Networking,
                steps,
                |vm, steps| {
                    with_temporary_execution_context_and_callbacks(steps.outside_settings.realm(), || {
                        // 1. If pendingTasks is not −1:
                        //     1. Set pendingTasks to pendingTasks − 1.
                        //     2. If pendingTasks is 0, then resolve promise.
                        steps.promise.resolve(vm, ());
                    });
                },
            );
        });
    }
}
