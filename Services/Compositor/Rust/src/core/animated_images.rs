/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which of the animated images of WebContent processes show in the part of a page that frames show. The host
//! moves the images through their frames, and only has the frames of those decoded.

use super::CompositorCore;
use crate::host::WebContentClientId;
use libcompositing_rust::display_list::commands::ImageFrameResourceId;
use libcompositing_rust::display_list::live_content_in_area::live_content_in_area;
use libcompositing_rust::display_list::summary::LiveContent;
use libcompositing_rust::scrolling::CompositorContextId;
use libcompositing_rust::visual_context::WorldTransforms;
use libgfx_rust::IntRect;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The animated images and nested contexts that a context draws in the part of its viewport that frames show.
struct ContentInView {
    display_list_id: u64,
    world_transforms: Arc<WorldTransforms>,
    area: IntRect,
    content: HashSet<LiveContent>,
}

#[derive(Default)]
pub(super) struct AnimatedImages {
    ids_by_client: RefCell<HashMap<WebContentClientId, HashSet<u64>>>,
    content_in_view: RefCell<HashMap<CompositorContextId, ContentInView>>,
}

impl CompositorCore {
    pub fn register_animated_image(&self, client: WebContentClientId, id: u64) {
        let _entered = self.enter();

        let mut ids_by_client = self.animated_images.ids_by_client.borrow_mut();
        ids_by_client.entry(client).or_default().insert(id);
    }

    pub fn unregister_animated_image(&self, client: WebContentClientId, id: u64) {
        let _entered = self.enter();

        let mut ids_by_client = self.animated_images.ids_by_client.borrow_mut();
        if let Some(ids) = ids_by_client.get_mut(&client) {
            ids.remove(&id);
            if ids.is_empty() {
                ids_by_client.remove(&client);
            }
        }
    }

    pub(super) fn forget_animated_images_of_client(&self, client: WebContentClientId) {
        self.animated_images.ids_by_client.borrow_mut().remove(&client);
    }

    pub(super) fn forget_animated_images_in_view_of(&self, context_id: CompositorContextId) {
        self.animated_images.content_in_view.borrow_mut().remove(&context_id);
    }

    /// Whether the context draws the animated image where a viewer sees it, through the contexts that it is nested in.
    pub fn context_shows_animated_image(&self, context_id: CompositorContextId, id: u64) -> bool {
        let _entered = self.enter();

        let content_in_view = self.animated_images.content_in_view.borrow();
        let draws_in_view = |context_id: CompositorContextId, content: LiveContent| {
            content_in_view
                .get(&context_id)
                .is_some_and(|in_view| in_view.content.contains(&content))
        };
        if !draws_in_view(context_id, LiveContent::ImageFrame(ImageFrameResourceId(id)))
            || !self.context_is_effectively_visible_inner(context_id)
        {
            return false;
        }
        let mut nested = context_id;
        for _ in 0..self.contexts.len() {
            let parent = self
                .context_if_present(nested)
                .and_then(|context| context.borrow().parent_context_id());
            let Some(parent) = parent else {
                return true;
            };
            if !draws_in_view(parent, LiveContent::CompositedContext(nested)) {
                return false;
            }
            nested = parent;
        }
        false
    }

    /// Takes in what the context draws in the part of it that frames show, which a scroll or a zoom changes without another
    /// display list, and has the host look at the images again once there is more of it.
    pub(super) fn update_animated_images_in_view_of(&self, context_id: CompositorContextId) {
        let ids_by_client = self.animated_images.ids_by_client.borrow();
        if ids_by_client.is_empty() {
            return;
        }
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        let context = context.borrow();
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
        let before = content_in_view.get(&context_id);
        if before.is_some_and(|before| {
            before.display_list_id == list.id()
                && Arc::ptr_eq(&before.world_transforms, &world_transforms)
                && before.area == area
        }) {
            return;
        }

        let ids = ids_by_client.get(&context.web_content_client_id());
        let content: HashSet<LiveContent> = live_content_in_area(
            list.storage(),
            &tree,
            &world_transforms,
            area.to_float(),
            |content| match content {
                LiveContent::ImageFrame(id) => ids.is_some_and(|ids| ids.contains(&id.0)),
                LiveContent::CompositedContext(_) => true,
                _ => false,
            },
        )
        .collect();
        let more_came_into_view = !before.map_or(content.is_empty(), |before| content.is_subset(&before.content));
        content_in_view.insert(
            context_id,
            ContentInView {
                display_list_id: list.id(),
                world_transforms,
                area,
                content,
            },
        );
        if more_came_into_view {
            self.host.animated_images_came_into_view();
        }
    }
}
