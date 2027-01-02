/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The still images of WebContent processes: which of them the display lists draw and how large, and from that, when
//! each is decoded, at which of its reduced sizes, and when its pixels are let go of again. The host keeps the pixels.

use super::CompositorCore;
use super::animated_image::AnimatedImage;
use super::image_decoders::{ImageDecoders, reduced_size, reduction_denominator_giving};
use super::messages::receive_image_frame;
use crate::crash_note::WorkForClient;
use crate::host::{Host, Timer, WebContentClientId};
use crate::presenting::PurgeableTiles;
use crate::raster_host::RasterHost;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::ImageFrameResourceId;
use libcompositing_rust::display_list::image_draw_scales::largest_draw_scales_of_images;
use libcompositing_rust::ipc_types::Compositing_EncodedImageResource;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::DecodeStillImageResponse;
use libcompositing_rust::scrolling::CompositorContextId;
use libcompositing_rust::visual_context::VisualContextTree;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use libipc_rust::{Misbehavior, Reply};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Once the pixels of the images of a process add up to more than this, those that no display list has drawn for a while
/// are let go of, the ones drawn longest ago first. A process whose pages are all hidden keeps none, as it may stay hidden
/// for hours, and decodes the images it draws again once a page is shown.
const BUDGET_FOR_PIXELS: usize = 16 * 1024 * 1024;
const IDLE_TIME_BEFORE_DISCARD: Duration = Duration::from_seconds(5);
/// A decode that failed is tried again after this, with the delay doubling after each failure, until it has failed this
/// many times.
const DELAY_BEFORE_DECODING_AGAIN_AFTER_FAILURE: Duration = Duration::from_seconds(1);
const MAX_FAILED_ATTEMPTS: u8 = 5;
/// How many decodes of a process are asked for at a time: enough to keep the four threads of its image decoder busy. The
/// decoder copies the data of an image as it is asked for, and an image can leave the screen before its turn comes.
const MAX_DECODES_IN_FLIGHT: usize = 8;
/// An image drawn smaller than its pixels allow is decoded smaller only once it has stayed so this long, so that one
/// whose size changes back and forth, as in a transition, is not decoded again for each change.
const DEFAULT_DELAY_BEFORE_DECODING_SMALLER: Duration = Duration::from_seconds(5);
/// An image is decoded at the largest reduction that still has a pixel for each device pixel it covers, with a little
/// slack so that an image drawn at about the size of a reduction is not decoded at twice its size.
const DEVICE_PIXELS_PER_FRAME_PIXEL_SLACK: f32 = 1.05;

pub(super) fn reduction_denominator_for_draws_at(device_pixels_per_image_pixel: f32) -> u8 {
    [8u8, 4, 2]
        .into_iter()
        .find(|&denominator| {
            device_pixels_per_image_pixel * f32::from(denominator) <= DEVICE_PIXELS_PER_FRAME_PIXEL_SLACK
        })
        .unwrap_or(1)
}

/// What holds a decode off.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    BackOffAfterFailedDecode,
    WaitBeforeDecodingSmaller,
}

struct StillImage {
    encoded_data: AnonymousBuffer,
    natural_size: IntSize,
    can_decode_at_reduced_sizes: bool,
    /// The reduction that the pixels the image has were decoded at, if it has any.
    pixels_at: Option<u8>,
    /// The reduction the draws of the image last wanted.
    wanted_reduction_denominator: u8,
    decoding_at: Option<u8>,
    hold: Option<(Hold, MonotonicTime)>,
    failed_attempts: u8,
    is_drawn: bool,
    /// What script that waits for the image to be decoded hears.
    replies: Vec<Reply<DecodeStillImageResponse>>,
    /// When a display list last drew the image, or script had it decoded.
    last_needed: MonotonicTime,
}

impl StillImage {
    fn is_needed(&self) -> bool {
        self.is_drawn || !self.replies.is_empty()
    }

    fn size_of_pixels(&self) -> usize {
        self.pixels_at.map_or(0, |reduction_denominator| {
            let size = reduced_size(self.natural_size, reduction_denominator);
            size.width as usize * size.height as usize * size_of::<u32>()
        })
    }

