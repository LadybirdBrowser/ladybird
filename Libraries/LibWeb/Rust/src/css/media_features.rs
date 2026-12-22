/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::dom::node_ref::NodeRef;
use crate::layout::paint_timing::viewport_size_of_document;
use crate::stage::MainThread;

pub use libweb_css_parser::css::media_features::*;

/// The viewport of the navigable of `document`, or none where it has no navigable.
pub(crate) fn viewport_size(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<FfiViewportSize> {
    let (width, height) = viewport_size_of_document(main_thread, document)?;
    Some(FfiViewportSize {
        width: width.to_double(),
        height: height.to_double(),
    })
}
