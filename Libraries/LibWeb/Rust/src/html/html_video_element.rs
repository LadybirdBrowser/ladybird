/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The video element, https://html.spec.whatwg.org/multipage/media.html#the-video-element

use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;
use core::ptr::null;
use core::ptr::null_mut;

use libgc_api::Trace;
use libgc_api::Visitor;
use libgfx_rust::image_frame::ImageFrameHandle;

use crate::css::css_pixels::CssPixelSize;
use crate::css::css_pixels::CssPixels;
use crate::css::css_pixels::FfiCssPixelSize;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::dispatch::RESIZE;
use crate::dom::dispatch::fire_an_event;
use crate::dom::document::is_temporary_document_for_fragment_parsing;
use crate::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use crate::dom::element::as_element;
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::entry_node::EntryNode;
use crate::dom::entry_node::LentNode;
use crate::dom::hooks;
use crate::dom::hooks::MediaStep;
use crate::dom::layout_invalidation::LayoutUpdateReason;
use crate::dom::layout_invalidation::set_needs_layout_update;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::node_ref::RawNullableNodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::editing::document_editing::WeakNode;
use crate::html::event_loop::task::TaskRetention;
use crate::html::event_loop::task::queue_a_media_element_task;
use crate::html::media;
use crate::html::media::HAVE_CURRENT_DATA;
use crate::html::media::HAVE_NOTHING;
use crate::html::media::MEDIA_CORE_OFFSET;
use crate::html::media::MEDIA_SEEKING;
use crate::html::media::MEDIA_SHOW_POSTER;
use crate::html::media::MediaCore;
use crate::html::media::current_playback_position;
use crate::html::media::media_core;
use crate::html::media::step;
use crate::html::media_data::ops;
use crate::html::media_data::web_html_media_element_stop_fetch;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

#[derive(Trace)]
#[repr(C)]
pub(crate) struct VideoPayload {
    media: MediaCore,
    video: VideoCore,
}

const _: () = assert!(HTML_ELEMENT_PAYLOAD_OFFSET + offset_of!(VideoPayload, media) == MEDIA_CORE_OFFSET);

struct VideoCore {
    poster_frame: RefCell<Option<ImageFrameHandle>>,

    intrinsic_video_dimensions: Cell<Option<(u32, u32)>>,
    natural_dimensions: Cell<Option<CssPixelSize>>,
    representation: Cell<Option<VideoRepresentation>>,
    represented_poster_frame_id: Cell<Option<u64>>,

    /// The Fetch::Infrastructure::FetchController of the fetch of the poster frame, or null.
    fetch_controller: WrappableMember,
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,

    picture_in_picture_window: WrappableMember,
    pending_picture_in_picture_promises: RefCell<Vec<WrappableMember>>,

    /// The element whose frames this element shows in place of its own, such as in a Picture-in-Picture window.
    visual_source: NodeMember,
    visual_clones: RefCell<Vec<WeakNode>>,

    /// https://wicg.github.io/video-rvfc/#list-of-video-frame-request-callbacks
    list_of_video_frame_request_callbacks: RefCell<Vec<VideoFrameRequestCallback>>,
    // NB: The callbacks being run, which cancelVideoFrameCallback() also cancels by clearing their callback.
    running_video_frame_request_callbacks: RefCell<Vec<VideoFrameRequestCallback>>,
    /// https://wicg.github.io/video-rvfc/#last-presented-frame-identifier
    last_presented_frame_identifier: Cell<u64>,
}

struct VideoFrameRequestCallback {
    handle: u32,
    /// The WebIDL::CallbackType, or null once it is canceled.
    callback: WrappableMember,
}

/// https://html.spec.whatwg.org/multipage/media.html#the-video-element:the-video-element-7
// NB: We combine the values of...
//      - The last frame of the video to have been rendered
//      - The frame of video corresponding to the current playback position
//     ...into the value of VideoFrame below, as the playback system itself implements
//     the details of the selection of a video frame to match the specification in this
//     respect.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoRepresentation {
    VideoFrame,
    FirstVideoFrame,
    PosterFrame,
    TransparentBlack,
}