    fn has_failed_for_good(&self) -> bool {
        self.failed_attempts >= MAX_FAILED_ATTEMPTS
    }

    fn is_held_by(&self, hold: Hold) -> bool {
        self.hold.is_some_and(|(held_by, _)| held_by == hold)
    }

    /// The reduction to decode the image at now, if it is to be decoded.
    fn reduction_denominator_to_decode_at(&self) -> Option<u8> {
        (self.is_needed()
            && self.pixels_at != Some(self.wanted_reduction_denominator)
            && self.decoding_at.is_none()
            && self.hold.is_none()
            && !self.has_failed_for_good())
        .then_some(self.wanted_reduction_denominator)
    }

    /// Whether other pixels are on their way, or will be once there is a decoder.
    fn awaits_pixels(&self) -> bool {
        self.decoding_at.is_some() || self.reduction_denominator_to_decode_at().is_some()
    }

    fn is_drawn_at(
        &mut self,
        device_pixels_per_image_pixel: f32,
        delay_before_decoding_smaller: Duration,
        now: MonotonicTime,
    ) {
        self.is_drawn = true;
        let reduction_denominator = if self.can_decode_at_reduced_sizes {
            reduction_denominator_for_draws_at(device_pixels_per_image_pixel)
        } else {
            1
        };
        // Nothing shows for an image without pixels, so it does not wait to be decoded, however small it is drawn.
        let waits_before_decoding_smaller = !delay_before_decoding_smaller.is_zero()
            && self
                .pixels_at
                .is_some_and(|pixels_at| reduction_denominator > pixels_at);
        // An image that is drawn smaller again while it waits to be decoded smaller is decoded at the size the largest of
        // those draws needs, once the wait that began with the first of them ends.
        if waits_before_decoding_smaller && self.is_held_by(Hold::WaitBeforeDecodingSmaller) {
            self.wanted_reduction_denominator = self.wanted_reduction_denominator.min(reduction_denominator);
            return;
        }
        self.wanted_reduction_denominator = reduction_denominator;
        // A decode that failed is not tried again until the hold ends, whatever size is wanted by then.
        if self.is_held_by(Hold::BackOffAfterFailedDecode) {
            return;
        }
        self.hold = waits_before_decoding_smaller
            .then_some((Hold::WaitBeforeDecodingSmaller, now + delay_before_decoding_smaller));
    }

    fn is_no_longer_drawn(&mut self, now: MonotonicTime) {
        self.is_drawn = false;
        self.last_needed = now;
        if let Some(pixels_at) = self.pixels_at {
            self.wanted_reduction_denominator = pixels_at;
        }
        if self.is_held_by(Hold::WaitBeforeDecodingSmaller) {
            self.hold = None;
        }
    }

    fn tell_page(&mut self, is_decoded: bool) {
        for reply in self.replies.drain(..) {
            reply.send(DecodeStillImageResponse { is_decoded });
        }
    }

    fn decode_failed(&mut self, now: MonotonicTime) {
        self.decoding_at = None;
        self.tell_page(false);
        let delay = DELAY_BEFORE_DECODING_AGAIN_AFTER_FAILURE.scaled_by(1 << self.failed_attempts, 1);
        self.failed_attempts += 1;
        self.hold = Some((Hold::BackOffAfterFailedDecode, now + delay));
    }
}

/// The images a context draws.
#[derive(Default)]
struct ImagesDrawnByContext {
    /// See `context_needs_pixels_of_images`.
    needs_pixels: bool,
    display_list_id: Option<u64>,
    visual_context_tree: Option<Arc<VisualContextTree>>,
    /// By image id, how large the display list of the context draws it, see `largest_draw_scales_of_images`.
    scales: Rc<HashMap<u64, f32>>,
    /// How much larger than that the context is rastered.
    raster_scale: f32,
    previous_display_list_id: Option<u64>,
    /// The images of the display list that the last frame shows, until another frame shows the one after it.
    ids_in_previous_display_list: Rc<HashSet<u64>>,
}

