/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMediaElement that are implemented in Rust.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libhttp_rust::header_list::{ExtractedHeaderListValues, ExtractedLength, HeaderListView};
use libjs_rust::api::{Date, Object, Trace, Value, Vm};
use libmedia_rust::media_support::MediaSupport;
use libweb_rust::dom::bindings::{
    self as dom_bindings, HAVE_NOTHING, MEDIA_ERR_SRC_NOT_SUPPORTED, MediaElementOps, MediaException, MediaFlag,
    MediaNumber, MediaObject, MediaProviderKind, MediaSteps, RemoteFetchData, register_media_element_ops,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi, interface_object_ref, realm_of_node_document};
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::fetch::body::{ProcessBodyIncrementally, incrementally_read};
use crate::fetch::infrastructure::http::requests::{Destination, InitiatorType, materialize};
use crate::fetch::infrastructure::http::response_view::{CppResponseView, InfrastructureResponse};
use crate::file_api::blob::AnyBlob;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::cors_setting_attribute::cors_setting_attribute_from_keyword;
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::create_a_potential_cors_request;
use crate::html::media_error::MediaError;
use crate::html::text_track::{TextTrack, TextTrackKind};
use crate::html::text_track_list::{self, TextTrackList};
use crate::html::time_ranges::{TimeRange, TimeRanges};
use crate::html::video_track_list::VideoTrackList;
use crate::media_capture::media_stream::MediaStream;
use crate::media_source_extensions::media_source::{
    AnyMediaSource, TrackListKind, media_element_track_list, media_source_detach_from_media_element,
    media_source_ready_state_is_closed, media_source_set_assigned_to_media_element,
    media_source_set_has_ever_been_attached, media_source_set_ready_state_to_open_and_fire_sourceopen_event,
};

/// https://html.spec.whatwg.org/multipage/media.html#mediaprovider
pub(crate) enum MediaProvider {
    MediaStream(Ref<MediaStream>),
    MediaSource(AnyMediaSource),
    Blob(AnyBlob),
}

/// https://html.spec.whatwg.org/multipage/media.html#canplaytyperesult
#[derive(Clone, Copy)]
pub(crate) enum CanPlayTypeResult {
    Empty,
    Maybe,
    Probably,
}

unsafe extern "C" {
    fn web_html_media_element_timeline_offset(element: *mut c_void) -> f64;

    /// Returns the fetch controller. The response is given to web_rust_html_media_element_process_response().
    fn web_html_media_element_fetch(
        element: *mut c_void,
        request: *mut c_void,
        first_byte: u64,
        fetch_generation: u32,
    ) -> *mut c_void;
}

