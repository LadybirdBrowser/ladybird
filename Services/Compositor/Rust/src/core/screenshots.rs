/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The screenshots that the Browser asks for. The WebContent process it asks one of names the context and the area that the
//! screenshot shows, once it has handed over their frames. The screenshot then waits until what it draws is ready. A
//! snapshot of the frame on screen waits for nothing.

use super::video_sinks::VideoSinkOfClient;
use super::{CompositorCore, ContextOwnerCheckResult};
use crate::host::{Timer, WebContentClientId};
use crate::presenting::rect_of_size;
use crate::surfaces::painting_surface::PaintingSurface;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::compositor_control_server::messages::TakeScreenshotResponse;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    PrepareRemoteDescendantsForScreenshotResponse, ScreenshotFrameReady,
};
use libcompositing_rust::ipc_types::{
    Compositing_ScreenshotRequestId as ScreenshotRequestId, Gfx_AlphaType, SharedBitmap,
    Web_Bindings_PredefinedColorSpace,
};
use libcompositing_rust::visual_context::world_transforms::translation_on_whole_device_pixels;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::{IntPoint, IntRect, IntSize};
use libimagedecoderclient_rust::image::BitmapFormat;
use libipc_rust::Reply;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// `Web::maximum_screenshot_dimension`.
const MAXIMUM_SCREENSHOT_LENGTH: i32 = 16384;
/// `Web::maximum_tab_capture_pixels`.
const MAXIMUM_TAB_CAPTURE_PIXELS: i32 = 16 * 1024 * 1024;

/// How long a screenshot waits for the video sinks it draws to catch up to their clocks, after which it shows the frames they
/// have.
const VIDEO_SINK_LIMIT: Duration = Duration::from_seconds(2);
/// How long it waits for the still images it draws to be decoded, after which it goes without those that are not.
const STILL_IMAGE_LIMIT: Duration = Duration::from_seconds(10);

pub(super) struct Screenshot {
    client: WebContentClientId,
    required_context_id: Option<CompositorContextId>,
    required_viewport_size: Option<IntSize>,
    reply: Reply<TakeScreenshotResponse>,
    /// None until the client names it.
    frame: Option<ScreenshotFrame>,
}

#[derive(Debug, PartialEq, Eq)]
enum FrameCheck {
    Accept,
    Ignore,
    Fail,
}

impl Screenshot {
    fn check_frame(
        &self,
        client: WebContentClientId,
        context_id: CompositorContextId,
        frame: Option<&ScreenshotFrameReady>,
    ) -> FrameCheck {
        if self.client != client || self.frame.is_some() {
            return FrameCheck::Ignore;
        }
        // A single WebContent process can own pages in several tabs. Only the requested tab may supply its frame.
        if self.required_context_id.is_some_and(|required| required != context_id) {
            return FrameCheck::Fail;
        }
        if let Some(frame) = frame {
            if !is_valid_size(frame.size) {
                return FrameCheck::Fail;
            }
            // Only tab captures are bound to a specific context. Check their pixel budget
            // here as well as in WebContent, before allocating the shared bitmap.
            if self.required_context_id.is_some() && frame.size.width * frame.size.height > MAXIMUM_TAB_CAPTURE_PIXELS {
                return FrameCheck::Fail;
            }
            // Only an explicit extension crop uses document coordinates. WebDriver and element
            // screenshots use rectangles relative to the viewport, even for offscreen content.
            let document_crop = self.required_context_id.is_some() && self.required_viewport_size.is_none();
            if frame.relative_to_document != document_crop {
                return FrameCheck::Fail;
            }
            // A viewport capture has to show exactly the viewport the Browser asked for, even after a resize.
            if let Some(size) = self.required_viewport_size
                && (frame.origin != IntPoint::default() || frame.size != size)
            {
                return FrameCheck::Fail;
            }
        }
        FrameCheck::Accept
    }
}

struct ScreenshotFrame {
    context_id: CompositorContextId,
    size: IntSize,
    origin: IntPoint,
    relative_to_document: bool,
    waits_since: MonotonicTime,
    /// Each sink is caught up once, as one that isn't ticking falls behind its clock again as soon as it plays on.
    sinks_caught_up: HashSet<VideoSinkOfClient>,
}

