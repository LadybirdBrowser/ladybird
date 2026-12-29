/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Streams Standard, https://streams.spec.whatwg.org/

pub(crate) mod abstract_operations;
pub(crate) mod algorithms;
pub(crate) mod byte_length_queuing_strategy;
pub(crate) mod count_queuing_strategy;
pub(crate) mod cpp;
pub(crate) mod cross_realm_transform;
pub(crate) mod exports;
pub(crate) mod generic_transform_stream;
pub(crate) mod queue_with_sizes;
pub(crate) mod queuing_strategy;
pub(crate) mod queuing_strategy_init;
pub(crate) mod read_request;
pub(crate) mod readable_byte_stream_controller;
pub(crate) mod readable_stream;
pub(crate) mod readable_stream_byob_reader;
pub(crate) mod readable_stream_byob_request;
pub(crate) mod readable_stream_default_controller;
pub(crate) mod readable_stream_default_reader;
pub(crate) mod readable_stream_generic_reader;
pub(crate) mod readable_stream_pipe_to;
pub(crate) mod readable_stream_tee;
pub(crate) mod transform_stream;
pub(crate) mod transform_stream_default_controller;
pub(crate) mod transformer;
pub(crate) mod underlying_sink;
pub(crate) mod underlying_source;
pub(crate) mod writable_stream;
pub(crate) mod writable_stream_default_controller;
pub(crate) mod writable_stream_default_writer;
