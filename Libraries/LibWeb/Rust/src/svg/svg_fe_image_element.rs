/*
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://drafts.csswg.org/filter-effects-1/#feImageElement

use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::sheet_input::host_if_made;
use crate::dom::document::is_temporary_document_for_fragment_parsing;
use crate::dom::element::as_element;
use crate::dom::flown_layout::note_svg_paint_resources_changed;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::decoded_image::DecodedImageDataRef;
use crate::html::hyperlink::{href_or_xlink_href_value, svg_href_after_change};
use crate::html::image::CORS_SETTING_NO_CORS;
use crate::html::image_hooks::ImageElementFetchEnd;
use crate::html::image_provider::{fetch_image, shared_resource_request_for_url};
use crate::painting::paint_changes::render_state_visual_context_request_full_rebuild;
use crate::painting::visual_context::dirty::VisualContextUpdateScope;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::svg::use_element::{ensure_svg_fe_image_state, svg_fe_image_state};

pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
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

pub(crate) fn adopting_steps(tree: &mut TreeChange<'_, '_>, fe_image: NodeRef, old_document: NodeRef) {
    // NB: See process_href().
    if is_temporary_document_for_fragment_parsing(old_document) {
        tree.owe(
            |main_thread, fe_image| {
                let href =
                    href_or_xlink_href_value(as_element(main_thread, fe_image)).map(|value| value.to_utf16_string());
                process_href(main_thread, fe_image, href);
            },
            fe_image,
        );
    }
}

fn process_href(main_thread: &mut MayRunScript<'_>, fe_image: NodeRef, href: Option<ak::Utf16String>) {
    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The URL is processed once the element is adopted into another document.
    if is_temporary_document_for_fragment_parsing(fe_image.document()) {
        return;
    }

    let Some(url) = href.and_then(|href| fe_image.document_object().encoding_parse_url(href.as_units())) else {
        return;
    };

    let resource_request =
        shared_resource_request_for_url(main_thread, fe_image.document(), &url, CORS_SETTING_NO_CORS);
    ensure_svg_fe_image_state(main_thread, fe_image).set(resource_request);
    fetch_image(main_thread, fe_image, resource_request, 0);
}

/// Repaints the document of `fe_image` once the image that the element fetched has loaded.
pub(crate) fn fetch_ended(main_thread: &mut MainThread<'_>, fe_image: NodeRef, fetch_end: ImageElementFetchEnd) {
    if !matches!(fetch_end, ImageElementFetchEnd::Loaded) {
        return;
    }
    let document = fe_image.document();
    note_svg_paint_resources_changed(main_thread, document);
    if let Some(host) = host_if_made(document) {
        render_state_visual_context_request_full_rebuild(host, VisualContextUpdateScope::EveryBox);
    }
    request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
}

/// The decoded image data of `fe_image`, if it has an image that has loaded.
pub(crate) fn image_data(fe_image: NodeRef) -> Option<DecodedImageDataRef> {
    svg_fe_image_state(fe_image)?.get()?.image_data()
}