/// The reply to a client that waits for other processes, which goes once none of them holds this any longer.
struct ReplyOncePainted(Option<Reply<PrepareRemoteDescendantsForScreenshotResponse>>);

impl Drop for ReplyOncePainted {
    fn drop(&mut self) {
        if let Some(reply) = self.0.take() {
            reply.send(PrepareRemoteDescendantsForScreenshotResponse);
        }
    }
}

fn is_valid_size(size: IntSize) -> bool {
    let is_valid_length = |length| (1..=MAXIMUM_SCREENSHOT_LENGTH).contains(&length);
    is_valid_length(size.width) && is_valid_length(size.height)
}

fn create_pixels(size: IntSize) -> Option<AnonymousBuffer> {
    AnonymousBuffer::create(size.width as usize * size.height as usize * size_of::<u32>()).ok()
}

fn bitmap_of_pixels(pixels: AnonymousBuffer, size: IntSize) -> Option<SharedBitmap> {
    Some(SharedBitmap {
        pixels: pixels.shared_memory?.1.into(),
        size,
        format: BitmapFormat::BGRA8888 as u32,
        alpha_type: Gfx_AlphaType::Premultiplied as u32,
    })
}

impl CompositorCore {
    pub(super) fn request_screenshot(
        &self,
        client: WebContentClientId,
        request_id: ScreenshotRequestId,
        required_context_id: Option<CompositorContextId>,
        required_viewport_size: Option<IntSize>,
        reply: Reply<TakeScreenshotResponse>,
    ) {
        // NB: The Browser waits on for a request that is let go of, so every screenshot that fails is answered.
        if !self.display_list_chunk_stores.has_client(client) {
            reply.send(TakeScreenshotResponse { screenshot: None });
            return;
        }
        let core: *const Self = self;
        reply.on_cancelled_local(move || {
            // SAFETY: The process ends with the connection of the Browser, so the core is there for all its requests.
            unsafe { &*core }.fail_screenshot(request_id);
        });
        let screenshot = Screenshot {
            client,
            required_context_id,
            required_viewport_size,
            reply,
            frame: None,
        };
        // The Browser asks for each screenshot once, and again only of a Compositor that has replaced the one it asked.
        let replaced = self.screenshots.borrow_mut().insert(request_id, screenshot);
        assert!(replaced.is_none());
    }

    fn check_screenshot_request(
        &self,
        client: WebContentClientId,
        request_id: ScreenshotRequestId,
        context_id: CompositorContextId,
        frame: Option<&ScreenshotFrameReady>,
    ) -> bool {
        let check = self
            .screenshots
            .borrow()
            .get(&request_id)
            .map(|screenshot| screenshot.check_frame(client, context_id, frame));
        if check == Some(FrameCheck::Fail) {
            self.fail_screenshot(request_id);
        }
        check == Some(FrameCheck::Accept)
    }

    /// Has each process that owns a descendant of the context in another process paint it, along with whatever lies below
    /// it, and tells the client once every one of them has handed over its frames, or gone away.
    pub(super) fn prepare_remote_descendants_for_screenshot(
        &self,
        client: WebContentClientId,
        request_id: ScreenshotRequestId,
        context_id: CompositorContextId,
        reply: Reply<PrepareRemoteDescendantsForScreenshotResponse>,
    ) {
        let reply = Rc::new(ReplyOncePainted(Some(reply)));
        if !self.check_screenshot_request(client, request_id, context_id, None)
            || self.check_context_owner(context_id, client) != ContextOwnerCheckResult::OwnedByClient
        {
            return;
        }

        // From the first context of a branch that another process owns on down, each process paints the contexts it owns
        // there, the client's included. Above that point, the client paints its own once they have.
        let mut contexts_by_painter: HashMap<WebContentClientId, Vec<CompositorContextId>> = HashMap::new();
        let mut to_visit = vec![(context_id, false)];
        while let Some((id, is_below_another_process)) = to_visit.pop() {
            let owner = self.contexts[&id].borrow().web_content_client_id();
            let is_painted_by_owner = is_below_another_process || owner != client;
            if is_painted_by_owner {
                contexts_by_painter.entry(owner).or_default().push(id);
            }
            for (&child_id, child) in &self.contexts {
                // A loop of contexts comes back to the one that the walk started from.
                if child_id != context_id && child.borrow().parent_context_id() == Some(id) {
                    to_visit.push((child_id, is_painted_by_owner));
                }
            }
        }
        for (painter, context_ids) in contexts_by_painter {
            self.host
                .paint_contexts_for_screenshot(painter, context_ids, reply.clone());
        }
    }