/// https://wicg.github.io/video-rvfc/#dictdef-videoframecallbackmetadata
#[repr(C)]
#[derive(Default)]
pub struct VideoFrameCallbackMetadata {
    pub presentation_time: f64,
    pub expected_display_time: f64,
    pub width: u32,
    pub height: u32,
    pub media_time: f64,
    pub presented_frames: u64,
}

unsafe extern "C" {
    fn web_dom_document_increment_video_frame_request_callback_identifier(document: RawNodeRef) -> u32;

    fn web_html_video_element_presented_frame_count(video: RawNodeRef) -> u64;

    /// Holds the latest presented frame of the video element for its callbacks, writes the metadata of the frame, and
    /// answers whether there is one.
    fn web_html_video_element_hold_latest_presented_frame(
        video: RawNodeRef,
        now: f64,
        metadata: *mut VideoFrameCallbackMetadata,
    ) -> bool;
}

// SAFETY: Visits the members in place. The other fields hold no cells, as the delayer holds its document weakly.
unsafe impl Trace for VideoCore {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.fetch_controller.trace(visitor);
        self.picture_in_picture_window.trace(visitor);
        self.visual_source.trace(visitor);
        // SAFETY: Nothing changes the lists while a collection runs.
        unsafe {
            (*self.pending_picture_in_picture_promises.as_ptr()).trace(visitor);
            for callbacks in [
                &self.list_of_video_frame_request_callbacks,
                &self.running_video_frame_request_callbacks,
            ] {
                for entry in &*callbacks.as_ptr() {
                    entry.callback.trace(visitor);
                }
            }
        }
    }
}

impl RustPayload for VideoPayload {
    const NAME: &'static str = "HTMLVideoElement";

    fn new() -> Self {
        Self {
            media: MediaCore::new(),
            video: VideoCore {
                poster_frame: RefCell::new(None),
                intrinsic_video_dimensions: Cell::new(None),
                natural_dimensions: Cell::new(None),
                representation: Cell::new(None),
                represented_poster_frame_id: Cell::new(None),
                fetch_controller: WrappableMember::null(),
                load_event_delayer: RefCell::new(None),
                picture_in_picture_window: WrappableMember::null(),
                pending_picture_in_picture_promises: RefCell::new(Vec::new()),
                visual_source: NodeMember::null(),
                visual_clones: RefCell::new(Vec::new()),
                list_of_video_frame_request_callbacks: RefCell::new(Vec::new()),
                running_video_frame_request_callbacks: RefCell::new(Vec::new()),
                last_presented_frame_identifier: Cell::new(0),
            },
        }
    }

    fn release(&self) {
        self.media.release();
    }
}

pub(crate) static PAYLOAD: PayloadClass = payload_class::<VideoPayload>();

#[inline(always)]
fn video_core(video: &NodeRef) -> &VideoCore {
    assert_eq!(video.class_id(), NodeClassId::HTMLVideoElement);
    // SAFETY: The payload of a video element is a VideoPayload.
    &unsafe { video.payload::<VideoPayload>() }.video
}

pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, video: NodeRef, old_document: NodeRef) {
    media::adopting_steps(main_thread, video, old_document);

    let core = video_core(&video);
    if core.load_event_delayer.borrow().is_some() {
        let delayer = DocumentLoadEventDelayer::new(video.document());
        drop(core.load_event_delayer.replace(Some(delayer)));
    }

    step(
        main_thread,
        video,
        MediaStep::ReleasePresentedVideoFrameHeldForCallbacks,
    );

    // NB: See determine_element_poster_frame().
    if is_temporary_document_for_fragment_parsing(old_document) {
        let poster = attribute(as_element(main_thread, video), ak::fly_string_raw!("poster"))
            .map(|poster| poster.to_utf16_string());
        determine_element_poster_frame(main_thread, video, poster);
    }
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    video: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    let had_old_value = old_value.is_some();
    media::attribute_change_steps(main_thread, video, name, old_value, value_changed);

    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("poster") {
        let poster = changed_attribute_value(main_thread, video, name, |poster| poster.to_utf16_string());
        determine_element_poster_frame(main_thread, video, poster);
    } else if local_name == ak::fly_string_raw!("disablepictureinpicture") && name.namespace().is_none() {
        // When the disablePictureInPicture attribute is added to a video element, the user agent MAY run these steps:
        if !had_old_value && changed_attribute_value(main_thread, video, name, |_| ()).is_some() {
            run_disable_picture_in_picture_steps(main_thread, video);
        }
    }
}

