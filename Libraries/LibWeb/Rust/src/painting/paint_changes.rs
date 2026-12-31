/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the host writes of a document's paint state, as typed changes its render state applies to the arena: what the
//! user scrolled, what is selected, and the state of the chrome the host draws.

use super::ffi::ScrollDirection;
use super::host::{FfiCanvasPaintFacts, FfiFormControlPaintFacts, FfiNaturalSize, NavigableContainerPaintFacts};
use super::image_map_areas::PublishedImageMapArea;
use super::layer_image_paint_facts::LayerImagePaintFactsEntry;
use super::paint_read::GeometryRead;
use super::paintable_data::{
    FfiCustomHighlightReplacedEntry, FfiCustomHighlightTextEntry, FfiSearchTextRange, FfiSelectionEntry,
    FfiSpellingError, PaintableFlag,
};
use super::record::change_ticks::RowPaintChange;
use super::replaced_paint_facts::{ImagePaintFacts, ReplacedPaintFacts, VideoPaintFacts};
use super::selection::HighlightStyleRecords;
use super::visual_context::dirty::VisualContextBoxDirtyKind;
use crate::css::css_pixels::CssPixelPoint;
use crate::css::style::index::StyleAtomID;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::tree::StyleNodeID;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::view_transition_tree::view_transition_image_paint_facts;
use crate::html::decoded_image::DecodedImageDataRef;
use crate::html::form_controls::queue_form_control_paint_facts;
use crate::html::html_canvas_element;
use crate::html::html_video_element;
use crate::html::hyperlink::publish_associated_image_map_areas;
use crate::html::image_provider;
use crate::html::media_presentation::queue_video_paint_facts;
use crate::layout::LayoutNodeArena;
use crate::layout::document_of;
use crate::layout::generated_image::GeneratedImage;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::replaced_sizing::SizeWithAspectRatio;
use crate::layout::tree_update_marks::MarkedBox;
use crate::painting::image_content::ImageContent;
use crate::render_state::{ArenaChange, DocumentHost};
use crate::stage::MainThread;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::Arc;

