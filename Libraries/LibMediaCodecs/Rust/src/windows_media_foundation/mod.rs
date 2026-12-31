/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::ScopeGuard;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaType, IMFSample, IMFTransform, MF_E_NO_MORE_TYPES, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_E_TRANSFORM_TYPE_NOT_SET, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION,
    MFCreateAlignedMemoryBuffer, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio, MFSTARTUP_NOSOCKET,
    MFStartup, MFT_CATEGORY_AUDIO_DECODER, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx,
};
use windows::Win32::System::Com::{CoIncrementMTAUsage, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, w};

pub mod windows_media_foundation_audio_decoder;
pub mod windows_media_foundation_video_decoder;

// Media Foundation counts time in units of 100 nanoseconds.
const NANOSECONDS_PER_SAMPLE_TIME_UNIT: i64 = 100;

pub fn sample_time_from_duration(duration: Duration) -> i64 {
    duration.to_nanoseconds() / NANOSECONDS_PER_SAMPLE_TIME_UNIT
}

pub fn duration_from_sample_time(sample_time: i64) -> Duration {
    Duration::from_time_units(sample_time, NANOSECONDS_PER_SAMPLE_TIME_UNIT as u32, 1_000_000_000)
}

/// Loads the library that every call to Media Foundation here goes to, and answers whether the system has it: Calling it
/// without the library ends the process. A sandboxed process has to load it before it enters its sandbox, which can keep
/// it from doing so later.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_media_load_mfplat() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        // SAFETY: The name is a constant, and the library is never unloaded.
        unsafe { LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_ok()
    })
}

fn start_media_foundation() -> DecoderErrorOr<()> {
    static STARTED: OnceLock<bool> = OnceLock::new();
    let started = *STARTED.get_or_init(|| {
        if !ladybird_media_load_mfplat() {
            return false;
        }
        // Decoder threads never enter an apartment, so they rely on the process-wide one staying alive.
        // SAFETY: The function takes nothing, and its cookie is never handed back, which keeps the apartment alive.
        if unsafe { CoIncrementMTAUsage() }.is_err() {
            return false;
        }
        // SAFETY: The version and flags are constants.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_ok()
    });
    if !started {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "Media Foundation could not be started",
        ));
    }
    Ok(())
}

// Activates the first decoder the system ranks for the input type's format that can be prepared and accepts the type.
// A decoder is prepared before it is given the type.
pub fn create_decoder_transform(
    codec_id: CodecID,
    input_type: &IMFMediaType,
    prepare_transform: Option<&dyn Fn(&IMFTransform) -> bool>,
) -> DecoderErrorOr<IMFTransform> {
    let input_type_has_no_format = || {
        DecoderError::with_description(
            DecoderErrorCategory::Invalid,
            "Media Foundation input type has no format",
        )
    };
    // SAFETY: `input_type` holds a reference to the type, and the key is a constant.
    let Ok(major_type) = (unsafe { input_type.GetGUID(&MF_MT_MAJOR_TYPE) }) else {
        return Err(input_type_has_no_format());
    };
    // SAFETY: `input_type` holds a reference to the type, and the key is a constant.
    let Ok(subtype) = (unsafe { input_type.GetGUID(&MF_MT_SUBTYPE) }) else {
        return Err(input_type_has_no_format());
    };
    let input_type_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: major_type,
        guidSubtype: subtype,
    };
    let mut category = MFT_CATEGORY_VIDEO_DECODER;
    if input_type_info.guidMajorType == MFMediaType_Audio {
        category = MFT_CATEGORY_AUDIO_DECODER;
    }

    let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut activate_count: u32 = 0;
    let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER;
    // SAFETY: The type info outlives the call, which writes the array of activation objects and their count.
    let result = unsafe {
        MFTEnumEx(
            category,
            flags,
            Some(&raw const input_type_info),
            None,
            &raw mut activates,
            &raw mut activate_count,
        )
    };
    if result.is_err() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "Media Foundation could not enumerate its decoders",
        ));
    }
    let _release_activates = ScopeGuard::new(|| {
        for index in 0..activate_count as usize {
            // SAFETY: The array holds the count of activation objects that MFTEnumEx() wrote, each released once here.
            unsafe { std::ptr::drop_in_place(activates.add(index)) };
        }
        // SAFETY: MFTEnumEx() allocated the array with CoTaskMemAlloc(), and nothing uses it after this.
        unsafe { CoTaskMemFree(Some(activates.cast_const().cast())) };
    });

    // SAFETY: The array holds the count of activation objects that MFTEnumEx() wrote, and outlives the loop.
    for activate in unsafe { ak::slice_from_raw_parts(activates.cast_const(), activate_count as usize) }
        .iter()
        .flatten()
    {
        // SAFETY: The array that MFTEnumEx() wrote holds a reference to each activation object until it is freed.
        let Ok(transform) = (unsafe { activate.ActivateObject::<IMFTransform>() }) else {
            continue;
        };
        // SAFETY: `transform` and `input_type` hold references to the transform and the type.
        if prepare_transform.is_some_and(|prepare_transform| !prepare_transform(&transform))
            || unsafe { transform.SetInputType(0, input_type, 0) }.is_err()
        {
            // SAFETY: The array holds a reference to the activation object, which activated the transform.
            let _ = unsafe { activate.ShutdownObject() };
            continue;
        }
        return Ok(transform);
    }

    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!("Media Foundation has no decoder for codec {codec_id}"),
    ))
}

