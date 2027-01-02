/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The stubs of the messages of WebContent and of a presentation that reach the scroll and input logic: what their
//! sender may ask for, and the answer a synchronous one gets.

use super::placeholder_canvases::PlaceholderCanvasCommit;
use super::presenting::PresentationCapabilities;
use super::registrations::Source;
use super::{CompositorCore, ContextOwnerCheckResult};
use crate::async_scroll_update_outbox::FIRST_OPERATION_ID_THE_MAIN_THREAD_REQUESTS;
use crate::canvas_2d_contexts::ContextCreation;
use crate::canvas_capture::CapturedContent;
use crate::client_work_queues::Completed;
use crate::context_state::{ContextState, ParentLinkMaker};
use crate::host::{PresentationId, WebContentClientId};
use crate::prepared_web_content::{
    DisplayListReceptionFailure, ListConsistency, PreparedDisplayListUpdate, PreparedRasterization, PreparedSnapshot,
    PreparedVisualContextUpdate, PreparedWebContentMessage, Rasterization, RasterizationFailure,
};
use crate::raster_host::SharedMemory;
use crate::resources::DrawnResources;
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange};
use crate::webgl::host::{ContextOptions, MappedMemory};
use crate::webgl::replay::ReplayError;
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::display_list::raster_caches::RasterCaches;
use libcompositing_rust::display_list::raster_inside_context::MAXIMUM_SNAPSHOT_LENGTH;
use libcompositing_rust::display_list::replay::{
    OpaqueSurface, OpaqueVideoFrame, ReplayCanvas, ReplayFrame, ReplayPainter, ReplaySelection, replay_display_list,
};
use libcompositing_rust::ipc_types::compositor_control_server::messages::{
    AwaitSynchronizedResizeFrame, AwaitSynchronizedResizeFrameResponse, BeginSynchronizedResize,
    CommitSynchronizedResize, CommitSynchronizedResizeResponse, ConnectRenderClock, ConnectVideoPresentation,
    ConnectWebContent, Crash, CreateContext, CreatePresentationConnection, CreatePresentationConnectionResponse,
    CreateRemoteLayer, DestroyRemoteLayer, DidRefreshDisplay, DisconnectWebContent, FinishReconnecting, NestContext,
    ParentContextForTesting, ParentContextForTestingResponse, SetContextPresentsFromCpuMemory,
    SetContextScalesFramesToFit, SetContextVisibility, SetDisplayMetadata, SetFontService, SetRemoteLayerFit,
    SetRemoteLayerOfContext, SetUiOverlays, SetWindowServerMayShowHighDynamicRange, ShowContextInRemoteLayer,
    TakeScreenshot, TakeScreenshotResponse, WaitForEarlierMessages, WaitForEarlierMessagesResponse,
};
use libcompositing_rust::ipc_types::compositor_presentation_client::messages::{
    DidCreateRemoteLayer, DidNotDispatchInputEvent,
};
use libcompositing_rust::ipc_types::compositor_presentation_server::messages::{
    HandleAndDispatchKeyEvent, HandleAndDispatchMouseEvent, HandleAndDispatchPinchEvent, PresentedBitmapReadyToPaint,
    SetReducesMotion, SetScrollbarTrackPressJumps, SetScrollbarsAlwaysShown, TakeFrameSnapshot,
    TakeFrameSnapshotResponse,
};
use libcompositing_rust::ipc_types::compositor_web_content_client::messages::DidLoseCompositor;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    AddVideoSink, AllocatePlaceholderCanvas, AllocatePlaceholderCanvasResponse, AnimatedImageStateForTesting,
    AnimatedImageStateForTestingResponse, ApplyScrollRequests, AttachCanvasCaptureReader, BeginInputTraceForTesting,
    BeginInputTraceForTestingResponse, BringVideoSinkUpToDate, BringVideoSinkUpToDateResponse, CaptureCanvas,
    CaptureImageFrame, ClearPerTestInputStateForTesting, ClearPerTestInputStateForTestingResponse,
    CommitPlaceholderCanvas, ConnectToImageDecoder, CreateCanvas2dContext, CreateSnapshot, CreateWebglContext,
    CreateWebglContextResponse, DecodeStillImage, DecodeStillImageResponse, DestroyCanvas2dContext, DestroyContext,
    DestroyWebglContext, DiscardPixelsOfStillImagesForTesting, DiscardPixelsOfStillImagesForTestingResponse,
    DragImageForTesting, DragImageForTestingResponse, GetPlaceholderCanvasPixels, GetPlaceholderCanvasPixelsResponse,
    HurryRenderingOpportunity, ImageDecoderIsInUse, ImageDecoderIsInUseResponse, InvalidateKeyboardScrollState,
    InvalidateKeyboardScrollStateResponse, InvalidateWheelEventListenerState, PrepareRemoteDescendantsForScreenshot,
    PrepareRemoteDescendantsForScreenshotResponse, PresentFrame, RasterizeDisplayList, RasterizeDisplayListResponse,
    RasterizeDisplayListWithoutReply, ReadBackCanvas2dPixels, ReadBackCanvas2dPixelsResponse, ReadBackVideoPlanes,
    ReadBackVideoPlanesResponse, RegisterEncodedImages, RegisterImageFrames, RegisterTypeface, RegisterVideoFrame,
    RegisterVideoFrameResponse, ReleasePlaceholderCanvas, ReleaseSnapshot, ReleaseVideoFrameHold, RemoveVideoSink,
    RequestRenderingOpportunity, ReserveCanvasIds, ReserveCanvasIdsResponse, RouteFirstWheelStepForTesting,
    RouteFirstWheelStepForTestingResponse, ScreenshotFrameReady, ScrollStateForTesting, ScrollStateForTestingResponse,
    SetDelayBeforeDecodingStillImagesSmallerForTesting, SetImageAnimationStartTime, SetParentContext, ShowDragImage,
    StillImagePixelsForTesting, StillImagePixelsForTestingResponse, StillImagesAwaitPixelsForTesting,
    StillImagesAwaitPixelsForTestingResponse, StopCanvasCapture, StopPresentingToClient, SynchronizeForTesting,
    SynchronizeForTestingResponse, TakeInputTraceForTesting, TakeInputTraceForTestingResponse,
    TakePendingAsyncScrollUpdates, TakePendingAsyncScrollUpdatesResponse, TakeWheelEventFromMainThread,
    TakeWheelEventFromMainThreadResponse, UnregisterImageFrame, UnregisterTypeface, UpdateCanvas2dStream,
    UpdateDisplayList, UpdateScrollState, UpdateVisualContextTree, WebglClearDrawingBuffer, WebglCommands,
    WebglCommandsFromSharedBuffer, WebglDrainCommandBuffer, WebglDrainCommandBufferResponse, WebglPresentCanvas,
    WebglReadBackDrawingBuffer, WebglReadBackDrawingBufferResponse, WebglReadBufferSubData,
    WebglReadBufferSubDataResponse, WebglReadPixels, WebglReadPixelsResponse, WebglSetCommandBuffer, WebglSyncCall,
    WebglSyncCallResponse, WheelEventCanceled, WheelEventLetThrough, WheelEventLetThroughResponse,
};
use libcompositing_rust::ipc_types::render_clock_server::messages::{
    RequestClockTick, RequestWorkerDisplayTick, RequestWorkerDisplayTickResponse,
};
use libcompositing_rust::ipc_types::{
    Compositing_DisplayListImageFrameResource, Compositing_RemoteLayerHostHandle, Compositing_RemoteLayerHostKind,
    Compositing_WebGL_WebGLVersion, Compositing_WheelEventAnswer as WheelEventAnswer,
    Compositing_WheelStepLetThrough as WheelStepLetThrough,
    Compositing_WindowResizingInProgress as WindowResizingInProgress, Core_AnonymousBuffer, Gfx_AlphaType,
    Gfx_DecodedImageFrame, Gfx_ShareableBitmap, SharedBitmap, compositor_control_server,
    compositor_presentation_server, compositor_web_content_server, render_clock_server,
};
use libcompositing_rust::scrolling::{
    CompositorContextId, KeyEvent, KeyModifier, MouseButton, MouseEvent, MouseEventType, PendingAsyncScrollUpdates,
    PinchEvent, ScrollRequest,
};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use libcore_rust::process::terminate_immediately;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{Color, FloatPoint, IntRect, IntSize};
use libimagedecoderclient_rust::image::BitmapFormat;
use libipc_rust::{DecodeError, DispatchError, EncodedMessage, EndpointMessage, Misbehavior};
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

// The time a display list takes to be taken in, which WebContent's time to publish it is logged next to.
pub(crate) fn display_list_timing_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("LADYBIRD_DISPLAY_LIST_TIMING").is_some_and(|value| !value.is_empty() && value != "0")
    })
}

const DISPLAY_LIST_WITH_UNUSABLE_SCROLLING_STATE: &str =
    "WebContent published a display list with scrolling state the compositor cannot use";

fn is_valid_snapshot_size(size: IntSize) -> bool {
    let is_valid_length = |length| (1..=MAXIMUM_SNAPSHOT_LENGTH).contains(&length);
    is_valid_length(size.width) && is_valid_length(size.height)
}

fn is_valid_device_pixel_ratio(device_pixel_ratio: f64) -> bool {
    device_pixel_ratio.is_finite() && device_pixel_ratio > 0.0
}