impl ImagesDrawnByContext {
    fn scale_of(&self, id: u64) -> Option<f32> {
        self.scales.get(&id).map(|scale| scale * self.raster_scale)
    }

    fn ids(&self) -> impl Iterator<Item = u64> {
        self.scales.keys().chain(&*self.ids_in_previous_display_list).copied()
    }

    /// The images that the context draws another way than it did, or only one of the two times.
    fn ids_drawn_unlike(&self, before: &Self) -> HashSet<u64> {
        let was_in_previous_display_list = |drawn: &Self, id| drawn.ids_in_previous_display_list.contains(&id);
        self.ids()
            .chain(before.ids())
            .filter(|&id| {
                self.scale_of(id) != before.scale_of(id)
                    || was_in_previous_display_list(self, id) != was_in_previous_display_list(before, id)
            })
            .collect()
    }
}

#[derive(Default)]
struct StillImagesOfClient {
    /// In order of id, so that images that are to be decoded together are decoded in the order they loaded.
    images: BTreeMap<u64, StillImage>,
    drawn_by_contexts: HashMap<CompositorContextId, ImagesDrawnByContext>,
    delay_before_decoding_smaller: Option<Duration>,
}

impl StillImagesOfClient {
    /// Answers whether that changes how any image is drawn, or how many pixels the client may keep.
    fn set_images_drawn_by_context(
        &mut self,
        context_id: CompositorContextId,
        drawn: ImagesDrawnByContext,
        now: MonotonicTime,
    ) -> bool {
        let changed_ids = match self.drawn_by_contexts.get(&context_id) {
            Some(before) => drawn.ids_drawn_unlike(before),
            None => drawn.ids().collect(),
        };
        let budget_before = self.budget_for_pixels();
        self.drawn_by_contexts.insert(context_id, drawn);

        let delay = self
            .delay_before_decoding_smaller
            .unwrap_or(DEFAULT_DELAY_BEFORE_DECODING_SMALLER);
        for &id in &changed_ids {
            let Some(image) = self.images.get_mut(&id) else {
                continue;
            };
            let contexts = || self.drawn_by_contexts.values();
            if let Some(scale) = contexts().filter_map(|drawn| drawn.scale_of(id)).reduce(f32::max) {
                image.is_drawn_at(scale, delay, now);
            } else if image.is_drawn && !contexts().any(|drawn| drawn.ids_in_previous_display_list.contains(&id)) {
                image.is_no_longer_drawn(now);
            }
        }
        !changed_ids.is_empty() || self.budget_for_pixels() != budget_before
    }

    /// The decodes that the host was asked for end without an answer, as their decoder is gone. Unless it answered any,
    /// one of them may be what it cannot do, so they count as failed.
    fn decoder_is_gone(&mut self, had_answered: bool, now: MonotonicTime) {
        for image in self.images.values_mut().filter(|image| image.decoding_at.is_some()) {
            if had_answered {
                image.decoding_at = None;
            } else {
                image.decode_failed(now);
            }
        }
    }

    /// Starts the decodes that are due, and gives up those of images that nothing needs anymore.
    fn start_decodes(&mut self, client: WebContentClientId, host: &Host, decoders: &ImageDecoders) {
        let mut decodes_in_flight = 0;
        for (&id, image) in &mut self.images {
            if image.decoding_at.is_some() && !image.is_needed() {
                decoders.cancel_decode_of_still_image(client, id);
                image.decoding_at = None;
            }
            decodes_in_flight += usize::from(image.decoding_at.is_some());
        }
        for (&id, image) in &mut self.images {
            if decodes_in_flight == MAX_DECODES_IN_FLIGHT {
                return;
            }
            let Some(reduction_denominator) = image.reduction_denominator_to_decode_at() else {
                continue;
            };
            let size = reduced_size(image.natural_size, reduction_denominator);
            if !decoders.decode_still_image(client, host, id, &image.encoded_data, size) {
                return;
            }
            image.decoding_at = Some(reduction_denominator);
            decodes_in_flight += 1;
        }
    }

