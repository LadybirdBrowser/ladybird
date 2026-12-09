/*
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FileReaderSync, https://w3c.github.io/FileAPI/#FileReaderSync

use ak::Utf16String;
use libjs_rust::api::{ArrayBuffer, ArrayBufferShared, Gc, Trace};

use super::blob::AnyBlob;
use super::file_reader::{PackagedData, Type, package_data};
use crate::bindings::WebIdlResult;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;

// https://w3c.github.io/FileAPI/#FileReaderSync
#[derive(Trace)]
pub(crate) struct FileReaderSync;

impl Wrappable for FileReaderSync {}

impl FileReaderSync {
    pub(crate) fn construct(_: &BrandedCallContext<'_>) -> WebIdlResult<Self> {
        Ok(Self)
    }

    // https://w3c.github.io/FileAPI/#dfn-readAsArrayBufferSync
    pub(crate) fn read_as_array_buffer(
        &self,
        cx: &BrandedCallContext<'_>,
        blob: AnyBlob,
    ) -> WebIdlResult<Gc<ArrayBuffer>> {
        let bytes = blob.read_bytes(cx.realm())?;
        Ok(ArrayBuffer::create_from_bytes(
            cx.vm(),
            cx.realm(),
            &bytes,
            ArrayBufferShared::No,
        ))
    }

    // https://w3c.github.io/FileAPI/#dfn-readAsBinaryStringSync
    pub(crate) fn read_as_binary_string(
        &self,
        cx: &BrandedCallContext<'_>,
        blob: AnyBlob,
    ) -> WebIdlResult<Utf16String> {
        read_as(cx, &blob, Type::BinaryString, None)
    }

    // https://w3c.github.io/FileAPI/#dfn-readAsTextSync
    pub(crate) fn read_as_text(
        &self,
        cx: &BrandedCallContext<'_>,
        blob: AnyBlob,
        encoding: Option<Utf16String>,
    ) -> WebIdlResult<Utf16String> {
        read_as(cx, &blob, Type::Text, encoding.as_ref())
    }

    // https://w3c.github.io/FileAPI/#dfn-readAsDataURLSync
    pub(crate) fn read_as_data_url(&self, cx: &BrandedCallContext<'_>, blob: AnyBlob) -> WebIdlResult<Utf16String> {
        read_as(cx, &blob, Type::DataURL, None)
    }
}

fn read_as(
    cx: &BrandedCallContext<'_>,
    blob: &AnyBlob,
    r#type: Type,
    encoding: Option<&Utf16String>,
) -> WebIdlResult<Utf16String> {
    // NB: A file that cannot be read throws NotReadableError, the failure reason that reading all bytes of its stream
    //     rejects with.
    let bytes = blob.read_bytes(cx.realm())?.into_vec();
    match package_data(bytes, r#type, Some(blob.type_string()), encoding) {
        PackagedData::String(string) => Ok(string),
        PackagedData::Bytes(_) => unreachable!("package data returns a string for a type other than ArrayBuffer"),
    }
}