// Wheel deltas are scrolled by as floats.
fn is_valid_wheel_delta(delta: f64) -> bool {
    delta.is_finite() && delta.abs() <= f32::MAX as f64
}

fn is_valid_wheel_event(event: &MouseEvent) -> bool {
    event.r#type == MouseEventType::MouseWheel
        && is_valid_wheel_delta(event.wheel_delta_x)
        && is_valid_wheel_delta(event.wheel_delta_y)
}

fn is_valid_wheel_step_let_through(step: &WheelStepLetThrough) -> bool {
    step.position.x.is_finite()
        && step.position.y.is_finite()
        && step.delta_in_css_pixels.x.is_finite()
        && step.delta_in_css_pixels.y.is_finite()
}

fn is_valid_scroll_request(scroll_request: &ScrollRequest) -> bool {
    let is_finite = |point: FloatPoint| point.x.is_finite() && point.y.is_finite();
    if scroll_request
        .jump_offset
        .is_some_and(|jump_offset| !is_finite(jump_offset))
    {
        return false;
    }
    if let Some(relative_scroll) = &scroll_request.relative_scroll {
        if !is_finite(relative_scroll.delta)
            || !is_finite(relative_scroll.lower_bound)
            || !is_finite(relative_scroll.upper_bound)
        {
            return false;
        }
        if relative_scroll.lower_bound.x > relative_scroll.upper_bound.x
            || relative_scroll.lower_bound.y > relative_scroll.upper_bound.y
        {
            return false;
        }
    }
    if let Some(scale) = scroll_request.visual_viewport_scale
        && (!scale.is_finite() || scale <= 0.0)
    {
        return false;
    }
    if let Some(smooth_scroll) = &scroll_request.smooth_scroll {
        if !is_finite(smooth_scroll.destination_offset) {
            return false;
        }
        if !(smooth_scroll.relative_lower_bound.x <= smooth_scroll.relative_upper_bound.x
            && smooth_scroll.relative_lower_bound.y <= smooth_scroll.relative_upper_bound.y)
        {
            return false;
        }
        // WebContent names the compositor's own scrolls only to head them somewhere else.
        if smooth_scroll.operation_id < FIRST_OPERATION_ID_THE_MAIN_THREAD_REQUESTS
            && !smooth_scroll.retargets_operation
        {
            return false;
        }
    }
    true
}

// NB: The IPC decoder already rejects key codes, event types, wheel delta precisions and scroll gesture phases that do
//     not exist, and pinch scales that are not finite. These check the rest of what the UI sends.

fn is_valid_modifiers(modifiers: KeyModifier) -> bool {
    (modifiers & !KeyModifier::Mod_Mask).is_empty()
}

fn is_valid_key_event(event: &KeyEvent) -> bool {
    is_valid_modifiers(event.modifiers) && event.code_point <= 0x10ffff && !event.async_scroll_performed_default_action
}

fn is_valid_mouse_event(event: &MouseEvent) -> bool {
    let all_buttons = MouseButton::Primary
        | MouseButton::Secondary
        | MouseButton::Middle
        | MouseButton::Backward
        | MouseButton::Forward;
    [
        MouseButton::None,
        MouseButton::Primary,
        MouseButton::Secondary,
        MouseButton::Middle,
        MouseButton::Backward,
        MouseButton::Forward,
    ]
    .contains(&event.button)
        && (event.buttons & !all_buttons).is_empty()
        && is_valid_modifiers(event.modifiers)
        && is_valid_wheel_delta(event.wheel_delta_x)
        && is_valid_wheel_delta(event.wheel_delta_y)
        && is_valid_wheel_delta(event.wheel_tick_120ths_x)
        && is_valid_wheel_delta(event.wheel_tick_120ths_y)
        && event.click_count >= 0
        // Only the compositor sets these, on its way to WebContent.
        && !event.async_scroll_performed_default_action
        && event.scrollbar_dragged_by_compositor.is_none()
        && event.wheel_gesture_mark.is_none()
}

fn is_valid_pinch_event(event: &PinchEvent) -> bool {
    is_valid_modifiers(event.modifiers)
        // Only the compositor sets this, on its way to WebContent.
        && !event.async_zoom_performed_default_action
}

impl CompositorCore {
    fn is_bound_to(&self, context_id: CompositorContextId, presentation_id: PresentationId) -> bool {
        self.context_if_present(context_id)
            .is_some_and(|context| context.borrow().bound_presentation() == Some(presentation_id))
    }
}

pub struct MessagesFromWebContent<'a> {
    pub core: &'a mut CompositorCore,
    pub client_id: WebContentClientId,
    pub now: MonotonicTime,
}

impl MessagesFromWebContent<'_> {
    fn answer_testing_message(&self) -> Result<(), Misbehavior> {
        if self.core.answers_testing_messages() {
            return Ok(());
        }
        Err(Misbehavior(
            "WebContent sent a testing message to a compositor that isn't running tests",
        ))
    }

    fn context_is_owned_by_sender(&self, context_id: CompositorContextId) -> Result<bool, Misbehavior> {
        match self.core.check_context_owner(context_id, self.client_id) {
            ContextOwnerCheckResult::OwnedByClient => Ok(true),
            ContextOwnerCheckResult::ContextUnavailable => Ok(false),
            ContextOwnerCheckResult::ConflictingOwner => Err(Misbehavior(
                "WebContent tried to use a compositor context owned by another connection",
            )),
        }
    }

    pub fn commit_prepared_message(
        &mut self,
        completed: Completed<Result<PreparedWebContentMessage, DecodeError>>,
    ) -> Result<Option<EncodedMessage>, DispatchError> {
        let started_at = Instant::now();
        match completed.result? {
            PreparedWebContentMessage::DisplayList(message) => {
                let timing = DisplayListTiming {
                    started_at,
                    prepare: completed.prepare_time,
                    queued: started_at.duration_since(completed.submitted_at),
                };
                self.commit_display_list_update(*message, Some(timing))?;
            }
            PreparedWebContentMessage::VisualContextTree(message) => self.commit_visual_context_update(*message)?,
            PreparedWebContentMessage::RasterizeDisplayList(target, message) => {
                let response = RasterizeDisplayListResponse {
                    success: self.rasterize_into_bitmap(target, *message)?,
                };
                return Ok(Some(response.encode_message()?));
            }
            PreparedWebContentMessage::RasterizeDisplayListWithoutReply(target, message) => {
                self.rasterize_into_bitmap(target, *message)?;
            }
            PreparedWebContentMessage::CreateSnapshot(message) => self.commit_snapshot(*message)?,
            PreparedWebContentMessage::Canvas2dStream(fonts, segments) => {
                let resources = self.core.raster().resources();
                resources.describe_canvas_2d_fonts(self.client_id, &fonts)?;
                let segments =
                    segments.map_err(|_| Misbehavior("WebContent sent a canvas 2D stream that does not validate"))?;
                let canvases_that_presented =
                    self.core
                        .canvas_2d_contexts()
                        .record_stream(self.client_id, self.core.raster(), segments);
                self.core
                    .canvases_changed(self.client_id, &canvases_that_presented, self.now);
            }
        }
        Ok(None)
    }

    /// Rasterizes a snapshot of a prepared list, which the core keeps for the client under the token.
    fn commit_snapshot(&mut self, message: PreparedSnapshot) -> Result<(), Misbehavior> {
        let PreparedSnapshot {
            token,
            size,
            rasterization,
        } = message;
        if !is_valid_snapshot_size(size) {
            return Err(Misbehavior(
                "WebContent asked for a snapshot of a size the compositor does not make",
            ));
        }
        if !self.core.may_keep_snapshot(self.client_id, token) {
            return Err(Misbehavior(
                "WebContent asked for a snapshot under a token in use, or for more snapshots than it may keep",
            ));
        }
        let raster = self.core.raster();
        let Some(snapshot) = raster.create_surface(size, None, false, PixelRange::Standard) else {
            return Ok(());
        };
        if self.rasterize(rasterization, &snapshot)? {
            self.core.keep_snapshot(self.client_id, token, snapshot);
        }
        Ok(())
    }

    /// Rasterizes a prepared list into the bitmap, and answers whether it did.
    fn rasterize_into_bitmap(
        &self,
        target: Gfx_ShareableBitmap,
        message: PreparedRasterization,
    ) -> Result<bool, Misbehavior> {
        let Some((size, pixels)) = target.and_then(map_target_bitmap) else {
            return Ok(not_rasterized("The target bitmap cannot be drawn into"));
        };
        let target = self.core.raster().create_surface_over_pixels(size, pixels);
        self.rasterize(message, &target)
    }

    /// Rasterizes a prepared list into the surface, in place of what it holds, and answers whether it did.
    fn rasterize(&self, message: PreparedRasterization, target: &Rc<PaintingSurface>) -> Result<bool, Misbehavior> {
        let raster = self.core.raster();
        let Rasterization {
            storage,
            tree,
            scroll_offsets,
            inside_context,
            image_frame_ids,
            root_group_color,
        } = match message.rasterization {
            Ok(rasterization) => rasterization,
            Err(RasterizationFailure::Receive(error)) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "Compositor: Rejecting display list to rasterize from WebContent: {error}",
                );
                return Err(Misbehavior(
                    "WebContent asked to rasterize a display list its shared buffer does not hold",
                ));
            }
            Err(RasterizationFailure::Misbehavior(reason)) => {
                return Err(Misbehavior(reason));
            }
            Err(RasterizationFailure::Skip(reason)) => return Ok(not_rasterized(reason)),
        };
        let resources = DrawnResources::default();
        let registered = raster.resources();
        registered.take_described_fonts(&resources, self.client_id, &message.fonts)?;
        if !resources.holds_fonts(&storage.summary().font_ids)
            || !registered.take_registered_image_frames(&resources, self.client_id, &image_frame_ids)
        {
            return Ok(not_rasterized(
                "Display list draws fonts that did not come with it, or image frames that are not registered",
            ));
        }
        let time_ns = self.now.nanoseconds();
        let current_video_frame = |sink_handle| -> Option<OpaqueVideoFrame> {
            let frame = raster.current_video_frame(self.client_id, sink_handle)?;
            Some(frame)
        };
        let current_canvas_surface = |canvas_id| -> Option<OpaqueSurface> {
            let surface = raster.surface_shown_by_canvas(self.client_id, canvas_id)?;
            Some(surface)
        };
        raster.clear(target, Color::TRANSPARENT);
        raster.rasterize(target, &resources, |painter| {
            let frame = ReplayFrame {
                scroll_offsets: &scroll_offsets,
                current_video_frame: &current_video_frame,
                current_canvas_surface: &current_canvas_surface,
                ..ReplayFrame::unscrolled(time_ns)
            };
            let mut start = painter.start;
            let selection = match &inside_context {
                Some((inside_context, clips_left_to_composite)) => {
                    start.matrix = inside_context.canvas_matrix();
                    painter.set_matrix(&start.matrix);
                    inside_context.replay_selection(clips_left_to_composite)
                }
                None => ReplaySelection::default(),
            };
            replay_display_list(
                &tree,
                &storage,
                root_group_color,
                &frame,
                selection,
                ReplayCanvas::new(start, painter, &mut RasterCaches::default()),
            );
        });
        Ok(true)
    }
}