    /// How many bytes of pixels that no display list draws the client may keep.
    fn budget_for_pixels(&self) -> usize {
        // Images can have pixels before the first display list of their page is here.
        let is_hidden =
            !self.drawn_by_contexts.is_empty() && self.drawn_by_contexts.values().all(|drawn| !drawn.needs_pixels);
        if is_hidden { 0 } else { BUDGET_FOR_PIXELS }
    }

    fn size_of_pixels(&self) -> usize {
        self.images.values().map(StillImage::size_of_pixels).sum()
    }

    /// Lets go of the pixels that nothing has needed for `idle_time`, those needed longest ago first, until the pixels of
    /// the client take up no more than `budget`, and answers how many images lost theirs.
    fn discard_idle_pixels(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        budget: usize,
        idle_time: Duration,
        now: MonotonicTime,
    ) -> u64 {
        let mut size = self.size_of_pixels();
        if size <= budget {
            return 0;
        }
        let mut idle_images: Vec<(u64, &mut StillImage)> = self
            .images
            .iter_mut()
            .filter(|(_, image)| {
                image.pixels_at.is_some() && !image.is_needed() && image.last_needed + idle_time <= now
            })
            .map(|(&id, image)| (id, image))
            .collect();
        idle_images.sort_unstable_by_key(|(id, image)| (image.last_needed, *id));
        let mut discarded = 0;
        for (id, image) in idle_images {
            if size <= budget {
                break;
            }
            size -= image.size_of_pixels();
            image.pixels_at = None;
            raster.replace_pixels_of_image(client, id, None, true);
            discarded += 1;
        }
        discarded
    }

    /// When a hold ends or pixels may be let go of next.
    fn next_deadline(&self) -> Option<MonotonicTime> {
        let holds = self
            .images
            .values()
            .filter(|image| image.is_needed() && !image.has_failed_for_good())
            .filter_map(|image| image.hold.map(|(_, until)| until));
        let discard = (self.size_of_pixels() > self.budget_for_pixels())
            .then(|| {
                self.images
                    .values()
                    .filter(|image| image.pixels_at.is_some() && !image.is_needed())
                    .map(|image| image.last_needed + IDLE_TIME_BEFORE_DISCARD)
                    .min()
            })
            .flatten();
        holds.chain(discard).min()
    }
}

#[derive(Default)]
pub(super) struct StillImages {
    clients: RefCell<HashMap<WebContentClientId, StillImagesOfClient>>,
    /// The contexts that may draw their images at another scale since the core last looked.
    contexts_painted: RefCell<HashSet<CompositorContextId>>,
    /// When the timer of the images fires, if it runs.
    timer_deadline: Cell<Option<MonotonicTime>>,
}

impl StillImages {
    /// Has the core look, before it returns to the host, at how large the context now draws its images.
    pub(super) fn context_was_painted(&self, context_id: CompositorContextId) {
        self.contexts_painted.borrow_mut().insert(context_id);
    }
}

impl CompositorCore {
    fn change_still_images_of<R>(
        &self,
        client: WebContentClientId,
        change: impl FnOnce(&mut StillImagesOfClient) -> R,
    ) -> Option<R> {
        let result = change(self.still_images.clients.borrow_mut().get_mut(&client)?);
        self.still_images_changed(client);
        Some(result)
    }

    fn still_images_changed(&self, client: WebContentClientId) {
        if let Some(images) = self.still_images.clients.borrow_mut().get_mut(&client) {
            images.start_decodes(client, &self.host, &self.image_decoders);
        }
        self.schedule_update_of_still_images();
        self.check_waiting_screenshots_soon();
    }

    fn schedule_update_of_still_images(&self) {
        let deadline = self
            .still_images
            .clients
            .borrow()
            .values()
            .filter_map(StillImagesOfClient::next_deadline)
            .min();
        if self.still_images.timer_deadline.replace(deadline) == deadline {
            return;
        }
        match deadline {
            Some(deadline) => {
                let delay = (deadline - MonotonicTime::now()).max(Duration::zero());
                self.host.schedule(Timer::StillImagesAreDue, delay);
            }
            None => self.host.unschedule(Timer::StillImagesAreDue),
        }
    }

