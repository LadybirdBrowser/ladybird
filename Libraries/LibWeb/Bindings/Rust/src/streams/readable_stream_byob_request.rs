/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ReadableStreamBYOBRequest, https://streams.spec.whatwg.org/#rs-byob-request-class

use libjs_rust::api::{Gc, Object, RecordedCell, Trace, TypedArrayBase, Value};

use crate::bindings::conversions::{ArrayBufferView, BufferSource};
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::realm_data::is_of_another_world;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredValue;
use crate::bindings::{Exception, WebIdlResult};
use crate::streams::readable_byte_stream_controller::{
    ReadableByteStreamController, readable_byte_stream_controller_respond,
    readable_byte_stream_controller_respond_with_new_view,
};

// https://streams.spec.whatwg.org/#readablestreambyobrequest
#[derive(Trace)]
pub(crate) struct ReadableStreamBYOBRequest {
    // https://streams.spec.whatwg.org/#readablestreambyobrequest-controller
    controller: RecordedCell<Option<Ref<ReadableByteStreamController>>>,
    // https://streams.spec.whatwg.org/#readablestreambyobrequest-view
    // NB: A Uint8Array of the world of the reader, which script of another world gets a copy of.
    view: RecordedCell<Option<StoredValue>>,
}

impl Wrappable for ReadableStreamBYOBRequest {}

impl ReadableStreamBYOBRequest {
    pub(crate) fn new() -> Self {
        Self {
            controller: RecordedCell::new(None),
            view: RecordedCell::new(None),
        }
    }

    pub(crate) fn controller(&self) -> Option<Ref<ReadableByteStreamController>> {
        self.controller.get()
    }

    pub(crate) fn set_controller(&self, controller: Option<Ref<ReadableByteStreamController>>) {
        self.controller.set(controller);
    }

    /// The request's [[view]], a Uint8Array.
    pub(crate) fn current_view(&self) -> Option<Gc<TypedArrayBase>> {
        self.view.get().map(|view| {
            view.raw()
                .as_object()
                .downcast::<TypedArrayBase>()
                .expect("the view of a BYOB request is a Uint8Array")
        })
    }

    pub(crate) fn set_view(&self, view: Option<Gc<TypedArrayBase>>) {
        self.view
            .set(view.map(|view| Value::from_object(view.upcast::<Object>()).into()));
    }

    // https://streams.spec.whatwg.org/#rs-byob-request-view
    pub(crate) fn view(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Gc<TypedArrayBase>>> {
        // 1. Return this.[[view]].
        // NB: Script of another world than that of the view gets a copy of it in its own realm, as load() clones it.
        let Some(stored_view) = self.view.get() else {
            return Ok(None);
        };
        let view = self.current_view().expect("the request has a view");
        // NB: The array of a detached buffer cannot be cloned, and script of another world gets null for it. The view
        //     is the current array, so this holds even if that script read a copy of the array before its buffer was
        //     detached, which load() keeps for the array.
        if view.viewed_array_buffer().is_detached()
            && is_of_another_world(cx.vm(), cx.realm(), view.upcast::<Object>().shape().realm())
        {
            return Ok(None);
        }
        let view = stored_view.load(cx).raw();
        Ok(view.is_object().then(|| {
            view.as_object()
                .downcast::<TypedArrayBase>()
                .expect("a clone of a Uint8Array is a Uint8Array")
        }))
    }

    // https://streams.spec.whatwg.org/#rs-byob-request-respond
    pub(crate) fn respond(this: &Ref<Self>, cx: &BrandedCallContext<'_>, bytes_written: u64) -> WebIdlResult<()> {
        // 1. If this.[[controller]] is undefined, throw a TypeError exception.
        let Some(controller) = this.controller() else {
            return Err(Exception::type_error("Controller is undefined"));
        };

        // 2. If ! IsDetachedBuffer(this.[[view]].[[ArrayBuffer]]) is true, throw a TypeError exception.
        let view = this
            .current_view()
            .expect("a BYOB request with a controller has a view");
        if view.viewed_array_buffer().is_detached() {
            return Err(Exception::type_error("Unable to respond to detached ArrayBuffer"));
        }

        // 3. Assert: this.[[view]].[[ByteLength]] > 0.
        assert!(BufferSource::TypedArray(view).extent().byte_length > 0);

        // 4. Assert: this.[[view]].[[ViewedArrayBuffer]].[[ByteLength]] > 0.
        assert!(view.viewed_array_buffer().byte_length() > 0);

        // 5. Perform ? ReadableByteStreamControllerRespond(this.[[controller]], bytesWritten).
        readable_byte_stream_controller_respond(cx, controller, bytes_written)
    }

    // https://streams.spec.whatwg.org/#rs-byob-request-respond-with-new-view
    pub(crate) fn respond_with_new_view(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        view: ArrayBufferView,
    ) -> WebIdlResult<()> {
        // 1. If this.[[controller]] is undefined, throw a TypeError exception.
        let Some(controller) = this.controller() else {
            return Err(Exception::type_error("Controller is undefined"));
        };

        // 2. If ! IsDetachedBuffer(view.[[ViewedArrayBuffer]]) is true, throw a TypeError exception.
        if BufferSource::from(view).extent().buffer.is_detached() {
            return Err(Exception::type_error("Unable to respond with a detached ArrayBuffer"));
        }

        // 3. Return ? ReadableByteStreamControllerRespondWithNewView(this.[[controller]], view).
        readable_byte_stream_controller_respond_with_new_view(cx, controller, view)
    }
}