fn not_rasterized(reason: &str) -> bool {
    let _ = writeln!(
        std::io::stderr(),
        "Compositor: Not rasterizing display list from WebContent: {reason}"
    );
    false
}

/// The largest frame WebContent rasterizes for an SVG image.
const MAXIMUM_TARGET_BITMAP_LENGTH: i32 = 16384;

fn map_target_bitmap(bitmap: SharedBitmap) -> Option<(IntSize, WritableSharedMemoryMapping)> {
    let SharedBitmap {
        pixels,
        size,
        format,
        alpha_type,
    } = bitmap;
    let is_valid_length = |length| (1..=MAXIMUM_TARGET_BITMAP_LENGTH).contains(&length);
    if format != BitmapFormat::BGRA8888 as u32
        || alpha_type != Gfx_AlphaType::Premultiplied as u32
        || !is_valid_length(size.width)
        || !is_valid_length(size.height)
    {
        return None;
    }
    let byte_count = size.width as usize * size.height as usize * size_of::<u32>();
    let pixels = AnonymousBuffer {
        shared_memory: Some((byte_count as u64, pixels.into_shared_memory().ok()?)),
    };
    Some((size, pixels.map_read_write().ok()?))
}

pub(super) fn receive_image_frame(frame: Gfx_DecodedImageFrame) -> Result<ImageFrameHandle, Misbehavior> {
    ImageFrameHandle::receive(frame).ok_or(Misbehavior(
        "WebContent sent an image frame that does not hold what it says",
    ))
}

fn misbehavior(error: ReplayError) -> Misbehavior {
    Misbehavior(error.0)
}

impl MessagesFromWebContent<'_> {
    fn map_shared_memory(&self, buffer: Core_AnonymousBuffer) -> Result<Option<SharedMemory>, Misbehavior> {
        self.core.raster().map_shared_memory(buffer).ok_or(Misbehavior(
            "WebContent sent shared memory that does not hold as much as it claims",
        ))
    }
}

struct DisplayListTiming {
    started_at: Instant,
    prepare: Duration,
    queued: Duration,
}

impl MessagesFromWebContent<'_> {
    fn commit_display_list_update(
        &self,
        prepared: PreparedDisplayListUpdate,
        timing: Option<DisplayListTiming>,
    ) -> Result<(), Misbehavior> {
        let core = &*self.core;
        let context_id = prepared.context_id;
        let list = match prepared.list {
            Err(DisplayListReceptionFailure::Buffer(error)) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "Compositor: Rejecting display list from WebContent: {error}",
                );
                return Err(Misbehavior(
                    "WebContent published a display list its shared buffer does not hold",
                ));
            }
            // A context may have been destroyed since a worker took in the chunks. Receipt of the shared buffer
            // still precedes this check, as it would if the message were prepared and dispatched together.
            _ if core
                .display_list_chunk_stores
                .context_was_destroyed(self.client_id, context_id) =>
            {
                return Ok(());
            }
            Err(DisplayListReceptionFailure::Chunks(error)) => return Err(Misbehavior(error)),
            Err(DisplayListReceptionFailure::Storage(error)) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "Compositor: Dropping display list update from WebContent: {error}"
                );
                return Ok(());
            }
            Ok(None) => return Ok(()),
            Ok(Some(list)) => list,
        };
        if !self.context_is_owned_by_sender(context_id)? {
            return Ok(());
        }
        let resources = match list.for_resources {
            Ok(resources) => resources,
            Err(ListConsistency::Epoch { list, tree }) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "Compositor: Dropping inconsistent display list update (display list epoch {list}, tree epoch {tree})"
                );
                return Ok(());
            }
            Err(ListConsistency::RecordedContexts) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "Compositor: Dropping display list update with a recorded context incompatible with its visual context tree"
                );
                return Ok(());
            }
        };
        let registered = core.raster().resources();
        let page = registered.page_of(context_id);
        registered.take_described_fonts(&page, self.client_id, &prepared.fonts)?;
        if !page.holds_fonts(&list.storage.summary().font_ids) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping display list update that draws fonts that did not come with it"
            );
            return Ok(());
        }
        if !registered.take_registered_image_frames(&page, self.client_id, &resources.image_frame_ids) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping display list update that draws image frames that are not registered"
            );
            return Ok(());
        }
        let Some(install) = resources.install else {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping display list update whose window no recording could have placed"
            );
            return Ok(());
        };
        if !core.install_display_list_update(context_id, install, self.now) {
            return Err(Misbehavior(DISPLAY_LIST_WITH_UNUSABLE_SCROLLING_STATE));
        }
        core.keep_only_drawn_resources(context_id);
        if let Some(timing) = timing.filter(|_| display_list_timing_enabled()) {
            let _ = writeln!(
                std::io::stderr(),
                "DISPLAY_LIST_RECEIVE bytes={} chunks={} sent={} prepare={} µs queued={} µs commit={} µs",
                list.storage.byte_size(),
                list.chunk_count,
                list.sent_chunk_count,
                timing.prepare.as_micros(),
                timing.queued.as_micros(),
                timing.started_at.elapsed().as_micros(),
            );
        }
        Ok(())
    }
}

impl MessagesFromWebContent<'_> {
    fn commit_visual_context_update(&mut self, message: PreparedVisualContextUpdate) -> Result<(), Misbehavior> {
        let Some(update) = message.update else {
            return Err(Misbehavior(
                "WebContent published a visual context tree with a scroll state the compositor cannot use",
            ));
        };
        let context_id = message.context_id;
        if !self.context_is_owned_by_sender(context_id)? {
            return Ok(());
        }
        let resources = self.core.raster().resources();
        if !resources.take_registered_image_frames(
            &resources.page_of(context_id),
            self.client_id,
            &update.image_frame_ids,
        ) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping visual context tree update that draws image frames that are not registered"
            );
            return Ok(());
        }
        let tree_was_replaced = self.core.update_visual_context_tree(
            context_id,
            update.tree,
            update.scroll_state,
            update.keyboard_scroll_state,
            self.now,
        );
        if tree_was_replaced {
            self.core.keep_only_drawn_resources(context_id);
        }
        Ok(())
    }
}