// Sets the first output type the transform offers whose subtype is accepted, after letting the caller amend it, and
// returns it.
pub fn set_first_acceptable_output_type(
    transform: &IMFTransform,
    subtype_is_acceptable: &dyn Fn(&GUID) -> bool,
    amend_type: Option<&dyn Fn(&IMFMediaType)>,
) -> DecoderErrorOr<IMFMediaType> {
    for type_index in 0..=u32::MAX {
        // SAFETY: The borrowed `transform` holds a reference to the transform.
        let available_type = match unsafe { transform.GetOutputAvailableType(0, type_index) } {
            Ok(available_type) => available_type,
            Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
            Err(error) => {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Unknown,
                    format_args!(
                        "Media Foundation decoder could not list its output types: {:#x}",
                        error.code().0 as u32
                    ),
                ));
            }
        };

        // SAFETY: `available_type` holds a reference to the type, and the key is a constant.
        let Ok(subtype) = (unsafe { available_type.GetGUID(&MF_MT_SUBTYPE) }) else {
            continue;
        };
        if !subtype_is_acceptable(&subtype) {
            continue;
        }
        if let Some(amend_type) = amend_type {
            amend_type(&available_type);
        }
        // SAFETY: `transform` and `available_type` hold references to the transform and the type.
        if unsafe { transform.SetOutputType(0, &available_type, 0) }.is_err() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Unknown,
                "Media Foundation decoder refused the output format it offered",
            ));
        }
        return Ok(available_type);
    }
    Err(DecoderError::with_description(
        DecoderErrorCategory::NotImplemented,
        "Media Foundation decoder offers no output format we can read",
    ))
}

pub fn create_input_sample(data: &[u8], timestamp: Duration, duration: Duration) -> DecoderErrorOr<IMFSample> {
    // SAFETY: The function takes a size, and returns the buffer it creates.
    let Ok(buffer) = (unsafe { MFCreateMemoryBuffer(data.len() as u32) }) else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Failed to allocate a Media Foundation buffer",
        ));
    };
    let mut buffer_data: *mut u8 = std::ptr::null_mut();
    // SAFETY: `buffer` holds a reference to the buffer, and the function writes the pointer to its memory.
    if unsafe { buffer.Lock(&raw mut buffer_data, None, None) }.is_err() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Failed to lock a Media Foundation buffer",
        ));
    }
    // SAFETY: The locked buffer holds the size that it was created with, and nothing else refers to it.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), buffer_data, data.len()) };
    // SAFETY: `buffer` holds a reference to the buffer, which was locked above.
    let _ = unsafe { buffer.Unlock() };
    // SAFETY: `buffer` holds a reference to the buffer, which holds the size given.
    let _ = unsafe { buffer.SetCurrentLength(data.len() as u32) };

    // SAFETY: `buffer` holds a reference to the buffer, and the sample takes another.
    let sample = unsafe { MFCreateSample().and_then(|sample| sample.AddBuffer(&buffer).map(|()| sample)) };
    let Ok(sample) = sample else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Failed to allocate a Media Foundation sample",
        ));
    };
    // SAFETY: `sample` holds a reference to the sample.
    let _ = unsafe { sample.SetSampleTime(sample_time_from_duration(timestamp)) };
    // SAFETY: `sample` holds a reference to the sample.
    let _ = unsafe { sample.SetSampleDuration(sample_time_from_duration(duration)) };
    Ok(sample)
}