/// One write of the host to a document's paint state.
pub(crate) enum PaintChange {
    /// What the navigable has scrolled the viewport to.
    SetViewportScrollOffset(CssPixelPoint),
    /// The device pixels per CSS pixel the document is painted with.
    SetDevicePixelsPerCssPixel(f64),
    /// The selection covers `entries`, between the offsets in its start and end text.
    ApplySelection {
        viewport: NodeSlotId,
        entries: Box<[FfiSelectionEntry]>,
        start_offset: usize,
        end_offset: usize,
    },
    /// Nothing is selected.
    ClearSelection {
        viewport: NodeSlotId,
    },
    /// The find-in-page matches are `ranges`, each covering its span of `entries`, between the offsets in its start
    /// and end text.
    ApplySearchText {
        viewport: NodeSlotId,
        ranges: Box<[FfiSearchTextRange]>,
        entries: Box<[FfiSelectionEntry]>,
    },
    /// No find-in-page match is highlighted.
    ClearSearchText,
    /// The runs the spellchecker flagged, each inside one DOM text.
    ApplySpellingErrors {
        viewport: NodeSlotId,
        errors: Box<[FfiSpellingError]>,
    },
    /// No text is flagged as misspelled.
    ClearSpellingErrors,
    /// The registered custom highlights and what of the document they cover.
    ApplyCustomHighlights {
        viewport: NodeSlotId,
        layers: Box<[StyleAtomID]>,
        text_entries: Box<[FfiCustomHighlightTextEntry]>,
        replaced_entries: Box<[FfiCustomHighlightReplacedEntry]>,
    },
    /// No custom highlight covers anything.
    ClearCustomHighlights,
    /// Whether a registered custom highlight holds a range.
    SetHasRegisteredCustomHighlightRanges(bool),
    /// The element's style changed: the rows that paint text under it take what `style_records`, the `::selection`,
    /// `::search-text` and `::spelling-error` records the host holds for it (zero for none), say highlighted text
    /// paints with.
    SyncHighlightPseudoStyles {
        element: StyleNodeID,
        style_records: HighlightStyleRecords,
    },
    /// The element's style changed. The rows that paint text under it take its `::highlight()` records by name.
    SyncCustomHighlightPseudoStyles {
        element: StyleNodeID,
        style_records: Box<[(StyleAtomID, u64)]>,
    },
    /// Whether the overlay scrollbar of the row in `direction` has faded out, so that it takes no pointer input.
    SetScrollbarHidden {
        node: NodeSlotId,
        direction: ScrollDirection,
        hidden: bool,
    },
    /// The images the row's background, mask and border image layers paint.
    SetLayerImagePaintFacts {
        node: NodeSlotId,
        entries: Vec<LayerImagePaintFactsEntry>,
    },
    /// What the replaced content of the box `target` names, and of the rows sharing its DOM node, paints. A row whose
    /// facts changed paints again.
    SetReplacedPaintFacts {
        target: MarkedBox,
        facts: ReplacedPaintFacts,
    },
    /// Replaced content facts that later facts replace.
    SupersededReplacedPaintFacts,
    /// The `<area>` elements of the image map the image `node` is associated with, in tree order.
    PublishImageMapAreas {
        node: NodeSlotId,
        areas: Box<[PublishedImageMapArea]>,
    },
    /// What the row's visual context is derived from changed.
    NoteVisualContextBoxDirty {
        node: NodeSlotId,
        kind: VisualContextBoxDirtyKind,
    },
    /// The visual context tree is built again whole before it is published next.
    RequestFullVisualContextRebuild(super::visual_context::dirty::VisualContextUpdateScope),
    VisualViewportChanged,
    /// The SVG paint resources the rows enrolled may have changed: they are synced again before they are painted next.
    SvgPaintResourcesChanged,
    /// Whether the document's recordings are traced.
    SetRecordingTraceEnabled(bool),
    /// The updates of the document's visual context tree are traced from now on.
    BeginVisualContextTrace,
    /// The host published the recording `output` and takes it in as the document's last.
    TakeInRecording {
        output: Arc<super::record::RecordingOutput>,
        publishes_recording: bool,
    },
}

impl PaintChange {
    /// How far the change may write the rows. Noting what the visual context tree is to be updated for writes nothing
    /// the rows answer before the tree is updated.
    pub(crate) fn row_write(&self) -> crate::render_state::RowWrite {
        match self {
            Self::VisualViewportChanged
            | Self::NoteVisualContextBoxDirty { .. }
            | Self::RequestFullVisualContextRebuild(_) => crate::render_state::RowWrite::None,
            _ => crate::render_state::RowWrite::Rows,
        }
    }