    pub(super) fn still_images_are_due(&self) {
        self.still_images.timer_deadline.set(None);
        let now = MonotonicTime::now();
        for (&client, images) in self.still_images.clients.borrow_mut().iter_mut() {
            let _work = WorkForClient::begin(client);
            for image in images.images.values_mut() {
                if image.hold.is_some_and(|(_, until)| until <= now) {
                    image.hold = None;
                }
            }
            let budget = images.budget_for_pixels();
            images.discard_idle_pixels(client, &self.raster, budget, IDLE_TIME_BEFORE_DISCARD, now);
            images.start_decodes(client, &self.host, &self.image_decoders);
        }
        self.schedule_update_of_still_images();
    }

    /// Takes in how large the contexts that were painted now draw their images, which a zoom or the context they are
    /// nested in changes, and which animated images they show.
    pub(super) fn update_images_of_painted_contexts(&self) {
        let contexts = std::mem::take(&mut *self.still_images.contexts_painted.borrow_mut());
        for context_id in contexts {
            self.update_still_images_drawn_by(context_id);
            self.update_animated_images_in_view_of(context_id);
        }
    }

    pub(super) fn update_still_images_drawn_in_tree_of(&self, context_id: CompositorContextId) {
        for &id in self.contexts.keys() {
            if self.is_in_tree_of(context_id, id) {
                self.update_still_images_drawn_by(id);
            }
        }
    }

    fn is_in_tree_of(&self, containing_context_id: CompositorContextId, context_id: CompositorContextId) -> bool {
        context_id == containing_context_id
            || self
                .context_still_nested_in(containing_context_id, Some(context_id))
                .is_some()
    }

    /// Whether the images that the display list of the context draws need their pixels. Those of a hidden context do not
    /// once there is nothing left of its last frame, as it is painted anew when it is shown again, unless a screenshot
    /// is to show the context.
    fn context_needs_pixels_of_images(&self, context_id: CompositorContextId) -> bool {
        let root = self.context_if_present(self.root_context_id_of(context_id));
        if !root.is_some_and(|root| root.borrow().released_surfaces_while_hidden()) {
            return true;
        }
        self.contexts_of_waiting_screenshots()
            .into_iter()
            .any(|context_of_screenshot| self.is_in_tree_of(context_of_screenshot, context_id))
    }

    pub(super) fn update_still_images_drawn_by(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        let (context, presenting) = (context.borrow(), presenting.borrow());
        let client = context.web_content_client_id();
        let _work = WorkForClient::begin(client);
        let mut clients = self.still_images.clients.borrow_mut();
        let Some(images) = clients.get_mut(&client) else {
            return;
        };

        let needs_pixels = self.context_needs_pixels_of_images(context_id);
        let list = context.display_list().filter(|_| needs_pixels);
        let display_list_id = list.as_ref().map(|list| list.id());
        let previous_list = list.as_ref().and_then(|list| presenting.previous_display_list(list));
        let previous_display_list_id = previous_list.map(|list| list.id());
        let visual_context_tree = context.visual_context_tree();
        let scale_of_embedding = presenting.raster_scale();
        let raster_scale =
            scale_of_embedding.width.max(scale_of_embedding.height) * context.raster_scale_of_frames() as f32;

        let drawn_before = images.drawn_by_contexts.get(&context_id);
        let draws_same_list = drawn_before.filter(|before| {
            before.display_list_id == display_list_id
                && before.visual_context_tree.as_ref().map(Arc::as_ptr) == visual_context_tree.as_ref().map(Arc::as_ptr)
        });
        let holds_same_previous_list =
            drawn_before.filter(|before| before.previous_display_list_id == previous_display_list_id);
        if drawn_before.is_some_and(|before| before.needs_pixels == needs_pixels)
            && holds_same_previous_list.is_some()
            && draws_same_list.is_some_and(|before| before.raster_scale == raster_scale)
        {
            return;
        }

        let scales = match (draws_same_list, &list, &visual_context_tree) {
            (Some(before), ..) => before.scales.clone(),
            (None, Some(list), Some(tree)) => Rc::new(largest_draw_scales_of_images(
                list.storage(),
                tree,
                || context.world_transforms(tree),
                |id| images.images.get(&id.0).map(|image| image.natural_size),
            )),
            _ => Rc::default(),
        };
        let ids_in_previous_display_list = match (holds_same_previous_list, previous_list) {
            (Some(before), _) => before.ids_in_previous_display_list.clone(),
            (None, Some(list)) => {
                let ids = list.storage().summary().image_frame_ids.iter().copied();
                Rc::new(ids.filter(|id| images.images.contains_key(id)).collect())
            }
            (None, None) => Rc::default(),
        };
        let drawn = ImagesDrawnByContext {
            needs_pixels,
            display_list_id,
            visual_context_tree,
            scales,
            raster_scale,
            previous_display_list_id,
            ids_in_previous_display_list,
        };
        let changes_images = images.set_images_drawn_by_context(context_id, drawn, MonotonicTime::now());
        drop(clients);
        if changes_images {
            self.still_images_changed(client);
        }
    }

