/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of the timeline of an SVG document fragment, which script can pause and seek, and whose current time
//! it can read, whether or not the fragment has an animation.

use libsnapshot_rust::{Refusal, Snapshot, SnapshotInParts, Writer};

use super::{Smil, SmilField, TimeContainer, ensure_smil, svg_time_container};
use crate::dom::bindings::main_thread_and_node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::stage::OnMainThread;
use core::cell::{Cell, RefCell};
use std::rc::Rc;

/// NB: The times are in milliseconds on the timeline of the document, which goes on where it was.
#[derive(Snapshot)]
pub struct SavedTimeline {
    #[snapshot("is paused")]
    pub(super) is_paused: bool,
    #[snapshot("paused time")]
    pub(super) paused_time: f64,
    #[snapshot("zero time")]
    pub(super) zero_time: f64,
}

impl SnapshotInParts for SmilField {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        match self.0.get().map(|smil| &**smil) {
            Some(Smil::Svg(time_container)) => {
                if let Some(time_container) = &*time_container.borrow() {
                    time_container.refuse_what_files_lack(writer);
                }
            }
            // NB: An animation element, which a document only keeps lists of, refuses the page itself.
            Some(Smil::AnimationElement(_) | Smil::Document(_)) | None => {}
        }
    }
}

impl SavedTimeline {
    pub(crate) fn of(svg: NodeRef) -> Option<Self> {
        svg_time_container(svg).map(|time_container| Self {
            is_paused: time_container.is_paused.get(),
            paused_time: time_container.paused_time.get(),
            zero_time: time_container.zero_time.get(),
        })
    }

    /// Gives `svg`, which is in no tree yet, its timeline, so that it defines no new one as it is inserted.
    pub fn restore(&self, cx: impl OnMainThread, svg: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, svg) = main_thread_and_node(cx, svg);
        if svg.class_id() != NodeClassId::SVGSVGElement {
            return Err(Refusal::damaged("an element that is no svg element has a timeline"));
        }
        let time_container = TimeContainer {
            has_begun: Cell::new(true),
            is_paused: Cell::new(self.is_paused),
            paused_time: Cell::new(self.paused_time),
            zero_time: Cell::new(self.zero_time),
            ..TimeContainer::default()
        };
        ensure_smil(&mut main_thread, svg, || {
            Smil::Svg(RefCell::new(Some(Rc::new(time_container))))
        });
        Ok(())
    }
}
