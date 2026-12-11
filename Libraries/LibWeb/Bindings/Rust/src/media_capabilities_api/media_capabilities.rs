/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaCapabilities, https://w3c.github.io/media-capabilities/#media-capabilities-interface
//!
//! What the user agent can decode is a question for the media process, which the media client asks.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::rc::Rc;

use ak::Utf16String;
use ak::character_types::is_ascii_space;
use libjs_rust::api::{GcRefCell, GcWeak, ThrowCompletionOr, Trace, Value, Vm};
use libmedia_rust::codec_id::track_type_from_codec_id;
use libmedia_rust::codec_parameters::parse_codec_parameters_string;
use libmedia_rust::container_id::container_mime_type_from_mime_type;
use libmedia_rust::media_support::{MediaSupport, codec_implied_by_file_container};
use libmedia_rust::track_type::TrackType;
use libmediaclient_rust::client::Client;
use libmediaclient_rust::promise::Promise;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

#[cfg(web_idl_bindings)]
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, cell_into_abi, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::clipboard::clipboard::string_to_code_points;
use crate::encrypted_media_extensions::media_key_system_access::{MediaKeySystemAccess, MediaKeysRequirement};
use crate::media_source_extensions::media_source::{codecs_parameter_of, mime_type_is_supported_in_a_byte_stream};

type DecoderCapabilitiesPromise = Promise<Option<DecoderCapabilities>, ak::error::Error>;

fn unsupported() -> Rc<DecoderCapabilitiesPromise> {
    DecoderCapabilitiesPromise::resolved(None)
}

fn parse_a_mime_type(content_type: &Utf16String) -> Option<MimeType> {
    MimeType::parse(&string_to_code_points(content_type))
}

fn decoder_capabilities_of(
    capabilities: libmedia_rust::decoder_capabilities::DecoderCapabilities,
) -> DecoderCapabilities {
    DecoderCapabilities {
        smooth: capabilities.smooth,
        power_efficient: capabilities.power_efficient,
    }
}

fn request_file_decoding_capabilities(mime_type: &MimeType) -> Rc<DecoderCapabilitiesPromise> {
    let Ok(media_client) = Client::acquire() else {
        return unsupported();
    };
    media_client
        .request_file_media_support(mime_type.type_(), mime_type.subtype(), codecs_parameter_of(mime_type))
        .map(|support| {
            // AD-HOC: An inexact answer is treated as unsupported, as Chromium does.
            if support.support != MediaSupport::Probably {
                return None;
            }
            Some(decoder_capabilities_of(support.capabilities))
        })
}

fn request_media_source_decoding_capabilities(mime_type: &MimeType) -> Rc<DecoderCapabilitiesPromise> {
    if !mime_type_is_supported_in_a_byte_stream(mime_type) {
        return unsupported();
    }

    let Ok(media_client) = Client::acquire() else {
        return unsupported();
    };
    media_client
        .request_decoder_capabilities(codecs_parameter_of(mime_type).unwrap_or_default())
        .map(|capabilities| capabilities.map(decoder_capabilities_of))
}

// https://w3c.github.io/media-capabilities/#check-mime-type-support
// AD-HOC: The spec answers only supported or unsupported, leaving steps 6 and 7 of "Create a
//         MediaCapabilitiesDecodingInfo" to determine smoothness and power efficiency by unspecified means.
//         LibMedia answers all three from one query, so the capabilities are returned here instead.
fn check_mime_type_support(
    content_type: &Utf16String,
    media: TrackType,
    decoding_type: MediaDecodingType,
) -> Rc<DecoderCapabilitiesPromise> {
    // 1. If encodingOrDecodingType is webrtc and mimeType is not one that is used with RTP [...], return
    //    unsupported.
    // FIXME: No RTP payload formats are supported, so every webrtc configuration is rejected here.
    if decoding_type == MediaDecodingType::Webrtc {
        return unsupported();
    }

    // FIXME: 2. If colorGamut is present and is not valid for mimeType, return unsupported.
    // FIXME: 3. If transferFunction is present and is not valid for mimeType, return unsupported.

    // 4. If mimeType is not supported by the user agent, return unsupported.
    // AD-HOC: A media-source content type is supported exactly when MediaSource.isTypeSupported() accepts it,
    //         and a file content type when canPlayType() answers "probably" for it.
    // 5. Return supported.
    let Some(mime_type) = parse_a_mime_type(content_type) else {
        return unsupported();
    };

    // AD-HOC: The algorithm takes media but consults it only in step 1, so nothing rejects a codec of the
    //         wrong kind. See https://github.com/w3c/media-capabilities/issues/261.
    if let Some(codecs) = codecs_parameter_of(&mime_type) {
        let Some(codec) = parse_codec_parameters_string(codecs.trim_ascii()) else {
            return unsupported();
        };
        if track_type_from_codec_id(codec.codec_id()) != media {
            return unsupported();
        }
    }

    if decoding_type == MediaDecodingType::MediaSource {
        return request_media_source_decoding_capabilities(&mime_type);
    }
    request_file_decoding_capabilities(&mime_type)
}