    /// Applies the change to `arena`, the arena of the document it was queued for.
    pub(crate) fn apply(self, arena: &mut LayoutNodeArena) {
        match self {
            Self::VisualViewportChanged => arena.paint_state_mut().hover_may_be_stale = true,
            Self::SetViewportScrollOffset(offset) => arena.set_viewport_scroll_offset(offset),
            Self::SetDevicePixelsPerCssPixel(scale) => arena.set_device_pixels_per_css_pixel(scale),
            Self::ApplySelection {
                viewport,
                entries,
                start_offset,
                end_offset,
            } => {
                if !arena.paintable_row_is_populated(viewport) {
                    return;
                }
                let selection =
                    super::selection::apply(&mut arena.paintable_rows_mut(), &entries, start_offset, end_offset);
                arena.paint_state_mut().selection = Some(Arc::new(selection));
            }
            Self::ClearSelection { viewport } => {
                if arena.paintable_row_is_populated(viewport) {
                    super::selection::clear(&mut arena.paintable_rows_mut());
                }
            }
            Self::ApplySearchText {
                viewport,
                ranges,
                entries,
            } => {
                if arena.paintable_row_is_populated(viewport) {
                    super::selection::apply_search_text(&mut arena.paintable_rows_mut(), &ranges, &entries);
                }
            }
            Self::ClearSearchText => super::selection::clear_search_text(&mut arena.paintable_rows_mut()),
            Self::ApplySpellingErrors { viewport, errors } => {
                if arena.paintable_row_is_populated(viewport) {
                    super::selection::apply_spelling_errors(&mut arena.paintable_rows_mut(), &errors);
                }
            }
            Self::ClearSpellingErrors => super::selection::clear_spelling_errors(&mut arena.paintable_rows_mut()),
            Self::ApplyCustomHighlights {
                viewport,
                layers,
                text_entries,
                replaced_entries,
            } => {
                if arena.paintable_row_is_populated(viewport) {
                    super::selection::apply_custom_highlights(
                        &mut arena.paintable_rows_mut(),
                        &layers,
                        &text_entries,
                        &replaced_entries,
                    );
                }
            }
            Self::ClearCustomHighlights => super::selection::clear_custom_highlights(&mut arena.paintable_rows_mut()),
            Self::SetHasRegisteredCustomHighlightRanges(has_ranges) => {
                arena.paint_state_mut().has_registered_custom_highlight_ranges = has_ranges;
            }
            Self::SyncHighlightPseudoStyles { element, style_records } => {
                super::selection::sync_highlight_pseudo_styles(arena, element, style_records);
            }
            Self::SyncCustomHighlightPseudoStyles { element, style_records } => {
                super::selection::sync_custom_highlight_pseudo_styles(arena, element, &style_records);
            }
            Self::SetScrollbarHidden {
                node,
                direction,
                hidden,
            } => {
                let mut rows = arena.paintable_rows_mut();
                if !rows.paintable_row_is_populated(node) {
                    return;
                }
                let flag = match direction {
                    ScrollDirection::Horizontal => PaintableFlag::HorizontalScrollbarHidden,
                    ScrollDirection::Vertical => PaintableFlag::VerticalScrollbarHidden,
                };
                if rows.paintable_data(node).has_flag(flag) == hidden {
                    return;
                }
                rows.paintable_data_mut(node).set_flag(flag, hidden);
                rows.note_paint_change(node, RowPaintChange::HIT_TESTING);
                arena.paint_state_mut().hover_may_be_stale = true;
            }
            Self::SetLayerImagePaintFacts { node, entries } => {
                arena.set_layer_image_paint_facts(node, entries);
            }
            Self::SetReplacedPaintFacts { target, facts } => arena.set_replaced_paint_facts(target, facts),
            Self::SupersededReplacedPaintFacts => {}
            Self::PublishImageMapAreas { node, areas } => {
                if arena.image_map_areas_mut().publish(node, areas) {
                    arena.paint_state_mut().hover_may_be_stale = true;
                }
            }
            Self::NoteVisualContextBoxDirty { node, kind } => {
                if arena.paintable_row_is_populated(node) {
                    arena.note_visual_context_box_dirty(node, kind);
                    // A table box's wrapper carries some of its properties, such as its clip and what makes
                    // its stacking context. Look it up here so the host need not read back a layout snapshot
                    // to find the parent of every restyled box.
                    if let Some(parent) = arena.table_wrapper_of(node)
                        && arena.paintable_row_is_populated(parent)
                    {
                        arena.note_visual_context_box_dirty(parent, kind);
                    }
                }
            }
            Self::RequestFullVisualContextRebuild(scope) => arena.request_full_visual_context_rebuild(scope),
            Self::SvgPaintResourcesChanged => {
                arena.svg_paint_resources_mut().note_changed();
            }
            Self::SetRecordingTraceEnabled(enabled) => arena.paint_state_mut().trace_recordings = enabled,
            Self::BeginVisualContextTrace => {
                arena.paint_state_mut().visual_context.trace = Some(Default::default());
            }
            Self::TakeInRecording {
                output,
                publishes_recording,
            } => {
                super::record::publish::take_in_recording(arena, output, publishes_recording);
            }
        }
    }
}

