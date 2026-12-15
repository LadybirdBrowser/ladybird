/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libjs_rust::api::{EmbedderCell, Gc, Realm, Trace};

use super::audio_worklet_global_scope::AudioWorkletGlobalScope;
use super::audio_worklet_node::AudioWorkletNode;
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::html::message_port::MessagePort;

// https://webaudio.github.io/web-audio-api/#AudioWorkletProcessor
#[derive(Trace)]
pub(crate) struct AudioWorkletProcessor {
    global_scope: Gc<EmbedderCell<AudioWorkletGlobalScope>>,
    pub(super) node_reference: Ref<AudioWorkletNode>,
    pub(super) callable_process: Cell<bool>,
    port: Ref<MessagePort>,
}

impl Wrappable for AudioWorkletProcessor {
    // Ensures wrappers for this processor are created in the worklet realm, not the page realm.
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.global_scope.realm())
    }
}

impl AudioWorkletProcessor {
    // https://webaudio.github.io/web-audio-api/#dom-audioworkletprocessor-audioworkletprocessor
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        let settings_object = settings_object_of_realm(cx.vm(), cx.realm());
        let Some(global_scope) = AudioWorkletGlobalScope::of_settings_object(&settings_object) else {
            return Err(Exception::type_error(
                "AudioWorkletProcessor can only be constructed in an AudioWorkletGlobalScope",
            ));
        };
        // 1. Let nodeReference be the result of looking up node reference on the pending processor construction data of the current AudioWorkletGlobalScope. Throw a TypeError exception if the slot is empty.
        let Some(pending_data) = global_scope.pending_processor_construction_data() else {
            return Err(Exception::type_error(
                "AudioWorkletProcessor cannot be constructed directly; it is instantiated by AudioWorkletNode",
            ));
        };

        // 2. Let processor be the this value.
        let processor = allocate(cx.vm(), |_| Self {
            global_scope,

            // 3. Set processor’s [[node reference]] to nodeReference.
            node_reference: pending_data.node_reference,

            // 4. Set processor’s [[callable process]] to true.
            callable_process: Cell::new(true),

            // 5. Let deserializedPort be the result of looking up transferred port from the pending processor construction data.
            // 6. Set processor’s port to deserializedPort.
            port: pending_data.transferred_port,
        });

        // 7. Empty the pending processor construction data slot.
        global_scope.set_pending_processor_construction_data(None);
        Ok(processor)
    }

    pub(crate) fn port(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MessagePort>> {
        Ok(self.port)
    }
}