fn combine_capability_answers(
    video_capabilities: &Rc<DecoderCapabilitiesPromise>,
    audio_capabilities: &Rc<DecoderCapabilitiesPromise>,
) -> Rc<DecoderCapabilitiesPromise> {
    #[derive(Default)]
    struct Answers {
        video: Option<Option<DecoderCapabilities>>,
        audio: Option<Option<DecoderCapabilities>>,
    }
    let answers = Rc::new(RefCell::new(Answers::default()));
    let result = DecoderCapabilitiesPromise::construct();

    let resolve_if_complete = {
        let answers = Rc::clone(&answers);
        let result = Rc::clone(&result);
        Rc::new(move || {
            let (video, audio) = {
                let answers = answers.borrow();
                let (Some(video), Some(audio)) = (answers.video, answers.audio) else {
                    return;
                };
                (video, audio)
            };
            let (Some(video), Some(audio)) = (video, audio) else {
                result.resolve(None);
                return;
            };
            result.resolve(Some(DecoderCapabilities {
                smooth: video.smooth && audio.smooth,
                power_efficient: video.power_efficient && audio.power_efficient,
            }));
        })
    };
    let record = |promise: &Rc<DecoderCapabilitiesPromise>, set: fn(&mut Answers, Option<DecoderCapabilities>)| {
        let (resolved_answers, resolved_resolve_if_complete) = (Rc::clone(&answers), Rc::clone(&resolve_if_complete));
        let (rejected_answers, rejected_resolve_if_complete) = (Rc::clone(&answers), Rc::clone(&resolve_if_complete));
        promise
            .when_resolved(move |capabilities| {
                set(&mut resolved_answers.borrow_mut(), *capabilities);
                resolved_resolve_if_complete();
            })
            .when_rejected(move |_| {
                set(&mut rejected_answers.borrow_mut(), None);
                rejected_resolve_if_complete();
            });
    };
    record(video_capabilities, |answers, capabilities| {
        answers.video = Some(capabilities);
    });
    record(audio_capabilities, |answers, capabilities| {
        answers.audio = Some(capabilities);
    });
    result
}

// https://w3c.github.io/media-capabilities/#create-a-mediacapabilitiesdecodinginfo
fn request_media_decoding_capabilities(
    video_content_type: Option<&Utf16String>,
    audio_content_type: Option<&Utf16String>,
    decoding_type: MediaDecodingType,
) -> Rc<DecoderCapabilitiesPromise> {
    // FIXME: 3. If configuration.keySystemConfiguration exists:
    //            1. Set keySystemAccess to the result of running the Check Encrypted Decoding Support algorithm with
    //               configuration.
    //            2. If keySystemAccess is null, set supported to false, smooth to false, powerEfficient to false, and
    //               return info.
    //            3. Otherwise, set supported to true and continue with step 6.
    // Otherwise, run the following steps:

    // NB: An absent content type places no constraint, which the all-true capabilities stand for below.
    let unconstrained = || {
        DecoderCapabilitiesPromise::resolved(Some(DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        }))
    };

    // 2. Let videoSupported be unknown.
    let mut video_capabilities = unconstrained();

    // 3. If video is present in configuration, [...] set videoSupported to the result of running check MIME
    //   type support with videoMimeType, configuration's type, colorGamut, and transferFunction.
    if let Some(video_content_type) = video_content_type {
        video_capabilities = check_mime_type_support(video_content_type, TrackType::Video, decoding_type);
    }

    // 4. Let audioSupported be unknown.
    let mut audio_capabilities = unconstrained();

    // 5. If audio is present in configuration, [...] set audioSupported to the result of running check MIME type
    //    support with audioMimeType and configuration's type.
    if let Some(audio_content_type) = audio_content_type {
        audio_capabilities = check_mime_type_support(audio_content_type, TrackType::Audio, decoding_type);
    }

    // 6. If videoSupported or audioSupported is unsupported, set supported to false, smooth to false,
    //    powerEfficient to false, and return info.
    combine_capability_answers(&video_capabilities, &audio_capabilities)
}