/// Queues `change` for the render state of `host`'s document.
pub(crate) fn queue(host: &DocumentHost, change: PaintChange) {
    host.queue_change(ArenaChange::Paint(change));
}

pub(crate) fn set_viewport_scroll_offset(host: &DocumentHost, offset: CssPixelPoint) {
    host.note_scrolled_since_layout_update();
    queue(host, PaintChange::SetViewportScrollOffset(offset));
}

/// Hands the render state the device pixels per CSS pixel the document is painted with, where they changed.
pub(crate) fn publish_device_pixels_per_css_pixel(host: &DocumentHost, scale: f64) {
    if host.replace_published_device_pixels_per_css_pixel(scale) != scale {
        queue(host, PaintChange::SetDevicePixelsPerCssPixel(scale));
    }
}

/// Hands the render state the boxes the selection highlights, ending in a range from `start_offset` to `end_offset`.
pub(crate) fn apply_selection(
    host: &DocumentHost,
    viewport: NodeSlotId,
    entries: Box<[FfiSelectionEntry]>,
    start_offset: usize,
    end_offset: usize,
) {
    let change = PaintChange::ApplySelection {
        viewport,
        entries,
        start_offset,
        end_offset,
    };
    queue(host, change);
}

pub(crate) fn clear_selection(host: &DocumentHost, viewport: NodeSlotId) {
    queue(host, PaintChange::ClearSelection { viewport });
}

/// Hands the render state the boxes the find-in-page matches `ranges` highlight.
pub(crate) fn apply_search_text(
    host: &DocumentHost,
    viewport: NodeSlotId,
    ranges: Box<[FfiSearchTextRange]>,
    entries: Box<[FfiSelectionEntry]>,
) {
    host.host_tables().shows_search_text.set(!ranges.is_empty());
    let change = PaintChange::ApplySearchText {
        viewport,
        ranges,
        entries,
    };
    queue(host, change);
}

pub(crate) fn clear_search_text(host: &DocumentHost) {
    // Rows that show no search text have none to clear, which spares the write that would leave the rows the host
    // holds stale.
    if !host.host_tables().shows_search_text.replace(false) {
        return;
    }
    queue(host, PaintChange::ClearSearchText);
}

/// Hands the render state the boxes of the text the spelling markers `errors` mark.
pub(crate) fn apply_spelling_errors(host: &DocumentHost, viewport: NodeSlotId, errors: Box<[FfiSpellingError]>) {
    host.host_tables().shows_spelling_errors.set(!errors.is_empty());
    queue(host, PaintChange::ApplySpellingErrors { viewport, errors });
}

pub(crate) fn clear_spelling_errors(host: &DocumentHost) {
    // Rows that show no spelling errors have none to clear.
    if !host.host_tables().shows_spelling_errors.replace(false) {
        return;
    }
    queue(host, PaintChange::ClearSpellingErrors);
}

/// Hands the render state the boxes the custom highlights of `layers` highlight.
pub(crate) fn apply_custom_highlights(
    host: &DocumentHost,
    viewport: NodeSlotId,
    layers: Box<[StyleAtomID]>,
    text_entries: Box<[FfiCustomHighlightTextEntry]>,
    replaced_entries: Box<[FfiCustomHighlightReplacedEntry]>,
) {
    let tables = host.host_tables();
    tables
        .shows_custom_highlights
        .set(!text_entries.is_empty() || !replaced_entries.is_empty());
    let change = PaintChange::ApplyCustomHighlights {
        viewport,
        layers,
        text_entries,
        replaced_entries,
    };
    queue(host, change);
}

pub(crate) fn clear_custom_highlights(host: &DocumentHost) {
    // Rows that show no custom highlights have none to clear.
    if !host.host_tables().shows_custom_highlights.replace(false) {
        return;
    }
    queue(host, PaintChange::ClearCustomHighlights);
}

pub(crate) fn set_has_registered_custom_highlight_ranges(host: &DocumentHost, has_ranges: bool) {
    queue(host, PaintChange::SetHasRegisteredCustomHighlightRanges(has_ranges));
}