impl compositor_web_content_server::Handler for MessagesFromWebContent<'_> {
    fn after_context_registration(
        &mut self,
        message: compositor_web_content_server::messages::AfterContextRegistration,
    ) -> Result<(), Misbehavior> {
        self.core
            .registrations
            .after(Source::WebContent(self.client_id), message.registration);
        Ok(())
    }

    fn add_video_sink(&mut self, message: AddVideoSink) -> Result<(), Misbehavior> {
        if message.video_sink_handle == libcompositing_rust::video_frame_hold::COPIED_FRAME_SINK {
            return Err(Misbehavior("WebContent used the reserved video sink handle"));
        }
        self.core
            .add_video_sink(self.client_id, message.video_sink_handle, message.presentation_page);
        Ok(())
    }

    fn remove_video_sink(&mut self, message: RemoveVideoSink) -> Result<(), Misbehavior> {
        self.core.remove_video_sink(self.client_id, message.video_sink_handle);
        Ok(())
    }

    fn register_video_frame(&mut self, message: RegisterVideoFrame) -> Result<RegisterVideoFrameResponse, Misbehavior> {
        let generation = super::video_planes::receive(message.planes)
            .and_then(|frame| self.core.video_sinks.register_copy(self.client_id, frame))
            .unwrap_or(0);
        Ok(RegisterVideoFrameResponse { generation })
    }

    fn read_back_video_planes(
        &mut self,
        message: ReadBackVideoPlanes,
    ) -> Result<ReadBackVideoPlanesResponse, Misbehavior> {
        let frame = self
            .core
            .video_sinks
            .held_frame(self.client_id, message.video_sink_handle, message.generation);
        Ok(super::video_planes::read_back(frame.as_deref()))
    }

    fn release_video_frame_hold(&mut self, message: ReleaseVideoFrameHold) -> Result<(), Misbehavior> {
        let released =
            self.core
                .release_video_frame_hold(self.client_id, message.video_sink_handle, message.generation);
        if !released {
            return Err(Misbehavior(
                "WebContent released a video frame hold that it did not take",
            ));
        }
        Ok(())
    }

    fn bring_video_sink_up_to_date(
        &mut self,
        message: BringVideoSinkUpToDate,
        reply: libipc_rust::Reply<BringVideoSinkUpToDateResponse>,
    ) -> Result<(), Misbehavior> {
        self.core
            .bring_video_sink_up_to_date(self.client_id, message.video_sink_handle, reply);
        Ok(())
    }

    fn register_typeface(&mut self, message: RegisterTypeface) -> Result<(), Misbehavior> {
        let RegisterTypeface { typeface_id, typeface } = message;
        let typeface = typeface.load().map_err(Misbehavior)?;
        let resources = self.core.raster().resources();
        if !resources.register_typeface(self.client_id, typeface_id, typeface) {
            return Err(Misbehavior(
                "WebContent registered a typeface under an id that names another one",
            ));
        }
        Ok(())
    }

    fn unregister_typeface(&mut self, message: UnregisterTypeface) -> Result<(), Misbehavior> {
        let resources = self.core.raster().resources();
        resources.unregister_typeface(self.client_id, message.typeface_id);
        Ok(())
    }

    fn register_image_frames(&mut self, message: RegisterImageFrames) -> Result<(), Misbehavior> {
        for Compositing_DisplayListImageFrameResource { id, frame } in message.image_frames {
            let frame = receive_image_frame(frame)?;
            let resources = self.core.raster().resources();
            resources.register_image_frame(self.client_id, id.0, frame.size(), Some(frame));
        }
        Ok(())
    }

    fn unregister_image_frame(&mut self, message: UnregisterImageFrame) -> Result<(), Misbehavior> {
        self.core.unregister_image(self.client_id, message.image_frame_id.0);
        Ok(())
    }

    fn register_encoded_images(&mut self, message: RegisterEncodedImages) -> Result<(), Misbehavior> {
        for image in message.images {
            self.core.register_encoded_image(self.client_id, image)?;
        }
        Ok(())
    }

    fn decode_still_image(
        &mut self,
        message: DecodeStillImage,
        reply: libipc_rust::Reply<DecodeStillImageResponse>,
    ) -> Result<(), Misbehavior> {
        self.core
            .decode_still_image_for_page(self.client_id, message.image_id.0, message.reduction_denominator, reply)
    }

    fn image_decoder_is_in_use(
        &mut self,
        _: ImageDecoderIsInUse,
        reply: libipc_rust::Reply<ImageDecoderIsInUseResponse>,
    ) -> Result<(), Misbehavior> {
        reply.send(ImageDecoderIsInUseResponse {
            is_in_use: self.core.image_decoders.is_in_use(self.client_id),
        });
        Ok(())
    }

    fn set_image_animation_start_time(&mut self, message: SetImageAnimationStartTime) -> Result<(), Misbehavior> {
        self.core
            .set_image_animation_start_time(self.client_id, message.image_id.0, message.start_time);
        Ok(())
    }

    fn animated_image_state_for_testing(
        &mut self,
        message: AnimatedImageStateForTesting,
    ) -> Result<AnimatedImageStateForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        Ok(self
            .core
            .animated_image_state_for_testing(self.client_id, message.image_id.0))
    }

    fn still_image_pixels_for_testing(
        &mut self,
        message: StillImagePixelsForTesting,
    ) -> Result<StillImagePixelsForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        Ok(StillImagePixelsForTestingResponse {
            size: self
                .core
                .still_image_pixels_for_testing(self.client_id, message.image_id.0),
        })
    }

    fn still_images_await_pixels_for_testing(
        &mut self,
        _: StillImagesAwaitPixelsForTesting,
    ) -> Result<StillImagesAwaitPixelsForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        Ok(StillImagesAwaitPixelsForTestingResponse {
            await_pixels: self.core.still_images_await_pixels_for_testing(self.client_id),
        })
    }

    fn discard_pixels_of_still_images_for_testing(
        &mut self,
        message: DiscardPixelsOfStillImagesForTesting,
    ) -> Result<DiscardPixelsOfStillImagesForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        Ok(DiscardPixelsOfStillImagesForTestingResponse {
            image_count: self
                .core
                .discard_pixels_of_still_images_for_testing(self.client_id, message.includes_needed_pixels),
        })
    }

    fn set_delay_before_decoding_still_images_smaller_for_testing(
        &mut self,
        message: SetDelayBeforeDecodingStillImagesSmallerForTesting,
    ) -> Result<(), Misbehavior> {
        self.answer_testing_message()?;
        self.core
            .set_delay_before_decoding_still_images_smaller_for_testing(self.client_id, message.delay_in_milliseconds);
        Ok(())
    }

    fn reserve_canvas_ids(&mut self, _: ReserveCanvasIds) -> Result<ReserveCanvasIdsResponse, Misbehavior> {
        let reserved_ids = self
            .core
            .canvas_2d_contexts()
            .reserve_ids(self.client_id, self.core.raster())
            .map_err(Misbehavior)?;
        Ok(ReserveCanvasIdsResponse {
            first_canvas_id: CanvasId(reserved_ids.start),
            count: reserved_ids.end - reserved_ids.start,
        })
    }

    fn create_canvas_2d_context(&mut self, message: CreateCanvas2dContext) -> Result<(), Misbehavior> {
        let creation = ContextCreation {
            canvas_id: message.canvas_id,
            size: message.size,
            alpha: message.alpha,
            will_read_frequently: message.will_read_frequently,
            color_space: message.color_space,
        };
        self.core
            .canvas_2d_contexts()
            .create(self.client_id, self.core.raster(), creation)
            .map_err(Misbehavior)?;
        self.core.canvas_2d_was_created(self.client_id, message.canvas_id);
        Ok(())
    }

    fn update_canvas_2d_stream(&mut self, _: UpdateCanvas2dStream) -> Result<(), Misbehavior> {
        unreachable!("this message is prepared on the client work queue")
    }

    fn destroy_canvas_2d_context(&mut self, message: DestroyCanvas2dContext) -> Result<(), Misbehavior> {
        self.core
            .canvas_2d_contexts()
            .destroy(self.client_id, self.core.raster(), message.canvas_id);
        self.core.canvas_was_destroyed(self.client_id, message.canvas_id);
        Ok(())
    }

    fn create_webgl_context(&mut self, message: CreateWebglContext) -> Result<CreateWebglContextResponse, Misbehavior> {
        let options = ContextOptions {
            webgl2: message.webgl_version == Compositing_WebGL_WebGLVersion::WebGL2,
            alpha: message.alpha,
            premultiplied_alpha: message.premultiplied_alpha,
            depth: message.depth,
            stencil: message.stencil,
            antialias: message.antialias,
            size: message.size,
        };
        let created = self
            .core
            .webgl_contexts()
            .create(self.core.raster(), self.client_id, options);
        self.core.webgl_context_was_used();
        if let Some(created) = &created {
            self.core
                .canvases_changed(self.client_id, &[created.canvas_id], self.now);
        }
        Ok(match created {
            Some(created) => CreateWebglContextResponse {
                success: true,
                canvas_id: created.canvas_id,
                supported_extensions: created.supported_extensions.into_iter().map(Into::into).collect(),
            },
            None => CreateWebglContextResponse {
                success: false,
                canvas_id: CanvasId(0),
                supported_extensions: Vec::new(),
            },
        })
    }

    fn destroy_webgl_context(&mut self, message: DestroyWebglContext) -> Result<(), Misbehavior> {
        self.core
            .webgl_contexts()
            .destroy(self.core.raster(), self.client_id, message.canvas_id);
        self.core.canvas_was_destroyed(self.client_id, message.canvas_id);
        Ok(())
    }

    fn webgl_set_command_buffer(&mut self, message: WebglSetCommandBuffer) -> Result<(), Misbehavior> {
        let command_buffer = self.map_shared_memory(message.command_buffer)?;
        self.core
            .webgl_contexts()
            .set_command_buffer(
                self.client_id,
                message.canvas_id,
                command_buffer.map(|memory| Box::new(memory) as Box<dyn MappedMemory>),
            )
            .map_err(misbehavior)
    }

    fn webgl_commands_from_shared_buffer(&mut self, message: WebglCommandsFromSharedBuffer) -> Result<(), Misbehavior> {
        self.core
            .webgl_contexts()
            .execute_commands_from_shared_buffer(
                self.core.raster(),
                self.client_id,
                message.canvas_id,
                message.offset,
                message.size_in_bytes,
                message.flush_sequence_number,
                &message.image_sources,
            )
            .map_err(misbehavior)?;
        self.core.webgl_context_was_used();
        Ok(())
    }

    fn webgl_drain_command_buffer(
        &mut self,
        _: WebglDrainCommandBuffer,
    ) -> Result<WebglDrainCommandBufferResponse, Misbehavior> {
        Ok(WebglDrainCommandBufferResponse)
    }

    fn webgl_commands(&mut self, message: WebglCommands) -> Result<(), Misbehavior> {
        let commands = self.map_shared_memory(message.commands)?;
        self.core
            .webgl_contexts()
            .execute_commands(
                self.core.raster(),
                self.client_id,
                message.canvas_id,
                commands.as_ref().map(|memory| memory as &dyn MappedMemory),
                message.size_in_bytes,
                &message.image_sources,
            )
            .map_err(misbehavior)?;
        self.core.webgl_context_was_used();
        Ok(())
    }

    fn webgl_present_canvas(&mut self, message: WebglPresentCanvas) -> Result<(), Misbehavior> {
        let presented_new_content = self
            .core
            .webgl_contexts()
            .present(
                self.core.raster(),
                self.client_id,
                message.canvas_id,
                message.preserve_drawing_buffer,
            )
            .map_err(misbehavior)?;
        self.core.webgl_context_was_used();
        if presented_new_content {
            self.core
                .canvases_changed(self.client_id, &[message.canvas_id], self.now);
        }
        Ok(())
    }

    fn webgl_clear_drawing_buffer(&mut self, message: WebglClearDrawingBuffer) -> Result<(), Misbehavior> {
        self.core
            .webgl_contexts()
            .clear_drawing_buffer(self.core.raster(), self.client_id, message.canvas_id);
        self.core.webgl_context_was_used();
        Ok(())
    }

    fn webgl_sync_call(&mut self, message: WebglSyncCall) -> Result<WebglSyncCallResponse, Misbehavior> {
        let reply = self
            .core
            .webgl_contexts()
            .execute_sync_call(self.core.raster(), self.client_id, message.canvas_id, &message.request)
            .map_err(misbehavior)?;
        self.core.webgl_context_was_used();
        Ok(WebglSyncCallResponse { reply })
    }

    fn webgl_read_pixels(&mut self, message: WebglReadPixels) -> Result<WebglReadPixelsResponse, Misbehavior> {
        let pixels = self.map_shared_memory(message.pixels)?;
        let rect = IntRect {
            x: message.x,
            y: message.y,
            width: message.width,
            height: message.height,
        };
        let result = self
            .core
            .webgl_contexts()
            .read_pixels(
                self.core.raster(),
                self.client_id,
                message.canvas_id,
                rect,
                message.format,
                message.r#type,
                message.buf_size,
                pixels.as_ref().map(|memory| memory as &dyn MappedMemory),
            )
            .map_err(misbehavior)?;
        self.core.webgl_context_was_used();
        Ok(WebglReadPixelsResponse {
            length: result.length,
            columns: result.columns,
            rows: result.rows,
        })
    }

    fn webgl_read_buffer_sub_data(
        &mut self,
        message: WebglReadBufferSubData,
    ) -> Result<WebglReadBufferSubDataResponse, Misbehavior> {
        let data = self.map_shared_memory(message.data)?;
        let success = self
            .core
            .webgl_contexts()
            .read_buffer_sub_data(
                self.core.raster(),
                self.client_id,
                message.canvas_id,
                message.target,
                message.offset,
                message.size,
                data.as_ref().map(|memory| memory as &dyn MappedMemory),
            )
            .map_err(misbehavior)?;
        self.core.webgl_context_was_used();
        Ok(WebglReadBufferSubDataResponse { success })
    }

    fn capture_canvas(&mut self, message: CaptureCanvas) -> Result<(), Misbehavior> {
        self.core.add_canvas_frame_to_capture(
            self.client_id,
            message.capture_id,
            CapturedContent::Canvas(message.canvas_id),
            message.maximum_frame_rate,
            message.is_requested,
            self.now,
        );
        Ok(())
    }

    fn capture_image_frame(&mut self, message: CaptureImageFrame) -> Result<(), Misbehavior> {
        let resources = self.core.raster().resources();
        if resources
            .image_frame(self.client_id, message.image_frame_id.0)
            .is_none()
        {
            return Err(Misbehavior(
                "WebContent asked for a capture of an image frame it has not registered",
            ));
        }
        self.core.add_canvas_frame_to_capture(
            self.client_id,
            message.capture_id,
            CapturedContent::ImageFrame(message.image_frame_id),
            message.maximum_frame_rate,
            message.is_requested,
            self.now,
        );
        Ok(())
    }

    fn attach_canvas_capture_reader(&mut self, message: AttachCanvasCaptureReader) -> Result<(), Misbehavior> {
        self.core
            .canvas_captures
            .borrow_mut()
            .attach(self.client_id, message.capture_id, message.pictures);
        self.core.capture_due_canvas_frames(self.now);
        self.core
            .canvas_captures
            .borrow_mut()
            .send_latest(self.client_id, message.capture_id);
        Ok(())
    }

    fn stop_canvas_capture(&mut self, message: StopCanvasCapture) -> Result<(), Misbehavior> {
        self.core
            .canvas_captures
            .borrow_mut()
            .stop(self.client_id, message.capture_id);
        Ok(())
    }

    fn read_back_canvas_2d_pixels(
        &mut self,
        message: ReadBackCanvas2dPixels,
    ) -> Result<ReadBackCanvas2dPixelsResponse, Misbehavior> {
        let pixels = self.map_shared_memory(message.pixels)?;
        let raster = self.core.raster();
        let surface = raster.surface_drawn_by_canvas_2d(self.client_id, message.canvas_id);
        let size = surface.zip(pixels).and_then(|(surface, pixels)| {
            raster.read_back_surface(&surface, message.rect, message.alpha_type, message.color_space, &pixels)
        });
        Ok(ReadBackCanvas2dPixelsResponse {
            size: size.unwrap_or_default(),
        })
    }

    fn allocate_placeholder_canvas(
        &mut self,
        message: AllocatePlaceholderCanvas,
    ) -> Result<AllocatePlaceholderCanvasResponse, Misbehavior> {
        let canvas_id = self
            .core
            .allocate_placeholder_canvas(
                self.client_id,
                message.token,
                message.size,
                message.origin_clean,
                self.now,
            )
            .map_err(Misbehavior)?;
        Ok(AllocatePlaceholderCanvasResponse { canvas_id })
    }

    fn release_placeholder_canvas(&mut self, message: ReleasePlaceholderCanvas) -> Result<(), Misbehavior> {
        self.core.release_placeholder_canvas(self.client_id, message.token);
        Ok(())
    }

    fn commit_placeholder_canvas(&mut self, message: CommitPlaceholderCanvas) -> Result<(), Misbehavior> {
        let commit = PlaceholderCanvasCommit {
            client: self.client_id,
            source_canvas_id: message.source_canvas_id,
            size: message.size,
            is_origin_clean: message.origin_clean,
        };
        self.core.commit_placeholder_canvas(message.token, commit, self.now);
        Ok(())
    }

    fn get_placeholder_canvas_pixels(
        &mut self,
        message: GetPlaceholderCanvasPixels,
    ) -> Result<GetPlaceholderCanvasPixelsResponse, Misbehavior> {
        let pixels = self.map_shared_memory(message.pixels)?;
        let (size, origin_clean) =
            self.core
                .read_placeholder_canvas_pixels(self.client_id, message.canvas_id, message.rect, pixels.as_ref());
        Ok(GetPlaceholderCanvasPixelsResponse {
            size: size.unwrap_or_default(),
            origin_clean,
        })
    }

    fn webgl_read_back_drawing_buffer(
        &mut self,
        message: WebglReadBackDrawingBuffer,
    ) -> Result<WebglReadBackDrawingBufferResponse, Misbehavior> {
        let pixels = self.map_shared_memory(message.pixels)?;
        let size = self
            .core
            .webgl_contexts()
            .read_back_drawing_buffer(
                self.core.raster(),
                self.client_id,
                message.canvas_id,
                message.rect,
                pixels.as_ref().map(|memory| memory as &dyn MappedMemory),
            )
            .map_err(misbehavior)?;
        self.core.webgl_context_was_used();
        Ok(WebglReadBackDrawingBufferResponse { size })
    }

    fn update_display_list(&mut self, _: UpdateDisplayList) -> Result<(), Misbehavior> {
        unreachable!("this message is prepared on the client work queue")
    }

    fn update_visual_context_tree(&mut self, _: UpdateVisualContextTree) -> Result<(), Misbehavior> {
        unreachable!("this message is prepared on the client work queue")
    }

    fn rasterize_display_list(&mut self, _: RasterizeDisplayList) -> Result<RasterizeDisplayListResponse, Misbehavior> {
        unreachable!("this message is prepared on the client work queue")
    }

    fn rasterize_display_list_without_reply(&mut self, _: RasterizeDisplayListWithoutReply) -> Result<(), Misbehavior> {
        unreachable!("this message is prepared on the client work queue")
    }

    fn create_snapshot(&mut self, _: CreateSnapshot) -> Result<(), Misbehavior> {
        unreachable!("this message is prepared on the client work queue")
    }

    fn release_snapshot(&mut self, message: ReleaseSnapshot) -> Result<(), Misbehavior> {
        self.core.release_snapshot(self.client_id, message.token);
        Ok(())
    }

    fn show_drag_image(&mut self, message: ShowDragImage) -> Result<(), Misbehavior> {
        let is_valid_length = |length: f32| length.is_finite() && length >= 0.0;
        let is_finite = |point: FloatPoint| point.x.is_finite() && point.y.is_finite();
        if !is_valid_length(message.size.width)
            || !is_valid_length(message.size.height)
            || !is_finite(message.hot_spot)
            || !is_finite(message.position)
        {
            return Err(Misbehavior(
                "WebContent asked to show a drag image of an invalid size or at an invalid place",
            ));
        }
        if !self.context_is_owned_by_sender(message.context_id)? {
            return Ok(());
        }
        self.core.show_drag_image(
            self.client_id,
            message.context_id,
            message.snapshot_token,
            message.size,
            message.hot_spot,
            message.position,
            message.input_event_id,
        );
        Ok(())
    }

    fn drag_image_for_testing(
        &mut self,
        message: DragImageForTesting,
    ) -> Result<DragImageForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        let is_owned = self.context_is_owned_by_sender(message.context_id)?;
        let image = is_owned
            .then(|| self.core.drag_image_for_testing(self.client_id, message.context_id))
            .flatten();
        Ok(DragImageForTestingResponse {
            pixel_color: image
                .as_ref()
                .and_then(|(_, snapshot)| self.core.color_of_pixel_for_testing(snapshot, message.pixel)),
            rect: image.map(|(rect, _)| rect),
        })
    }

    fn synchronize_for_testing(
        &mut self,
        _: SynchronizeForTesting,
    ) -> Result<SynchronizeForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        Ok(SynchronizeForTestingResponse)
    }

    fn update_scroll_state(&mut self, message: UpdateScrollState) -> Result<(), Misbehavior> {
        let scroll_state_snapshot = message.scroll_state;
        if !scroll_state_snapshot.has_only_finite_offsets() {
            return Err(Misbehavior("Invalid scroll state"));
        }
        if !self.context_is_owned_by_sender(message.context_id)? {
            return Ok(());
        }
        let updated = self.core.update_context(message.context_id, |context| {
            context.update_scroll_state(
                message.visual_context_tree_structural_epoch,
                scroll_state_snapshot,
                message.keyboard_scroll_state,
            )
        });
        if updated {
            self.core.request_layer_plan(message.context_id);
        } else {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping scroll state update built for another visual context tree (epoch {})",
                message.visual_context_tree_structural_epoch
            );
        }
        Ok(())
    }

    fn invalidate_wheel_event_listener_state(
        &mut self,
        message: InvalidateWheelEventListenerState,
    ) -> Result<(), Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core.update_context(message.context_id, |context| {
                context.invalidate_wheel_event_listener_state(message.generation);
            });
        }
        Ok(())
    }

    fn invalidate_keyboard_scroll_state(
        &mut self,
        message: InvalidateKeyboardScrollState,
    ) -> Result<InvalidateKeyboardScrollStateResponse, Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core.update_context(message.context_id, |context| {
                context.invalidate_keyboard_scroll_state(message.generation);
            });
        }
        Ok(InvalidateKeyboardScrollStateResponse)
    }

    fn take_wheel_event_from_main_thread(
        &mut self,
        message: TakeWheelEventFromMainThread,
    ) -> Result<TakeWheelEventFromMainThreadResponse, Misbehavior> {
        let answer = if self.context_is_owned_by_sender(message.context_id)? && is_valid_wheel_event(&message.event) {
            self.core.take_wheel_event_from_main_thread(
                message.context_id,
                &message.event,
                message.operation_tracking,
                message.routing,
                self.now,
            )
        } else {
            WheelEventAnswer::default()
        };
        Ok(TakeWheelEventFromMainThreadResponse { answer })
    }

    fn wheel_event_let_through(
        &mut self,
        message: WheelEventLetThrough,
    ) -> Result<WheelEventLetThroughResponse, Misbehavior> {
        let answer =
            if self.context_is_owned_by_sender(message.context_id)? && is_valid_wheel_step_let_through(&message.step) {
                self.core.scroll_for_wheel_event_the_page_let_through(
                    message.context_id,
                    &message.step,
                    message.operation_tracking,
                    self.client_id,
                    self.now,
                )
            } else {
                WheelEventAnswer::default()
            };
        Ok(WheelEventLetThroughResponse { answer })
    }

    fn wheel_event_canceled(&mut self, message: WheelEventCanceled) -> Result<(), Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core
                .forget_wheel_gesture_the_page_canceled(message.context_id, message.wheel_gesture_id);
        }
        Ok(())
    }

    fn apply_scroll_requests(&mut self, message: ApplyScrollRequests) -> Result<(), Misbehavior> {
        if !self.context_is_owned_by_sender(message.context_id)? {
            return Ok(());
        }
        if !message.scroll_requests.iter().all(is_valid_scroll_request) {
            return Err(Misbehavior("Invalid scroll request"));
        }
        self.core
            .apply_scroll_requests(message.context_id, &message.scroll_requests, self.now);
        Ok(())
    }

    fn scroll_state_for_testing(
        &mut self,
        message: ScrollStateForTesting,
    ) -> Result<ScrollStateForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        let scroll_state = if self.context_is_owned_by_sender(message.context_id)? {
            self.core.update_context(message.context_id, |context| {
                context.scroll_state_for_testing(message.stretched_scroller)
            })
        } else {
            String::new()
        };
        Ok(ScrollStateForTestingResponse {
            scroll_state: scroll_state.into(),
        })
    }

    fn route_first_wheel_step_for_testing(
        &mut self,
        message: RouteFirstWheelStepForTesting,
    ) -> Result<RouteFirstWheelStepForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        let route = if self.context_is_owned_by_sender(message.context_id)? {
            self.core.route_first_wheel_step_for_testing(
                message.context_id,
                message.position,
                message.delta_in_css_pixels,
            )
        } else {
            None
        };
        Ok(match route {
            Some(route) => RouteFirstWheelStepForTestingResponse {
                decision: Some(route.route.decision),
                scroller: route.route.scroller,
                document_id: route.document_id,
            },
            None => RouteFirstWheelStepForTestingResponse {
                decision: None,
                scroller: None,
                document_id: None,
            },
        })
    }

    fn begin_input_trace_for_testing(
        &mut self,
        message: BeginInputTraceForTesting,
    ) -> Result<BeginInputTraceForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core
                .update_context(message.context_id, |context| context.input_trace_mut().begin());
        }
        Ok(BeginInputTraceForTestingResponse)
    }

    fn clear_per_test_input_state_for_testing(
        &mut self,
        message: ClearPerTestInputStateForTesting,
    ) -> Result<ClearPerTestInputStateForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core
                .update_context(message.context_id, ContextState::clear_per_test_input_state);
        }
        Ok(ClearPerTestInputStateForTestingResponse)
    }

    fn take_input_trace_for_testing(
        &mut self,
        message: TakeInputTraceForTesting,
    ) -> Result<TakeInputTraceForTestingResponse, Misbehavior> {
        self.answer_testing_message()?;
        let records = if self.context_is_owned_by_sender(message.context_id)? {
            self.core
                .update_context(message.context_id, |context| context.input_trace_mut().take())
        } else {
            Vec::new()
        };
        Ok(TakeInputTraceForTestingResponse { records })
    }

    fn take_pending_async_scroll_updates(
        &mut self,
        message: TakePendingAsyncScrollUpdates,
    ) -> Result<TakePendingAsyncScrollUpdatesResponse, Misbehavior> {
        let updates = if self.context_is_owned_by_sender(message.context_id)? {
            self.core
                .update_context(message.context_id, ContextState::take_pending_async_scroll_updates)
        } else {
            PendingAsyncScrollUpdates::default()
        };
        Ok(TakePendingAsyncScrollUpdatesResponse { updates })
    }

    fn set_parent_context(&mut self, message: SetParentContext) -> Result<(), Misbehavior> {
        if !self.context_is_owned_by_sender(message.context_id)? {
            return Ok(());
        }
        if let Some(parent_context_id) = message.parent_context_id {
            if let ContextOwnerCheckResult::ConflictingOwner =
                self.core.check_context_owner(parent_context_id, self.client_id)
            {
                return Err(Misbehavior(
                    "WebContent nested a compositor context in one owned by another connection",
                ));
            }
            if !self
                .core
                .context_can_be_nested_in(message.context_id, parent_context_id)
            {
                return Err(Misbehavior(
                    "WebContent nested a compositor context that cannot be nested",
                ));
            }
        }
        self.core.set_parent_context(
            message.context_id,
            message.parent_context_id,
            ParentLinkMaker::ContextOwner,
            self.now,
        );
        Ok(())
    }

    fn connect_to_image_decoder(&mut self, message: ConnectToImageDecoder) -> Result<(), Misbehavior> {
        self.core.connect_image_decoder_of_client(self.client_id, message.end);
        Ok(())
    }

    fn destroy_context(&mut self, message: DestroyContext) -> Result<(), Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core.destroy_context(message.context_id, self.now);
        }
        Ok(())
    }

    fn stop_presenting_to_client(&mut self, message: StopPresentingToClient) -> Result<(), Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core.stop_presenting_to_client(message.context_id, self.now);
        }
        Ok(())
    }

    fn viewport_size_updated(
        &mut self,
        message: compositor_web_content_server::messages::ViewportSizeUpdated,
    ) -> Result<(), Misbehavior> {
        if !self.context_is_owned_by_sender(message.context_id)? {
            return Ok(());
        }
        if !is_valid_device_pixel_ratio(message.device_pixel_ratio) {
            return Err(Misbehavior("WebContent sent an invalid device pixel ratio"));
        }
        self.core.viewport_size_updated(
            message.context_id,
            message.viewport_size,
            message.device_pixel_ratio,
            message.window_resize_in_progress == WindowResizingInProgress::Yes,
            self.now,
        );
        Ok(())
    }

    fn request_rendering_opportunity(&mut self, message: RequestRenderingOpportunity) -> Result<(), Misbehavior> {
        if !self.context_is_owned_by_sender(message.context_id)? {
            return Ok(());
        }
        if !message.maximum_frames_per_second.is_finite() || message.maximum_frames_per_second <= 0.0 {
            return Err(Misbehavior("WebContent sent an invalid maximum frame rate"));
        }
        self.core
            .request_rendering_opportunity(message.context_id, message.maximum_frames_per_second, self.now);
        Ok(())
    }

    fn hurry_rendering_opportunity(&mut self, message: HurryRenderingOpportunity) -> Result<(), Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core.hurry_rendering_opportunity(message.context_id, self.now);
        }
        Ok(())
    }

    fn present_frame(&mut self, message: PresentFrame) -> Result<(), Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core
                .present_frame_of_page(message.context_id, message.viewport_rect, message.generation, self.now);
        }
        Ok(())
    }

    fn prepare_remote_descendants_for_screenshot(
        &mut self,
        message: PrepareRemoteDescendantsForScreenshot,
        reply: libipc_rust::Reply<PrepareRemoteDescendantsForScreenshotResponse>,
    ) -> Result<(), Misbehavior> {
        self.core.prepare_remote_descendants_for_screenshot(
            self.client_id,
            message.request_id,
            message.context_id,
            reply,
        );
        Ok(())
    }

    fn screenshot_frame_ready(&mut self, message: ScreenshotFrameReady) -> Result<(), Misbehavior> {
        self.core.screenshot_frame_ready(self.client_id, message, self.now);
        Ok(())
    }
}