// https://w3c.github.io/media-capabilities/#enumdef-mediadecodingtype
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaDecodingType {
    File = 0,
    MediaSource = 1,
    Webrtc = 2,
}

// https://w3c.github.io/media-capabilities/#enumdef-hdrmetadatatype
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HdrMetadataType {
    SmpteSt2086,
    SmpteSt209410,
    SmpteSt209440,
}

// https://w3c.github.io/media-capabilities/#enumdef-colorgamut
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorGamut {
    Srgb,
    P3,
    Rec2020,
}

// https://w3c.github.io/media-capabilities/#enumdef-transferfunction
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferFunction {
    Srgb,
    Pq,
    Hlg,
}

// https://w3c.github.io/media-capabilities/#mediaconfiguration
#[derive(Clone)]
pub(crate) struct MediaConfiguration {
    pub(crate) audio: Option<AudioConfiguration>,
    pub(crate) video: Option<VideoConfiguration>,
}

// https://w3c.github.io/media-capabilities/#dictdef-mediadecodingconfiguration
#[derive(Clone)]
pub(crate) struct MediaDecodingConfiguration {
    pub(crate) parent: MediaConfiguration,
    pub(crate) key_system_configuration: Option<MediaCapabilitiesKeySystemConfiguration>,
    pub(crate) r#type: MediaDecodingType,
}

// https://w3c.github.io/media-capabilities/#dictdef-videoconfiguration
#[derive(Clone)]
pub(crate) struct VideoConfiguration {
    pub(crate) bitrate: u64,
    pub(crate) color_gamut: Option<ColorGamut>,
    pub(crate) content_type: Utf16String,
    pub(crate) framerate: f64,
    pub(crate) has_alpha_channel: Option<bool>,
    pub(crate) hdr_metadata_type: Option<HdrMetadataType>,
    pub(crate) height: u32,
    pub(crate) scalability_mode: Option<Utf16String>,
    pub(crate) spatial_scalability: Option<bool>,
    pub(crate) transfer_function: Option<TransferFunction>,
    pub(crate) width: u32,
}

// https://w3c.github.io/media-capabilities/#dictdef-audioconfiguration
#[derive(Clone)]
pub(crate) struct AudioConfiguration {
    pub(crate) bitrate: Option<u64>,
    pub(crate) channels: Option<Utf16String>,
    pub(crate) content_type: Utf16String,
    pub(crate) samplerate: Option<u32>,
    pub(crate) spatial_rendering: Option<bool>,
}

// https://w3c.github.io/media-capabilities/#mediacapabilitieskeysystemconfiguration
#[derive(Clone)]
pub(crate) struct MediaCapabilitiesKeySystemConfiguration {
    pub(crate) audio: Option<KeySystemTrackConfiguration>,
    pub(crate) distinctive_identifier: MediaKeysRequirement,
    pub(crate) init_data_type: Utf16String,
    pub(crate) key_system: Utf16String,
    pub(crate) persistent_state: MediaKeysRequirement,
    pub(crate) session_types: Option<Vec<Utf16String>>,
    pub(crate) video: Option<KeySystemTrackConfiguration>,
}

// https://w3c.github.io/media-capabilities/#keysystemtrackconfiguration
#[derive(Clone)]
pub(crate) struct KeySystemTrackConfiguration {
    pub(crate) encryption_scheme: Option<Utf16String>,
    pub(crate) robustness: Utf16String,
}

// https://w3c.github.io/media-capabilities/#media-capabilities-info
pub(crate) struct MediaCapabilitiesInfo {
    pub(crate) power_efficient: bool,
    pub(crate) smooth: bool,
    pub(crate) supported: bool,
}

// https://w3c.github.io/media-capabilities/#dictdef-mediacapabilitiesdecodinginfo
pub(crate) struct MediaCapabilitiesDecodingInfo {
    pub(crate) parent: MediaCapabilitiesInfo,
    pub(crate) configuration: MediaDecodingConfiguration,
    pub(crate) key_system_access: Option<Ref<MediaKeySystemAccess>>,
}

