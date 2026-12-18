/*
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://drafts.csswg.org/filter-effects-1/#feImageElement

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::dom::document::is_temporary_document_for_fragment_parsing;
use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::hyperlink::{href_or_xlink_href_value, svg_href_after_change};
use crate::html::image_provider::{image_data_of_shared_resource_request, shared_resource_request_for_url};
use crate::stage::MainThread;
use crate::svg::use_element::{ensure_svg_fe_image_state, svg_fe_image_state};

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Fetches `resource_request` if nothing has yet, and repaints the document of `fe_image` once its image has loaded.
    fn web_svg_fe_image_element_fetch(fe_image: RawNodeRef, resource_request: NonNull<c_void>);
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    fe_image: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.local_name().raw_identity() != ak::fly_string_raw!("href") {
        return;
    }

    if let Some(href) = svg_href_after_change(main_thread, fe_image, name) {
        process_href(main_thread, fe_image, href);
    }
}

pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, fe_image: NodeRef, old_document: NodeRef) {
    // NB: See process_href().
    if is_temporary_document_for_fragment_parsing(old_document) {
        let href = href_or_xlink_href_value(as_element(main_thread, fe_image)).map(|value| value.to_utf16_string());
        process_href(main_thread, fe_image, href);
    }
}

fn process_href(main_thread: &mut MainThread<'_>, fe_image: NodeRef, href: Option<ak::Utf16String>) {
    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The URL is processed once the element is adopted into another document.
    if is_temporary_document_for_fragment_parsing(fe_image.document()) {
        return;
    }

    let Some(url) = href.and_then(|href| hooks::encoding_parse_url(main_thread, fe_image, &href)) else {
        return;
    };

    let resource_request = shared_resource_request_for_url(fe_image.document(), &url);
    ensure_svg_fe_image_state(main_thread, fe_image).set(resource_request);
    // SAFETY: The element is live, and keeps its resource request alive.
    unsafe { web_svg_fe_image_element_fetch(fe_image, resource_request) };
}

/// The C++ HTML::DecodedImageData of `fe_image`, if it has an image that has loaded.
pub(crate) fn image_data(fe_image: NodeRef) -> Option<NonNull<c_void>> {
    let resource_request = svg_fe_image_state(fe_image)?.get()?;
    // SAFETY: The element keeps its resource request alive.
    unsafe { image_data_of_shared_resource_request(resource_request) }
}

/// The C++ HTML::DecodedImageData of `fe_image`, or null where it has no image that has loaded.
///
/// # Safety
///
/// `fe_image` must be a live feImage element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_fe_image_element_image_data(fe_image: &NodeCell) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let (_, fe_image) = unsafe { main_thread_and_node(fe_image) };
    image_data(fe_image).map_or(core::ptr::null_mut(), NonNull::as_ptr)
}
