/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Callback function values, https://webidl.spec.whatwg.org/#idl-callback-function, and callback interface values.

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Realm, ThrowCompletionOr, Value, Vm};
use libsnapshot_rust::{Loader, Refusal, SnapshotField, Wire, Writer};

use super::{PageLoader, PageWriter};
use crate::bindings::callback::{CallbackFunction, CallbackInterface, CallbackTypeData, TypedCallbackFunction};
use crate::bindings::conversions::{UsvString, to_dom_string, to_unsigned_short, to_usv_string};
use crate::bindings::world::StoredValue;
use crate::dom::node_iterator::{ACCEPT_NODE, NodeFilter};

/// The object of a callback that a script of the page gave. Its callback context is always the settings object of the page,
/// which has only one window.
pub(super) struct SavedCallback {
    object: StoredValue,
    realm_of_callback_context: Gc<Realm>,
}

impl SavedCallback {
    pub(super) fn of(callback: &CallbackTypeData) -> Self {
        Self {
            object: Value::from_object(callback.callback_object()).into(),
            realm_of_callback_context: callback.callback_context().realm(),
        }
    }

    pub(super) fn object(&self) -> Gc<Object> {
        self.object.raw().as_object()
    }
}

impl SnapshotField for SavedCallback {
    fn wire() -> Wire {
        Gc::<Object>::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        if self.realm_of_callback_context != PageWriter::of(writer).realm {
            writer.refuse("a callback that a script of another window gave");
        }
        self.object().write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self {
            object: Value::from_object(Gc::<Object>::read(loader)?).into(),
            realm_of_callback_context: PageLoader::of(loader).realm,
        })
    }
}

impl SnapshotField for CallbackFunction {
    fn wire() -> Wire {
        SavedCallback::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        SavedCallback::of(self.data()).write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let callback = SavedCallback::read(loader)?;
        let page = PageLoader::of(loader);
        Ok(Self::create(
            page.vm,
            callback.object(),
            &page.document.relevant_settings_object(),
        ))
    }
}

/// What a callback function of a return type makes of its result, as the bindings of its interface do.
pub(crate) trait ReturnTypeOfCallback: Sized {
    fn convert(vm: &Vm, value: Value) -> ThrowCompletionOr<Self>;
}

impl ReturnTypeOfCallback for Option<Utf16String> {
    fn convert(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        (!value.is_nullish()).then(|| to_dom_string(vm, value)).transpose()
    }
}

impl ReturnTypeOfCallback for Option<UsvString> {
    fn convert(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        (!value.is_nullish()).then(|| to_usv_string(vm, value)).transpose()
    }
}

impl<T: ReturnTypeOfCallback> SnapshotField for TypedCallbackFunction<T> {
    fn wire() -> Wire {
        CallbackFunction::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.callback().write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        CallbackFunction::read(loader).map(|callback| Self::of_loaded_page(callback, T::convert))
    }
}

impl SnapshotField for NodeFilter {
    fn wire() -> Wire {
        SavedCallback::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        SavedCallback::of(self.callback()).write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let object = SavedCallback::read(loader)?.object();
        let page = PageLoader::of(loader);
        let callback = CallbackInterface::create(page.vm, object, &page.document.relevant_settings_object());
        Ok(Self::of_loaded_page(callback, ACCEPT_NODE, to_unsigned_short))
    }
}