impl MediaCapabilitiesDecodingInfo {
    fn into_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        // NB: The generated bindings convert the dictionary, which a build of the crate on its own leaves out.
        #[cfg(web_idl_bindings)]
        return ToJs::to_js(self, cx);
        #[cfg(not(web_idl_bindings))]
        {
            let _ = (self, cx);
            unreachable!("only the generated bindings resolve a promise with the dictionary")
        }
    }
}

/// What the user agent can do with a configuration, as LibMedia answers it: nothing if it cannot decode it.
#[derive(Clone, Copy)]
struct DecoderCapabilities {
    smooth: bool,
    power_efficient: bool,
}

/// A promise that decodingInfo() returned, which waits for the answer to the request with the id.
#[derive(Trace)]
struct PendingDecodingInfo {
    #[gc(untraced)]
    request: u64,
    promise: StoredPromise,
    #[gc(untraced)]
    configuration: Rc<MediaDecodingConfiguration>,
}

/// What the task that resolves a promise of decodingInfo() captures.
#[derive(Clone, Trace)]
struct ResolveDecodingInfo {
    promise: StoredPromise,
    #[gc(untraced)]
    configuration: Rc<MediaDecodingConfiguration>,
    #[gc(untraced)]
    capabilities: Option<DecoderCapabilities>,
}

// https://w3c.github.io/media-capabilities/#media-capabilities-interface
#[derive(Trace)]
pub(crate) struct MediaCapabilities {
    this: Cell<Option<Ref<MediaCapabilities>>>,
    pending_decoding_info_promises: GcRefCell<Vec<PendingDecodingInfo>>,
    #[gc(untraced)]
    next_request: Cell<u64>,
}

impl Wrappable for MediaCapabilities {}

// https://w3c.github.io/media-capabilities/#check-mime-type-validity
fn check_mime_type_validity(mime_type: &MimeType, media: TrackType) -> bool {
    // 1. If the type of mimeType per [RFC9110] is neither media nor application, return false.
    let mut media_name = "video";
    if media == TrackType::Audio {
        media_name = "audio";
    }
    if mime_type.type_() != media_name && mime_type.type_() != "application" {
        return false;
    }

    let Some(container) = container_mime_type_from_mime_type(mime_type.type_(), mime_type.subtype()) else {
        return true;
    };

    let container_implies_its_codec = codec_implied_by_file_container(container).is_some();

    // 2. If the combined type and subtype members of mimeType allow a single media codec and the parameters
    //    member of mimeType is not empty, return false.
    if container_implies_its_codec && mime_type.parameters().next().is_some() {
        return false;
    }

    // 3. If the combined type and subtype members of mimeType allow multiple media codecs, run the following
    //    steps:
    if !container_implies_its_codec {
        //     1. If the parameters member of mimeType does not contain a single key named "codecs", return false.
        if mime_type.parameters().count() != 1 {
            return false;
        }
        let Some(codecs) = codecs_parameter_of(mime_type) else {
            return false;
        };

        //     2. If the value of mimeType.parameters["codecs"] does not describe a single media codec, return
        //        false.
        let codec_string = codecs.trim_matches(|character: char| is_ascii_space(character));
        if codec_string.is_empty() {
            return false;
        }
        let codec_string_separators = codec_string.matches(',').count();
        if codec_string_separators > 0 {
            return false;
        }
        let codec = parse_codec_parameters_string(codec_string);
        if codec.is_some_and(|codec| track_type_from_codec_id(codec.codec_id()) != media) {
            return false;
        }
    }

    // 4. Return true.
    true
}

// https://w3c.github.io/media-capabilities/#valid-audio-mime-type
fn is_valid_audio_mime_type(string: &Utf16String) -> bool {
    // 1. Let mimeType be the result of running parse a MIME type with configuration's contentType.
    let mime_type = parse_a_mime_type(string);

    // 2. If mimeType is failure, return false.
    let Some(mime_type) = mime_type else {
        return false;
    };

    // 3. Return the result of running check MIME type validity with mimeType and audio.
    check_mime_type_validity(&mime_type, TrackType::Audio)
}

