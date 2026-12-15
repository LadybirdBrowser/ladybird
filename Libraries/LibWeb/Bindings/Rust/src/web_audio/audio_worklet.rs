/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, Gc, Trace, Vm};

use super::audio_worklet_global_scope::{AudioParamDescriptor, AudioWorkletGlobalScope};
use super::base_audio_context::AnyBaseAudioContext;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::html::message_port::MessagePort;
use crate::html::worklet::{AnyWorklet, Worklet};

// https://webaudio.github.io/web-audio-api/#audioworklet
#[derive(Trace)]
pub(crate) struct AudioWorklet {
    worklet: Worklet,
    context: AnyBaseAudioContext,
    port: Ref<MessagePort>,

    // https://html.spec.whatwg.org/multipage/worklets.html#concept-worklet-global-scopes
    global_scope: Cell<Option<Gc<EmbedderCell<AudioWorkletGlobalScope>>>>,

    // https://webaudio.github.io/web-audio-api/#node-name-to-parameter-descriptor-map
    #[gc(untraced)]
    node_name_to_parameter_descriptor_map: RefCell<Vec<(Utf16String, Vec<AudioParamDescriptor>)>>,
}

impl Inherits<Worklet> for AudioWorklet {
    fn parent(&self) -> &Worklet {
        &self.worklet
    }
}

impl Wrappable for AudioWorklet {}

impl AudioWorklet {
    pub(super) fn create(vm: &Vm, context: AnyBaseAudioContext) -> Ref<Self> {
        let realm = context.realm();
        let port = MessagePort::create(vm, realm);
        let worklet = allocate(vm, |_| Self {
            worklet: Worklet::new(realm),
            context,
            port,
            global_scope: Cell::new(None),
            node_name_to_parameter_descriptor_map: RefCell::new(Vec::new()),
        });
        worklet.worklet.set_this(AnyWorklet::AudioWorklet(worklet));
        worklet
    }

    pub(super) fn global_scope(&self) -> Option<Gc<EmbedderCell<AudioWorkletGlobalScope>>> {
        self.global_scope.get()
    }

    pub(crate) fn ensure_global_scope(this: Ref<Self>, vm: &Vm) -> Gc<EmbedderCell<AudioWorkletGlobalScope>> {
        if let Some(global_scope) = this.global_scope.get() {
            return global_scope;
        }
        let outside_settings = this.worklet.relevant_settings_object(vm);
        let global_scope =
            AudioWorkletGlobalScope::create(vm, this, &outside_settings, this.context.sample_rate_value());
        this.global_scope.set(Some(global_scope));
        global_scope
    }

    pub(super) fn parameter_descriptors(&self, name: &Utf16String) -> Option<Vec<AudioParamDescriptor>> {
        self.node_name_to_parameter_descriptor_map
            .borrow()
            .iter()
            .find(|(registered_name, _)| registered_name == name)
            .map(|(_, descriptors)| descriptors.clone())
    }

    pub(super) fn append_parameter_descriptors(&self, name: Utf16String, descriptors: Vec<AudioParamDescriptor>) {
        self.node_name_to_parameter_descriptor_map
            .borrow_mut()
            .push((name, descriptors));
    }

    // https://webaudio.github.io/web-audio-api/#dom-audioworklet-port
    pub(crate) fn port(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MessagePort>> {
        Ok(self.port)
    }

    pub(super) fn port_value(&self) -> Ref<MessagePort> {
        self.port
    }
}