    pub(super) fn screenshot_frame_ready(
        &self,
        client: WebContentClientId,
        message: ScreenshotFrameReady,
        now: MonotonicTime,
    ) {
        let ScreenshotFrameReady {
            request_id,
            context_id,
            size,
            origin,
            relative_to_document,
        } = message;
        if !self.check_screenshot_request(client, request_id, context_id, Some(&message)) {
            return;
        }
        if self.check_context_owner(context_id, client) != ContextOwnerCheckResult::OwnedByClient {
            self.fail_screenshot(request_id);
            return;
        }
        if let Some(screenshot) = self.screenshots.borrow_mut().get_mut(&request_id) {
            screenshot.frame = Some(ScreenshotFrame {
                context_id,
                size,
                origin,
                relative_to_document,
                waits_since: now,
                sinks_caught_up: HashSet::new(),
            });
        }
        self.update_still_images_drawn_in_tree_of(context_id);
        self.check_waiting_screenshots_soon();
    }

    /// The contexts that screenshots are to show once what they draw is ready.
    pub(super) fn contexts_of_waiting_screenshots(&self) -> Vec<CompositorContextId> {
        let screenshots = self.screenshots.borrow();
        let frames = screenshots.values().filter_map(|screenshot| screenshot.frame.as_ref());
        frames.map(|frame| frame.context_id).collect()
    }

    pub(super) fn sink_is_first_caught_up_for_screenshot(
        &self,
        request_id: ScreenshotRequestId,
        sink: VideoSinkOfClient,
    ) -> bool {
        let mut screenshots = self.screenshots.borrow_mut();
        let frame = screenshots.get_mut(&request_id).and_then(|it| it.frame.as_mut());
        frame.is_some_and(|frame| frame.sinks_caught_up.insert(sink))
    }

    /// Painting may update the sinks, so it waits until whatever found them caught up is done with them.
    pub(super) fn check_waiting_screenshots_soon(&self) {
        if !self.contexts_of_waiting_screenshots().is_empty() {
            self.host.schedule(Timer::ScreenshotsMayBeReady, Duration::zero());
        }
    }

    pub(super) fn check_waiting_screenshots(&self, now: MonotonicTime) {
        let waiting: Vec<_> = self
            .screenshots
            .borrow()
            .iter()
            .filter_map(|(&request_id, screenshot)| {
                let frame = screenshot.frame.as_ref()?;
                Some((request_id, frame.context_id, now - frame.waits_since))
            })
            .collect();
        let (ready, waiting): (Vec<_>, Vec<_>) = waiting
            .into_iter()
            .map(|(request_id, context_id, waited)| {
                let time_left = self.time_left_to_wait_for_screenshot(request_id, context_id, waited, now);
                (request_id, time_left)
            })
            .partition(|(_, time_left)| time_left.is_zero());
        if let Some(time_left) = waiting.into_iter().map(|(_, time_left)| time_left).min() {
            self.host.schedule(Timer::ScreenshotWaitedLongEnough, time_left);
        }
        for (request_id, _) in ready {
            self.paint_waiting_screenshot(request_id, now);
        }
    }

    /// A document crop can show content that the next regular frame skips. Wait for images and video
    /// only while we still have the display list recorded for the crop.
    pub(super) fn finish_document_captures_before_replacing_frame(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) {
        let requests: Vec<_> = self
            .screenshots
            .borrow()
            .iter()
            .filter_map(|(&id, screenshot)| {
                let frame = screenshot.frame.as_ref()?;
                (frame.relative_to_document && frame.context_id == context_id).then_some(id)
            })
            .collect();
        for id in requests {
            self.paint_waiting_screenshot(id, now);
        }
    }

