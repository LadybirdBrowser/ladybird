/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What elements give the natural size of their replaced content, which layout resolves against the style of their
//! boxes: what their attributes say, or the size of what they have loaded.

use super::arrival_walk::identified_host;
use super::boundary::StyleChange;
use super::inputs::{NaturalSize, ReplacedContentInput};
use crate::dom::element_core::{
    INPUT_TYPE_STATE_EMAIL, INPUT_TYPE_STATE_IMAGE_BUTTON, INPUT_TYPE_STATE_NUMBER, INPUT_TYPE_STATE_PASSWORD,
    INPUT_TYPE_STATE_RANGE, INPUT_TYPE_STATE_SEARCH, INPUT_TYPE_STATE_TELEPHONE, INPUT_TYPE_STATE_TEXT,
    INPUT_TYPE_STATE_URL,
};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::image_provider::shown_image;
use crate::html::input_state::{INPUT_FACT_HAS_DATE_PICKER, facts, type_state};
use crate::html::navigable_container::natural_size_of_shown_content_document;
use crate::html::{file_input, html_canvas_element, html_text_area_element, html_video_element, input};
use crate::render_state::ArenaChange;
use crate::stage::MainThread;

/// The natural size of an image box: that of its image, or zero while no image is available.
fn image_natural_size(element: NodeRef) -> ReplacedContentInput {
    ReplacedContentInput::NaturalSize(match shown_image(element) {
        Some((Some(_), natural_size)) => natural_size.into(),
        _ => NaturalSize {
            width: Some(0),
            height: Some(0),
            aspect_ratio: None,
        },
    })
}

fn input_element_input(main_thread: &mut MainThread<'_>, element: NodeRef) -> ReplacedContentInput {
    let type_state = type_state(element);
    match type_state {
        // An image button's box is an image box, which no size attribute sizes.
        INPUT_TYPE_STATE_IMAGE_BUTTON => return image_natural_size(element),
        INPUT_TYPE_STATE_RANGE => return ReplacedContentInput::RangeInput,
        _ => {}
    }
    let number_size = input::number_input_size_in_characters(main_thread, element);
    ReplacedContentInput::Input {
        size: number_size.unwrap_or_else(|| input::size(main_thread, element)),
        is_text_entry: matches!(
            type_state,
            INPUT_TYPE_STATE_TEXT
                | INPUT_TYPE_STATE_SEARCH
                | INPUT_TYPE_STATE_URL
                | INPUT_TYPE_STATE_TELEPHONE
                | INPUT_TYPE_STATE_EMAIL
                | INPUT_TYPE_STATE_PASSWORD
                | INPUT_TYPE_STATE_NUMBER
        ),
        include_number_stepper: number_size.is_some(),
        applies_middle_ellipsis: file_input::should_apply_middle_ellipsis(element),
        is_sized_by_its_fields: facts(type_state) & INPUT_FACT_HAS_DATE_PICKER != 0,
    }
}

fn replaced_content_input(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<ReplacedContentInput> {
    Some(match element.class_id() {
        NodeClassId::HTMLTextAreaElement => ReplacedContentInput::TextArea {
            cols: html_text_area_element::cols(main_thread, element),
            rows: html_text_area_element::rows(main_thread, element),
        },
        NodeClassId::HTMLImageElement => image_natural_size(element),
        // An embed or object representing its content navigable is sized from the SVG document it shows.
        NodeClassId::HTMLEmbedElement | NodeClassId::HTMLObjectElement => {
            match natural_size_of_shown_content_document(element) {
                Some(natural_size) => ReplacedContentInput::NaturalSize(natural_size.into()),
                None => image_natural_size(element),
            }
        }
        NodeClassId::HTMLInputElement => input_element_input(main_thread, element),
        NodeClassId::HTMLVideoElement => {
            ReplacedContentInput::NaturalSize(html_video_element::natural_size(element).into())
        }
        // An SVG <image> takes its image's natural size as the image reports it, and the default object size once
        // something has decoded.
        NodeClassId::SVGImageElement => match shown_image(element)? {
            (Some(_), natural_size) => ReplacedContentInput::DecodedSvgImage(natural_size.into()),
            (None, natural_size) => ReplacedContentInput::NaturalSize(natural_size.into()),
        },
        NodeClassId::HTMLCanvasElement => ReplacedContentInput::Canvas {
            width: html_canvas_element::width(main_thread, element),
            height: html_canvas_element::height(main_thread, element),
        },
        _ => return None,
    })
}

/// Records what the natural size of the replaced content of `element` is worked out from, once the element has an
/// identity.
pub(crate) fn record_replaced_content_input(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let Some(host) = identified_host(&element) else {
        return;
    };
    if let Some(input) = replaced_content_input(main_thread, element) {
        let node = element.style_node_id().expect("an identified element has a style node");
        host.queue_change(ArenaChange::Style(StyleChange::SetElementReplacedContentInput {
            node,
            input,
        }));
    }
}