pub(crate) fn custom_highlight_row_generation(host: &DocumentHost, read: &crate::render_state::BegunRead) -> u64 {
    super::ffi::read_arena(host, read, (), |arena, ()| {
        arena.paint_state().custom_highlight_row_generation
    })
}

/// The generation of the `user-select` of the rows.
pub(crate) fn user_select_generation(host: &DocumentHost, read: &crate::render_state::BegunRead) -> u64 {
    super::ffi::read_arena(host, read, (), |arena, ()| arena.paint_state().user_select_generation)
}

pub(crate) fn render_state_sync_highlight_pseudo_styles(
    host: &DocumentHost,
    element: u32,
    selection_style_record: u64,
    search_text_style_record: u64,
    search_text_current_style_record: u64,
    spelling_error_style_record: u64,
) {
    let Some(element) = StyleNodeID::from_raw(element) else {
        return;
    };
    let change = PaintChange::SyncHighlightPseudoStyles {
        element,
        style_records: [
            selection_style_record,
            search_text_style_record,
            search_text_current_style_record,
            spelling_error_style_record,
        ],
    };
    queue(host, change);
}

pub(crate) fn set_scrollbar_hidden(host: &DocumentHost, node: NodeSlotId, direction: ScrollDirection, hidden: bool) {
    let change = PaintChange::SetScrollbarHidden {
        node,
        direction,
        hidden,
    };
    queue(host, change);
}

/// The images the background, mask and border image layers of the row `node` paint are `entries`.
pub(crate) fn set_layer_image_paint_facts(
    host: &DocumentHost,
    node: NodeSlotId,
    entries: Vec<LayerImagePaintFactsEntry>,
) {
    // A row the host gave no facts has none to clear, which spares the write that would leave the rows the host holds
    // stale.
    let mut rows_with_facts = host.host_tables().rows_with_layer_image_paint_facts.borrow_mut();
    if entries.is_empty() {
        if !rows_with_facts.remove(&node) {
            return;
        }
    } else {
        rows_with_facts.insert(node);
    }
    drop(rows_with_facts);
    queue(host, PaintChange::SetLayerImagePaintFacts { node, entries });
}

fn queue_replaced_paint_facts(host: &DocumentHost, target: MarkedBox, facts: ReplacedPaintFacts) {
    queue(host, PaintChange::SetReplacedPaintFacts { target, facts });
}

/// The checkbox or radio button with `element` paints by `facts` now.
pub(crate) fn set_form_control_paint_facts(host: &DocumentHost, element: StyleNodeID, facts: FfiFormControlPaintFacts) {
    queue_replaced_paint_facts(
        host,
        MarkedBox::Node(Some(element)),
        ReplacedPaintFacts::FormControl(facts),
    );
}

/// The canvas paints its surface's content of this size and generation now: where that changed, so does what its box
/// paints.
pub(crate) fn set_canvas_paint_facts(host: &DocumentHost, element: StyleNodeID, facts: FfiCanvasPaintFacts) {
    queue_replaced_paint_facts(host, MarkedBox::Node(Some(element)), ReplacedPaintFacts::Canvas(facts));
}

/// The navigable container paints the compositor context of its content, if it has one: where that changed, so does
/// what its row paints.
pub(crate) fn set_navigable_container_paint_facts(
    host: &DocumentHost,
    node: NodeSlotId,
    facts: NavigableContainerPaintFacts,
) {
    let facts = ReplacedPaintFacts::NavigableContainer(facts);
    queue_replaced_paint_facts(host, MarkedBox::Row(node), facts);
}

/// The element with `element` shows the image that `facts` describes in its image box now.
pub(crate) fn set_element_image_paint_facts(host: &DocumentHost, element: StyleNodeID, facts: ImagePaintFacts) {
    queue_replaced_paint_facts(host, MarkedBox::Node(Some(element)), ReplacedPaintFacts::Image(facts));
}

