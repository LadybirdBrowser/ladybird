/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Callback function values, https://webidl.spec.whatwg.org/#idl-callback-function.

use libjs_rust::api::{Gc, Object, Realm, Value};
use libsnapshot_rust::{Loader, Refusal, SnapshotField, Wire, Writer};

use super::{PageLoader, PageWriter};
use crate::bindings::callback::{CallbackFunction, CallbackTypeData};
use crate::bindings::world::StoredValue;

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
