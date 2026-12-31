/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Rust bindings do for the algorithms of img elements: they keep what an algorithm continues with until it
//! does, and issue speculative fetches.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Generation;
use ak::Utf16String;
use libgc_api::visitor::EdgeStores;
use libgc_api::{Trace, Visitor};
use liburl_rust::Url;

use super::decoded_image::DecodedImageDataRef;
use super::image::CORS_SETTING_NO_CORS;
use super::image_provider::SharedResourceRequestRef;
use crate::bindings_hooks::bindings_hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::stage::{MainThread, ScriptHook};

pub use crate::css::style_value::StyleValueData;
pub use crate::painting::host::FfiNaturalSize;
pub use crate::painting::vector_image_cache::FfiVectorImageKey;

/// A point at which an algorithm of an img element continues later. The Rust bindings keep its ImageContinuationState
/// until it continues, and then run html::image::continue_image() with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageContinuation {
    /// A microtask that continues "update the image data" now that the node document is fully active.
    UpdateTheImageDataOnceFullyActive,
    /// A microtask, the rest of "update the image data" from its step 9.
    RestOfUpdateTheImageData,
    /// An element task that finishes presenting an image from the list of available images.
    AvailableImageTask,
    /// An element task that finishes "update the image data" without a selected source.
    NoSelectedSourceTask,
    /// An element task that finishes "update the image data" where parsing the selected source failed.
    InvalidSelectedSourceTask,
    /// An element task that restarts the animation.
    RestartTheAnimationTask,
    /// Fetches the image: creates the request for the selected source, adds callbacks for the fetch to the image
    /// request, and fetches the image.
    FetchTheImage,
    /// Sets the lazy load resumption steps of the img element to fetch the image.
    DeferFetchingTheImage,
    /// The lazy load resumption steps.
    LazyLoadResumption,
    /// Adds callbacks for the fetch of the image request, which continue with FetchFinished and FetchFailed.
    AwaitTheFetch,
    /// The fetch of the image finished, which continues with FetchSucceeded in a task of its own.
    FetchFinished,
    FetchSucceeded,
    FetchFailed,
    /// The fetch of the image was stopped, after which it no longer delays the load event for the img element.
    FetchStopped,
    /// Fetches the image for "react to changes in the environment": creates the request for the selected source, adds
    /// callbacks for the fetch, which continue with EnvironmentFetchFinished, and fetches it.
    FetchTheImageForEnvironment,
    /// The fetch of the image for "react to changes in the environment" finished, which continues with
    /// EnvironmentFetchSucceeded in a task of its own.
    EnvironmentFetchFinished,
    EnvironmentFetchSucceeded,
    /// An element task, step 16 of "react to changes in the environment".
    EnvironmentImageTask,
    /// An element task that sets the pending request to null if the request whose fetch for "react to changes in the
    /// environment" failed is the pending request.
    EnvironmentFetchFailedTask,
    /// A task that runs "react to changes in the environment".
    ReactToChangesInTheEnvironment,
}

// The flags of an ImageContinuationState.

/// https://html.spec.whatwg.org/multipage/images.html#restart-the-animation
pub const IMAGE_CONTINUATION_RESTART_ANIMATIONS: u8 = 1 << 0;
pub const IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS: u8 = 1 << 1;
/// Whether fetching the image delays the load event of the node document.
pub const IMAGE_CONTINUATION_DELAYS_LOAD_EVENT: u8 = 1 << 2;
/// Whether the request that fetches the image has "imageset" as its initiator.
pub const IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET: u8 = 1 << 3;

/// What an ImageContinuation continues with.
#[derive(Clone)]
pub struct ImageContinuationState {
    /// The serial of the image request that a fetch is for, or Generation::NEVER.
    pub(crate) image_request: Generation,
    /// What fetches the image of that request.
    pub shared_resource_request: Option<SharedResourceRequestRef>,
    /// The document that a fetch belongs to.
    pub(crate) document: Option<NodeRef>,
    /// The URL string, the result of encoding-parsing-and-serializing the selected source.
    pub(crate) url: Utf16String,
    pub(crate) previous_url: Utf16String,
    pub selected_source: Utf16String,
    pub(crate) update_the_image_data_count: u64,
    pub flags: u8,
    /// The crossorigin attribute state that the key of the image in the list of available images has.
    pub(crate) cors_setting: u8,
}