/// The facts of the image the element `element` shows in its image box, or none for an element that shows no image
/// there.
fn shown_image_paint_facts(element: NodeRef) -> Option<ImagePaintFacts> {
    if let Some(facts) = view_transition_image_paint_facts(element) {
        return Some(facts);
    }
    let (image_data, natural_size) = image_provider::shown_image(element)?;
    let (preserve_aspect_ratio_align, preserve_aspect_ratio_meet_or_slice) =
        image_provider::shown_image_preserve_aspect_ratio(element);
    Some(ImagePaintFacts {
        natural: SizeWithAspectRatio::from_ffi(&natural_size),
        content: image_data.map_or(ImageContent::None, DecodedImageDataRef::content),
        preserve_aspect_ratio_align,
        preserve_aspect_ratio_meet_or_slice,
    })
}

/// The image of the element `element`, whose style node is `node`, is the one it shows in its image box, which its box
/// shows unless the box owns the provider of an image of its own.
pub(crate) fn queue_shown_image_paint_facts(host: &DocumentHost, node: StyleNodeID, element: NodeRef) {
    let facts = shown_image_paint_facts(element).expect("the element shows an image in an image box");
    queue_replaced_paint_facts(host, MarkedBox::Node(Some(node)), ReplacedPaintFacts::Image(facts));
}

/// The facts of the image of generated content `image` that a box shows.
fn generated_image_paint_facts(image: &GeneratedImage) -> ImagePaintFacts {
    ImagePaintFacts {
        natural: SizeWithAspectRatio::from_ffi(&image.shown_natural_size()),
        content: image
            .image_data()
            .map_or(ImageContent::None, DecodedImageDataRef::content),
        ..ImagePaintFacts::default()
    }
}

/// The image box `node` shows the image of generated content `image`.
pub(crate) fn queue_generated_image_paint_facts(host: &DocumentHost, node: NodeSlotId, image: &GeneratedImage) {
    queue_replaced_paint_facts(
        host,
        MarkedBox::Row(node),
        ReplacedPaintFacts::Image(generated_image_paint_facts(image)),
    );
}

/// Has the box `row` of `kind` paint what the node `node` it stands for, if any, shows beside its style.
// NB: A box a layout built beside the removal of its element has no DOM node left to take facts from. It paints from
//     its style until the removal takes it away.
pub(crate) fn queue_paint_facts_of_node(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    row: NodeSlotId,
    kind: NodeKind,
    node: Option<NodeRef>,
) {
    // NB: An image with no map has no image map areas to write: a row starts out with no areas, and when an image loses
    //     its map, the document's publication pass clears what its row had.
    if let Some(image) = node.filter(|node| node.class_id() == NodeClassId::HTMLImageElement) {
        publish_associated_image_map_areas(main_thread, host, row, image);
    }
    // NB: kind_takes_paint_facts_from_element() lists these kinds, and the two must stay in sync.
    match (kind, node) {
        (NodeKind::CheckBox | NodeKind::RadioButton, Some(input)) => queue_form_control_paint_facts(main_thread, input),
        (NodeKind::CanvasBox, Some(canvas)) => html_canvas_element::queue_paint_facts(main_thread, canvas),
        (NodeKind::ImageBox | NodeKind::SVGImageBox, _) => {
            // The box shows the image of generated content it owns, or else the one its element shows.
            let generated = host.host_tables().with_owned_image(row, generated_image_paint_facts);
            let element = node.filter(|node| node.is_element());
            if let Some(facts) = generated.or_else(|| shown_image_paint_facts(element?)) {
                queue_replaced_paint_facts(host, MarkedBox::Row(row), ReplacedPaintFacts::Image(facts));
            }
            request_document_repaint(main_thread, document_of(host), DisplayListInvalidation::PaintCommands);
        }
        (NodeKind::VideoBox, Some(video)) => {
            queue_video_paint_facts(main_thread, video);
            request_document_repaint(main_thread, document_of(host), DisplayListInvalidation::PaintCommands);
        }
        _ => {}
    }
}