    pub(super) fn context_no_longer_draws_still_images(
        &self,
        client: WebContentClientId,
        context_id: CompositorContextId,
    ) {
        self.change_still_images_of(client, |images| {
            images.set_images_drawn_by_context(context_id, ImagesDrawnByContext::default(), MonotonicTime::now());
            images.drawn_by_contexts.remove(&context_id);
        });
    }

    pub(super) fn register_encoded_image(
        &self,
        client: WebContentClientId,
        image: Compositing_EncodedImageResource,
    ) -> Result<(), Misbehavior> {
        let Compositing_EncodedImageResource {
            id: ImageFrameResourceId(id),
            natural_size,
            can_decode_at_reduced_sizes,
            encoded_data,
            pixels,
            animation,
        } = image;
        if natural_size.width <= 0 || natural_size.height <= 0 || encoded_data.shared_memory.is_none() {
            return Err(Misbehavior(
                "WebContent registered an encoded image without its size or data",
            ));
        }
        let frame = pixels.map(receive_image_frame).transpose()?;
        let is_registered = match (animation, &frame) {
            (None, frame) => {
                let size_of_pixels = frame.as_ref().map(ImageFrameHandle::size);
                self.register_still_image(
                    client,
                    id,
                    encoded_data,
                    natural_size,
                    can_decode_at_reduced_sizes,
                    size_of_pixels,
                )
            }
            (Some(animation), Some(first_frame))
                if first_frame.size() == natural_size && !animation.frame_durations_in_milliseconds.is_empty() =>
            {
                let image = AnimatedImage::new(
                    first_frame.clone(),
                    animation.frame_durations_in_milliseconds,
                    animation.loop_count,
                    animation.start_time,
                );
                self.register_animated_image(client, id, encoded_data, natural_size, image);
                true
            }
            (Some(_), _) => false,
        };
        if !is_registered {
            return Err(Misbehavior(
                "WebContent registered an encoded image with pixels of another one, or without its first frame",
            ));
        }
        self.raster
            .resources()
            .register_image_frame(client, id, natural_size, frame);
        Ok(())
    }

    /// Answers false for pixels that no reduction of the image has.
    fn register_still_image(
        &self,
        client: WebContentClientId,
        id: u64,
        encoded_data: AnonymousBuffer,
        natural_size: IntSize,
        can_decode_at_reduced_sizes: bool,
        size_of_pixels: Option<IntSize>,
    ) -> bool {
        let _entered = self.enter();

        let pixels_at = size_of_pixels.and_then(|size| reduction_denominator_giving(size, natural_size));
        if pixels_at.is_some() != size_of_pixels.is_some() {
            return false;
        }
        let image = StillImage {
            encoded_data,
            natural_size,
            can_decode_at_reduced_sizes,
            pixels_at,
            wanted_reduction_denominator: pixels_at.unwrap_or(1),
            decoding_at: None,
            hold: None,
            failed_attempts: 0,
            is_drawn: false,
            replies: Vec::new(),
            last_needed: MonotonicTime::now(),
        };
        let mut clients = self.still_images.clients.borrow_mut();
        clients.entry(client).or_default().images.insert(id, image);
        true
    }