fn visual_source(video: &NodeRef) -> Option<NodeRef> {
    // SAFETY: The element keeps its visual source alive.
    unsafe { NodeRef::from_member(&video_core(video).visual_source) }
}

fn set_visual_source(main_thread: &mut MainThread<'_>, video: NodeRef, source: Option<NodeRef>) {
    let previous_source = visual_source(&video);
    if previous_source == source {
        return;
    }

    video_core(&video).visual_source.set(source.map(NodeRef::pointer));
    if let Some(previous_source) = previous_source {
        video_core(&previous_source)
            .visual_clones
            .borrow_mut()
            .retain(|clone| clone.get().is_some_and(|clone| clone != video));
        step(main_thread, previous_source, MediaStep::VideoSinkTickingInputsChanged);
    }
    if let Some(source) = source {
        video_core(&source)
            .visual_clones
            .borrow_mut()
            .push(WeakNode::new(video));
        step(main_thread, source, MediaStep::VideoSinkTickingInputsChanged);
    }
    step(main_thread, video, MediaStep::PushVideoPaintFacts);
    step(main_thread, video, MediaStep::MediaElementForControlsChanged);
}

pub(crate) fn set_intrinsic_video_dimensions(
    main_thread: &mut MainThread<'_>,
    video: NodeRef,
    dimensions: Option<(u32, u32)>,
) {
    let core = video_core(&video);
    if core.intrinsic_video_dimensions.get() == dimensions {
        return;
    }
    core.intrinsic_video_dimensions.set(dimensions);

    // Whenever the natural width or natural height of the video changes (including, for example, because the
    // selected video track was changed), if the element's readyState attribute is not HAVE_NOTHING,
    // AD-HOC: We also use this to set the resolution in the steps that advance the ready state to HAVE_METADATA,
    //         otherwise we could assert the readyState condition, since any other calls should already have metadata.
    //         Also, the spec is not explicit on whether to fire the event when the element is emptied, but the check
    //         for HAVE_NOTHING implies that it should not fire in that case. Therefore, skip the event if the
    //         dimensions are not available. This matches other browsers.
    if dimensions.is_some() {
        // the user agent must queue a media element task given the media element to fire an event named resize at the
        // media element.
        queue_a_media_element_task(
            main_thread,
            video,
            TaskRetention::DroppedWithDocument,
            |main_thread, video| {
                fire_an_event(main_thread, video, RESIZE, 0);
            },
        );

        step(main_thread, video, MediaStep::VideoSizeDidChange);
    }

    update_representation(main_thread, video);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videowidth
pub(crate) fn video_width(video: NodeRef) -> u32 {
    // The videoWidth IDL attribute must return the intrinsic width of the video in CSS pixels. The videoHeight IDL
    // attribute must return the intrinsic height of the video in CSS pixels. If the element's readyState attribute
    // is HAVE_NOTHING, then the attributes must return 0.
    if media_core(&video).ready_state.get() == HAVE_NOTHING {
        return 0;
    }
    // AD-HOC: If the natural dimensions are not available, return 0. The non-normative text says that it should
    //         return 0 if the dimensions are not known. The HAVE_NOTHING check is likely assumed to cover this
    //         possibility.
    video_core(&video)
        .intrinsic_video_dimensions
        .get()
        .map_or(0, |(width, _)| width)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videoheight
pub(crate) fn video_height(video: NodeRef) -> u32 {
    // The videoWidth IDL attribute must return the intrinsic width of the video in CSS pixels. The videoHeight IDL
    // attribute must return the intrinsic height of the video in CSS pixels. If the element's readyState attribute
    // is HAVE_NOTHING, then the attributes must return 0.
    if media_core(&video).ready_state.get() == HAVE_NOTHING {
        return 0;
    }
    // AD-HOC: If the natural dimensions are not available, return 0. The non-normative text says that it should
    //         return 0 if the dimensions are not known. The HAVE_NOTHING check is likely assumed to cover this
    //         possibility.
    video_core(&video)
        .intrinsic_video_dimensions
        .get()
        .map_or(0, |(_, height)| height)
}

pub(crate) fn update_representation(main_thread: &mut MainThread<'_>, video: NodeRef) {
    let representation = current_representation(main_thread, video);
    let core = video_core(&video);

    // https://html.spec.whatwg.org/multipage/media.html#concept-video-intrinsic-width
    // The natural width of a video element's playback area is the natural width of the poster frame, if that is
    // available and the element currently represents its poster frame; otherwise, it is the natural width of the video
    // resource, if that is available; otherwise the natural width is missing.

    // The natural height of a video element's playback area is the natural height of the poster frame, if that is
    // available and the element currently represents its poster frame; otherwise it is the natural height of the video
    // resource, if that is available; otherwise the natural height is missing.
    let mut natural_dimensions = core
        .intrinsic_video_dimensions
        .get()
        .map(|(width, height)| CssPixelSize {
            width: CssPixels::from_integer(width.into()),
            height: CssPixels::from_integer(height.into()),
        });

    let mut poster_frame_id = None;
    if representation == VideoRepresentation::PosterFrame
        && let Some(poster_frame) = &*core.poster_frame.borrow()
    {
        natural_dimensions = Some(CssPixelSize {
            width: CssPixels::from_integer(poster_frame.width().into()),
            height: CssPixels::from_integer(poster_frame.height().into()),
        });
        poster_frame_id = Some(poster_frame.id());
    }

    if core.representation.get() == Some(representation)
        && core.represented_poster_frame_id.get() == poster_frame_id
        && core.natural_dimensions.get() == natural_dimensions
    {
        return;
    }
    core.representation.set(Some(representation));
    core.represented_poster_frame_id.set(poster_frame_id);

    if core.natural_dimensions.get() != natural_dimensions {
        set_needs_layout_update(
            main_thread,
            video,
            LayoutUpdateReason::HTMLVideoElementNaturalDimensionsChange,
        );
        core.natural_dimensions.set(natural_dimensions);
        step(main_thread, video, MediaStep::RecordReplacedContentInput);
    }
    step(main_thread, video, MediaStep::PushVideoPaintFacts);
}

/// https://html.spec.whatwg.org/multipage/media.html#attr-video-poster
fn determine_element_poster_frame(main_thread: &mut MainThread<'_>, video: NodeRef, poster: Option<ak::Utf16String>) {
    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The poster frame is determined once the element is adopted into another
    //         document.
    if is_temporary_document_for_fragment_parsing(video.document()) {
        return;
    }

    // 1. If there is an existing instance of this algorithm running for this video element, abort that instance of
    //    this algorithm without changing the poster frame.
    if let Some(fetch_controller) = video_core(&video).fetch_controller.get() {
        // SAFETY: The element keeps the fetch controller alive.
        unsafe { web_html_media_element_stop_fetch(fetch_controller) };
    }

    // 2. If the poster attribute's value is the empty string or if the attribute is absent, then there is no poster
    //    frame; return.
    let Some(poster) = poster.filter(|poster| !poster.is_empty()) else {
        set_poster_frame(main_thread, video, None);
        return;
    };

    // 3. Let url be the result of encoding-parsing a URL given the poster attribute's value, relative to the element's
    //    node document.
    let url = video.document_object().encoding_parse_url(poster.as_units());

    // 4. If url is failure, then return.
    let Some(url) = url else {
        set_poster_frame(main_thread, video, None);
        return;
    };

    // NB: The Rust bindings run the remaining steps.
    let delayer = DocumentLoadEventDelayer::new(video.document());
    drop(video_core(&video).load_event_delayer.replace(Some(delayer)));
    let fetch_controller = (ops().fetch_poster_frame)(video.cell(), &url);
    video_core(&video).fetch_controller.set(fetch_controller);
}

/// Ends the algorithm that determines the poster frame of `video`, with the poster frame, if there is one.
pub(crate) fn set_poster_frame(
    main_thread: &mut MainThread<'_>,
    video: NodeRef,
    poster_frame: Option<ImageFrameHandle>,
) {
    let core = video_core(&video);
    drop(core.poster_frame.replace(poster_frame));
    drop(core.load_event_delayer.take());
    core.fetch_controller.clear();
    update_representation(main_thread, video);
}

fn current_representation(main_thread: &mut MainThread<'_>, video: NodeRef) -> VideoRepresentation {
    let core = media_core(&video);
    let has_poster_frame = video_core(&video).poster_frame.borrow().is_some();

    // https://html.spec.whatwg.org/multipage/media.html#the-video-element:the-video-element-7
    // A video element represents what is given for the first matching condition in the list below:

    // -> When no video data is available (the element's readyState attribute is either HAVE_NOTHING, or HAVE_METADATA
    //    but no video data has yet been obtained at all, or the element's readyState attribute is any subsequent value
    //    but the media resource does not have a video channel)
    if core.ready_state.get() == HAVE_NOTHING || !(ops().has_video_track)(video.cell()) {
        // The video element represents its poster frame, if any, or else transparent black with no intrinsic dimensions.
        return if has_poster_frame {
            VideoRepresentation::PosterFrame
        } else {
            VideoRepresentation::TransparentBlack
        };
    }

    // -> When the video element is paused, the current playback position is the first frame of video, and the element's
    //    show poster flag is set
    if core.paused() && current_playback_position(main_thread, video) == 0.0 && core.has(MEDIA_SHOW_POSTER) {
        // The video element represents its poster frame, if any, or else the first frame of the video.
        return if has_poster_frame {
            VideoRepresentation::PosterFrame
        } else {
            VideoRepresentation::FirstVideoFrame
        };
    }

    // -> When the video element is paused, and the frame of video corresponding to the current playback position
    //    is not available (e.g. because the video is seeking or buffering)
    //
    //     The video element represents the last frame of the video to have been rendered.
    //
    // NOTE: We don't need to check this condition, as seeking is asynchronous, and the last available frame
    //       will be kept until the seek completes.

    // -> When the video element is neither potentially playing nor paused (e.g. when seeking or stalled)
    if !core.potentially_playing() && !core.paused() {
        // The video element represents the last frame of the video to have been rendered.
        return VideoRepresentation::VideoFrame;
    }

    // -> When the video element is paused
    if core.paused() {
        // The video element represents the frame of video corresponding to the current playback position.
        return VideoRepresentation::VideoFrame;
    }

    // -> Otherwise (the video element has a video channel and is potentially playing)
    //
    //     The video element represents the frame of video at the continuously increasing "current" position. When the
    //     current playback position changes such that the last frame rendered is no longer the frame corresponding to
    //     the current playback position in the video, the new frame must be rendered.
    VideoRepresentation::VideoFrame
}

pub(crate) fn picture_in_picture_window(video: NodeRef) -> Option<NonNull<c_void>> {
    video_core(&video).picture_in_picture_window.get()
}

pub(crate) fn append_pending_picture_in_picture_promise(video: NodeRef, promise: NonNull<c_void>) {
    let member = WrappableMember::null();
    member.set(promise);
    video_core(&video)
        .pending_picture_in_picture_promises
        .borrow_mut()
        .push(member);
}

/// https://w3c.github.io/picture-in-picture/#disable-pip
fn run_disable_picture_in_picture_steps(main_thread: &mut MainThread<'_>, video: NodeRef) {
    // 1. Reject any pending promises returned by the requestPictureInPicture() method with InvalidStateError.
    let pending_promises = media::roots_of(video_core(&video).pending_picture_in_picture_promises.take());
    for promise in &pending_promises {
        hooks::with_temporary_execution_context(main_thread, video, |main_thread| {
            hooks::reject_promises(
                main_thread,
                &[promise.cell().as_ptr()],
                "InvalidStateError",
                "Picture-in-Picture was disabled for the video",
            );
        });
    }

    // 2. If video is pictureInPictureElement, run the exit Picture-in-Picture algorithm.
    // AD-HOC: The overhaul proposed in https://github.com/w3c/picture-in-picture/pull/260 runs the exit algorithm on
    //         the picture-in-picture parallel queue, given the document and no promise.
    if video.document().document_core().picture_in_picture_element() == Some(video) {
        step(main_thread, video, MediaStep::ExitPictureInPicture);
    }
}

fn has_video_frame_request_callbacks(video: NodeRef) -> bool {
    !video_core(&video)
        .list_of_video_frame_request_callbacks
        .borrow()
        .is_empty()
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-requestvideoframecallback
pub(crate) fn request_video_frame_callback(
    main_thread: &mut MainThread<'_>,
    video: NodeRef,
    callback: NonNull<c_void>,
) -> u32 {
    let core = video_core(&video);

    // 1. Let video be the HTMLVideoElement on which requestVideoFrameCallback is invoked.
    // 2. Increment video's ownerDocument's video frame request callback identifier by one.
    // 3. Let callbackId be video's ownerDocument's video frame request callback identifier
    // SAFETY: The document is live.
    let callback_id = unsafe { web_dom_document_increment_video_frame_request_callback_identifier(video.document()) };

    // AD-HOC: Callbacks are "fired the next time a frame is presented to the compositor", so to ensure we don't invoke
    //         the callback on a frame that was presented before the request, update the identifier here.
    let is_first_callback = !has_video_frame_request_callbacks(video);
    if is_first_callback {
        // SAFETY: The element is live.
        let presented_frames = unsafe { web_html_video_element_presented_frame_count(video) };
        core.last_presented_frame_identifier.set(presented_frames);
    }

    // 4. Append callback to video's list of video frame request callbacks, associated with callbackId.
    let member = WrappableMember::null();
    member.set(callback);
    core.list_of_video_frame_request_callbacks
        .borrow_mut()
        .push(VideoFrameRequestCallback {
            handle: callback_id,
            callback: member,
        });

    // AD-HOC: A video that is not shown still presents frames while it has callbacks waiting for them.
    if is_first_callback {
        step(main_thread, video, MediaStep::SyncVideoSinkTicking);
    }

    request_rendering_update_for_video_frame_callbacks(main_thread, video);

    // 5. Return callbackId.
    callback_id
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-cancelvideoframecallback
pub(crate) fn cancel_video_frame_callback(main_thread: &mut MainThread<'_>, video: NodeRef, handle: u32) {
    let core = video_core(&video);

    // 1. Let video be the target HTMLVideoElement object on which cancelVideoFrameCallback is invoked.
    // 2. Find the entry in video's list of video frame request callbacks that is associated with the value handle.
    // 3. If there is such an entry, set its canceled boolean to true and remove it from video's list of video frame
    //    request callbacks.
    core.list_of_video_frame_request_callbacks
        .borrow_mut()
        .retain(|entry| entry.handle != handle);
    if !has_video_frame_request_callbacks(video) {
        step(main_thread, video, MediaStep::VideoSinkTickingInputsChanged);
    }
    // NB: A canceled entry that is already being run keeps its place without its callback.
    for entry in &*core.running_video_frame_request_callbacks.borrow() {
        if entry.handle == handle {
            entry.callback.clear();
        }
    }
}

/// https://wicg.github.io/video-rvfc/#run-the-video-frame-request-callbacks
fn run_the_video_frame_request_callbacks(main_thread: &mut MainThread<'_>, video: NodeRef, now: f64) {
    let core = video_core(&video);

    // 1. If video's list of video frame request callbacks is empty, abort these steps.
    if !has_video_frame_request_callbacks(video) {
        return;
    }

    'steps: {
        // AD-HOC: The playback state change that updates the ready state may arrive after the presented frame changes,
        //         and createImageBitmap() requires at least HAVE_CURRENT_DATA. Don't let a callback run until it can
        //         capture a frame.
        if media_core(&video).ready_state.get() < HAVE_CURRENT_DATA {
            break 'steps;
        }

        // 2. Let metadata be the VideoFrameCallbackMetadata dictionary built from video's latest presented frame.
        // AD-HOC: The frame stays held until the rendering update has run its animation frame callbacks, so that the
        //         callbacks capture the frame that metadata describes.
        let mut metadata = VideoFrameCallbackMetadata::default();
        // SAFETY: The element is live, and the metadata outlives the call.
        if !unsafe { web_html_video_element_hold_latest_presented_frame(video, now, &raw mut metadata) } {
            break 'steps;
        }

        // 3. Let presentedFrames be the value of metadata's presentedFrames field.
        let presented_frames = metadata.presented_frames;

        // 4. If the last presented frame identifier is equal to presentedFrames, abort these steps.
        if core.last_presented_frame_identifier.get() == presented_frames {
            step(
                main_thread,
                video,
                MediaStep::ReleasePresentedVideoFrameHeldForCallbacks,
            );
            break 'steps;
        }

        // 5. Set the last presented frame identifier to presentedFrames.
        core.last_presented_frame_identifier.set(presented_frames);

        // 6. Let callbacks be the list of video frame request callbacks.
        // 7. Set video's list of video frame request callbacks to be empty.
        let callbacks = core.list_of_video_frame_request_callbacks.take();
        core.running_video_frame_request_callbacks.replace(callbacks);

        // 8. For each entry of callbacks:
        //    1. If entry's canceled boolean is true, continue.
        //    2. Invoke entry with « now, metadata » and "report".
        (ops().invoke_video_frame_request_callbacks)(video.cell(), now, &metadata);

        core.running_video_frame_request_callbacks.take();
        if !has_video_frame_request_callbacks(video) {
            step(main_thread, video, MediaStep::VideoSinkTickingInputsChanged);
        }
    }

    // NB: The video may present the frame for the callbacks in a later rendering update.
    request_rendering_update_for_video_frame_callbacks(main_thread, video);
}

/// Whether a callback being run is at the index, and its callback, or none if it was canceled.
#[allow(clippy::option_option)]
pub(crate) fn running_video_frame_request_callback(video: NodeRef, index: usize) -> Option<Option<NonNull<c_void>>> {
    video_core(&video)
        .running_video_frame_request_callbacks
        .borrow()
        .get(index)
        .map(|entry| entry.callback.get())
}

pub(crate) fn request_rendering_update_for_video_frame_callbacks(main_thread: &mut MainThread<'_>, video: NodeRef) {
    if !has_video_frame_request_callbacks(video) {
        return;
    }
    let core = media_core(&video);
    let may_present_a_frame =
        core.potentially_playing() || core.has(MEDIA_SEEKING) || core.ready_state.get() < HAVE_CURRENT_DATA;
    if may_present_a_frame {
        step(main_thread, video, MediaStep::RequestFrame);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_width(video: EntryNode<'_>) -> u32 {
    let (_, video) = video.enter();
    video_width(video)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_height(video: EntryNode<'_>) -> u32 {
    let (_, video) = video.enter();
    video_height(video)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_set_intrinsic_video_dimensions(
    video: EntryNode<'_>,
    width: u32,
    height: u32,
) {
    let (mut main_thread, video) = video.enter();
    set_intrinsic_video_dimensions(&mut main_thread, video, Some((width, height)));
}

/// Writes the natural size of the media of `video`, and answers whether it has one.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_natural_media_size(
    video: EntryNode<'_>,
    width: &mut u32,
    height: &mut u32,
) -> bool {
    let (_, video) = video.enter();
    let Some(dimensions) = video_core(&video).intrinsic_video_dimensions.get() else {
        return false;
    };
    (*width, *height) = dimensions;
    true
}

/// Writes the natural size of `video`, and answers whether it has one.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_natural_element_size(
    video: EntryNode<'_>,
    size: &mut FfiCssPixelSize,
) -> bool {
    let (_, video) = video.enter();
    let Some(dimensions) = video_core(&video).natural_dimensions.get() else {
        return false;
    };
    *size = dimensions.into();
    true
}

/// The Gfx::DecodedImageFrame that is the poster frame of `video`, or null, which lives until the poster frame changes.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_poster_frame(video: EntryNode<'_>) -> *const c_void {
    let (_, video) = video.enter();
    video_core(&video)
        .poster_frame
        .borrow()
        .as_ref()
        .map_or(null(), ImageFrameHandle::as_raw)
}

/// Makes `poster_frame` the poster frame of `video`, which has none where it is null.
///
/// # Safety
///
/// `poster_frame` must be null or a Gfx::DecodedImageFrame that C++ allocated and hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_video_element_set_poster_frame(video: EntryNode<'_>, poster_frame: *mut c_void) {
    let (mut main_thread, video) = video.enter();
    // SAFETY: Guaranteed by the caller.
    let poster_frame = (!poster_frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(poster_frame) });
    set_poster_frame(&mut main_thread, video, poster_frame);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_current_representation(video: EntryNode<'_>) -> VideoRepresentation {
    let (mut main_thread, video) = video.enter();
    current_representation(&mut main_thread, video)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_picture_in_picture_window(video: EntryNode<'_>) -> *mut c_void {
    let (_, video) = video.enter();
    picture_in_picture_window(video).map_or(null_mut(), NonNull::as_ptr)
}

/// # Safety
///
/// `window` must be a live PictureInPictureWindow.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_video_element_set_picture_in_picture_window(
    video: EntryNode<'_>,
    window: NonNull<c_void>,
) {
    let (_, video) = video.enter();
    video_core(&video).picture_in_picture_window.set(window);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_has_pending_picture_in_picture_promise(
    video: EntryNode<'_>,
    promise: NonNull<c_void>,
) -> bool {
    let (_, video) = video.enter();
    video_core(&video)
        .pending_picture_in_picture_promises
        .borrow()
        .iter()
        .any(|pending_promise| pending_promise.get() == Some(promise))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_take_pending_picture_in_picture_promise(
    video: EntryNode<'_>,
    promise: NonNull<c_void>,
) -> bool {
    let (_, video) = video.enter();
    let mut pending_promises = video_core(&video).pending_picture_in_picture_promises.borrow_mut();
    let index = pending_promises
        .iter()
        .position(|pending_promise| pending_promise.get() == Some(promise));
    index.map(|index| pending_promises.remove(index)).is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_visual_source(video: EntryNode<'_>) -> RawNullableNodeRef {
    let (_, video) = video.enter();
    visual_source(&video).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_set_visual_source(video: EntryNode<'_>, source: &LentNode) {
    let (mut main_thread, video) = video.enter();
    let source = source.hold(&main_thread);
    set_visual_source(&mut main_thread, video, Some(source));
}

/// Calls `on_clone` with `context` and each element that shows the frames of `video` in place of its own.
///
/// # Safety
///
/// `on_clone` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_video_element_for_each_visual_clone(
    video: EntryNode<'_>,
    context: *mut c_void,
    on_clone: unsafe extern "C" fn(context: *mut c_void, clone: RawNodeRef),
) {
    let (_, video) = video.enter();
    let clones = video_core(&video).visual_clones.borrow().clone();
    for clone in clones.iter().filter_map(WeakNode::get) {
        // SAFETY: The clone is live, and the caller passes the context that the callback takes.
        unsafe { on_clone(context, clone) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_clear_visual_clones(video: EntryNode<'_>) {
    let (mut main_thread, video) = video.enter();
    let clones = video_core(&video).visual_clones.take();
    for clone in clones.iter().filter_map(WeakNode::get) {
        set_visual_source(&mut main_thread, clone, None);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_is_shown_elsewhere(video: EntryNode<'_>) -> bool {
    let (_, video) = video.enter();
    let clones = video_core(&video).visual_clones.borrow();
    clones.iter().any(|clone| clone.get().is_some())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_has_video_frame_request_callbacks(video: EntryNode<'_>) -> bool {
    let (_, video) = video.enter();
    has_video_frame_request_callbacks(video)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_run_the_video_frame_request_callbacks(video: EntryNode<'_>, now: f64) {
    let (mut main_thread, video) = video.enter();
    run_the_video_frame_request_callbacks(&mut main_thread, video, now);
}
