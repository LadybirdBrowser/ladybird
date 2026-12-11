/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCCertificate, https://w3c.github.io/webrtc-pc/#rtccertificate-interface

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::interface::Wrappable;
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

// https://w3c.github.io/webrtc-pc/#rtccertificate-interface
// NB: Nothing makes one yet.
#[derive(Trace)]
pub(crate) struct RTCCertificate;

impl Wrappable for RTCCertificate {}

impl Serializable for RTCCertificate {
    // https://w3c.github.io/webrtc-pc/#rtccertificate-interface
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        _: &mut SerializationWriter,
        _: bool,
    ) -> WebIdlResult<()> {
        // FIXME: 1. Set serialized.[[Expires]] to the value of value.expires attribute.
        // FIXME: 2. Set serialized.[[Certificate]] to a copy of the unstructured binary data in value.[[Certificate]].
        // FIXME: 3. Set serialized.[[Origin]] to a copy of the unstructured binary data in value.[[Origin]].
        // FIXME: 4. Set serialized.[[KeyingMaterialHandle]] to a serialization of the handle in
        //           value.[[KeyingMaterialHandle]] (not the private keying material itself).

        // AD-HOC: Throw as for a platform object that is not serializable.
        Err(Exception::Dom(
            "DataCloneError",
            Utf16String::from_ascii(b"Cannot serialize platform objects"),
        ))
    }

    // https://w3c.github.io/webrtc-pc/#rtccertificate-interface
    fn deserialization_steps(_: &BrandedCallContext<'_>, _: &mut SerializationReader) -> WebIdlResult<Self> {
        // FIXME: 1. Initialize value.expires attribute to contain serialized.[[Expires]].
        // FIXME: 2. Set value.[[Certificate]] to a copy of serialized.[[Certificate]]
        // FIXME: 3. Set value.[[Origin]] to a copy of serialized.[[Origin]]
        // FIXME: 4. Set value.[[KeyingMaterialHandle]] to the private keying material handle resulting from
        //           deserializing serialized.[[KeyingMaterialHandle]].
        Ok(Self)
    }
}