    fn paint_waiting_screenshot(&self, request_id: ScreenshotRequestId, now: MonotonicTime) {
        let Some(screenshot) = self.screenshots.borrow_mut().remove(&request_id) else {
            return;
        };
        let frame = screenshot.frame.as_ref();
        let picture = frame.and_then(|frame| self.paint_frame_of_screenshot(frame, now));
        self.finish_screenshot(screenshot, picture);
    }

    fn time_left_to_wait_for_screenshot(
        &self,
        request_id: ScreenshotRequestId,
        context_id: CompositorContextId,
        waited: Duration,
        now: MonotonicTime,
    ) -> Duration {
        if waited < VIDEO_SINK_LIMIT && !self.catch_up_video_sinks_for_screenshot(request_id, context_id, now) {
            return VIDEO_SINK_LIMIT - waited;
        }
        if waited < STILL_IMAGE_LIMIT && self.still_images_of_screenshot_await_pixels(context_id) {
            return STILL_IMAGE_LIMIT - waited;
        }
        Duration::zero()
    }

    fn paint_frame_of_screenshot(&self, frame: &ScreenshotFrame, now: MonotonicTime) -> Option<SharedBitmap> {
        let pixels = create_pixels(frame.size)?;
        let surface = self
            .raster
            .create_surface_over_pixels(frame.size, pixels.map_read_write().ok()?);
        // The document can grow, shrink or scroll while waiting for remote frames, images or video.
        // Locate and clip the crop using the scroll tree of the frame we're about to paint.
        let mut origin = frame.origin;
        let mut target = surface.target_state();
        if frame.relative_to_document {
            let context = self.context_if_present(frame.context_id)?.borrow();
            target = target.clipped(context.document_clip_for_screenshot(origin, frame.size));
            let offset = context.presented_viewport_scroll_offset();
            let snapped = translation_on_whole_device_pixels(offset, None);
            origin.x = origin.x.saturating_sub(snapped.x as i32);
            origin.y = origin.y.saturating_sub(snapped.y as i32);
        }
        let painted = surface.with_target_state(target, || {
            self.paint_screenshot(frame.context_id, &surface, origin, frame.relative_to_document, now)
        });
        if !painted {
            return None;
        }
        bitmap_of_pixels(pixels, frame.size)
    }

    /// The frame of the context that is on screen, if there is one.
    pub(super) fn take_frame_snapshot(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) -> Option<SharedBitmap> {
        let (surface, size) = self.presented_frame_for_snapshot(context_id, now)?;
        self.bitmap_read_back_from(&surface, size)
    }

    /// What a layer of the frame of the context that is on screen holds, and the part of the layer that it shows.
    pub(super) fn take_picture_of_layer(
        &self,
        context_id: CompositorContextId,
        layer_id: u64,
        maximum_size: u32,
        now: MonotonicTime,
    ) -> Option<(SharedBitmap, IntRect)> {
        let (surface, rect) = self.picture_of_layer(context_id, layer_id, maximum_size, now)?;
        Some((self.bitmap_read_back_from(&surface, surface.size())?, rect))
    }

    fn bitmap_read_back_from(&self, surface: &Rc<PaintingSurface>, size: IntSize) -> Option<SharedBitmap> {
        let pixels = create_pixels(size)?;
        self.raster.read_back_surface(
            surface,
            rect_of_size(size),
            Gfx_AlphaType::Premultiplied,
            Web_Bindings_PredefinedColorSpace::Srgb,
            &pixels.map_read_write().ok()?,
        )?;
        bitmap_of_pixels(pixels, size)
    }

    fn fail_screenshot(&self, request_id: ScreenshotRequestId) {
        let screenshot = self.screenshots.borrow_mut().remove(&request_id);
        if let Some(screenshot) = screenshot {
            self.finish_screenshot(screenshot, None);
        }
    }