    pub(super) fn unregister_image(&self, client: WebContentClientId, id: u64) {
        let _entered = self.enter();

        self.unregister_still_image(client, id);
        self.unregister_animated_image(client, id);
        self.raster.resources().unregister_image_frame(client, id);
    }

    fn unregister_still_image(&self, client: WebContentClientId, id: u64) {
        self.image_decoders.cancel_decode_of_still_image(client, id);
        let image = {
            let mut clients = self.still_images.clients.borrow_mut();
            clients.get_mut(&client).and_then(|images| images.images.remove(&id))
        };
        // Another image may wait for this one to be decoded.
        if image.is_some_and(|image| image.decoding_at.is_some()) {
            self.still_images_changed(client);
        }
    }

    pub fn forget_images_of_client(&self, client: WebContentClientId) {
        let _entered = self.enter();

        self.image_decoders.forget_client(client);
        self.still_images.clients.borrow_mut().remove(&client);
        self.schedule_update_of_still_images();
        self.forget_animated_images_of_client(client);
    }

    /// Answers whether the image takes the pixels that the decode gave.
    pub(super) fn still_image_was_decoded(&self, client: WebContentClientId, id: u64, is_decoded: bool) -> bool {
        self.change_still_images_of(client, |images| {
            let now = MonotonicTime::now();
            let Some(image) = images.images.get_mut(&id) else {
                return false;
            };
            if !is_decoded {
                image.decode_failed(now);
                return false;
            }
            let decoded_at = image.decoding_at.take();
            image.failed_attempts = 0;
            image.last_needed = now;
            image.tell_page(true);
            // The draws may want another size by now. Pixels of any size are better than none, though.
            if image.pixels_at.is_some() && decoded_at != Some(image.wanted_reduction_denominator) {
                return false;
            }
            image.pixels_at = decoded_at;
            true
        })
        .unwrap_or(false)
    }

    /// The image decoder of the client is gone, and what it was asked for with it, or another one took its place.
    pub(super) fn still_images_lose_decoder(&self, client: WebContentClientId, last_one_had_answered: bool) {
        self.change_still_images_of(client, |images| {
            images.decoder_is_gone(last_one_had_answered, MonotonicTime::now());
        });
    }

    /// Has the image decoded for script that asked for it, at the reduction given unless a display list draws it, and keeps
    /// its pixels for a while.
    pub(super) fn decode_still_image_for_page(
        &self,
        client: WebContentClientId,
        id: u64,
        reduction_denominator: u8,
        reply: Reply<DecodeStillImageResponse>,
    ) -> Result<(), Misbehavior> {
        let _entered = self.enter();

        if ![1, 2, 4, 8].contains(&reduction_denominator) {
            return Err(Misbehavior(
                "WebContent asked for a still image at a reduction that there is none of",
            ));
        }
        self.change_still_images_of(client, |images| {
            let Some(image) = images.images.get_mut(&id) else {
                return;
            };
            image.last_needed = MonotonicTime::now();
            image.replies.push(reply);
            if image.pixels_at.is_some() || image.has_failed_for_good() {
                image.tell_page(image.pixels_at.is_some());
                return;
            }
            image.hold = None;
            if !image.is_drawn && image.can_decode_at_reduced_sizes {
                image.wanted_reduction_denominator = reduction_denominator;
            }
        });
        Ok(())
    }

    /// Whether an image that the context or one nested in it draws is still to be decoded.
    pub(super) fn still_images_of_screenshot_await_pixels(&self, context_id: CompositorContextId) -> bool {
        let clients = self.still_images.clients.borrow();
        clients.values().any(|images| {
            images.drawn_by_contexts.iter().any(|(&id, drawn)| {
                self.is_in_tree_of(context_id, id)
                    && drawn
                        .scales
                        .keys()
                        .any(|id| images.images.get(id).is_some_and(StillImage::awaits_pixels))
            })
        })
    }

