/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Work a WebContent message can do ahead of main-thread dispatch, with only its own data and the client's chunks.

use crate::context_scene::PreparedVisualContextTree;
use crate::context_state::PreparedDisplayListInstallation;
use crate::display_list_chunk_stores::{DisplayListChunkStores, chunks_of_list_sent_whole};
use crate::host::WebContentClientId;
use crate::raster_host::FfiSharedMemoryMapper;
use libcompositing_rust::display_list::canvas_2d::{Canvas2DTapeSummary, drop_overwritten_draws_of_canvas_2d_tape};
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::display_list::raster_inside_context::RasterInsideContext;
use libcompositing_rust::display_list::storage::{DisplayListStorage, ListChunk, PackedChunkSize};
use libcompositing_rust::display_list::validate::{ValidationError, validate_canvas_2d_tape};
use libcompositing_rust::display_list::window::RecordedWindow;
use libcompositing_rust::font_description::FontDescription;
use libcompositing_rust::ipc_types::compositor_web_content_server::{self, messages::*};
use libcompositing_rust::ipc_types::{
    Compositing_Canvas2DCommandStreamSegment, Core_AnonymousBuffer, Gfx_ShareableBitmap, SharedDisplayList,
};
use libcompositing_rust::scrolling::{CompositorContextId, DisplayList, KeyboardScrollState, ScrollStateSnapshot};
use libcompositing_rust::visual_context::VisualContextTree;
use libgfx_rust::{Color, FloatPoint, IntSize};
use libipc_rust::wire::decode_message_header;
use libipc_rust::{Attachment, DecodeError, Decoder, EndpointMessage};
use std::sync::Arc;

pub enum PreparedWebContentMessage {
    DisplayList(Box<PreparedDisplayListUpdate>),
    VisualContextTree(Box<PreparedVisualContextUpdate>),
    RasterizeDisplayList(Gfx_ShareableBitmap, Box<PreparedRasterization>),
    RasterizeDisplayListWithoutReply(Gfx_ShareableBitmap, Box<PreparedRasterization>),
    CreateSnapshot(Box<PreparedSnapshot>),
    Canvas2dStream(
        Vec<FontDescription>,
        Result<Vec<PreparedCanvas2DSegment>, ValidationError>,
    ),
}

type PrepareMessage = fn(
    &mut Decoder<'_>,
    WebContentClientId,
    &DisplayListChunkStores,
    FfiSharedMemoryMapper,
) -> Result<PreparedWebContentMessage, DecodeError>;

impl PreparedWebContentMessage {
    fn preparation(message_id: i32) -> Option<PrepareMessage> {
        Some(match message_id {
            UpdateDisplayList::MESSAGE_ID => |decoder, client, stores, mapper| {
                Ok(Self::DisplayList(Box::new(PreparedDisplayListUpdate::new(
                    decoder.decode()?,
                    client,
                    stores,
                    |buffer, sizes| mapper.receive_display_list_chunks(buffer, sizes),
                ))))
            },
            UpdateVisualContextTree::MESSAGE_ID => |decoder, _, _, _| {
                Ok(Self::VisualContextTree(Box::new(PreparedVisualContextUpdate::new(
                    decoder.decode()?,
                ))))
            },
            RasterizeDisplayList::MESSAGE_ID => |decoder, _, _, mapper| {
                let message: RasterizeDisplayList = decoder.decode()?;
                Ok(Self::RasterizeDisplayList(
                    message.target_bitmap,
                    Box::new(PreparedRasterization::new(
                        message.fonts,
                        message.display_list,
                        message.visual_context_tree,
                        message.scroll_offsets,
                        None,
                        mapper,
                    )),
                ))
            },
            RasterizeDisplayListWithoutReply::MESSAGE_ID => |decoder, _, _, mapper| {
                let message: RasterizeDisplayListWithoutReply = decoder.decode()?;
                Ok(Self::RasterizeDisplayListWithoutReply(
                    message.target_bitmap,
                    Box::new(PreparedRasterization::new(
                        message.fonts,
                        message.display_list,
                        message.visual_context_tree,
                        message.scroll_offsets,
                        None,
                        mapper,
                    )),
                ))
            },
            CreateSnapshot::MESSAGE_ID => |decoder, _, _, mapper| {
                let message: CreateSnapshot = decoder.decode()?;
                Ok(Self::CreateSnapshot(Box::new(PreparedSnapshot {
                    token: message.token,
                    size: message.size,
                    rasterization: PreparedRasterization::new(
                        message.fonts,
                        message.display_list,
                        message.visual_context_tree,
                        message.scroll_offsets,
                        message.inside_context,
                        mapper,
                    ),
                })))
            },
            UpdateCanvas2dStream::MESSAGE_ID => |decoder, _, _, _| {
                let message: UpdateCanvas2dStream = decoder.decode()?;
                Ok(Self::Canvas2dStream(
                    message.fonts,
                    message.segments.into_iter().map(PreparedCanvas2DSegment::new).collect(),
                ))
            },
            _ => return None,
        })
    }

