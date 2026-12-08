/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::producers::audio_producer::AudioProducer;
use crate::sinks::audio_sink::AudioSink;

pub trait AudioProcessor: AudioProducer + AudioSink {}
