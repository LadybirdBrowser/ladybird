/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaMetadata, https://w3c.github.io/mediasession/#mediametadata

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libjs_rust::api::{
    Array, CellRoot, Gc, GcRefCell, IntegrityLevel, MarkedVec, Must, Object, ThrowCompletionOr, Trace, Value, Vm,
};
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{BasicParseOptions, basic_parse};

use crate::bindings::conversions::UsvString;
#[cfg(web_idl_bindings)]
use crate::bindings::conversions::{FromJs, ToJs};
use crate::bindings::environment_settings_object::current_settings_object;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, wrap};
use crate::bindings::realm_data::{WrapperWorld, wrapper_world_of};
use crate::bindings::world::{self, BrandedCallContext, StoredValue, ToWorldValue};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::domurl::url_input;
use crate::media_session::chapter_information::{ChapterInformation, ChapterInformationInit};
use crate::media_session::media_session::MediaSession;

// https://w3c.github.io/mediasession/#dictdef-mediaimage
#[derive(Clone)]
pub(crate) struct MediaImage {
    pub(crate) src: UsvString,
    pub(crate) sizes: Utf16String,
    pub(crate) r#type: Utf16String,
}

impl MediaImage {
    fn into_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        // NB: The generated bindings convert the dictionary, which a build of the crate on its own leaves out.
        #[cfg(web_idl_bindings)]
        return ToJs::to_js(self, cx);
        #[cfg(not(web_idl_bindings))]
        {
            let _ = (self, cx);
            unreachable!("only the generated bindings convert the dictionary")
        }
    }

    fn from_value(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        // NB: As above.
        #[cfg(web_idl_bindings)]
        return FromJs::from_js(vm, value);
        #[cfg(not(web_idl_bindings))]
        {
            let _ = (vm, value);
            unreachable!("only the generated bindings convert the dictionary")
        }
    }
}

// https://w3c.github.io/mediasession/#dictdef-mediametadatainit
pub(crate) struct MediaMetadataInit {
    pub(crate) title: Utf16String,
    pub(crate) artist: Utf16String,
    pub(crate) album: Utf16String,
    pub(crate) artwork: Vec<MediaImage>,
    pub(crate) chapter_info: Vec<ChapterInformationInit>,
}

// https://w3c.github.io/mediasession/#convert-artwork-algorithm
pub(crate) fn convert_artwork(vm: &Vm, input: &[MediaImage]) -> WebIdlResult<Vec<MediaImage>> {
    // 1. Let output be an empty list of type MediaImage.
    let mut output = Vec::with_capacity(input.len());

    // 2. For each entry in input (which is a MediaImage list), perform the following steps:
    for entry in input {
        // 1. Let image be a new MediaImage.
        // 2. Let baseURL be the API base URL specified by the entry settings object.
        // AD-HOC: Use the current settings object's base URL instead of the entry settings object's, as the
        //         web-platform-tests expect. Artwork built with another realm's constructor uses that realm's base URL.
        let base_url = current_settings_object(vm).api_base_url();

        // 3. Parse entry's src using baseURL. If it does not return failure, set image's src to the return value.
        //    Otherwise, throw a TypeError and abort these steps.
        let Some(url) = basic_parse(
            url_input(entry.src.units()),
            BasicParseOptions::new().base_url(&base_url),
        ) else {
            return Err(Exception::type_error("Artwork src could not be parsed as a URL"));
        };
        let src = UsvString::from_utf16_string(&Utf16String::from_utf8(url.serialize(ExcludeFragment::No)));

        // 4. Set image's sizes to entry's sizes.
        // 5. Set image's type to entry's type.
        // 6. Append image to the output.
        output.push(MediaImage {
            src,
            sizes: entry.sizes.clone(),
            r#type: entry.r#type.clone(),
        });
    }

    // 3. Return output as result.
    Ok(output)
}

/// A frozen array of the images, converted to JavaScript objects, which are frozen too if `freeze_images`.
pub(crate) fn frozen_array_of_images(
    cx: &BrandedCallContext<'_>,
    images: &[MediaImage],
    freeze_images: bool,
) -> Gc<Object> {
    let vm = cx.vm();
    let values = MarkedVec::with_capacity(vm, images.len());
    for image in images {
        let image = image.clone().into_js(cx).must();
        if freeze_images {
            image.as_object().set_integrity_level(vm, IntegrityLevel::Frozen).must();
        }
        values.push(image);
    }
    let array = CellRoot::new(Array::create_from_list(vm, cx.realm(), &values));
    array.cell().set_integrity_level(vm, IntegrityLevel::Frozen).must();
    array.cell().upcast()
}

#[derive(Trace)]
struct WorldArray {
    #[gc(untraced)]
    world: WrapperWorld,
    /// NB: The array is of the wrapper world, which only reads it back as it is, with StoredValue::raw().
    array: StoredValue,
}

/// The frozen array that an attribute returns, created once for each wrapper world that gets it, so that no world gets
/// another's. The arrays stay alive: Otherwise a script that keeps just an element of one would get a new array, with
/// new elements, after a collection.
#[derive(Default, Trace)]
pub(crate) struct WorldArrays(GcRefCell<Vec<WorldArray>>);