/// Registers what these bindings do for media elements, which each agent does as it starts.
pub(crate) fn register() {
    register_media_element_ops(MediaElementOps {
        fetch_media_resource,
        media_source_ready_state_is_closed,
        media_source_set_has_ever_been_attached,
        media_source_set_assigned_to_media_element,
        media_source_set_ready_state_to_open_and_fire_sourceopen_event,
        media_source_detach_from_media_element,
    });
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn fetch_media_resource(element: &NodeCell, first_byte: u64, fetch_generation: u32) -> NonNull<c_void> {
    let element = DomNode::from(element);
    let fetch_data = dom_bindings::media_remote_fetch_data(element.on_main_thread(), element.cell())
        .expect("the element fetches its media resource");

    // 2. Let destination be "audio" if the media element is an audio element, or "video" otherwise.
    let is_audio_element =
        dom_bindings::node_is_a(element.on_main_thread(), element.cell(), NodeClassId::HTMLAudioElement);
    let destination = if is_audio_element {
        Destination::Audio
    } else {
        Destination::Video
    };

    // 3. Let request be the result of creating a potential-CORS request given current media resource's URL record,
    //    destination, and the current state of the media element's crossorigin content attribute.
    let crossorigin = dom_bindings::get_attribute_ns(
        element.on_main_thread(),
        element.cell(),
        None,
        &Utf16String::from_ascii(b"crossorigin"),
    );
    let mut request = create_a_potential_cors_request(
        &fetch_data.url_record,
        Some(destination),
        cors_setting_attribute_from_keyword(crossorigin.as_ref()),
    );

    // 4. Set request's client to the media element's node document's relevant settings object.
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm_of_node_document(element.as_ptr()));
    request.client = Some(FetchClient::SettingsObject(settings_object));

    // 5. Set request's initiator type to destination.
    request.initiator_type = Some(if is_audio_element {
        InitiatorType::Audio
    } else {
        InitiatorType::Video
    });

    // 6. Let byteRange, which is "entire resource" or a (number, number or "until end") tuple, be the byte range
    //    required to satisfy missing data in media data. This value is implementation-defined and may rely on codec,
    //    network conditions or other heuristics. The user-agent may determine to fetch the resource in full, in which
    //    case byteRange would be "entire resource", to fetch from a byte offset until the end, in which case byteRange
    //    would be (number, "until end"), or to fetch a range between two byte offsets, in which case byteRange would be
    //    a (number, number) tuple representing the two offsets.

    // 7. If byteRange is not "entire resource", then:
    // NB: byteRange never "entire resource". We request a range even from the start of the resource, since some
    //     servers end the response early when it has no Range header.

    //    1. If byteRange[1] is "until end", then add a range header to request given byteRange[0].
    request.add_range_header(first_byte, None);
    fetch_data.offset.set(first_byte);

    //    2. Otherwise, add a range header to request given byteRange[0] and byteRange[1].
    //    NB: We don't currently have any need to request a range with a delimited end.

    // 8. Fetch request, with processResponse set to the following steps given response response:
    // NB: See web_rust_html_media_element_process_response().
    let request = materialize(&request);
    // SAFETY: The element and the request are live, and LibWeb returns a live fetch controller.
    let fetch_controller =
        unsafe { web_html_media_element_fetch(element.as_ptr(), request.as_ptr(), first_byte, fetch_generation) };
    NonNull::new(fetch_controller).expect("LibWeb returns a fetch controller")
}

/// The updateMedia, the processEndOfMedia and the error steps with which a media element reads the body of a response.
#[derive(Trace)]
struct ResponseBodySteps {
    element: WeakCppCell,
    #[gc(untraced)]
    first_byte: u64,
    #[gc(untraced)]
    fetch_generation: u32,
    #[gc(untraced)]
    response_is_cors_cross_origin: bool,
    #[gc(untraced)]
    response_is_partial: bool,
}

impl ResponseBodySteps {
    /// The element, unless it was collected or a later fetch replaced this one.
    fn element_if_current(&self) -> Option<DomNode> {
        // SAFETY: The cell is that of a live media element.
        let element = unsafe { DomNode::from_ptr(self.element.get()?.as_ptr()) }?;
        dom_bindings::media_is_current_fetch_generation(element.on_main_thread(), element.cell(), self.fetch_generation)
            .then_some(element)
    }
}

