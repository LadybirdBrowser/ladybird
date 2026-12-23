/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;
use libjs_rust::api::{Gc, GcRefCell, Map, Trace, Value, Vm};

use super::audio_param::AudioParam;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{Ref, Wrappable, allocate, wrap};
use crate::bindings::maplike::Maplike;
use crate::bindings::world::BrandedCallContext;

// https://webaudio.github.io/web-audio-api/#AudioParamMap
#[derive(Trace)]
pub(crate) struct AudioParamMap {
    entries: GcRefCell<Vec<(Utf16String, Ref<AudioParam>)>>,
}

impl Wrappable for AudioParamMap {}
impl AudioParamMap {
    pub(crate) fn values<'vm>(&self, vm: &'vm Vm) -> libjs_rust::api::MarkedVec<'vm, Ref<AudioParam>> {
        let values = libjs_rust::api::MarkedVec::new(vm);
        for (_, value) in &*self.entries.borrow() {
            values.push(*value);
        }
        values
    }

    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| Self {
            entries: GcRefCell::new(Vec::new()),
        })
    }

    pub(crate) fn set_entry(&self, vm: &Vm, key: Utf16String, value: Ref<AudioParam>) {
        let mut entries = self.entries.borrow_mut(vm);
        if let Some(entry) = entries.iter_mut().find(|entry| entry.0 == key) {
            entry.1 = value;
        } else {
            entries.push((key, value));
        }
    }
}

impl Maplike for AudioParamMap {
    fn map_size(&self) -> usize {
        self.entries.borrow().len()
    }

    fn map_contains(&self, _: &BrandedCallContext<'_>, key: &Utf16String) -> bool {
        self.entries.borrow().iter().any(|entry| &entry.0 == key)
    }

    fn map_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Map> {
        let map_entries = Map::create(cx.vm(), cx.realm());
        for (key, value) in &*self.entries.borrow() {
            let key = key.clone().to_js(cx).expect("a string converts to a JS value");
            let value = Value::from_object(wrap(cx, *value));
            map_entries.map_set(cx.vm(), key, value);
        }
        map_entries
    }

    fn map_value(&self, cx: &BrandedCallContext<'_>, key: &Utf16String) -> Option<Value> {
        let entries = self.entries.borrow();
        let entry = entries.iter().find(|entry| &entry.0 == key)?;
        Some(Value::from_object(wrap(cx, entry.1)))
    }
}