impl WorldArrays {
    /// The array of the wrapper world of the call, which `create` makes if there is none.
    pub(crate) fn get_or_create(
        &self,
        cx: &BrandedCallContext<'_>,
        create: impl FnOnce(&CallContext) -> Gc<Object>,
    ) -> Gc<Object> {
        let world = wrapper_world_of(cx.vm(), cx.realm());
        let existing = self
            .0
            .borrow()
            .iter()
            .find(|entry| entry.world == world)
            .map(|entry| entry.array.raw().as_object());
        if let Some(array) = existing {
            return array;
        }
        let array = create(cx);
        self.0.borrow_mut(cx.vm()).push(WorldArray {
            world,
            array: Value::from_object(array).into(),
        });
        array
    }

    fn clear(&self, vm: &Vm) {
        self.0.borrow_mut(vm).clear();
    }
}

// https://w3c.github.io/mediasession/#mediametadata
#[derive(Trace)]
pub(crate) struct MediaMetadata {
    #[gc(untraced)]
    title: RefCell<Utf16String>,
    #[gc(untraced)]
    artist: RefCell<Utf16String>,
    #[gc(untraced)]
    album: RefCell<Utf16String>,
    #[gc(untraced)]
    artwork_images: RefCell<Vec<MediaImage>>,
    artwork_version: Cell<u64>,
    // https://w3c.github.io/mediasession/#mediametadata-converted-artwork-images
    // NB: We keep the converted artwork images for each wrapper world that reads them, and drop them whenever the
    //     artwork is set.
    converted_artwork_images: WorldArrays,
    // https://w3c.github.io/mediasession/#mediametadata-chapter-information
    chapter_information: Vec<Ref<ChapterInformation>>,
    // The frozen array that the chapterInfo attribute returns.
    chapter_information_arrays: WorldArrays,
    media_session: GcRefCell<Option<Ref<MediaSession>>>,
}

impl Wrappable for MediaMetadata {}