impl ImageContinuationState {
    /// A state with no strings and no request.
    pub(crate) fn new(update_the_image_data_count: u64, flags: u8) -> Self {
        Self {
            image_request: Generation::NEVER,
            shared_resource_request: None,
            document: None,
            url: Utf16String::default(),
            previous_url: Utf16String::default(),
            selected_source: Utf16String::default(),
            update_the_image_data_count,
            flags,
            cors_setting: CORS_SETTING_NO_CORS,
        }
    }

    #[inline(always)]
    pub(crate) fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

// SAFETY: Visits the cells by value, which keeps them where they are. The other fields hold no cells.
unsafe impl Trace for ImageContinuationState {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let request = self.shared_resource_request.map(SharedResourceRequestRef::cell);
        let document = self.document.map(|document| NonNull::from(document.cell()).cast());
        for cell in [request, document].into_iter().flatten() {
            // SAFETY: The state keeps its cells alive.
            unsafe { visitor.visit_foreign_cell(cell) };
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: Nothing changes the state of a continuation that waits.
        unsafe { EdgeStores::assume_immutable() }
    }
}

/// The speculative fetch of the element that `entry` describes, whose URL is `url`.
/// https://html.spec.whatwg.org/multipage/parsing.html#speculative-fetch
pub struct SpeculativeFetch<'a> {
    pub url: &'a Url,
    pub entry: &'a libweb_html_tokenizer::preload_scanner::PreloadScannerEntry<'a>,
}

/// How the fetch of the image of an element ended.
#[derive(Clone, Copy, Trace)]
pub enum ImageElementFetchEnd {
    Loaded,
    Failed,
    Stopped,
}

/// The shared resource requests of documents, see Bindings/Rust/src/html/shared_resource_request.rs. None of these runs
/// script, unless noted.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct SharedResourceRequestHooks {
    /// The request of the document for the URL with the crossorigin state, a CORS_SETTING_*, which is made if the
    /// document has none.
    pub for_url: fn(document: &NodeCell, &Url, cors_setting: u8) -> SharedResourceRequestRef,
    /// Whether the document still has the request as the one for its key, which a request that decodes an image from
    /// the body of a response never is.
    pub is_of_document: fn(document: &NodeCell, SharedResourceRequestRef) -> bool,
    /// Fetches the image of the request for the element, unless something has already, and tells the element with
    /// html::image_provider::image_fetch_ended() once the fetch ends, or right away if it has. That can run script.
    pub fetch_image: ScriptHook<fn(element: &NodeCell, SharedResourceRequestRef, fetch_id: u64)>,
    /// Removes the callbacks for the fetch of the request that queue_continuation answered the id of.
    pub remove_fetch_callbacks: fn(SharedResourceRequestRef, id: u64),
    /// A new request that decodes the image that the embed element presents from the body of the response, or none if
    /// its cross-origin resource policy blocks it.
    ///
    /// # Safety
    ///
    /// The response must be the live Fetch::Infrastructure::ResponseView of a response with a URL and a body.
    pub create_from_embed_response:
        unsafe fn(embed: &NodeCell, response: NonNull<c_void>) -> Option<SharedResourceRequestRef>,
    /// Ends a request that decodes an image from the body of a response whose fetch was stopped or is no longer wanted.
    /// Does nothing once the request has finished.
    pub stop_response_body_fetch: fn(SharedResourceRequestRef),
    /// Prunes the shared resource requests and the list of available images of the document.
    pub prune_image_caches: fn(document: &NodeCell),
}

/// What a client set of the CSS image resources of a document tells its client.
pub struct ImageUpdate<'a> {
    /// The index of the entry whose image the update is of.
    pub entry: usize,
    /// The image data of the entry, or none where its image could not be decoded.
    pub image_data: Option<DecodedImageDataRef>,
    /// Whether the image loaded or changed.
    pub did_update: bool,
    /// The URL of the image, where it became available to report to paint timing.
    pub url_for_paint_timing: Option<&'a str>,
}