// https://w3c.github.io/media-capabilities/#valid-video-mime-type
fn is_valid_video_mime_type(string: &Utf16String) -> bool {
    // 1. Let mimeType be the result of running parse a MIME type with configuration's contentType.
    let mime_type = parse_a_mime_type(string);

    // 2. If mimeType is failure, return false.
    let Some(mime_type) = mime_type else {
        return false;
    };

    // 3. Return the result of running check MIME type validity with mimeType and video.
    check_mime_type_validity(&mime_type, TrackType::Video)
}

// https://w3c.github.io/media-capabilities/#valid-video-configuration
fn is_valid_video_configuration(configuration: &VideoConfiguration) -> bool {
    // To check if a VideoConfiguration configuration is a valid video configuration, the following steps MUST be
    // run:

    // 1. If configuration’s contentType is not a valid video MIME type, return false and abort these steps.
    if !is_valid_video_mime_type(&configuration.content_type) {
        return false;
    }

    // 2. If framerate is not finite or is not greater than 0, return false and abort these steps.
    if !configuration.framerate.is_finite() || configuration.framerate <= 0.0 {
        return false;
    }

    // 3. If an optional member is specified for a MediaDecodingType or MediaEncodingType to which it’s not
    //    applicable, return false and abort these steps. See applicability rules in the member definitions below.
    // FIXME: Implement this.

    // 4. Return true.
    true
}

// https://w3c.github.io/media-capabilities/#valid-audio-configuration
fn is_valid_audio_configuration(configuration: &AudioConfiguration) -> bool {
    // To check if a AudioConfiguration configuration is a valid audio configuration, the following steps MUST be
    // run:

    // 1. If configuration’s contentType is not a valid audio MIME type, return false and abort these steps.
    if !is_valid_audio_mime_type(&configuration.content_type) {
        return false;
    }

    // 2. Return true.
    true
}

// https://w3c.github.io/media-capabilities/#valid-mediaconfiguration
fn is_valid_media_configuration(configuration: &MediaConfiguration) -> bool {
    //  For a MediaConfiguration to be a valid MediaConfiguration, all of the following conditions MUST be true:

    // 1. audio and/or video MUST exist.
    if configuration.audio.is_none() && configuration.video.is_none() {
        return false;
    }

    // 2. audio MUST be a valid audio configuration if it exists.
    if let Some(audio) = &configuration.audio
        && !is_valid_audio_configuration(audio)
    {
        return false;
    }

    // 3. video MUST be a valid video configuration if it exists.
    if let Some(video) = &configuration.video
        && !is_valid_video_configuration(video)
    {
        return false;
    }

    true
}

// https://w3c.github.io/media-capabilities/#valid-mediadecodingconfiguration
fn is_valid_media_decoding_configuration(configuration: &MediaDecodingConfiguration) -> bool {
    // For a MediaDecodingConfiguration to be a valid MediaDecodingConfiguration, all of the following
    // conditions MUST be true:

    // 1. It MUST be a valid MediaConfiguration.
    if !is_valid_media_configuration(&configuration.parent) {
        return false;
    }

    // 2. If keySystemConfiguration exists:
    // FIXME: Implement this.

    true
}

// https://w3c.github.io/media-capabilities/#create-media-capabilities-decoding-info
fn create_a_media_capabilities_decoding_info(
    configuration: &MediaDecodingConfiguration,
    capabilities: Option<DecoderCapabilities>,
) -> MediaCapabilitiesDecodingInfo {
    // 1. Let info be a new MediaCapabilitiesDecodingInfo instance. Unless stated otherwise, reading and
    //    writing apply to info for the next steps.
    // 2. Set configuration to be a new MediaDecodingConfiguration. For every property in configuration create
    //    a new property with the same name and value in configuration.
    let configuration = configuration.clone();

    // NB: Steps 3. and 4. run in request_media_decoding_capabilities() in C++.

    MediaCapabilitiesDecodingInfo {
        parent: MediaCapabilitiesInfo {
            // 5. Set supported to true.
            // NB: Step 4's substep 6 sets it to false instead when a content type is unsupported, which an empty
            //     result stands for.
            supported: capabilities.is_some(),

            // 6. If the user agent is able to decode the media represented by configuration at the indicated
            //    framerate without dropping frames, set smooth to true. Otherwise set it to false.
            smooth: capabilities.is_some_and(|capabilities| capabilities.smooth),

            // 7. If the user agent is able to decode the media represented by configuration in a power efficient
            //    manner, set powerEfficient to true. Otherwise set it to false.
            power_efficient: capabilities.is_some_and(|capabilities| capabilities.power_efficient),
        },
        configuration,
        key_system_access: None,
    }
    // 8. Return info.
}

