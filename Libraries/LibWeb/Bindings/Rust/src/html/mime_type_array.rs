/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/system-state.html#mimetypearray

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::html::mime_type::MimeType;
use crate::html::window::{PDF_VIEWER_MIME_TYPES, with_pdf_viewer_mime_type_objects};

#[derive(Trace)]
pub(crate) struct MimeTypeArray {
    window: CppWindow,
}

impl Wrappable for MimeTypeArray {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.window.realm())
    }
}

impl MimeTypeArray {
    pub(crate) fn is_supported_property_name(&self, _: &BrandedCallContext<'_>, name: &Utf16String) -> bool {
        self.window.pdf_viewer_supported() && PDF_VIEWER_MIME_TYPES.into_iter().any(|entry| name == entry)
    }

    // https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewing-support:support-named-properties-2
    pub(crate) fn supported_property_names(&self, _: &BrandedCallContext<'_>) -> Vec<Utf16String> {
        // The MimeTypeArray interface supports named properties. If the user agent's PDF viewer supported is true,
        // then they are the PDF viewer mime types. Otherwise, they are the empty list.
        if !self.window.pdf_viewer_supported() {
            return Vec::new();
        }
        PDF_VIEWER_MIME_TYPES.into_iter().map(Utf16String::from_utf8).collect()
    }

    // https://html.spec.whatwg.org/multipage/system-state.html#dom-mimetypearray-length
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The MimeTypeArray interface's length getter steps are to return this's relevant global object's PDF viewer
        // mime type objects's size.
        Ok(with_pdf_viewer_mime_type_objects(cx.vm(), &self.window, |mime_types| {
            u32::try_from(mime_types.len()).expect("there are two PDF viewer mime type objects")
        }))
    }

    // https://html.spec.whatwg.org/multipage/system-state.html#dom-mimetypearray-item
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Ref<MimeType>>> {
        // 1. Let mimeTypes be this's relevant global object's PDF viewer mime type objects.
        // 2. If index < mimeTypes's size, then return mimeTypes[index].
        // 3. Return null.
        Ok(with_pdf_viewer_mime_type_objects(cx.vm(), &self.window, |mime_types| {
            mime_types.get(index as usize).copied()
        }))
    }

    // https://html.spec.whatwg.org/multipage/system-state.html#dom-mimetypearray-nameditem
    pub(crate) fn named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
    ) -> WebIdlResult<Option<Ref<MimeType>>> {
        // 1. For each MimeType mimeType of this's relevant global object's PDF viewer mime type objects: if mimeType's
        //    type is name, then return mimeType.
        // 2. Return null.
        Ok(with_pdf_viewer_mime_type_objects(cx.vm(), &self.window, |mime_types| {
            mime_types.iter().find(|mime_type| mime_type.r#type == name).copied()
        }))
    }
}

impl MimeTypeArray {
    pub(crate) fn create(vm: &Vm, window: CppWindow) -> Ref<Self> {
        allocate(vm, |_| MimeTypeArray { window })
    }
}