/// What shows the images of a client set of CSS image resources.
pub trait ImageClient {
    fn image_did_update(&self, update: ImageUpdate<'_>);
}

/// Makes a client set of the CSS image resources of `document`, with one entry for each of `images`, which takes the
/// resource of a url() image, or none. The set tells `client` when their image data changes, and tells it once the
/// images of the first `paint_timing_count` entries are available to report to paint timing, but not of those that
/// the set `previous` told of. Answers what names the set, and writes the image data each entry has so far to
/// `image_data`. Can start fetches. Runs no script, and leaves the tree as it is.
///
/// # Safety
///
/// `client` must stay live until the set is dropped.
pub type CreateImageClientSet = unsafe fn(
    document: &NodeCell,
    client: NonNull<dyn ImageClient>,
    previous: Option<u64>,
    images: &[Option<&StyleValueData>],
    paint_timing_count: usize,
    image_data: &mut [Option<DecodedImageDataRef>],
) -> u64;

/// Only a ScriptHook can run script, or update style or layout.
pub struct ImageHooks {
    /// Queues a continuation of an algorithm of the img element. Answers, for one that adds removable callbacks for the
    /// fetch of the image, the id that removes them from the shared resource request, and 0 otherwise.
    ///
    /// Adding the callbacks of a fetch that already failed runs FetchFailed right away, which fires an error event and
    /// so runs script. Queuing any other continuation runs no script.
    pub queue_continuation: ScriptHook<fn(img: &NodeCell, ImageContinuation, ImageContinuationState) -> u64>,
    pub shared_resource_requests: SharedResourceRequestHooks,
    /// Runs lazy load resumption steps, and answers whether they resumed fetching the image. Can run script.
    ///
    /// # Safety
    ///
    /// The steps must be the live cell that set_lazy_load_resumption_steps() was given.
    pub invoke_lazy_load_resumption_steps: ScriptHook<unsafe fn(steps: NonNull<c_void>) -> bool>,
    /// Has a decode() call that waited for the lazy load resumption steps of its img element wait for the fetch that they
    /// resumed.
    ///
    /// # Safety
    ///
    /// The waiter must be a live cell that wait_for_lazy_load() was given.
    pub wait_for_resumed_fetch: ScriptHook<unsafe fn(waiter: NonNull<c_void>)>,
    /// Queues the task that rejects a decode() call that waited for the lazy load resumption steps of its img element.
    ///
    /// # Safety
    ///
    /// The waiter must be a live cell that wait_for_lazy_load() was given.
    pub reject_decode: unsafe fn(waiter: NonNull<c_void>),
    /// https://html.spec.whatwg.org/multipage/rendering.html#restart-the-animation
    pub restart_the_animation: fn(DecodedImageDataRef),
    /// The natural size of an SVG image. Runs no script. Can update the style of the image's document, which no other
    /// document can reach, and which runs no script.
    pub vector_image_natural_size: fn(DecodedImageDataRef) -> FfiNaturalSize,
    /// Has the document of an SVG image keep a rendering of the image for the key, and answers the document's
    /// DocumentHost, or null where the image has nothing to show.
    pub render_vector_image: ScriptHook<fn(DecodedImageDataRef, &FfiVectorImageKey) -> *const c_void>,
    /// Has the document process the image request of the element whose current URL is `url` and whose image data is
    /// `image_data`. The box of the kind of pseudo-element `generated_for` that the element generated shows the image, or
    /// the box of the element itself where it is 0. Runs no script.
    /// https://w3c.github.io/paint-timing/#process-an-image-that-finished-loading
    pub process_an_image_that_finished_loading:
        fn(element: &NodeCell, generated_for: u8, url: Utf16String, image_data: Option<DecodedImageDataRef>),
    /// Issues the fetch for the document. Runs no script, and leaves the tree as it is.
    pub issue_speculative_fetch: fn(document: &NodeCell, &SpeculativeFetch<'_>),
    /// Registers the element as a client of the image data, and remembers in `registered`, which holds the raw
    /// GC::WeakImpl of the image data the element registered with or 0, what it registered with. Runs no script.
    ///
    /// # Safety
    ///
    /// The element must unregister with `registered` before it dies.
    pub register_client: unsafe fn(client: &NodeCell, registered: &Cell<usize>, DecodedImageDataRef),
    /// Unregisters the element from the image data it registered with as `registered` remembers, if that is still
    /// alive, and forgets it. An element unregisters from its finalizer, when its image data may have been collected.
    ///
    /// # Safety
    ///
    /// The element must be the one that registered as `registered` remembers.
    pub unregister_client: unsafe fn(client: &NodeCell, registered: &Cell<usize>),
    pub create_image_client_set: CreateImageClientSet,
    /// Drops the client set of `document` that `id` names, which unregisters its entries.
    pub drop_image_client_set: fn(document: &NodeCell, id: u64),
}

/// What the bindings do for images. Some of the hooks can run script, so nothing borrowed from the tree may be held
/// across a call.
pub(crate) fn hooks(_main_thread: &mut MainThread<'_>) -> &'static ImageHooks {
    &bindings_hooks().images
}
