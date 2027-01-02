/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TextDecoder, https://encoding.spec.whatwg.org/#interface-textdecoder

use core::cell::RefCell;

use ak::Utf16String;
use libjs_rust::api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};
use libtextcodec_rust::{DecodingFailed, StreamingDecoder, encoding_for_label};

use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::webidl::buffers::AllowSharedBufferSource;

/// The dictionary TextDecoderOptions of Encoding/TextDecoder.idl, whose members the bindings convert.
pub(crate) struct TextDecoderOptions {
    pub(crate) fatal: bool,
    pub(crate) ignore_bom: bool,
}

/// The dictionary TextDecodeOptions of Encoding/TextDecoder.idl, whose members the bindings convert.
pub(crate) struct TextDecodeOptions {
    pub(crate) stream: bool,
}

#[derive(Snapshot, Trace)]
pub(crate) struct TextDecoder {
    /// The encoding, the error mode and the ignore BOM flag of the decoder, with the decoder of the encoding, which
    /// holds the I/O queue of a decode() that asked for more input to follow.
    #[gc(untraced)]
    #[snapshot("decoder", with = RefCell<SavedDecoder>)]
    decoder: RefCell<StreamingDecoder>,
}

impl Wrappable for TextDecoder {}

#[derive(Snapshot)]
struct SavedDecoder {
    #[snapshot("encoding")]
    encoding: String,
    #[snapshot("is fatal")]
    fatal: bool,
    #[snapshot("ignore BOM")]
    ignore_bom: bool,
    #[snapshot("BOM seen")]
    bom_seen: bool,
}

impl StandsFor<StreamingDecoder> for SavedDecoder {
    fn of(decoder: &StreamingDecoder, writer: &mut Writer<'_>) -> Self {
        if !decoder.is_between_characters() {
            writer.refuse("a TextDecoder that may have got a part of a character");
        }
        Self {
            encoding: decoder.encoding().name().to_owned(),
            fatal: decoder.fatal(),
            ignore_bom: decoder.ignore_bom(),
            bom_seen: decoder.bom_seen(),
        }
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<StreamingDecoder, Refusal> {
        let encoding = encoding_for_label(Utf16String::from_utf8(&self.encoding).as_units());
        let encoding = encoding.ok_or_else(|| Refusal::damaged("there is no such encoding"))?;
        Ok(StreamingDecoder::new(encoding, self.fatal, self.ignore_bom).with_bom_seen(self.bom_seen))
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the bindings call every method of an implementation for its WebIDL result, whether or not it can fail"
)]
impl TextDecoder {
    // https://encoding.spec.whatwg.org/#dom-textdecoder
    pub(crate) fn construct(
        _: &BrandedCallContext<'_>,
        label: Utf16String,
        options: TextDecoderOptions,
    ) -> WebIdlResult<Self> {
        // 1. Let encoding be the result of getting an encoding from label.
        // 2. If encoding is failure or replacement, then throw a RangeError.
        let encoding = encoding_for_label(label.as_units())
            .filter(|&encoding| encoding != encoding_rs::REPLACEMENT)
            .ok_or_else(|| Exception::range_error("Invalid encoding"))?;

        // 3. Set this's encoding to encoding.
        // 4. If options["fatal"] is true, then set this's error mode to "fatal".
        // 5. Set this's ignore BOM to options["ignoreBOM"].
        Ok(Self {
            decoder: RefCell::new(StreamingDecoder::new(encoding, options.fatal, options.ignore_bom)),
        })
    }

    // https://encoding.spec.whatwg.org/#dom-textdecoder-encoding
    pub(crate) fn encoding(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The encoding getter steps are to return this's encoding's name, ASCII lowercased.
        let name = self.decoder.borrow().encoding().name().to_ascii_lowercase();
        Ok(Utf16String::from_ascii(name.as_bytes()))
    }

    // https://encoding.spec.whatwg.org/#dom-textdecoder-fatal
    pub(crate) fn fatal(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The fatal getter steps are to return true if this's error mode is "fatal", otherwise false.
        Ok(self.decoder.borrow().fatal())
    }

    // https://encoding.spec.whatwg.org/#dom-textdecoder-ignorebom
    pub(crate) fn ignore_bom(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The ignoreBOM getter steps are to return this's ignore BOM.
        Ok(self.decoder.borrow().ignore_bom())
    }

    // https://encoding.spec.whatwg.org/#dom-textdecoder-decode
    pub(crate) fn decode(
        &self,
        _: &BrandedCallContext<'_>,
        input: Option<AllowSharedBufferSource>,
        options: TextDecodeOptions,
    ) -> WebIdlResult<UsvString> {
        // 1. If this's do not flush is false, then set this's decoder to a new instance of this's encoding's decoder,
        //    this's I/O queue to the I/O queue of bytes « end-of-queue », and this's BOM seen to false.
        // 2. Set this's do not flush to options["stream"].
        // 3. If input is given, then push a copy of input to this's I/O queue.
        // 4. Let output be the I/O queue of scalar values « end-of-queue ».
        // 5. While true:
        //     1. Let item be the result of reading from this's I/O queue.
        //     2. If item is end-of-queue and this's do not flush is true, then return the result of running
        //        serialize I/O queue with this and output.
        //     3. Let result be the result of processing an item with item, this's decoder, this's I/O queue, output,
        //        and this's error mode.
        //     4. If result is finished, then return the result of running serialize I/O queue with this and output.
        //     5. If result is error:
        //         1. Set this's do not flush to false.
        //         2. Throw a TypeError.
        // NB: The decoder holds the I/O queue and whether the BOM was seen, and is replaced at the end of a call that
        //     does not stream or that throws, where step 1 replaces it in the next call.
        let mut decoder = self.decoder.borrow_mut();
        let input = input.map(BufferSource::from);
        let decoded = match &input {
            // SAFETY: Decoding runs no script and allocates no cell, so nothing detaches, resizes or frees the
            //         buffer of the input while its bytes are read.
            Some(input) => unsafe { input.with_bytes(|bytes| decoder.decode(bytes, options.stream)) },
            None => decoder.decode(&[], options.stream),
        };
        let decoded = decoded.map_err(|DecodingFailed| Exception::type_error("Decoding failed"))?;
        Ok(UsvString::from_utf16_replacing_lone_surrogates(&decoded))
    }
}