    pub fn handles(message_id: i32) -> bool {
        Self::preparation(message_id).is_some()
    }

    pub fn decode_and_prepare(
        bytes: &[u8],
        attachments: Vec<Attachment>,
        client: WebContentClientId,
        stores: &DisplayListChunkStores,
        mapper: FfiSharedMemoryMapper,
    ) -> Result<Self, DecodeError> {
        let mut decoder = Decoder::new(bytes, attachments);
        let (magic, id) = decode_message_header(&mut decoder)?;
        if magic != compositor_web_content_server::ENDPOINT_MAGIC {
            return Err(DecodeError::InvalidValue("endpoint magic"));
        }
        let prepare = Self::preparation(id).ok_or(DecodeError::InvalidValue("message ID"))?;
        prepare(&mut decoder, client, stores, mapper)
    }
}

pub struct PreparedCanvas2DSegment {
    pub canvas_id: CanvasId,
    pub tape: Vec<u8>,
    pub summary: Canvas2DTapeSummary,
    /// Whether the canvas shows what it drew once the tape is played.
    pub present: bool,
}

impl PreparedCanvas2DSegment {
    fn new(mut segment: Compositing_Canvas2DCommandStreamSegment) -> Result<Self, ValidationError> {
        validate_canvas_2d_tape(&segment.tape)?;
        drop_overwritten_draws_of_canvas_2d_tape(&mut segment.tape);
        Ok(Self {
            canvas_id: segment.canvas_id,
            summary: Canvas2DTapeSummary::of(&segment.tape),
            tape: segment.tape,
            present: segment.present,
        })
    }
}

pub struct PreparedDisplayListUpdate {
    pub context_id: CompositorContextId,
    pub fonts: Vec<FontDescription>,
    pub list: Result<Option<ListForContext>, DisplayListReceptionFailure>,
}