impl ProcessBodyIncrementally for ResponseBodySteps {
    fn process_body_chunk(&self, _: &Vm, bytes: &[u8]) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::update_media(
            element.on_main_thread(),
            element.cell(),
            self.first_byte,
            self.response_is_cors_cross_origin,
            bytes,
        );
    }

    fn process_end_of_body(&self, _: &Vm) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::process_end_of_remote_media(
            element.on_main_thread(),
            element.cell(),
            self.first_byte,
            self.response_is_partial,
        );
    }

    fn process_body_error(&self, _: &Vm) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::queue_media_interrupted_fetch_steps(element.on_main_thread(), element.cell());
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_media_element_process_response(
    element: &NodeCell,
    response: &LentCppCell<cpp_class::ResponseView>,
    first_byte: u64,
    fetch_generation: u32,
) {
    let vm = response.vm();
    let element = DomNode::from(element);
    let Some(fetch_data) = dom_bindings::media_remote_fetch_data(element.on_main_thread(), element.cell()) else {
        return;
    };

    let response = CppResponseView::from_lent(response).describe();
    let response_is_cors_cross_origin = response.is_cors_cross_origin();

    // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
    //        https://github.com/whatwg/html/issues/9355
    let response = response.unsafe_response();

    // 1. Let global be the media element's node document's relevant global object.
    let global = realm_of_node_document(element.as_ptr());

    if let ExtractedHeaderListValues::Values(accept_ranges) = response
        .header_list
        .borrow()
        .extract_header_list_values(b"Accept-Ranges")
    {
        fetch_data
            .accepts_byte_ranges
            .set(accept_ranges.iter().any(|unit| unit == b"bytes"));
    }

    // 4. If the result of verifying response given the current media resource and byteRange is false, then abort these
    //    steps.
    // NB: We do this step before creating the updateMedia task so that we can run the failure steps.
    if let Err(failure_reason) = verify_a_media_response(response, &fetch_data, first_byte) {
        // NB: A response to a range fetch that a later one has replaced has nothing left to report.
        if !dom_bindings::media_is_current_fetch_generation(element.on_main_thread(), element.cell(), fetch_generation)
        {
            return;
        }

        // AD-HOC: A server answers 416 when no bytes exist from the start of the range, so the resource ends there.
        if response.status == 416 {
            fetch_data.clear_fetch_controller();
            fetch_data.stream.set_expected_size(first_byte);
            fetch_data.stream.close();
            return;
        }

        // -> If the media data cannot be fetched at all, due to network errors, causing the user agent to give up
        //    trying to fetch the resource
        if dom_bindings::media_ready_state(element.on_main_thread(), element.cell()) == u16::from(HAVE_NOTHING) {
            fetch_data.stream.close();
            dom_bindings::media_resource_fetch_failed(
                element.on_main_thread(),
                element.cell(),
                Utf16String::from_utf8(&failure_reason),
            );
            return;
        }

        // -> If the connection is interrupted after some media data has been received, causing the user agent to give
        //    up trying to fetch the resource
        // NB: Once readyState is past HAVE_NOTHING, a failed response answers a refetch the playback manager asked for.
        //     So it's a fatal network error, not a candidate to fail over from. Gecko/WebKit/Blink do so too.
        dom_bindings::queue_media_interrupted_fetch_steps(element.on_main_thread(), element.cell());
        return;
    }

    // 2. Let updateMedia be to queue a media element task given the media element to run the first appropriate steps
    //    from the media data processing steps list below. (A new task is used for this so that the work described below
    //    occurs relative to the appropriate media element event task source rather than using the networking task
    //    source.)
    // 3. Let processEndOfMedia be the following step: If the fetching process has completes without errors, including
    //    decoding the media data, and if all of the data is available to the user agent without network access, then,
    //    the user agent must move on to the final step below. This might never happen, e.g. when streaming an infinite
    //    resource such as web radio, or if the resource is longer than the user agent's ability to cache data.
    // SAFETY: The element is a live cell of LibWeb's C++ code.
    let weak_element = WeakCppCell::new(vm, &unsafe { CppCell::from_raw(element.as_ptr()) });
    let steps = ResponseBodySteps {
        element: weak_element,
        first_byte,
        fetch_generation,
        response_is_cors_cross_origin,
        response_is_partial: response.status == 206,
    };

    // 5. Otherwise, incrementally read response's body given updateMedia, processEndOfMedia, an empty algorithm, and
    //    global.
    // AD-HOC: We need to pass a non-empty error algorithm in order to invoke the requisite steps.
    // AD-HOC: A response with a null body status (204, 205, 304) has nothing to read, so treat the resource as complete
    //         with no content, so that it fails to parse metadata.
    let Some(body) = &response.body else {
        steps.process_end_of_body(vm);
        return;
    };
    incrementally_read(vm, body, steps, global);
}

