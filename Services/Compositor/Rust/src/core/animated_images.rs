/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which of the animated images of WebContent processes show in the part of a page that frames show, and how large. The
//! host moves the images through their frames, and only has the frames of those decoded, in the detail that they need.

use super::CompositorCore;
use super::still_images::reduction_denominator_for_draws_at;
use crate::host::WebContentClientId;
use libcompositing_rust::display_list::image_draw_scales::largest_draw_scales_of_images;
use libcompositing_rust::display_list::live_content_in_area::live_content_in_area;
use libcompositing_rust::display_list::summary::LiveContent;
use libcompositing_rust::scrolling::CompositorContextId;
use libcompositing_rust::visual_context::{VisualContextTree, WorldTransforms};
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

#[derive(Default)]
pub(super) struct AnimatedImages {
    natural_sizes_by_client: RefCell<HashMap<WebContentClientId, HashMap<u64, IntSize>>>,
    content_in_view: RefCell<HashMap<CompositorContextId, ContentInView>>,
}

impl CompositorCore {
    pub fn register_animated_image(&self, client: WebContentClientId, id: u64, natural_size: IntSize) {
        let _entered = self.enter();

        let mut natural_sizes_by_client = self.animated_images.natural_sizes_by_client.borrow_mut();
        natural_sizes_by_client
            .entry(client)
            .or_default()
            .insert(id, natural_size);
    }

    pub fn unregister_animated_image(&self, client: WebContentClientId, id: u64) {
        let _entered = self.enter();

        let mut natural_sizes_by_client = self.animated_images.natural_sizes_by_client.borrow_mut();
        if let Some(natural_sizes) = natural_sizes_by_client.get_mut(&client) {
            natural_sizes.remove(&id);
            if natural_sizes.is_empty() {
                natural_sizes_by_client.remove(&client);
            }
        }
    }

    pub(super) fn forget_animated_images_of_client(&self, client: WebContentClientId) {
        self.animated_images
            .natural_sizes_by_client
            .borrow_mut()
            .remove(&client);
    }

    pub(super) fn forget_animated_images_in_view_of(&self, context_id: CompositorContextId) {
        self.animated_images.content_in_view.borrow_mut().remove(&context_id);
    }

    /// The reduction at which the animated image has a pixel for each device pixel that the context draws it on, or none if
    /// it does not draw it where a viewer sees it, through the contexts that it is nested in.
    pub fn reduction_denominator_of_animated_image_in_view(
        &self,
        context_id: CompositorContextId,
        id: u64,
    ) -> Option<u8> {
        let _entered = self.enter();

        let content_in_view = self.animated_images.content_in_view.borrow();
        let reduction_denominator = *content_in_view
            .get(&context_id)?
            .reduction_denominators_of_images
            .get(&id)?;
        if !self.context_is_effectively_visible_inner(context_id) {
            return None;
        }
        let mut nested = context_id;
        for _ in 0..self.contexts.len() {
            let Some(parent) = self.context_if_present(nested)?.borrow().parent_context_id() else {
                return Some(reduction_denominator);
            };
            if !content_in_view.get(&parent)?.nested_contexts.contains(&nested) {
                return None;
            }
            nested = parent;
        }
        None
    }

    /// Takes in what the context draws in the part of it that frames show, which a scroll or a zoom changes without another
    /// display list, and has the host look at the images again once there is more of it.
    pub(super) fn update_animated_images_in_view_of(&self, context_id: CompositorContextId) {
        let natural_sizes_by_client = self.animated_images.natural_sizes_by_client.borrow();
        if natural_sizes_by_client.is_empty() {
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

        let natural_sizes = natural_sizes_by_client.get(&context.web_content_client_id());
        let natural_size_of = |id: u64| natural_sizes.and_then(|sizes| sizes.get(&id)).copied();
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
            self.host.animated_images_came_into_view();
        }
    }
}
