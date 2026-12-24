/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The animated images of WebContent processes. Only those that show in the part of a page that frames show move through
//! their frames, which are decoded in the detail that they need.

use super::CompositorCore;
use super::animated_image::{AnimatedImage, FRAMES_PER_REQUEST};
use super::still_images::{reduced_size, reduction_denominator_for_draws_at};
use crate::host::{Timer, WebContentClientId};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::image_draw_scales::largest_draw_scales_of_images;
use libcompositing_rust::display_list::live_content_in_area::live_content_in_area;
use libcompositing_rust::display_list::summary::LiveContent;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::AnimatedImageStateForTestingResponse;
use libcompositing_rust::scrolling::CompositorContextId;
use libcompositing_rust::visual_context::{VisualContextTree, WorldTransforms};
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{IntRect, IntSize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// The animated images and nested contexts that a context draws in the part of its viewport that frames show.
struct ContentInView {
    display_list_id: u64,
    visual_context_tree: Arc<VisualContextTree>,
    world_transforms: Arc<WorldTransforms>,
    area: IntRect,
    /// By image id, how large the display list draws its animated images, see `largest_draw_scales_of_images`.
    scales: Rc<HashMap<u64, f32>>,
    /// How much larger than that the context is rastered.
    raster_scale: f32,
    reduction_denominators_of_images: HashMap<u64, u8>,
    nested_contexts: HashSet<CompositorContextId>,
}

impl ContentInView {
    /// Whether this shows something, or shows an image in more detail, that `before` does not.
    fn shows_more_than(&self, before: &Self) -> bool {
        !self.nested_contexts.is_subset(&before.nested_contexts)
            || self.reduction_denominators_of_images.iter().any(|(id, denominator)| {
                before
                    .reduction_denominators_of_images
                    .get(id)
                    .is_none_or(|before| denominator < before)
            })
    }
}

struct RegisteredAnimatedImage {
    natural_size: IntSize,
    image: AnimatedImage<ImageFrameHandle>,
    is_open_in_decoder: bool,
}

#[derive(Default)]
pub(super) struct AnimatedImages {
    images_by_client: RefCell<HashMap<WebContentClientId, HashMap<u64, RegisteredAnimatedImage>>>,
    content_in_view: RefCell<HashMap<CompositorContextId, ContentInView>>,
}

fn size_of(frame: &ImageFrameHandle) -> IntSize {
    IntSize {
        width: frame.width(),
        height: frame.height(),
    }
}

impl CompositorCore {
    /// The first frame is that of the image at its full size.
    pub fn register_animated_image(
        &self,
        client: WebContentClientId,
        id: u64,
        first_frame: ImageFrameHandle,
        frame_durations_in_milliseconds: Vec<u32>,
        loop_count: u32,
        start_time: Option<MonotonicTime>,
    ) {
        let _entered = self.enter();

        let image = RegisteredAnimatedImage {
            natural_size: size_of(&first_frame),
            image: AnimatedImage::new(first_frame, frame_durations_in_milliseconds, loop_count, start_time),
            is_open_in_decoder: false,
        };
        let mut images_by_client = self.animated_images.images_by_client.borrow_mut();
        images_by_client.entry(client).or_default().insert(id, image);
    }

    pub fn unregister_animated_image(&self, client: WebContentClientId, id: u64) {
        let _entered = self.enter();

        let mut images_by_client = self.animated_images.images_by_client.borrow_mut();
        if let Some(images) = images_by_client.get_mut(&client) {
            if images.remove(&id).is_some_and(|image| image.is_open_in_decoder) {
                self.host.close_animation(client, id);
            }
            if images.is_empty() {
                images_by_client.remove(&client);
            }
        }
    }

    pub(super) fn forget_animated_images_of_client(&self, client: WebContentClientId) {
        self.animated_images.images_by_client.borrow_mut().remove(&client);
    }

    /// Has the image start over from the time, or stay on the frame it shows without one.
    pub(super) fn set_image_animation_start_time(
        &self,
        client: WebContentClientId,
        id: u64,
        start_time: Option<MonotonicTime>,
    ) {
        let mut images_by_client = self.animated_images.images_by_client.borrow_mut();
        if let Some(registered) = images_by_client.get_mut(&client).and_then(|images| images.get_mut(&id)) {
            registered.image.set_start_time(start_time);
            self.update_animated_images_later();
        }
    }

    pub(super) fn animated_image_state_for_testing(
        &self,
        client: WebContentClientId,
        id: u64,
    ) -> AnimatedImageStateForTestingResponse {
        let images_by_client = self.animated_images.images_by_client.borrow();
        let now = MonotonicTime::now();
        match images_by_client.get(&client).and_then(|images| images.get(&id)) {
            Some(registered) => AnimatedImageStateForTestingResponse {
                is_animating: registered.image.is_animating(now),
                frame_index: registered.image.frame_index_at(now),
                shown_frame_index: registered.image.shown_frame_index(),
                loops_completed: registered.image.loops_completed_at(now),
                is_open_in_decoder: registered.is_open_in_decoder,
                shown_frame_size: reduced_size(registered.natural_size, registered.image.shown_reduction_denominator()),
            },
            None => AnimatedImageStateForTestingResponse {
                is_animating: false,
                frame_index: 0,
                shown_frame_index: 0,
                loops_completed: 0,
                is_open_in_decoder: false,
                shown_frame_size: IntSize::default(),
            },
        }
    }

    /// Takes the frames that an image was to have decoded, of which there are none if the decoder failed.
    pub fn animated_image_frames_decoded(&self, client: WebContentClientId, id: u64, frames: Vec<ImageFrameHandle>) {
        let _entered = self.enter();

        let received_new_frame = {
            let mut images_by_client = self.animated_images.images_by_client.borrow_mut();
            let registered = images_by_client.get_mut(&client).and_then(|images| images.get_mut(&id));
            registered.is_some_and(|registered| {
                let natural_size = registered.natural_size;
                // The decoder parses untrusted data, so what it sends is checked rather than trusted.
                registered.image.receive_frames(frames, |frame, reduction_denominator| {
                    size_of(frame) == reduced_size(natural_size, reduction_denominator)
                })
            })
        };
        // Frames that brought nothing new must wait for the next tick, or the same request would go out again at once.
        if received_new_frame {
            let now = MonotonicTime::now();
            self.update_animated_images(now);
            self.finish_entry(now);
        }
    }

    pub(super) fn animated_images_lose_decoder(&self, client: WebContentClientId) {
        let now = MonotonicTime::now();
        let mut images_by_client = self.animated_images.images_by_client.borrow_mut();
        if let Some(images) = images_by_client.get_mut(&client) {
            for registered in images.values_mut() {
                registered.is_open_in_decoder = false;
                registered.image.lose_decoder(now);
            }
            self.update_animated_images_later();
        }
    }

    pub(super) fn update_animated_images_later(&self) {
        self.host.schedule(Timer::AnimatedImagesAreDue, Duration::zero());
    }

    pub(super) fn update_animated_images(&self, now: MonotonicTime) {
        let mut next_update: Option<MonotonicTime> = None;
        let mut update_at = |time: MonotonicTime| next_update = Some(next_update.map_or(time, |next| next.min(time)));
        let mut frames_to_show = Vec::new();
        for (&client, images) in self.animated_images.images_by_client.borrow_mut().iter_mut() {
            for (&id, registered) in images {
                let RegisteredAnimatedImage {
                    image,
                    is_open_in_decoder,
                    ..
                } = registered;
                let close = |is_open_in_decoder: &mut bool| {
                    if std::mem::take(is_open_in_decoder) {
                        self.host.close_animation(client, id);
                    }
                };

                // An image out of view comes to cost nothing. It goes on from the frame it is at once it comes into view again.
                let Some(reduction_denominator) = self.reduction_denominator_of_image_in_view(client, id) else {
                    let time_to_let_go = image.time_to_let_go_while_out_of_view(now);
                    if time_to_let_go > now {
                        update_at(time_to_let_go);
                    } else {
                        close(is_open_in_decoder);
                        image.let_go_of_frames();
                    }
                    continue;
                };
                image.came_into_view(now);
                image.set_wanted_reduction_denominator(reduction_denominator);

                if let Some(frame) = image.advance_to(now) {
                    frames_to_show.push((client, id, frame));
                }

                if image.has_nothing_more_to_show(now) {
                    close(is_open_in_decoder);
                    image.let_go_of_frames();
                    continue;
                }
                if let Some(start_frame_index) = image.next_frames_to_request(now)
                    && self.host.decode_frames_of_animated_image(
                        client,
                        id,
                        start_frame_index,
                        FRAMES_PER_REQUEST,
                        reduction_denominator,
                    )
                {
                    *is_open_in_decoder = true;
                    image.did_request_frames(start_frame_index);
                }
                if image.has_all_frames() {
                    close(is_open_in_decoder);
                }
                if let Some(next_update_time) = image.next_update_time(now) {
                    update_at(next_update_time);
                }
            }
        }
        if let Some(next_update) = next_update {
            self.host.schedule(Timer::AnimatedImagesAreDue, next_update - now);
        }
        for (client, id, frame) in frames_to_show {
            for context_id in self.host.replace_pixels_of_image(client, id, &frame) {
                self.present_changed_live_content(context_id, now);
            }
        }
    }

    pub(super) fn forget_animated_images_in_view_of(&self, context_id: CompositorContextId) {
        self.animated_images.content_in_view.borrow_mut().remove(&context_id);
    }

    /// The reduction at which the animated image has a pixel for each device pixel that it is drawn on where a viewer sees it,
    /// or none if it is not drawn there.
    fn reduction_denominator_of_image_in_view(&self, client: WebContentClientId, id: u64) -> Option<u8> {
        let content_in_view = self.animated_images.content_in_view.borrow();
        content_in_view
            .iter()
            .filter_map(|(&context_id, content)| {
                let reduction_denominator = *content.reduction_denominators_of_images.get(&id)?;
                let is_of_client = self.context_if_present(context_id)?.borrow().web_content_client_id() == client;
                (is_of_client && self.is_in_view(context_id, &content_in_view)).then_some(reduction_denominator)
            })
            .min()
    }

    /// Whether a viewer sees something of the context, through the contexts that it is nested in.
    fn is_in_view(
        &self,
        context_id: CompositorContextId,
        content_in_view: &HashMap<CompositorContextId, ContentInView>,
    ) -> bool {
        if !self.context_is_effectively_visible_inner(context_id) {
            return false;
        }
        let mut nested = context_id;
        for _ in 0..self.contexts.len() {
            let Some(context) = self.context_if_present(nested) else {
                return false;
            };
            let Some(parent) = context.borrow().parent_context_id() else {
                return true;
            };
            if !content_in_view
                .get(&parent)
                .is_some_and(|content| content.nested_contexts.contains(&nested))
            {
                return false;
            }
            nested = parent;
        }
        false
    }

    /// Takes in what the context draws in the part of it that frames show, which a scroll or a zoom changes without another
    /// display list, and looks at the images again once there is more of it.
    pub(super) fn update_animated_images_in_view_of(&self, context_id: CompositorContextId) {
        let images_by_client = self.animated_images.images_by_client.borrow();
        if images_by_client.is_empty() {
            return;
        }
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        let (context, presenting) = (context.borrow(), presenting.borrow());
        let mut content_in_view = self.animated_images.content_in_view.borrow_mut();
        let (Some(list), Some(tree), Some(area)) = (
            context.display_list(),
            context.visual_context_tree(),
            context.part_of_layout_viewport_frames_show(),
        ) else {
            content_in_view.remove(&context_id);
            return;
        };

        let world_transforms = context.world_transforms(&tree);
        let scale_of_embedding = presenting.raster_scale();
        let raster_scale =
            scale_of_embedding.width.max(scale_of_embedding.height) * context.raster_scale_of_frames() as f32;
        let before = content_in_view.get(&context_id);
        let draws_same_list = before
            .filter(|before| before.display_list_id == list.id() && Arc::ptr_eq(&before.visual_context_tree, &tree));
        if draws_same_list.is_some_and(|before| {
            Arc::ptr_eq(&before.world_transforms, &world_transforms)
                && before.area == area
                && before.raster_scale == raster_scale
        }) {
            return;
        }

        let images = images_by_client.get(&context.web_content_client_id());
        let natural_size_of = |id: u64| Some(images?.get(&id)?.natural_size);
        let scales = match draws_same_list {
            Some(before) => before.scales.clone(),
            None => Rc::new(largest_draw_scales_of_images(
                list.storage(),
                &tree,
                || world_transforms.clone(),
                |id| natural_size_of(id.0),
            )),
        };
        let mut reduction_denominators_of_images = HashMap::new();
        let mut nested_contexts = HashSet::new();
        let is_wanted = |content| match content {
            LiveContent::ImageFrame(id) => natural_size_of(id.0).is_some(),
            LiveContent::CompositedContext(_) => true,
            _ => false,
        };
        for content in live_content_in_area(list.storage(), &tree, &world_transforms, area.to_float(), is_wanted) {
            match content {
                LiveContent::ImageFrame(id) => {
                    let scale = scales.get(&id.0).copied().unwrap_or(f32::INFINITY);
                    let reduction_denominator = reduction_denominator_for_draws_at(scale * raster_scale);
                    reduction_denominators_of_images.insert(id.0, reduction_denominator);
                }
                LiveContent::CompositedContext(id) => {
                    nested_contexts.insert(id);
                }
                _ => {}
            }
        }
        let now_in_view = ContentInView {
            display_list_id: list.id(),
            visual_context_tree: tree,
            world_transforms,
            area,
            scales,
            raster_scale,
            reduction_denominators_of_images,
            nested_contexts,
        };
        let shows_more = before.is_none_or(|before| now_in_view.shows_more_than(before));
        content_in_view.insert(context_id, now_in_view);
        if shows_more {
            self.update_animated_images_later();
        }
    }
}
