/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! StorageEvent, https://html.spec.whatwg.org/multipage/webstorage.html#storageevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::html::storage::Storage;

/// The dictionary StorageEventInit of HTML/StorageEvent.idl.
pub(crate) struct StorageEventInit {
    pub(crate) parent: EventInit,
    pub(crate) key: Option<Utf16String>,
    pub(crate) old_value: Option<Utf16String>,
    pub(crate) new_value: Option<Utf16String>,
    pub(crate) url: UsvString,
    pub(crate) storage_area: Option<Ref<Storage>>,
}

#[derive(Trace)]
struct StorageEventState {
    key: Option<Utf16String>,
    old_value: Option<Utf16String>,
    new_value: Option<Utf16String>,
    #[gc(untraced)]
    url: UsvString,
    storage_area: Option<Ref<Storage>>,
}

// https://html.spec.whatwg.org/multipage/webstorage.html#storageevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct StorageEvent {
    event: Event,
    state: GcRefCell<StorageEventState>,
}

impl Inherits<Event> for StorageEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for StorageEvent {}

impl StorageEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: StorageEventInit,
    ) -> Ref<StorageEvent> {
        let event = Event::new_at::<StorageEvent>(time_stamp, event_name, &event_init.parent);
        allocate(vm, |_| StorageEvent {
            event,
            state: GcRefCell::new(StorageEventState {
                key: event_init.key,
                old_value: event_init.old_value,
                new_value: event_init.new_value,
                url: event_init.url,
                storage_area: event_init.storage_area,
            }),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: StorageEventInit,
    ) -> WebIdlResult<Ref<StorageEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            event_init_dict,
        ))
    }

    pub(crate) fn key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.state.borrow().key.clone())
    }

    pub(crate) fn old_value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.state.borrow().old_value.clone())
    }

    pub(crate) fn new_value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.state.borrow().new_value.clone())
    }

    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.state.borrow().url.clone())
    }

    pub(crate) fn storage_area(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<Storage>>> {
        Ok(self.state.borrow().storage_area)
    }

    // https://html.spec.whatwg.org/multipage/webstorage.html#dom-storageevent-initstorageevent
    #[allow(clippy::too_many_arguments, reason = "the operation has these arguments")]
    pub(crate) fn init_storage_event(
        &self,
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
        key: Option<Utf16String>,
        old_value: Option<Utf16String>,
        new_value: Option<Utf16String>,
        url: UsvString,
        storage_area: Option<Ref<Storage>>,
    ) -> WebIdlResult<()> {
        // The initStorageEvent(type, bubbles, cancelable, key, oldValue, newValue, url, storageArea) method must initialize
        // the event in a manner analogous to the similarly-named initEvent() method. [DOM]
        if self.event.core().dispatch() {
            return Ok(());
        }

        self.event.initialize(&r#type, bubbles, cancelable);
        *self.state.borrow_mut(cx.vm()) = StorageEventState {
            key,
            old_value,
            new_value,
            url,
            storage_area,
        };
        Ok(())
    }
}
