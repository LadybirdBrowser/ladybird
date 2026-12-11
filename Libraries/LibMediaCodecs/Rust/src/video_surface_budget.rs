/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::limits::MAX_HELD_VIDEO_SURFACE_COUNT;
use libmedia_rust::video_decoder::StorageFreedCallback;
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use libmedia_rust::video_surface::VideoSurface;
use std::sync::{Arc, Mutex};

// What the process that decoded into a surface holds to keep those pixels from being decoded over, for as long as
// the frame slot they were handed out in is held anywhere.
pub type VideoSurfaceContents = Arc<dyn Send + Sync>;

struct VideoSurfaceBudgetState {
    held_surface_count: u32,
    storage_freed_callback: Option<Arc<StorageFreedCallback>>,
}

pub struct VideoSurfaceBudget {
    mutex: Mutex<VideoSurfaceBudgetState>,
}

impl VideoSurfaceBudget {
    pub const MAX_HELD_SURFACE_COUNT: u32 = MAX_HELD_VIDEO_SURFACE_COUNT;

    pub fn new() -> Arc<VideoSurfaceBudget> {
        Arc::new(VideoSurfaceBudget {
            mutex: Mutex::new(VideoSurfaceBudgetState {
                held_surface_count: 0,
                storage_freed_callback: None,
            }),
        })
    }

    // The callback runs on whichever thread releases a surface, without the budget's lock held, and may run
    // concurrently with itself.
    pub fn set_storage_freed_callback(&self, storage_freed_callback: Option<StorageFreedCallback>) {
        let mut state = self.mutex.lock().unwrap();
        assert!(state.held_surface_count == 0);
        state.storage_freed_callback = storage_freed_callback.map(Arc::new);
    }

    // None once MAX_HELD_SURFACE_COUNT surfaces are held, until one is released.
    pub fn try_hold(
        self: &Arc<Self>,
        surface: Arc<VideoSurface>,
        contents: VideoSurfaceContents,
    ) -> Option<Arc<VideoFrameStorage>> {
        {
            let mut state = self.mutex.lock().unwrap();
            if state.held_surface_count >= Self::MAX_HELD_SURFACE_COUNT {
                return None;
            }
            state.held_surface_count = state.held_surface_count.wrapping_add(1);
        }
        // The contents go before the decoder hears that the surface is free, so that it finds the surface free to
        // decode into again by the time it looks.
        let budget = self.clone();
        Some(Arc::new(VideoFrameStorage::new(
            VideoFramePixels::Surface(surface),
            0,
            Some(Box::new(move || {
                drop(contents);
                budget.release_hold();
            })),
        )))
    }

    fn release_hold(&self) {
        let storage_freed_callback = {
            let mut state = self.mutex.lock().unwrap();
            assert!(state.held_surface_count > 0);
            state.held_surface_count = state.held_surface_count.wrapping_sub(1);
            state.storage_freed_callback.clone()
        };
        if let Some(storage_freed_callback) = storage_freed_callback {
            storage_freed_callback();
        }
    }
}