impl MediaMetadata {
    // https://w3c.github.io/mediasession/#dom-mediametadata-mediametadata
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, init: MediaMetadataInit) -> WebIdlResult<Ref<MediaMetadata>> {
        let vm = cx.vm();

        // 1. Let metadata be a new MediaMetadata object.
        // 2. Set metadata's title to init's title.
        // 3. Set metadata's artist to init's artist.
        // 4. Set metadata's album to init's album.
        // 5. Run the convert artwork algorithm with init's artwork as input and set metadata's artwork images as the
        //    result if it succeeded.
        let artwork_images = convert_artwork(vm, &init.artwork)?;

        // 6. Let chapters be an empty list of type ChapterInformation.
        // 7. For each entry in init's chapterInfo, create a ChapterInformation from entry and append it to chapters.
        // 8. Set metadata's chapter information to the result of creating a frozen array from chapters.
        // NB: The chapters go straight into metadata's chapter information, which keeps them alive. The frozen array
        //     is created when the chapterInfo attribute is first read in a wrapper world.
        let chapters = MarkedVec::with_capacity(vm, init.chapter_info.len());
        for entry in &init.chapter_info {
            chapters.push(ChapterInformation::create(vm, entry)?);
        }

        // 9. Return metadata.
        Ok(allocate(vm, |_| MediaMetadata {
            title: RefCell::new(init.title),
            artist: RefCell::new(init.artist),
            album: RefCell::new(init.album),
            artwork_images: RefCell::new(artwork_images),
            artwork_version: Cell::new(0),
            converted_artwork_images: WorldArrays::default(),
            chapter_information: chapters.to_vec(),
            chapter_information_arrays: WorldArrays::default(),
            media_session: GcRefCell::new(None),
        }))
    }

    pub(crate) fn set_media_session(&self, vm: &Vm, session: Option<Ref<MediaSession>>) {
        *self.media_session.borrow_mut(vm) = session;
    }

    // https://w3c.github.io/mediasession/#dom-mediametadata-title
    pub(crate) fn title(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.title.borrow().clone())
    }

    pub(crate) fn set_title(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        // On setting, it MUST set the MediaMetadata's title to the given value.
        *self.title.borrow_mut() = value;
        self.metadata_updated();
        Ok(())
    }

    // https://w3c.github.io/mediasession/#dom-mediametadata-artist
    pub(crate) fn artist(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.artist.borrow().clone())
    }

    pub(crate) fn set_artist(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        // On setting, it MUST set the MediaMetadata's artist to the given value.
        *self.artist.borrow_mut() = value;
        self.metadata_updated();
        Ok(())
    }

    // https://w3c.github.io/mediasession/#dom-mediametadata-album
    pub(crate) fn album(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.album.borrow().clone())
    }

    pub(crate) fn set_album(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        // On setting, it MUST set the MediaMetadata's album to the given value.
        *self.album.borrow_mut() = value;
        self.metadata_updated();
        Ok(())
    }

    // https://w3c.github.io/mediasession/#dom-mediametadata-artwork
    pub(crate) fn artwork<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // 1. If the MediaMetadata's converted artwork images is undefined, run the following steps:
        //    1. Let frozenArtwork be a JavaScript Array value.
        //    2. For each entry in the MediaMetadata's artwork images, perform the following steps:
        //       1. Let image be the result of converting to a JavaScript object entry.
        //       2. Perform SetIntegrityLevel(image, "frozen"), to prevent accidental mutation by scripts.
        //       3. Push image to frozenArtwork.
        //    3. Perform SetIntegrityLevel(frozenArtwork, "frozen").
        //    4. Set the MediaMetadata's converted artwork images to frozenArtwork.
        // 2. Return the MediaMetadata's converted artwork images.
        let array = self.converted_artwork_images.get_or_create(cx, |cx| {
            cx.with_brand(|cx| frozen_array_of_images(cx, &self.artwork_images.borrow(), true))
        });
        Ok(Value::from_object(array).to_world_value(cx))
    }

    pub(crate) fn set_artwork(
        &self,
        cx: &mut BrandedCallContext<'_>,
        value: MarkedVec<'_, StoredValue>,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. Let convertedArtwork be the result of converting value to a sequence of type MediaImage.
        let mut converted_artwork = Vec::with_capacity(value.len());
        for entry in value.values().iter() {
            converted_artwork.push(MediaImage::from_value(vm, entry.raw())?);
        }

        // 2. Run convert artwork algorithm with convertedArtwork, and set the MediaMetadata's artwork images as the
        //    result if it succeeds.
        *self.artwork_images.borrow_mut() = convert_artwork(vm, &converted_artwork)?;
        self.artwork_version.set(self.artwork_version.get() + 1);

        // 3. Set the MediaMetadata's converted artwork images to undefined.
        self.converted_artwork_images.clear(vm);
        self.metadata_updated();
        Ok(())
    }

    // https://w3c.github.io/mediasession/#dom-mediametadata-chapterinfo
    pub(crate) fn chapter_info(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // On getting, it MUST return the MediaMetadata's chapter information.
        let array = self.chapter_information_arrays.get_or_create(cx, |cx| {
            let vm = cx.vm();
            let values = MarkedVec::with_capacity(vm, self.chapter_information.len());
            for chapter in &self.chapter_information {
                let wrapper = wrap(cx, *chapter);

                // AD-HOC: The spec freezes only the array, but each ChapterInformation object is frozen too, as the
                //         web-platform-tests expect.
                wrapper.set_integrity_level(vm, IntegrityLevel::Frozen).must();
                values.push(Value::from_object(wrapper));
            }
            let array = CellRoot::new(Array::create_from_list(vm, cx.realm(), &values));
            array.cell().set_integrity_level(vm, IntegrityLevel::Frozen).must();
            array.cell().upcast()
        });
        Ok(Value::from_object(array))
    }

    // https://w3c.github.io/mediasession/#the-mediametadata-interface
    fn metadata_updated(&self) {
        // 1. If the instance has no associated media session, abort these steps.
        let Some(session) = *self.media_session.borrow() else {
            return;
        };

        // 2. Otherwise, queue a task to run the following substeps:
        //    1. If the instance no longer has an associated media session, abort these steps.
        //    2. Otherwise, in parallel, run the update metadata algorithm.
        // NB: The deferred update reads the active session's metadata, so metadata detached before it runs isn't
        //     reported.
        session.state_changed();
    }
}

/// The title of the MediaMetadata that `metadata` is, with a reference of its own.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_metadata_title(metadata: &InterfaceCell) -> usize {
    metadata
        .implementation::<MediaMetadata>()
        .title
        .borrow()
        .clone()
        .into_raw()
}

/// The artist of the MediaMetadata that `metadata` is, with a reference of its own.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_metadata_artist(metadata: &InterfaceCell) -> usize {
    metadata
        .implementation::<MediaMetadata>()
        .artist
        .borrow()
        .clone()
        .into_raw()
}

/// The album of the MediaMetadata that `metadata` is, with a reference of its own.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_metadata_album(metadata: &InterfaceCell) -> usize {
    metadata
        .implementation::<MediaMetadata>()
        .album
        .borrow()
        .clone()
        .into_raw()
}

/// How many times the artwork of the MediaMetadata that `metadata` is has been set.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_metadata_artwork_version(metadata: &InterfaceCell) -> u64 {
    metadata.implementation::<MediaMetadata>().artwork_version.get()
}

/// Calls back with the src and the sizes of each of the artwork images of the MediaMetadata that `metadata` is, each
/// with a reference of its own.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_metadata_for_each_artwork_image(
    metadata: &InterfaceCell,
    context: *mut core::ffi::c_void,
    callback: unsafe extern "C" fn(context: *mut core::ffi::c_void, src: usize, sizes: usize),
) {
    // NB: The callback only copies the strings out, so it never re-enters this object.
    let images = metadata.implementation::<MediaMetadata>().artwork_images.borrow();
    for image in images.iter() {
        // SAFETY: The caller passes a callback that takes over the strings, and the context it expects.
        unsafe {
            callback(
                context,
                image.src.as_utf16_string().clone().into_raw(),
                image.sizes.clone().into_raw(),
            );
        };
    }
}