/// Returns why the response is not a media response where the result is false.
/// https://html.spec.whatwg.org/multipage/media.html#verify-a-media-response
fn verify_a_media_response(
    response: &InfrastructureResponse,
    fetch_data: &RemoteFetchData,
    first_byte: u64,
) -> Result<(), String> {
    // 1. If response is a network error, then return false.
    if response.is_network_error() {
        return Err(response
            .network_error_message
            .clone()
            .expect("a network error has a message"));
    }

    // 2. If byteRange is "entire resource", then return true.
    // NB: We always fetch a range.

    // 3. Let internalResponse be response's unsafe response.
    let internal_response = response.unsafe_response();
    let header_list = internal_response.header_list.borrow();

    // 4. If internalResponse's status is 200, then return true.
    if internal_response.status == 200 {
        fetch_data.offset.set(0);
        fetch_data.range_end.set(None);
        if let ExtractedLength::Length(content_length) = header_list.extract_length() {
            fetch_data.stream.set_expected_size(content_length);
        }
        // NB: The server sent the entire resource for a range request, whatever its Accept-Ranges header says. So later
        //     requests for data wait for this fetch to reach it, rather than starting it over from the beginning.
        fetch_data.accepts_byte_ranges.set(false);
        return Ok(());
    }

    // 5. If internalResponse's status is not 206, then return false.
    if internal_response.status != 206 {
        return Err(format!("Unexpected status code: {}", internal_response.status));
    }

    // 6. If the result of extracting content-range values from internalResponse is failure, then return false.
    let content_range_header = || {
        header_list.get(b"Content-Range").map_or_else(
            || "None".to_owned(),
            |content_range| String::from_utf8_lossy(&content_range).into_owned(),
        )
    };
    let Some(content_range) = header_list.extract_content_range_values() else {
        return Err(format!(
            "Failed to extract values from Content-Range: {}",
            content_range_header()
        ));
    };

    // AD-HOC: The server chooses where its bytes land in the resource, so hold it to the range that was asked for.
    //         Otherwise a response could place bytes anywhere, including past the end of the representable resource.
    if content_range.last_byte_pos < content_range.first_byte_pos {
        return Err(format!(
            "Content-Range ends before it begins: {}",
            content_range_header()
        ));
    }
    if content_range
        .complete_length
        .is_some_and(|complete_length| content_range.last_byte_pos >= complete_length)
    {
        return Err(format!(
            "Content-Range extends past the complete length: {}",
            content_range_header()
        ));
    }
    if content_range.first_byte_pos != first_byte {
        return Err(format!(
            "Content-Range does not begin at the requested byte {first_byte}: {}",
            content_range_header()
        ));
    }

    fetch_data.offset.set(content_range.first_byte_pos);
    fetch_data
        .range_end
        .set(Some(content_range.last_byte_pos.saturating_add(1)));
    if let Some(complete_length) = content_range.complete_length {
        fetch_data.resource_length.set(Some(complete_length));
        fetch_data.stream.set_expected_size(complete_length);
    }

    Ok(())
}

fn flag(this: &DomNode, flag: MediaFlag) -> bool {
    dom_bindings::media_flag(this.on_main_thread(), this.cell(), flag)
}

fn number(this: &DomNode, number: MediaNumber) -> f64 {
    dom_bindings::media_number(this.on_main_thread(), this.cell(), number)
}

fn steps(this: &DomNode, steps: MediaSteps, value: f64) -> WebIdlResult<()> {
    media_result(dom_bindings::media_steps(
        this.on_main_thread(),
        this.cell(),
        steps,
        value,
    ))
}