    fn finish_screenshot(&self, screenshot: Screenshot, picture: Option<SharedBitmap>) {
        // The images that the context draws may have kept their pixels only for the screenshot.
        if let Some(frame) = screenshot.frame {
            self.update_still_images_drawn_in_tree_of(frame.context_id);
        }
        screenshot.reply.send(TakeScreenshotResponse {
            screenshot: picture.map(Some),
        });
    }

    /// The client paints nothing more, and is told of nothing.
    pub fn fail_screenshots_of_client(&self, client: WebContentClientId) {
        let failed: Vec<_> = self
            .screenshots
            .borrow()
            .iter()
            .filter(|(_, screenshot)| screenshot.client == client)
            .map(|(&request_id, _)| request_id)
            .collect();
        for request_id in failed {
            self.fail_screenshot(request_id);
        }
        self.check_waiting_screenshots_soon();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_capture_is_bound_to_the_requested_context() {
        let client = WebContentClientId(1);
        let tab = CompositorContextId(2);
        let other = CompositorContextId(3);
        let mut screenshot = Screenshot {
            client,
            required_context_id: Some(tab),
            required_viewport_size: None,
            reply: Reply::new(libipc_rust::ReplyTo::nobody()),
            frame: None,
        };
        assert_eq!(screenshot.check_frame(client, tab, None), FrameCheck::Accept);
        assert_eq!(screenshot.check_frame(client, other, None), FrameCheck::Fail);
        assert_eq!(
            screenshot.check_frame(WebContentClientId(4), tab, None),
            FrameCheck::Ignore
        );

        // An element screenshot can name a different context, such as a child frame.
        screenshot.required_context_id = None;
        assert_eq!(screenshot.check_frame(client, other, None), FrameCheck::Accept);
    }

    #[test]
    fn tab_captures_limit_the_area_before_allocating_pixels() {
        let client = WebContentClientId(1);
        let tab = CompositorContextId(2);
        let mut screenshot = Screenshot {
            client,
            required_context_id: Some(tab),
            required_viewport_size: None,
            reply: Reply::new(libipc_rust::ReplyTo::nobody()),
            frame: None,
        };
        let mut frame = ScreenshotFrameReady {
            request_id: ScreenshotRequestId(3),
            context_id: tab,
            size: IntSize {
                width: 4096,
                height: 4096,
            },
            origin: IntPoint::default(),
            relative_to_document: true,
        };
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Accept);
        frame.size.width += 1;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Fail);

        frame.relative_to_document = false;
        screenshot.required_viewport_size = Some(frame.size);
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Fail);

        // A WebDriver screenshot only has the per-dimension limits.
        screenshot.required_context_id = None;
        screenshot.required_viewport_size = None;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Accept);
    }

    #[test]
    fn a_viewport_capture_requires_the_area_authorized_by_the_browser() {
        let client = WebContentClientId(1);
        let tab = CompositorContextId(2);
        let size = IntSize {
            width: 800,
            height: 600,
        };
        let mut screenshot = Screenshot {
            client,
            required_context_id: Some(tab),
            required_viewport_size: Some(size),
            reply: Reply::new(libipc_rust::ReplyTo::nobody()),
            frame: None,
        };
        let mut frame = ScreenshotFrameReady {
            request_id: ScreenshotRequestId(3),
            context_id: tab,
            size,
            origin: IntPoint::default(),
            relative_to_document: false,
        };
        assert_eq!(screenshot.check_frame(client, tab, None), FrameCheck::Accept);
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Accept);
        frame.size.width += 1;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Fail);
        frame.size = size;
        frame.origin.y = -1;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Fail);
        frame.origin = IntPoint::default();
        frame.relative_to_document = true;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Fail);

        screenshot.required_viewport_size = None;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Accept);
        frame.relative_to_document = false;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Fail);

        // WebDriver can paint a rectangle offset from the viewport, in viewport coordinates.
        screenshot.required_context_id = None;
        frame.origin.y = -10;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Accept);
        frame.relative_to_document = true;
        assert_eq!(screenshot.check_frame(client, tab, Some(&frame)), FrameCheck::Fail);
    }
}