// What the transform's output stream needs from us, which changes along with its output type.
#[derive(Clone, Copy, Default)]
pub struct OutputStreamInfo {
    pub transform_provides_samples: bool,
    pub sample_byte_count: u32,
    pub sample_alignment: u32,
}

pub fn output_stream_info(transform: &IMFTransform) -> DecoderErrorOr<OutputStreamInfo> {
    // SAFETY: The borrowed `transform` holds a reference to the transform.
    let Ok(stream_info) = (unsafe { transform.GetOutputStreamInfo(0) }) else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Unknown,
            "Media Foundation decoder did not describe its output stream",
        ));
    };
    Ok(OutputStreamInfo {
        transform_provides_samples: (stream_info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32)
            != 0,
        sample_byte_count: stream_info.cbSize,
        sample_alignment: stream_info.cbAlignment,
    })
}

pub enum ProcessedOutput {
    Sample(IMFSample),
    NeedsMoreInput,
    // The output type has to be chosen again before any more output can be taken.
    OutputTypeNeeded,
}

// Takes the next output from the transform. Without stream info, which is only known once an output type is set, no
// sample is offered for the transform to fill.
pub fn process_output(
    transform: &IMFTransform,
    stream_info: Option<&OutputStreamInfo>,
) -> DecoderErrorOr<ProcessedOutput> {
    loop {
        let mut allocated_sample: Option<IMFSample> = None;
        if let Some(stream_info) = stream_info
            && !stream_info.transform_provides_samples
        {
            let buffer_result = if stream_info.sample_alignment > 1 {
                // SAFETY: The function takes a size and an alignment, and returns the buffer it creates.
                unsafe {
                    MFCreateAlignedMemoryBuffer(
                        stream_info.sample_byte_count,
                        stream_info.sample_alignment.wrapping_sub(1),
                    )
                }
            } else {
                // SAFETY: The function takes a size, and returns the buffer it creates.
                unsafe { MFCreateMemoryBuffer(stream_info.sample_byte_count) }
            };
            // SAFETY: `buffer` holds a reference to the buffer, and the sample takes another.
            let sample = buffer_result.and_then(|buffer| unsafe {
                MFCreateSample().and_then(|sample| sample.AddBuffer(&buffer).map(|()| sample))
            });
            let Ok(sample) = sample else {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::Memory,
                    "Failed to allocate a Media Foundation output sample",
                ));
            };
            allocated_sample = Some(sample);
        }

        let mut output_buffer = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(allocated_sample.clone()),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status: u32 = 0;
        // SAFETY: `transform` holds a reference, and output_buffer owns a sample reference the transform may swap.
        let result = unsafe { transform.ProcessOutput(0, &mut output_buffer, &raw mut status) };
        let [output_buffer] = output_buffer;
        drop(ManuallyDrop::into_inner(output_buffer.pEvents));
        let output_buffer_sample = ManuallyDrop::into_inner(output_buffer.pSample);

        if let Err(error) = result {
            if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                return Ok(ProcessedOutput::NeedsMoreInput);
            }
            if error.code() == MF_E_TRANSFORM_STREAM_CHANGE || error.code() == MF_E_TRANSFORM_TYPE_NOT_SET {
                return Ok(ProcessedOutput::OutputTypeNeeded);
            }
            return Err(DecoderError::format(
                DecoderErrorCategory::Corrupted,
                format_args!(
                    "Media Foundation decoder failed to produce output with result {:#x}",
                    error.code().0 as u32
                ),
            ));
        }

        let sample = if allocated_sample.is_some() {
            allocated_sample
        } else {
            output_buffer_sample
        };
        if let Some(sample) = sample {
            return Ok(ProcessedOutput::Sample(sample));
        }
    }
}