fn media_result(exception: MediaException) -> WebIdlResult<()> {
    match exception {
        MediaException::None => Ok(()),
        MediaException::IndexSizeError => Err(Exception::Dom(
            "IndexSizeError",
            Utf16String::from_utf8("Volume must be in the range 0.0 to 1.0, inclusive"),
        )),
        MediaException::NotSupportedError => Err(Exception::Dom(
            "NotSupportedError",
            Utf16String::from_utf8("Playback rate is outside of the supported range."),
        )),
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
pub(crate) fn error(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<MediaError>>> {
    let error = dom_bindings::media_object(this.on_main_thread(), this.cell(), MediaObject::Error);
    // SAFETY: The object is the live cell of a MediaError.
    Ok(error.map(|error| unsafe { cell_from_abi(error.as_ptr()) }))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn src_object(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<MediaProvider>> {
    // The srcObject IDL attribute, on getting, must return the element's assigned media provider object, if any, or
    // null otherwise.
    let Some((kind, provider)) = dom_bindings::media_src_object(this.on_main_thread(), this.cell()) else {
        return Ok(None);
    };
    let provider = provider.as_ptr();
    // SAFETY: The provider is the live cell of an object of its kind.
    Ok(unsafe {
        match kind {
            MediaProviderKind::None => None,
            MediaProviderKind::MediaStream => Some(MediaProvider::MediaStream(cell_from_abi(provider))),
            MediaProviderKind::MediaSource => Some(MediaProvider::MediaSource(AnyMediaSource::from_abi(provider))),
            MediaProviderKind::Blob => Some(MediaProvider::Blob(AnyBlob::from_abi(provider))),
        }
    })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn set_src_object(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    value: Option<MediaProvider>,
) -> WebIdlResult<()> {
    let (kind, provider) = match value {
        None => (MediaProviderKind::None, None),
        Some(MediaProvider::MediaStream(stream)) => {
            (MediaProviderKind::MediaStream, Some(interface_object_ref(stream)))
        }
        Some(MediaProvider::MediaSource(AnyMediaSource::MediaSource(source))) => {
            (MediaProviderKind::MediaSource, Some(interface_object_ref(source)))
        }
        Some(MediaProvider::MediaSource(AnyMediaSource::ManagedMediaSource(source))) => {
            (MediaProviderKind::MediaSource, Some(interface_object_ref(source)))
        }
        Some(MediaProvider::Blob(AnyBlob::Blob(blob))) => (MediaProviderKind::Blob, Some(interface_object_ref(blob))),
        Some(MediaProvider::Blob(AnyBlob::File(file))) => (MediaProviderKind::Blob, Some(interface_object_ref(file))),
    };
    media_result(dom_bindings::set_media_src_object(
        this.on_main_thread(),
        this.cell(),
        kind,
        provider,
    ))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currentsrc
pub(crate) fn current_src(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    let current_src = dom_bindings::media_current_src(this.on_main_thread(), this.cell());
    Ok(UsvString::from_utf16_string(&current_src))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
pub(crate) fn network_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    Ok(dom_bindings::media_network_state(this.on_main_thread(), this.cell()))
}

fn create_time_ranges(vm: &Vm, ranges: impl IntoIterator<Item = (f64, f64)>) -> Ref<TimeRanges> {
    let ranges = ranges
        .into_iter()
        .map(|(start, end)| TimeRange { start, end })
        .collect();
    TimeRanges::create(vm, ranges)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
pub(crate) fn buffered(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    let ranges = dom_bindings::media_buffered_ranges(this.on_main_thread(), this.cell());
    Ok(create_time_ranges(cx.vm(), ranges))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-load
pub(crate) fn load(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, MediaSteps::Load, 0.0)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
pub(crate) fn can_play_type(
    _: &DomNode,
    _: &BrandedCallContext<'_>,
    r#type: Utf16String,
) -> WebIdlResult<CanPlayTypeResult> {
    Ok(match dom_bindings::media_can_play_type(r#type.as_units()) {
        MediaSupport::NotSupported => CanPlayTypeResult::Empty,
        MediaSupport::Maybe => CanPlayTypeResult::Maybe,
        MediaSupport::Probably => CanPlayTypeResult::Probably,
    })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-readystate
pub(crate) fn ready_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    Ok(dom_bindings::media_ready_state(this.on_main_thread(), this.cell()))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seeking
pub(crate) fn seeking(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Seeking))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn current_time(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::CurrentTime))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn set_current_time(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetCurrentTime, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-fastseek
pub(crate) fn fast_seek(this: &DomNode, _: &BrandedCallContext<'_>, time: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::FastSeek, time)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-duration
pub(crate) fn duration(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::Duration))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-getstartdate
pub(crate) fn get_start_date<'w>(this: &DomNode, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
    // The getStartDate() method must return a new Date object representing the current timeline offset.
    // SAFETY: The node is a live media element.
    let timeline_offset = unsafe { web_html_media_element_timeline_offset(this.as_ptr()) };
    Ok(Value::from_object(Date::create(cx.vm(), cx.realm(), timeline_offset).upcast::<Object>()).to_world_value(cx))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-paused
pub(crate) fn paused(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Paused))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
pub(crate) fn default_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::DefaultPlaybackRate))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
pub(crate) fn set_default_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetDefaultPlaybackRate, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
pub(crate) fn playback_rate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::PlaybackRate))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
pub(crate) fn set_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetPlaybackRate, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-played
pub(crate) fn played(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    // The played attribute must return a new static normalized TimeRanges object that represents the ranges of points
    // on the media timeline of the media resource reached through the usual monotonic increase of the current playback
    // position during normal playback, if any, at the time the attribute is evaluated.
    // FIXME: Actually add the correct ranges
    Ok(create_time_ranges(cx.vm(), []))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seekable
pub(crate) fn seekable(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    let range = dom_bindings::media_seekable_range(this.on_main_thread(), this.cell());
    Ok(create_time_ranges(cx.vm(), range))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
pub(crate) fn ended(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Ended))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-play
pub(crate) fn play(this: &DomNode, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
    play_with_promise(cx.vm(), this.cell(), promise);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-play
fn play_with_promise(vm: &Vm, this: &NodeCell, promise: StoredPromise) {
    let on_main_thread = world::on_main_thread(vm);

    // 1. If the media element is not allowed to play, then return a promise rejected with a "NotAllowedError"
    //    DOMException.
    if !dom_bindings::media_is_allowed_to_play(on_main_thread, this) {
        promise.reject_with_exception(
            vm,
            dom_exception(
                "NotAllowedError",
                "Media playback is not allowed without user interaction",
            ),
        );
        return;
    }

    // 2. If the media element's error attribute is not null and its code is MEDIA_ERR_SRC_NOT_SUPPORTED, then return a
    //    promise rejected with a "NotSupportedError" DOMException.
    if let Some(error) = dom_bindings::media_object(on_main_thread, this, MediaObject::Error) {
        // SAFETY: The object is the live cell of a MediaError.
        let error: Ref<MediaError> = unsafe { cell_from_abi(error.as_ptr()) };
        if error.code == u16::from(MEDIA_ERR_SRC_NOT_SUPPORTED) {
            promise.reject_with_exception(vm, Exception::Dom("NotSupportedError", error.message.clone()));
            return;
        }
    }

    // 3. Let promise be a new promise and append promise to the list of pending play promises.
    // SAFETY: The promise is live.
    unsafe {
        dom_bindings::append_media_pending_play_promise(on_main_thread, this, promise.raw().as_non_null().cast());
    }

    // 4. Run the internal play steps for the media element.
    dom_bindings::media_steps(on_main_thread, this, MediaSteps::InternalPlaySteps, 0.0);
}

/// The steps of play(), for C++, with a promise that it made.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_media_element_play(element: &NodeCell, promise: *mut c_void) {
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    play_with_promise(Vm::of_this_thread(), element, promise.into());
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-pause
pub(crate) fn pause(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, MediaSteps::Pause, 0.0)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
pub(crate) fn volume(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::Volume))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
pub(crate) fn set_volume(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetVolume, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
pub(crate) fn muted(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Muted))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
pub(crate) fn set_muted(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetMuted, f64::from(u8::from(value)))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-audiotracks
pub(crate) fn audio_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioTrackList>> {
    // SAFETY: LibWeb returns the live cell of the AudioTrackList of the element, which the element keeps alive.
    Ok(unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Audio)) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-videotracks
pub(crate) fn video_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<VideoTrackList>> {
    // SAFETY: LibWeb returns the live cell of the VideoTrackList of the element, which the element keeps alive.
    Ok(unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Video)) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-texttracks
pub(crate) fn text_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TextTrackList>> {
    // SAFETY: LibWeb returns the live cell of the TextTrackList of the element, which the element keeps alive.
    Ok(unsafe { cell_from_abi(media_element_track_list(this.as_ptr(), TrackListKind::Text)) })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-addtexttrack
pub(crate) fn add_text_track(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    kind: TextTrackKind,
    label: Utf16String,
    language: Utf16String,
) -> WebIdlResult<Ref<TextTrack>> {
    let list = text_tracks(this, cx)?;
    Ok(text_track_list::add_text_track(cx.vm(), list, kind, label, language))
}

/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_media_element_buffered(element: &NodeCell) -> *mut c_void {
    let ranges = dom_bindings::media_buffered_ranges(world::on_main_thread(Vm::of_this_thread()), element);
    cell_into_abi(create_time_ranges(Vm::of_this_thread(), ranges))
}

/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_media_element_seekable(element: &NodeCell) -> *mut c_void {
    let range = dom_bindings::media_seekable_range(world::on_main_thread(Vm::of_this_thread()), element);
    cell_into_abi(create_time_ranges(Vm::of_this_thread(), range))
}
