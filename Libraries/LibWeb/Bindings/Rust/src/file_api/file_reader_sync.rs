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
        Ok(ArrayBuffer::create_from_bytes(
            cx.vm(),
            cx.realm(),
            &blob.read_bytes()?,
            ArrayBufferShared::No,
        ))
    }

    // https://w3c.github.io/FileAPI/#dfn-readAsBinaryStringSync
    pub(crate) fn read_as_binary_string(&self, _: &BrandedCallContext<'_>, blob: AnyBlob) -> WebIdlResult<Utf16String> {
        read_as(&blob, Type::BinaryString, None)
    }

    // https://w3c.github.io/FileAPI/#dfn-readAsTextSync
    pub(crate) fn read_as_text(
        &self,
        _: &BrandedCallContext<'_>,
        blob: AnyBlob,
        encoding: Option<Utf16String>,
    ) -> WebIdlResult<Utf16String> {
        read_as(&blob, Type::Text, encoding.as_ref())
    }

    // https://w3c.github.io/FileAPI/#dfn-readAsDataURLSync
    pub(crate) fn read_as_data_url(&self, _: &BrandedCallContext<'_>, blob: AnyBlob) -> WebIdlResult<Utf16String> {
        read_as(&blob, Type::DataURL, None)
    }
}

fn read_as(blob: &AnyBlob, r#type: Type, encoding: Option<&Utf16String>) -> WebIdlResult<Utf16String> {
    let blob_type = blob.type_string();
    match package_data(blob.read_bytes()?.into_vec(), r#type, Some(blob_type), encoding) {
        PackagedData::String(string) => Ok(string),
        PackagedData::Bytes(_) => unreachable!("package data returns a string for a type other than ArrayBuffer"),
    }
}