/// Writes the natural size of the C++ HTML::DecodedImageData `image_data` to `natural_size`: that of the option of an
/// image-set() at `resolution` it is the image of, or its own where that is 0.
///
/// # Safety
///
/// `image_data` must be live decoded image data, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_image_data_natural_size(
    image_data: NonNull<c_void>,
    resolution: f64,
    natural_size: &mut FfiNaturalSize,
) {
    // SAFETY: Guaranteed by the caller.
    *natural_size = unsafe { DecodedImageDataRef::from_cell(image_data) }.natural_size_at(resolution);
}

/// The facts of the poster frame of the video element `video`, if it has one.
///
pub(crate) fn poster_frame_paint_facts(video: NodeRef) -> Option<ImagePaintFacts> {
    let image_data = html_video_element::poster_frame(video)?;
    Some(ImagePaintFacts {
        natural: SizeWithAspectRatio::from_ffi(&image_data.natural_size()),
        content: image_data.content(),
        ..Default::default()
    })
}

/// The C++ HTML::DecodedImageData that the element `element` shows in its image box, or null, with the natural size it
/// shows it at in `natural_size`. Answers in `shows_image` whether the element shows an image in an image box at all.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_element_shown_image(
    element: EntryNode<'_>,
    natural_size: &mut FfiNaturalSize,
    shows_image: &mut bool,
) -> *mut c_void {
    let Some((image_data, shown_natural_size)) = image_provider::shown_image(element.enter().1) else {
        *shows_image = false;
        return core::ptr::null_mut();
    };
    *shows_image = true;
    *natural_size = shown_natural_size;
    image_data.map_or(core::ptr::null_mut(), |image_data| image_data.cell().as_ptr())
}

/// The video with `element` paints by `facts` now.
pub(crate) fn set_video_paint_facts(host: &DocumentHost, element: StyleNodeID, facts: VideoPaintFacts) {
    queue_replaced_paint_facts(host, MarkedBox::Node(Some(element)), ReplacedPaintFacts::Video(facts));
}

/// Publishes `areas`, the areas of the image map the image `node` is associated with.
pub(crate) fn publish_image_map_areas(host: &DocumentHost, node: NodeSlotId, areas: Vec<PublishedImageMapArea>) {
    queue(
        host,
        PaintChange::PublishImageMapAreas {
            node,
            areas: areas.into_boxed_slice(),
        },
    );
}

/// Notes a style change of `node` for its visual contexts: one that changes their structure, or only their values.
pub(crate) fn render_state_note_visual_context_style_change(
    host: &DocumentHost,
    node: NodeSlotId,
    changes_structure: bool,
) {
    let kind = if changes_structure {
        VisualContextBoxDirtyKind::StyleStructuralChange
    } else {
        VisualContextBoxDirtyKind::StyleValueChange
    };
    queue(host, PaintChange::NoteVisualContextBoxDirty { node, kind });
    host.paint_preparation().visual_contexts_need_update.set(true);
}

pub(crate) fn visual_context_request_full_rebuild(
    host: &DocumentHost,
    scope: crate::painting::visual_context::dirty::VisualContextUpdateScope,
) {
    queue(host, PaintChange::RequestFullVisualContextRebuild(scope));
    host.paint_preparation().visual_contexts_need_update.set(true);
}

pub(crate) fn set_recording_trace_enabled(host: &DocumentHost, enabled: bool) {
    queue(host, PaintChange::SetRecordingTraceEnabled(enabled));
}

pub(crate) fn begin_visual_context_trace(host: &DocumentHost) {
    queue(host, PaintChange::BeginVisualContextTrace);
}

/// The lines of what the updates of the visual context tree of `host`'s document did since the trace began, which stops
/// tracing.
pub(crate) fn take_visual_context_trace(
    host: &DocumentHost,
    wait: impl crate::render_state::RenderWait,
) -> Vec<crate::painting::visual_context::trace::TraceLine> {
    crate::layout::host_reads::read_arena(host, wait, (), |arena, ()| {
        arena
            .paint_state_mut()
            .visual_context
            .trace
            .take()
            .map(|trace| trace.lines)
            .unwrap_or_default()
    })
}
