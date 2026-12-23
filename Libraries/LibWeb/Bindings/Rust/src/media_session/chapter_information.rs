/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ChapterInformation, https://w3c.github.io/mediasession/#chapterinformation

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::conversions::{ToJs, WorldArrays};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::media_session::media_metadata::{MediaImage, convert_artwork, frozen_array_of_images};

// https://w3c.github.io/mediasession/#dictdef-chapterinformationinit
pub(crate) struct ChapterInformationInit {
    pub(crate) title: Utf16String,
    pub(crate) start_time: f64,
    pub(crate) artwork: Vec<MediaImage>,
}

// https://w3c.github.io/mediasession/#chapterinformation
#[derive(Trace)]
pub(crate) struct ChapterInformation {
    #[gc(untraced)]
    title: Utf16String,
    start_time: f64,
    #[gc(untraced)]
    artwork_images: Vec<MediaImage>,
    // The frozen array that the artwork attribute returns, created once for each wrapper world that gets it, and kept
    // alive: Otherwise a script that keeps just an element of one would get a new array, with new elements, after a
    // collection.
    artwork_arrays: WorldArrays,
}

impl Wrappable for ChapterInformation {}

impl ChapterInformation {
    // https://w3c.github.io/mediasession/#create-a-chapterinformation
    pub(crate) fn create(vm: &Vm, init: &ChapterInformationInit) -> WebIdlResult<Ref<ChapterInformation>> {
        // 1. Let chapterInfo be a new ChapterInformation object.
        // 2. Set chapterInfo's title to init's title.
        let title = init.title.clone();

        // 3. Set chapterInfo's startTime to init's startTime. If the startTime is negative or greater than duration,
        //    throw a TypeError.
        // NB: Nothing here has a duration, so only a negative startTime is rejected.
        if init.start_time < 0.0 {
            return Err(Exception::type_error("Chapter startTime must not be negative"));
        }
        let start_time = init.start_time;

        // 4. Let artwork be the result of running the convert artwork algorithm with init's artwork as input.
        // 5. Set chapterInfo's artwork images to the result of creating a frozen array from artwork.
        // NB: The frozen array is created when the artwork attribute is first read in a wrapper world.
        let artwork_images = convert_artwork(vm, &init.artwork)?;

        // 6. Return chapterInfo.
        Ok(allocate(vm, |_| ChapterInformation {
            title,
            start_time,
            artwork_images,
            artwork_arrays: WorldArrays::default(),
        }))
    }

    // https://w3c.github.io/mediasession/#dom-chapterinformation-title
    pub(crate) fn title(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.title.clone())
    }

    // https://w3c.github.io/mediasession/#dom-chapterinformation-starttime
    pub(crate) fn start_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.start_time)
    }

    // https://w3c.github.io/mediasession/#dom-chapterinformation-artwork
    pub(crate) fn artwork<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // On getting, it MUST return the ChapterInformation's artwork images.
        let array = self
            .artwork_arrays
            .get_or_create(cx, || Ok(frozen_array_of_images(cx, &self.artwork_images, false)))?;
        Ok(array.to_js(cx)?.to_world_value(cx))
    }
}