impl render_clock_server::Handler for MessagesFromWebContent<'_> {
    fn after_context_registration(
        &mut self,
        message: render_clock_server::messages::AfterContextRegistration,
    ) -> Result<(), Misbehavior> {
        self.core
            .registrations
            .after(Source::RenderClock(self.client_id), message.registration);
        Ok(())
    }

    fn request_clock_tick(&mut self, message: RequestClockTick) -> Result<(), Misbehavior> {
        if !self.context_is_owned_by_sender(message.context_id)? {
            return Ok(());
        }
        if !message.maximum_frames_per_second.is_finite() || message.maximum_frames_per_second <= 0.0 {
            return Err(Misbehavior("WebContent sent an invalid maximum clock tick rate"));
        }
        self.core
            .request_clock_tick(message.context_id, message.maximum_frames_per_second);
        Ok(())
    }

    fn request_worker_display_tick(
        &mut self,
        message: RequestWorkerDisplayTick,
        reply: libipc_rust::Reply<RequestWorkerDisplayTickResponse>,
    ) -> Result<(), Misbehavior> {
        if self.context_is_owned_by_sender(message.context_id)? {
            self.core
                .request_worker_display_tick(message.context_id, self.now, reply);
        }
        Ok(())
    }
}

pub struct MessagesFromPresentation<'a> {
    pub core: &'a CompositorCore,
    pub presentation_id: PresentationId,
    pub now: MonotonicTime,
}

