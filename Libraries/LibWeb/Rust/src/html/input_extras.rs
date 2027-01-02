/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that only input elements of some types keep, in the rarer extras of the element, see dom/rare_extras.rs.
//! An input that never needed any keeps none.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;

use libgc_api::Trace;
use libsnapshot_rust::SnapshotInParts;

use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::trace::InterfaceObjectMember;
use crate::html::data_list_suggestions::ShownSuggestions;
use crate::html::image_button::ImageButtonState;
use crate::html::input_shadow_tree::InputShadowParts;
use crate::stage::MainThread;

/// The state of an input element that only inputs of some types keep.
#[derive(Default)]
pub(crate) struct InputExtras {
    /// https://html.spec.whatwg.org/multipage/input.html#concept-input-type-image-coordinate
    pub(crate) selected_coordinate: Cell<(i32, i32)>,
    /// The positions of the ticks that a range input shows for the suggestions of its suggestions source element, as
    /// percentages of its range.
    pub(crate) slider_tick_positions: RefCell<Vec<f64>>,
    pub(crate) image_button: ImageButtonState,
    pub(crate) shadow_parts: InputShadowParts,
    pub(crate) shown_suggestions: ShownSuggestions,
    /// The FileList of the selected files, or null while nothing has needed one.
    /// https://html.spec.whatwg.org/multipage/input.html#concept-input-type-file-selected
    pub(crate) selected_files: InterfaceObjectMember,
}

/// The state of an input element that only inputs of some types keep, which an input that never needed any keeps none
/// of.
#[derive(Default, SnapshotInParts)]
pub(crate) struct InputExtrasField(#[snapshot(refused = "the state of an input element")] OnceCell<Box<InputExtras>>);

// SAFETY: Visits the state of an image button, the parts of the shadow tree and the selected files in place, in memory
//         that the input owns until it is destroyed. The other fields hold no cells.
unsafe impl Trace for InputExtrasField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(extras) = self.0.get() {
            extras.image_button.trace(visitor);
            extras.shadow_parts.trace(visitor);
            extras.selected_files.trace(visitor);
        }
    }
}

/// The extras of `input`, an input element, if it ever needed any.
pub(crate) fn input_extras<'a>(input: NodeRef) -> Option<&'a InputExtras> {
    rare_extras(input)?
        .rarer()?
        .input_extras
        .0
        .get()
        .map(|extras| &**extras)
}

/// The extras of `input`, an input element, which are allocated if it has none yet.
pub(crate) fn ensure_input_extras<'a>(main_thread: &mut MainThread<'_>, input: NodeRef) -> &'a InputExtras {
    ensure_rare_extras(main_thread, input)
        .ensure_rarer()
        .input_extras
        .0
        .get_or_init(Box::default)
}

/// The selected coordinate of `input`, an input element in the Image Button state.
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-type-image-coordinate
pub(crate) fn selected_coordinate(input: NodeRef) -> (i32, i32) {
    input_extras(input).map_or((0, 0), |extras| extras.selected_coordinate.get())
}

/// The selected coordinate of `input`, an input element in the Image Button state, as the concatenation of x, ",", and
/// y.
pub(crate) fn selected_coordinate_string(input: NodeRef) -> ak::Utf16String {
    let (x, y) = selected_coordinate(input);
    ak::Utf16String::from_ascii(format!("{x},{y}").as_bytes())
}