pub enum DisplayListReceptionFailure {
    Buffer(&'static str),
    Chunks(&'static str),
    Storage(&'static str),
}

pub struct ListForContext {
    pub storage: Arc<DisplayListStorage>,
    pub sent_chunk_count: usize,
    pub chunk_count: usize,
    pub for_resources: Result<ListForResources, ListConsistency>,
}

pub enum ListConsistency {
    Epoch { list: u64, tree: u64 },
    RecordedContexts,
}

pub struct ListForResources {
    pub image_frame_ids: Vec<u64>,
    pub install: Option<PreparedDisplayListInstallation>,
}

impl PreparedDisplayListUpdate {
    pub fn new(
        mut message: UpdateDisplayList,
        client: WebContentClientId,
        stores: &DisplayListChunkStores,
        receive: impl FnOnce(Core_AnonymousBuffer, &[PackedChunkSize]) -> Result<Vec<ListChunk>, &'static str>,
    ) -> Self {
        Self {
            context_id: message.context_id,
            fonts: std::mem::take(&mut message.fonts),
            list: Self::prepare_list(message, client, stores, receive),
        }
    }

    fn prepare_list(
        message: UpdateDisplayList,
        client: WebContentClientId,
        stores: &DisplayListChunkStores,
        receive: impl FnOnce(Core_AnonymousBuffer, &[PackedChunkSize]) -> Result<Vec<ListChunk>, &'static str>,
    ) -> Result<Option<ListForContext>, DisplayListReceptionFailure> {
        let context_id = message.context_id;
        let SharedDisplayList {
            chunks_in_paint_order,
            packed_chunks,
            packed_chunk_sizes,
            properties,
            async_scrolling_metadata,
        } = message.display_list;
        let sent = receive(packed_chunks, &packed_chunk_sizes).map_err(DisplayListReceptionFailure::Buffer)?;
        let sent_chunk_count = sent.len();
        // The list counts as one of the latest of its context on both ends even if it is later refused.
        let Some(chunks) = stores
            .take_in(client, context_id, sent, &chunks_in_paint_order)
            .map_err(DisplayListReceptionFailure::Chunks)?
        else {
            return Ok(None);
        };
        let chunk_count = chunks.len();
        let storage = DisplayListStorage::of_chunks(chunks).map_err(DisplayListReceptionFailure::Storage)?;

        let tree = message.visual_context_tree;
        let list_epoch = properties.compatible_visual_context_tree_structural_epoch;
        let for_resources = (|| {
            if list_epoch != tree.structural_epoch {
                return Err(ListConsistency::Epoch {
                    list: list_epoch,
                    tree: tree.structural_epoch,
                });
            }
            if !tree.display_list_contexts_are_valid(storage.runs()) {
                return Err(ListConsistency::RecordedContexts);
            }
            let image_frame_ids = image_frames_drawn(Some(&storage), &tree);
            let install = match properties.window.as_ref().map(RecordedWindow::from_ipc) {
                Some(None) => None,
                window => {
                    let display_list = DisplayList::new(
                        storage.clone(),
                        properties.id,
                        list_epoch,
                        async_scrolling_metadata,
                        properties.surface_clear_color,
                        properties.root_group_color,
                    )
                    .with_window(window.flatten());
                    let scene_tree = PreparedVisualContextTree::new(tree);
                    Some(PreparedDisplayListInstallation::new(
                        display_list,
                        scene_tree,
                        message.scroll_state,
                        message.keyboard_scroll_state,
                    ))
                }
            };
            Ok(ListForResources {
                image_frame_ids,
                install,
            })
        })();
        Ok(Some(ListForContext {
            storage,
            sent_chunk_count,
            chunk_count,
            for_resources,
        }))
    }
}

pub struct PreparedVisualContextUpdate {
    pub context_id: CompositorContextId,
    pub update: Option<VisualContextForInstall>,
}

pub struct VisualContextForInstall {
    pub tree: PreparedVisualContextTree,
    pub scroll_state: ScrollStateSnapshot,
    pub keyboard_scroll_state: KeyboardScrollState,
    pub image_frame_ids: Vec<u64>,
}

impl PreparedVisualContextUpdate {
    pub fn new(message: UpdateVisualContextTree) -> Self {
        let update = message.scroll_state.has_only_finite_offsets().then(|| {
            let mut scroll_state = message.scroll_state;
            scroll_state.set_node_count(message.visual_context_tree.spatial_nodes.len());
            let tree = PreparedVisualContextTree::new(message.visual_context_tree);
            let _ = scroll_state.world_transforms(&tree.published);
            VisualContextForInstall {
                image_frame_ids: image_frames_drawn(None, &tree.published),
                tree,
                scroll_state,
                keyboard_scroll_state: message.keyboard_scroll_state,
            }
        });
        Self {
            context_id: message.context_id,
            update,
        }
    }
}

pub struct PreparedRasterization {
    pub fonts: Vec<FontDescription>,
    pub rasterization: Result<Rasterization, RasterizationFailure>,
}

pub enum RasterizationFailure {
    Receive(&'static str),
    Misbehavior(&'static str),
    Skip(&'static str),
}

pub struct Rasterization {
    pub storage: Arc<DisplayListStorage>,
    pub tree: Arc<VisualContextTree>,
    pub scroll_offsets: Vec<FloatPoint>,
    pub inside_context: Option<(RasterInsideContext, Vec<bool>)>,
    pub image_frame_ids: Vec<u64>,
    pub root_group_color: Color,
}

pub struct PreparedSnapshot {
    pub token: u64,
    pub size: IntSize,
    pub rasterization: PreparedRasterization,
}

impl PreparedRasterization {
    fn new(
        fonts: Vec<FontDescription>,
        display_list: SharedDisplayList,
        tree: Arc<VisualContextTree>,
        scroll_offsets: Vec<FloatPoint>,
        inside_context: Option<RasterInsideContext>,
        mapper: FfiSharedMemoryMapper,
    ) -> Self {
        use RasterizationFailure::{Misbehavior, Receive, Skip};

        let SharedDisplayList {
            chunks_in_paint_order,
            packed_chunks,
            packed_chunk_sizes,
            properties,
            ..
        } = display_list;
        let rasterization = (|| {
            let storage = mapper
                .receive_display_list_chunks(packed_chunks, &packed_chunk_sizes)
                .and_then(|sent| chunks_of_list_sent_whole(sent, &chunks_in_paint_order))
                .and_then(DisplayListStorage::of_chunks)
                .map_err(Receive)?;
            if !scroll_offsets
                .iter()
                .all(|offset| offset.x.is_finite() && offset.y.is_finite())
            {
                return Err(Misbehavior(
                    "WebContent asked to rasterize a display list with scroll offsets that are not finite",
                ));
            }
            if properties.compatible_visual_context_tree_structural_epoch != tree.structural_epoch
                || !tree.display_list_contexts_are_valid(storage.runs())
            {
                return Err(Skip("Display list does not match its visual context tree"));
            }
            if let Some(inside_context) = inside_context {
                if !inside_context.is_valid_under(&tree) {
                    return Err(Misbehavior(
                        "WebContent asked to rasterize what a display list draws inside a context its tree does not hold",
                    ));
                }
                if inside_context
                    .composited_effect()
                    .is_some_and(|effect| !storage.effects_entered(&tree)[effect.0 as usize])
                {
                    return Err(Skip("Display list draws nothing inside the context to rasterize"));
                }
            }
            let inside_context =
                inside_context.map(|inside_context| (inside_context, inside_context.clips_left_to_composite(&tree)));
            let image_frame_ids = image_frames_drawn(Some(&storage), &tree);
            Ok(Rasterization {
                storage,
                tree,
                scroll_offsets,
                inside_context,
                image_frame_ids,
                root_group_color: properties.root_group_color,
            })
        })();
        Self { fonts, rasterization }
    }
}

fn image_frames_drawn(storage: Option<&DisplayListStorage>, tree: &VisualContextTree) -> Vec<u64> {
    let mut ids = storage.map_or_else(Vec::new, |storage| storage.summary().image_frame_ids.clone());
    tree.for_each_effects_filter_image_frame_id(&mut |id| ids.push(id));
    ids
}
