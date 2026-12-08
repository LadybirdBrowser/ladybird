/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ContainerID {
    ISOBMFF,
    Matroska,
    WebM,
    Ogg,
    MPEGAudio,
    AAC,
    FLAC,
    WAV,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ContainerMediaType {
    Audio,
    Video,
    Application,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContainerMimeType {
    pub container_id: ContainerID,
    pub media_type: ContainerMediaType,
}

pub fn container_mime_type_from_mime_type(r#type: &str, subtype: &str) -> Option<ContainerMimeType> {
    let media_type = (|| -> Option<ContainerMediaType> {
        if r#type == "audio" {
            return Some(ContainerMediaType::Audio);
        }
        if r#type == "video" {
            return Some(ContainerMediaType::Video);
        }
        if r#type == "application" {
            return Some(ContainerMediaType::Application);
        }
        None
    })();
    let media_type = media_type?;

    if subtype == "mp4" {
        return Some(ContainerMimeType {
            container_id: ContainerID::ISOBMFF,
            media_type,
        });
    }

    // The ISO base media file format under the names its audio-only and QuickTime files go by.
    if subtype == "x-m4a" && media_type == ContainerMediaType::Audio {
        return Some(ContainerMimeType {
            container_id: ContainerID::ISOBMFF,
            media_type,
        });
    }
    if subtype == "quicktime" && media_type == ContainerMediaType::Video {
        return Some(ContainerMimeType {
            container_id: ContainerID::ISOBMFF,
            media_type,
        });
    }

    if subtype == "webm" {
        if media_type == ContainerMediaType::Application {
            return None;
        }
        return Some(ContainerMimeType {
            container_id: ContainerID::WebM,
            media_type,
        });
    }

    if matches!(subtype, "matroska" | "x-matroska") {
        if media_type == ContainerMediaType::Application {
            return None;
        }
        return Some(ContainerMimeType {
            container_id: ContainerID::Matroska,
            media_type,
        });
    }

    if subtype == "ogg" {
        return Some(ContainerMimeType {
            container_id: ContainerID::Ogg,
            media_type,
        });
    }

    if media_type != ContainerMediaType::Audio {
        return None;
    }

    if matches!(subtype, "mpeg" | "mp3" | "x-mp3") {
        return Some(ContainerMimeType {
            container_id: ContainerID::MPEGAudio,
            media_type,
        });
    }
    if subtype == "aac" {
        return Some(ContainerMimeType {
            container_id: ContainerID::AAC,
            media_type,
        });
    }
    if subtype == "flac" {
        return Some(ContainerMimeType {
            container_id: ContainerID::FLAC,
            media_type,
        });
    }
    if matches!(subtype, "wav" | "wave" | "x-wav") {
        return Some(ContainerMimeType {
            container_id: ContainerID::WAV,
            media_type,
        });
    }

    None
}

pub const fn container_id_to_string(container_id: ContainerID) -> &'static str {
    match container_id {
        ContainerID::ISOBMFF => "ISOBMFF",
        ContainerID::Matroska => "Matroska",
        ContainerID::WebM => "WebM",
        ContainerID::Ogg => "Ogg",
        ContainerID::MPEGAudio => "MPEG audio",
        ContainerID::AAC => "ADTS",
        ContainerID::FLAC => "FLAC",
        ContainerID::WAV => "WAV",
    }
}

impl fmt::Display for ContainerID {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(container_id_to_string(*self))
    }
}

#[cfg(test)]
mod tests;
