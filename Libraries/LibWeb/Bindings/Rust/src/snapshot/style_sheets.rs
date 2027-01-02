/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The style sheets of the document, in the order in which it has them.

use libsnapshot_rust::{Loader, Refusal, SnapshotField, Wire, Writer};

use super::{PageLoader, PageWriter};

/// FIXME: Have them in the file. Until then, a style element refuses the page, see saved_node::CLASSES_OF_SAVED_ELEMENTS,
///        and so do adopted style sheets, see DocumentCore.
pub(super) struct SavedStyleSheets;

impl SavedStyleSheets {
    pub(super) fn of(_page: &PageWriter<'_>) -> Self {
        Self
    }

    /// Gives them back in Stage::StyleSheets.
    pub(super) fn restore(self, _page: &PageLoader<'_>) {}
}

impl SnapshotField for SavedStyleSheets {
    fn wire() -> Wire {
        Wire::NOTHING
    }

    fn write(&self, _: &mut Writer<'_>) {}

    fn read(_: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self)
    }
}