impl MediaCapabilities {
    // https://w3c.github.io/media-capabilities/#dom-mediacapabilities-decodinginfo
    pub(crate) fn decoding_info(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        configuration: MediaDecodingConfiguration,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // The decodingInfo() method MUST run the following steps:

        // 1. If configuration is not a valid MediaDecodingConfiguration, return a Promise rejected with a newly
        //    created TypeError.
        if !is_valid_media_decoding_configuration(&configuration) {
            promise.reject_with_exception(
                vm,
                Exception::TypeError(Utf16String::from_ascii(
                    b"The given configuration is not a valid MediaDecodingConfiguration",
                )),
            );
            return Ok(());
        }

        // 2. If configuration.keySystemConfiguration exists, run the following substeps:
        // FIXME: Implement this.

        // 4. Run the following steps in parallel:
        let request = self.next_request.get();
        self.next_request.set(request + 1);
        let video_content_type = configuration
            .parent
            .video
            .as_ref()
            .map(|video| video.content_type.clone());
        let audio_content_type = configuration
            .parent
            .audio
            .as_ref()
            .map(|audio| audio.content_type.clone());
        let decoding_type = configuration.r#type;
        self.pending_decoding_info_promises
            .borrow_mut(vm)
            .push(PendingDecodingInfo {
                request,
                promise,
                configuration: Rc::new(configuration),
            });
        let media_capabilities = GcWeak::new(
            vm.heap(),
            self.this.get().expect("a MediaCapabilities knows itself once created"),
        );
        let answer = Rc::new(move |capabilities: Option<DecoderCapabilities>| {
            if let Some(media_capabilities) = media_capabilities.get() {
                media_capabilities.decoding_capabilities_answered(Vm::of_this_thread(), request, capabilities);
            }
        });
        let rejected_answer = Rc::clone(&answer);
        request_media_decoding_capabilities(video_content_type.as_ref(), audio_content_type.as_ref(), decoding_type)
            .when_resolved(move |capabilities| answer(*capabilities))
            .when_rejected(move |_| rejected_answer(None));
        Ok(())
    }

    fn decoding_capabilities_answered(&self, vm: &Vm, request: u64, capabilities: Option<DecoderCapabilities>) {
        let pending = {
            let mut pending_promises = self.pending_decoding_info_promises.borrow_mut(vm);
            let Some(index) = pending_promises.iter().position(|pending| pending.request == request) else {
                return;
            };
            pending_promises.remove(index)
        };

        // 1. Run the Create a MediaCapabilitiesDecodingInfo algorithm with configuration.
        // 2. Queue a Media Capabilities task to resolve p with its result.
        // https://w3c.github.io/media-capabilities/#queue-a-media-capabilities-task
        // When an algorithm queues a Media Capabilities task T, the user agent MUST queue a global task T on the
        // media capabilities task source using the global object of the the current realm record.
        let global = pending.promise.realm().global_object();
        queue_a_global_task(
            vm,
            global,
            TaskSource::MediaCapabilities,
            ResolveDecodingInfo {
                promise: pending.promise,
                configuration: pending.configuration,
                capabilities,
            },
            |vm, captures| {
                let realm = captures.promise.realm();
                with_temporary_execution_context_and_callbacks(realm, || {
                    let info =
                        create_a_media_capabilities_decoding_info(&captures.configuration, captures.capabilities);
                    match with_call_context(vm, realm, |cx| info.into_js(cx)) {
                        Ok(value) => captures.promise.resolve(vm, value),
                        Err(throw) => captures.promise.reject(vm, throw.value()),
                    }
                });
            },
        );
    }
}

/// A new MediaCapabilities.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_capabilities_create() -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(create(vm))
}

pub(crate) fn create(vm: &Vm) -> Ref<MediaCapabilities> {
    let media_capabilities = allocate(vm, |_| MediaCapabilities {
        this: Cell::new(None),
        pending_decoding_info_promises: GcRefCell::new(Vec::new()),
        next_request: Cell::new(0),
    });
    media_capabilities.this.set(Some(media_capabilities));
    media_capabilities
}