impl MessagesFromPresentation<'_> {
    fn sender_gives_input_to(&self, context_id: CompositorContextId, event_id: u64) -> bool {
        if self.core.is_bound_to(context_id, self.presentation_id) {
            return true;
        }
        self.core
            .host
            .post_to_presentation(self.presentation_id, DidNotDispatchInputEvent { context_id, event_id });
        false
    }
}

impl compositor_presentation_server::Handler for MessagesFromPresentation<'_> {
    fn after_context_registration(
        &mut self,
        message: compositor_presentation_server::messages::AfterContextRegistration,
    ) -> Result<(), Misbehavior> {
        self.core
            .registrations
            .after(Source::Presentation(self.presentation_id), message.registration);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.core.unregister_presentation(self.presentation_id, self.now);
    }

    fn handle_and_dispatch_key_event(&mut self, message: HandleAndDispatchKeyEvent) -> Result<(), Misbehavior> {
        if !is_valid_key_event(&message.event) {
            return Err(Misbehavior("Invalid key event"));
        }
        if self.sender_gives_input_to(message.context_id, message.event.id) {
            self.core.handle_and_dispatch_key_event(
                message.context_id,
                message.dispatch_id,
                message.event,
                message.allow_keyboard_scroll,
                self.now,
            );
        }
        Ok(())
    }

    fn handle_and_dispatch_pinch_event(&mut self, message: HandleAndDispatchPinchEvent) -> Result<(), Misbehavior> {
        if !is_valid_pinch_event(&message.event) {
            return Err(Misbehavior("Invalid pinch event"));
        }
        if self.sender_gives_input_to(message.context_id, message.event.id) {
            self.core
                .handle_and_dispatch_pinch_event(message.context_id, message.event, self.now);
        }
        Ok(())
    }

    fn handle_and_dispatch_mouse_event(&mut self, message: HandleAndDispatchMouseEvent) -> Result<(), Misbehavior> {
        if !is_valid_mouse_event(&message.event) {
            return Err(Misbehavior("Invalid mouse event"));
        }
        if self.sender_gives_input_to(message.context_id, message.event.id) {
            self.core
                .handle_and_dispatch_mouse_event(message.context_id, message.event, self.now);
        }
        Ok(())
    }

    fn presented_bitmap_ready_to_paint(&mut self, message: PresentedBitmapReadyToPaint) -> Result<(), Misbehavior> {
        if self.core.is_bound_to(message.context_id, self.presentation_id) {
            self.core
                .presented_store_released(message.context_id, message.bitmap_id, self.now);
        }
        Ok(())
    }

    fn take_frame_snapshot(
        &mut self,
        message: TakeFrameSnapshot,
        reply: libipc_rust::Reply<TakeFrameSnapshotResponse>,
    ) -> Result<(), Misbehavior> {
        let is_bound = self.core.is_bound_to(message.context_id, self.presentation_id);
        let snapshot = is_bound.then(|| self.core.take_frame_snapshot(message.context_id, self.now));
        reply.send(TakeFrameSnapshotResponse {
            snapshot: snapshot.flatten().map(Some),
        });
        Ok(())
    }

    fn set_scrollbar_track_press_jumps(&mut self, message: SetScrollbarTrackPressJumps) -> Result<(), Misbehavior> {
        self.core
            .set_scrollbar_track_press_jumps(self.presentation_id, message.jumps, self.now);
        Ok(())
    }

    fn set_reduces_motion(&mut self, message: SetReducesMotion) -> Result<(), Misbehavior> {
        self.core
            .set_reduces_motion(self.presentation_id, message.reduces_motion, self.now);
        Ok(())
    }

    fn set_scrollbars_always_shown(&mut self, message: SetScrollbarsAlwaysShown) -> Result<(), Misbehavior> {
        self.core
            .set_scrollbars_always_shown(self.presentation_id, message.always_shown, self.now);
        Ok(())
    }
}