    /// The size of the pixels the image has, which is empty for one that has none.
    pub(super) fn still_image_pixels_for_testing(&self, client: WebContentClientId, id: u64) -> IntSize {
        let clients = self.still_images.clients.borrow();
        let image = clients.get(&client).and_then(|images| images.images.get(&id));
        image
            .and_then(|image| Some(reduced_size(image.natural_size, image.pixels_at?)))
            .unwrap_or_default()
    }

    pub(super) fn still_images_await_pixels_for_testing(&self, client: WebContentClientId) -> bool {
        let clients = self.still_images.clients.borrow();
        clients
            .get(&client)
            .is_some_and(|images| images.images.values().any(StillImage::awaits_pixels))
    }

    /// Lets go of the pixels of every image that nothing needs, however recently it was needed or its context was hidden, or
    /// of all of them, and answers how many images lost theirs.
    pub(super) fn discard_pixels_of_still_images_for_testing(
        &self,
        client: WebContentClientId,
        includes_needed_pixels: bool,
    ) -> u64 {
        let _entered = self.enter();

        if !includes_needed_pixels {
            for (&context_id, context) in &self.contexts {
                if context.borrow().is_owned_by(client) {
                    let root_context_id = self.root_context_id_of(context_id);
                    self.release_surfaces_of_hidden_context(root_context_id, PurgeableTiles::Drop);
                }
            }
        }
        self.change_still_images_of(client, |images| {
            if !includes_needed_pixels {
                return images.discard_idle_pixels(client, &self.raster, 0, Duration::zero(), MonotonicTime::now());
            }
            let mut discarded = 0;
            for (&id, image) in &mut images.images {
                if image.pixels_at.take().is_some() {
                    self.raster.replace_pixels_of_image(client, id, None, true);
                    discarded += 1;
                }
            }
            discarded
        })
        .unwrap_or(0)
    }

    pub(super) fn set_delay_before_decoding_still_images_smaller_for_testing(
        &self,
        client: WebContentClientId,
        delay_in_milliseconds: Option<u32>,
    ) {
        let _entered = self.enter();

        let mut clients = self.still_images.clients.borrow_mut();
        clients.entry(client).or_default().delay_before_decoding_smaller =
            delay_in_milliseconds.map(|delay| Duration::from_milliseconds(i64::from(delay)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::commands::CompositorContextId;

    #[test]
    fn a_client_keeps_no_idle_pixels_once_all_its_contexts_are_hidden() {
        let mut images = StillImagesOfClient::default();
        assert_eq!(images.budget_for_pixels(), BUDGET_FOR_PIXELS);

        let mut draw = |id, needs_pixels| {
            let drawn = ImagesDrawnByContext {
                needs_pixels,
                ..Default::default()
            };
            let has_changed = images.set_images_drawn_by_context(CompositorContextId(id), drawn, MonotonicTime::now());
            (has_changed, images.budget_for_pixels())
        };
        assert_eq!(draw(1, true), (false, BUDGET_FOR_PIXELS));
        assert_eq!(draw(2, true), (false, BUDGET_FOR_PIXELS));
        assert_eq!(draw(1, false), (false, BUDGET_FOR_PIXELS));
        assert_eq!(draw(2, false), (true, 0));
        assert_eq!(draw(2, true), (true, BUDGET_FOR_PIXELS));
    }

    #[test]
    fn reductions_for_draws() {
        assert_eq!(reduction_denominator_for_draws_at(1.0), 1);
        assert_eq!(reduction_denominator_for_draws_at(0.5), 2);
        assert_eq!(reduction_denominator_for_draws_at(0.52), 2);
        assert_eq!(reduction_denominator_for_draws_at(0.25), 4);
        assert_eq!(reduction_denominator_for_draws_at(0.1), 8);
    }
}