fn client_of_connection(web_content_connection_id: i32) -> WebContentClientId {
    WebContentClientId(web_content_connection_id as u64)
}

pub struct MessagesFromControl<'a> {
    pub core: &'a mut CompositorCore,
    pub now: MonotonicTime,
}

impl compositor_control_server::Handler for MessagesFromControl<'_> {
    // The process serves the Browser alone.
    fn peer_disconnected(&mut self) {
        for client in self.core.display_list_chunk_stores.clients() {
            self.core.host.post_to_web_content(client, DidLoseCompositor);
        }
        terminate_immediately(0);
    }

    fn set_font_service(&mut self, message: SetFontService) -> Result<(), Misbehavior> {
        self.core.host.set_font_service(message);
        Ok(())
    }

    fn connect_web_content(&mut self, message: ConnectWebContent) -> Result<(), Misbehavior> {
        let client = client_of_connection(message.web_content_connection_id);
        self.core.connect_web_content(client, message.client);
        Ok(())
    }

    fn disconnect_web_content(&mut self, message: DisconnectWebContent) -> Result<(), Misbehavior> {
        let client = client_of_connection(message.web_content_connection_id);
        self.core.disconnect_web_content(client, self.now);
        Ok(())
    }

    fn connect_video_presentation(&mut self, message: ConnectVideoPresentation) -> Result<(), Misbehavior> {
        let client = client_of_connection(message.web_content_connection_id);
        self.core.connect_video_presentation_of_client(client, message.end);
        Ok(())
    }

    fn create_context(&mut self, message: CreateContext) -> Result<(), Misbehavior> {
        let client = client_of_connection(message.web_content_connection_id);
        if self.core.display_list_chunk_stores.has_client(client) {
            self.core.raster().create_targets_of_context(message.context_id);
            self.core
                .create_context(message.context_id, message.page_id, client, self.now);
            if let Some(id) = message.presentation_id {
                self.core
                    .bind_presentation(message.context_id, PresentationId(id), self.now);
            }
        } else {
            ak::dbgln!(
                "Compositor: Ignoring context {} for WebContent connection {}, which is already gone",
                message.context_id.0,
                message.web_content_connection_id
            );
        }
        if message.registration != 0 {
            self.core.complete_registration(message.registration);
        }
        Ok(())
    }

    fn did_refresh_display(&mut self, message: DidRefreshDisplay) -> Result<(), Misbehavior> {
        self.core
            .raster()
            .did_refresh_display(message.display_id, message.refresh_time, message.refresh_interval);
        Ok(())
    }

    // The browser's messages can come after the process owning either context has destroyed it, or presents one
    // itself. Nothing is nested then.
    fn nest_context(&mut self, message: NestContext) -> Result<(), Misbehavior> {
        if self.core.context_if_present(message.context_id).is_none() {
            return Ok(());
        }
        if let Some(parent_context_id) = message.parent_context_id
            && !self
                .core
                .context_can_be_nested_in(message.context_id, parent_context_id)
        {
            return Ok(());
        }
        self.core.set_parent_context(
            message.context_id,
            message.parent_context_id,
            ParentLinkMaker::Browser,
            self.now,
        );
        Ok(())
    }

    fn parent_context_for_testing(
        &mut self,
        message: ParentContextForTesting,
    ) -> Result<ParentContextForTestingResponse, Misbehavior> {
        let context = self.core.context_if_present(message.context_id);
        Ok(ParentContextForTestingResponse {
            context_exists: context.is_some(),
            parent_context_id: context.and_then(|context| context.borrow().parent_context_id()),
        })
    }

    fn set_context_visibility(&mut self, message: SetContextVisibility) -> Result<(), Misbehavior> {
        self.core
            .set_visibility(message.context_id, message.visibility, self.now);
        Ok(())
    }

    fn wait_for_earlier_messages(
        &mut self,
        _: WaitForEarlierMessages,
    ) -> Result<WaitForEarlierMessagesResponse, Misbehavior> {
        Ok(WaitForEarlierMessagesResponse)
    }

    fn crash(&mut self, _: Crash) -> Result<(), Misbehavior> {
        panic!("The Browser asked for a crash of the Compositor");
    }

    fn create_presentation_connection(
        &mut self,
        message: CreatePresentationConnection,
    ) -> Result<CreatePresentationConnectionResponse, Misbehavior> {
        let capabilities = PresentationCapabilities {
            synthesizes_scroll_momentum: message.synthesizes_scroll_momentum,
            scrolls_elastically: message.scrolls_elastically,
            ..Default::default()
        };
        let presentation_id = self.core.create_presentation_connection(message.client, capabilities);
        Ok(CreatePresentationConnectionResponse {
            presentation_id: presentation_id.0,
        })
    }

    fn connect_render_clock(&mut self, message: ConnectRenderClock) -> Result<(), Misbehavior> {
        let client = client_of_connection(message.web_content_connection_id);
        self.core.connect_render_clock(client, message.client);
        Ok(())
    }

    fn take_screenshot(
        &mut self,
        message: TakeScreenshot,
        reply: libipc_rust::Reply<TakeScreenshotResponse>,
    ) -> Result<(), Misbehavior> {
        let client = client_of_connection(message.web_content_connection_id);
        self.core.request_screenshot(
            client,
            message.request_id,
            message.required_context_id,
            message.required_viewport_size,
            reply,
        );
        Ok(())
    }

    fn create_remote_layer(&mut self, message: CreateRemoteLayer) -> Result<(), Misbehavior> {
        let host_handle = self
            .core
            .create_remote_layer(PresentationId(message.presentation_id), message.remote_layer_id)
            .unwrap_or_else(|| {
                let _ = writeln!(
                    std::io::stderr(),
                    "Compositor: Ignoring remote layer {} for presentation {}, which is already gone",
                    message.remote_layer_id,
                    message.presentation_id
                );
                Compositing_RemoteLayerHostHandle {
                    kind: Compositing_RemoteLayerHostKind::None,
                    id: 0,
                }
            });
        self.core.host.post_to_presentation(
            PresentationId(message.presentation_id),
            DidCreateRemoteLayer {
                remote_layer_id: message.remote_layer_id,
                host_handle,
            },
        );
        Ok(())
    }

    fn destroy_remote_layer(&mut self, message: DestroyRemoteLayer) -> Result<(), Misbehavior> {
        self.core.destroy_remote_layer(message.remote_layer_id, self.now);
        Ok(())
    }

    fn set_remote_layer_of_context(&mut self, message: SetRemoteLayerOfContext) -> Result<(), Misbehavior> {
        self.core
            .set_remote_layer_of_context(message.context_id, message.remote_layer_id, self.now);
        Ok(())
    }

    fn show_context_in_remote_layer(&mut self, message: ShowContextInRemoteLayer) -> Result<(), Misbehavior> {
        self.core.show_context_in_remote_layer(
            message.remote_layer_id,
            message.context_id,
            message.wait_for_frame,
            self.now,
        );
        Ok(())
    }

    fn set_remote_layer_fit(&mut self, message: SetRemoteLayerFit) -> Result<(), Misbehavior> {
        if message.fit_within.is_some_and(IntSize::is_empty) {
            return Err(Misbehavior("Empty size for a remote layer to fit frames within"));
        }
        self.core
            .set_remote_layer_fit(message.remote_layer_id, message.fit_within);
        Ok(())
    }

    fn begin_synchronized_resize(&mut self, message: BeginSynchronizedResize) -> Result<(), Misbehavior> {
        self.core
            .begin_synchronized_resize(message.remote_layer_id, message.token);
        Ok(())
    }

    fn await_synchronized_resize_frame(
        &mut self,
        message: AwaitSynchronizedResizeFrame,
        reply: libipc_rust::Reply<AwaitSynchronizedResizeFrameResponse>,
    ) -> Result<(), Misbehavior> {
        self.core
            .await_synchronized_resize_frame(message.remote_layer_id, message.token, message.size, reply);
        Ok(())
    }

    fn commit_synchronized_resize(
        &mut self,
        message: CommitSynchronizedResize,
        reply: libipc_rust::Reply<CommitSynchronizedResizeResponse>,
    ) -> Result<(), Misbehavior> {
        if self
            .core
            .commit_synchronized_resize(message.remote_layer_id, message.token)
        {
            reply.send(CommitSynchronizedResizeResponse);
        }
        Ok(())
    }

    fn set_window_server_may_show_high_dynamic_range(
        &mut self,
        message: SetWindowServerMayShowHighDynamicRange,
    ) -> Result<(), Misbehavior> {
        self.core
            .set_window_server_may_show_high_dynamic_range(message.may_show, self.now);
        Ok(())
    }

    fn finish_reconnecting(&mut self, message: FinishReconnecting) -> Result<(), Misbehavior> {
        self.core.complete_registration(message.registration);
        Ok(())
    }

    fn viewport_size_updated(
        &mut self,
        message: compositor_control_server::messages::ViewportSizeUpdated,
    ) -> Result<(), Misbehavior> {
        if !is_valid_device_pixel_ratio(message.device_pixel_ratio) {
            return Err(Misbehavior("Invalid device pixel ratio"));
        }
        self.core.viewport_size_updated(
            message.context_id,
            message.viewport_size,
            message.device_pixel_ratio,
            message.window_resize_in_progress == WindowResizingInProgress::Yes,
            self.now,
        );
        Ok(())
    }

    fn set_ui_overlays(&mut self, message: SetUiOverlays) -> Result<(), Misbehavior> {
        self.core
            .set_ui_overlays(message.context_id, message.overlays, self.now);
        Ok(())
    }

    fn set_display_metadata(&mut self, message: SetDisplayMetadata) -> Result<(), Misbehavior> {
        if !message.refresh_rate.is_finite() || message.refresh_rate <= 0.0 {
            return Err(Misbehavior("Invalid display refresh rate"));
        }
        if message
            .high_dynamic_range_headroom
            .is_some_and(|headroom| !headroom.is_finite() || headroom < 1.0)
        {
            return Err(Misbehavior("Invalid display HDR headroom"));
        }
        self.core.set_display_metadata(
            message.context_id,
            message.display_id,
            message.refresh_rate,
            message.high_dynamic_range_headroom,
            self.now,
        );
        Ok(())
    }

    fn set_context_presents_from_cpu_memory(
        &mut self,
        message: SetContextPresentsFromCpuMemory,
    ) -> Result<(), Misbehavior> {
        self.core
            .set_presents_from_cpu_memory(message.context_id, message.presents_from_cpu_memory, self.now);
        Ok(())
    }

    fn set_context_scales_frames_to_fit(&mut self, message: SetContextScalesFramesToFit) -> Result<(), Misbehavior> {
        self.core
            .set_scales_frames_to_fit(message.context_id, message.scales_frames_to_fit, self.now);
        Ok(())
    }
}
