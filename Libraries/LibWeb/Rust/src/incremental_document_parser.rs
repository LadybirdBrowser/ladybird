/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Parsing a document from the body of its response as the body arrives, https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-html
//!
//! This decides the document's encoding, holds the bytes that arrive and converts them to characters for the HTML
//! parser, and decides when the parser runs. The C++ IncrementalDocumentParser cell that owns it lends it the
//! document, the response body and the parser, which it reaches through the functions below.
//!
//! Running the parser can run script, which can deliver more of the body, ask to change the encoding, or abort the
//! parser, all of which call back into this. So every field is a `Cell` or a `RefCell` that is only borrowed for as
//! long as no call into C++ is made, and the functions here take `&self`.

use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::time::Duration;
use std::time::Instant;

use ak::Utf16View;
use encoding_rs::Encoding;
use libtextcodec_rust::StreamingDecoder;
use libweb_html_tokenizer::code_units::CodeUnits;
use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;

use crate::dom::node_core::DocumentLoadingFlag;
use crate::dom::node_ref::NodeRef;
use crate::encoding_declaration_prescan::EncodingDeclarationPrescan;
use crate::encoding_declaration_prescan::EncodingDeclarationScanResult;
use crate::encoding_sniffing::DocumentFacts;
use crate::encoding_sniffing::EncodingConfidence;
use crate::encoding_sniffing::RustFfiEncodingSniffingInput;
use crate::encoding_sniffing::SniffedEncoding;
use crate::encoding_sniffing::sniff_encoding_after_prescan;
use crate::encoding_sniffing::sniff_encoding_before_prescan;
use crate::html::parser::EncodingConfidence as ParserEncodingConfidence;
use crate::html::parser::HtmlParser;

/// The C++ IncrementalDocumentParser that owns a parser.
type Host = *mut c_void;

unsafe extern "C" {
    /// Creates the HTML parser of the document, which the C++ IncrementalDocumentParser keeps alive, and gives its state.
    fn web_html_incremental_document_parser_create_html_parser(host: Host) -> NonNull<c_void>;
    /// Sets `*out_encoding` to the name of the document's encoding, if it has one, or else to nothing.
    fn web_html_incremental_document_parser_document_encoding(host: Host, out_encoding: &mut ak::Span<'static, u8>);
    fn web_html_incremental_document_parser_document_facts(
        host: Host,
        out_facts: &mut core::mem::MaybeUninit<RustFfiEncodingSniffingInput<'static>>,
    );
    fn web_html_incremental_document_parser_set_document_encoding(
        host: Host,
        encoding_name: *const u8,
        encoding_name_len: usize,
    );
    fn web_html_incremental_document_parser_start_incremental_read(host: Host);
    fn web_html_incremental_document_parser_set_document_source(host: Host, source: RustFfiHtmlUtf16View);
    fn web_html_incremental_document_parser_queue_task_to_feed_parser(host: Host);
    fn web_html_incremental_document_parser_register_deferred_start(host: Host);
    fn web_html_incremental_document_parser_did_exhaust_body(host: Host);
    fn web_html_incremental_document_parser_process_link_headers(host: Host);
}

// NB: A document that arrives faster than we can parse it would otherwise keep the event loop for as long as that
//     takes. The first slices are short, so that the first rendering update has little to lay out. After those,
//     longer slices spare us laying out a document over and over while it is still growing.
const MAXIMUM_BYTES_TO_PROCESS_AT_ONCE: usize = 16 * 1024;
const FIRST_SLICES_TIME_BUDGET: Duration = Duration::from_millis(10);
const LATER_SLICES_TIME_BUDGET: Duration = Duration::from_millis(500);
const NUMBER_OF_FIRST_SLICES: u32 = 6;

pub struct IncrementalDocumentParser {
    host: Host,
    /// The state of the HTML parser of the document, once there is one, which the host keeps alive.
    parser: Cell<Option<NonNull<HtmlParser>>>,

    decoder: RefCell<Option<StreamingDecoder>>,

    /// Everything received while a declaration could still change the encoding, and how much of it the decoder has
    /// converted. The bytes past that point are the ones held back from a tokenizer that has not caught up.
    input_bytes: RefCell<Vec<u8>>,
    decoded_byte_count: Cell<usize>,
    /// The characters the decoder has converted, which become the document's source.
    source: RefCell<CodeUnits>,

    body_is_exhausted: Cell<bool>,
    has_queued_task_to_feed_parser: Cell<bool>,
    times_yielded_to_event_loop: Cell<u32>,
    processed_implied_eof: Cell<bool>,
    processed_link_headers: Cell<bool>,

    /// Finds an encoding declaration in input_bytes, as far as prescanned_byte_count, before the parser starts.
    prescan: RefCell<Option<EncodingDeclarationPrescan>>,
    prescanned_byte_count: Cell<usize>,
    sniff_bytes: RefCell<Vec<u8>>,
}

fn is_utf16(encoding: &'static Encoding) -> bool {
    encoding == encoding_rs::UTF_16BE || encoding == encoding_rs::UTF_16LE
}

fn encoding_independent_prefix_length(bytes: &[u8]) -> usize {
    // Non-ASCII bytes may have different Unicode interpretations in different encodings. ESC is also
    // encoding-sensitive because it can change the state of an ISO-2022-JP decoder, affecting how
    // subsequent ASCII-range bytes are interpreted.
    bytes
        .iter()
        .position(|&byte| !byte.is_ascii() || byte == 0x1B)
        .unwrap_or(bytes.len())
}

impl IncrementalDocumentParser {
    fn new(host: Host) -> Self {
        Self {
            host,
            parser: Cell::new(None),
            decoder: RefCell::new(None),
            input_bytes: RefCell::new(Vec::new()),
            decoded_byte_count: Cell::new(0),
            source: RefCell::new(CodeUnits::new()),
            body_is_exhausted: Cell::new(false),
            has_queued_task_to_feed_parser: Cell::new(false),
            times_yielded_to_event_loop: Cell::new(0),
            processed_implied_eof: Cell::new(false),
            processed_link_headers: Cell::new(false),
            prescan: RefCell::new(None),
            prescanned_byte_count: Cell::new(0),
            sniff_bytes: RefCell::new(Vec::new()),
        }
    }

    /// The HTML parser of the document, once there is one.
    fn parser(&self) -> Option<&HtmlParser> {
        // SAFETY: The host keeps the parser alive for as long as it keeps this.
        self.parser.get().map(|parser| unsafe { parser.as_ref() })
    }

    /// The HTML parser of the document, which the caller knows there is.
    fn html_parser(&self) -> &HtmlParser {
        self.parser().expect("the HTML parser is created first")
    }

    fn should_continue(&self) -> bool {
        self.parser().is_some_and(|parser| !parser.is_aborted())
    }

    fn encoding_is_tentative(&self) -> bool {
        self.html_parser().encoding_confidence() == ParserEncodingConfidence::Tentative
    }

    fn ready_to_run_scripts(&self) -> bool {
        // SAFETY: The parser keeps its document alive.
        let document = unsafe { NodeRef::from_cell_unchecked(NonNull::from(self.html_parser().document())) };
        document
            .document_core()
            .has_loading_flag(DocumentLoadingFlag::ReadyToRunScripts)
    }

    fn register_deferred_start(&self) {
        unsafe { web_html_incremental_document_parser_register_deferred_start(self.host) }
    }

    fn undecoded_input_length(&self) -> usize {
        self.input_bytes.borrow().len() - self.decoded_byte_count.get()
    }

    fn document_facts(&self) -> RustFfiEncodingSniffingInput<'static> {
        let mut facts = core::mem::MaybeUninit::uninit();
        unsafe {
            web_html_incremental_document_parser_document_facts(self.host, &mut facts);
            facts.assume_init()
        }
    }

    /// Runs once the bytes for sniffing the encoding are available, or the body has ended before there are as many.
    fn initialize_parser(&self, sniff_bytes: &[u8]) {
        // The parser exists while the prescan runs, so that aborting the document aborts it. Its encoding confidence
        // is set along with its encoding.
        let parser = unsafe { web_html_incremental_document_parser_create_html_parser(self.host) };
        self.parser.set(Some(parser.cast()));
        // NB: The parser keeps this alive through its host, see HtmlParser::set_owner().
        self.html_parser().set_owner(self);

        // https://html.spec.whatwg.org/multipage/parsing.html#parsing-with-a-known-character-encoding
        // https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
        let transport_layer_charset = self.document_facts().transport_layer_charset;
        let mut document_encoding = ak::Span::default();
        unsafe { web_html_incremental_document_parser_document_encoding(self.host, &mut document_encoding) };
        if !document_encoding.as_slice().is_empty() {
            let encoding =
                Encoding::for_label(document_encoding.as_slice()).expect("a document's encoding is an encoding");
            self.set_encoding(SniffedEncoding {
                encoding: encoding.name(),
                confidence: EncodingConfidence::Certain,
            });
        } else if let Some(result) = sniff_encoding_before_prescan(
            sniff_bytes,
            Some(transport_layer_charset.as_slice()).filter(|charset| !charset.is_empty()),
        ) {
            self.set_encoding(result);
        } else {
            // The prescan can need bytes past the ones for sniffing, as far as the end of the head, so it reads them
            // as they arrive, and the parser gets them once it's done.
            *self.sniff_bytes.borrow_mut() = sniff_bytes.to_vec();
            *self.prescan.borrow_mut() = Some(EncodingDeclarationPrescan::new(self.document_facts().scripting_enabled));
        }

        unsafe { web_html_incremental_document_parser_start_incremental_read(self.host) };
    }

    fn continue_prescan(&self, input_complete: bool) {
        let result = {
            let input_bytes = self.input_bytes.borrow();
            let mut prescan = self.prescan.borrow_mut();
            let Some(prescan) = prescan.as_mut() else {
                return;
            };
            let new_bytes = &input_bytes[self.prescanned_byte_count.get()..];
            self.prescanned_byte_count.set(input_bytes.len());
            prescan.scan(new_bytes, input_complete)
        };

        let encoding = match result {
            EncodingDeclarationScanResult::NeedMoreInput => return,
            EncodingDeclarationScanResult::Found(encoding) => SniffedEncoding {
                encoding,
                confidence: EncodingConfidence::Tentative,
            },
            EncodingDeclarationScanResult::NotFound => {
                let facts = self.document_facts();
                let non_empty = |span: ak::Span<'static, u8>| Some(span.as_slice()).filter(|bytes| !bytes.is_empty());
                let document = DocumentFacts {
                    same_origin_container_document_encoding: non_empty(facts.same_origin_container_document_encoding),
                    domain: non_empty(facts.domain),
                    is_file_url: facts.is_file_url,
                };
                sniff_encoding_after_prescan(&self.sniff_bytes.borrow(), &document)
            }
        };
        *self.prescan.borrow_mut() = None;
        *self.sniff_bytes.borrow_mut() = Vec::new();
        self.set_encoding(encoding);
    }

    fn set_encoding(&self, sniffed: SniffedEncoding) {
        let encoding = Encoding::for_label(sniffed.encoding.as_bytes()).expect("the sniffed encoding is an encoding");
        *self.decoder.borrow_mut() = Some(StreamingDecoder::new(encoding, false, false));

        // https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
        // The document's character encoding must immediately be set to the value returned from this algorithm, at the
        // same time as the user agent uses the returned value to select the decoder to use for the input byte stream.
        let name = encoding.name();
        unsafe { web_html_incremental_document_parser_set_document_encoding(self.host, name.as_ptr(), name.len()) };
        self.html_parser().set_encoding_confidence(match sniffed.confidence {
            EncodingConfidence::Certain => ParserEncodingConfidence::Certain,
            EncodingConfidence::Tentative => ParserEncodingConfidence::Tentative,
        });
    }

    // pump() runs the tokenizer to the end of its input, so the only reasons decoded characters can be left unconsumed
    // are the parser waiting for scripts to be allowed to run and the parser being paused on a parser-blocking script.
    fn tokenizer_will_consume_input_immediately(&self) -> bool {
        self.ready_to_run_scripts() && !self.html_parser().is_paused()
    }

    fn append_decoded(&self, decoded: Utf16View<'_>) {
        self.source.borrow_mut().push_slice(decoded);
        // NB: Appending runs no script.
        self.html_parser().append_to_input_stream(decoded);
    }

    /// Converts decoded UTF-16 to the one-byte form when every code unit fits, as the tokenizer then keeps it.
    fn append_decoded_utf16(&self, decoded: &[u16]) {
        if decoded.is_empty() {
            return;
        }
        let mut code_units = CodeUnits::new();
        code_units.push_slice(Utf16View::Utf16(decoded));
        self.append_decoded(code_units.as_slice());
    }

    fn process_body_chunk(&self, bytes: &[u8]) {
        if !self.should_continue() {
            self.discard_input_bytes();
            return;
        }

        // https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-html
        // Each task that the networking task source places on the task queue while fetching runs must fill the
        // parser's input byte stream with the fetched bytes and cause the HTML parser to perform the appropriate
        // processing of the input stream.
        self.input_bytes.borrow_mut().extend_from_slice(bytes);

        self.continue_prescan(false);
        if !self.has_queued_task_to_feed_parser.get() {
            self.feed_parser();
        }
        self.process_link_headers_after_first_task();
    }

    fn process_link_headers_after_first_task(&self) {
        if self.processed_link_headers.replace(true) {
            return;
        }

        // https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-html
        // The first task that the networking task source places on the task queue while fetching runs must process
        // link headers given document, navigationParams's response, and "media", after the task has been processed by
        // the HTML parser.
        unsafe { web_html_incremental_document_parser_process_link_headers(self.host) };
    }

    fn queue_task_to_feed_parser(&self) {
        // NB: A parser that was blocked may ask for more input while this task is queued, and that task goes on from
        //     there.
        if self.has_queued_task_to_feed_parser.get() {
            return;
        }
        self.times_yielded_to_event_loop
            .set(self.times_yielded_to_event_loop.get() + 1);
        self.has_queued_task_to_feed_parser.set(true);
        unsafe { web_html_incremental_document_parser_queue_task_to_feed_parser(self.host) };
    }

    /// The C++ IncrementalDocumentParser that owns this.
    pub(crate) fn host(&self) -> Host {
        self.host
    }

    /// Hands the parser the bytes withheld while its tokenizer could not consume them, for when it can again.
    pub(crate) fn feed_parser(&self) {
        // The parser gets no bytes until the prescan has found their encoding.
        if self.prescan.borrow().is_some() {
            return;
        }

        let time_budget = if self.times_yielded_to_event_loop.get() < NUMBER_OF_FIRST_SLICES {
            FIRST_SLICES_TIME_BUDGET
        } else {
            LATER_SLICES_TIME_BUDGET
        };
        let deadline = Instant::now() + time_budget;

        while self.undecoded_input_length() > 0 {
            if !self.should_continue() {
                self.discard_input_bytes();
                return;
            }

            let mut length_to_decode = self.undecoded_input_length();

            if self.encoding_is_tentative() {
                let current_encoding = self
                    .decoder
                    .borrow()
                    .as_ref()
                    .expect("the parser is fed once there is a decoder")
                    .encoding();

                // Every byte of a UTF-16 stream is encoding-sensitive, and step 1 of the change-the-encoding algorithm
                // refuses to move away from UTF-16BE/LE anyway, so there is no declaration left to hold bytes for.
                if !is_utf16(current_encoding) {
                    // Only the bytes this round can decode need checking, so a large body isn't checked again from the
                    // start of what's left each round.
                    let prefix_length = {
                        let input_bytes = self.input_bytes.borrow();
                        let undecoded_bytes = &input_bytes[self.decoded_byte_count.get()..];
                        encoding_independent_prefix_length(
                            &undecoded_bytes[..undecoded_bytes.len().min(MAXIMUM_BYTES_TO_PROCESS_AT_ONCE)],
                        )
                    };

                    // Step 5 of the change-the-encoding algorithm only swaps the decoder for bytes that read the same
                    // in both encodings, so converting an encoding-sensitive byte commits any declaration behind it to
                    // the step 6 restart we do not implement. Holding them until the tokenizer catches up rules one
                    // out.
                    if prefix_length == 0 && !self.tokenizer_will_consume_input_immediately() {
                        // Nothing is decoded this round, so pump() cannot arm the wake-up that brings us back. A
                        // parser paused on a script has the resume hook; one that cannot run scripts yet needs this.
                        if !self.ready_to_run_scripts() {
                            self.register_deferred_start();
                        }
                        return;
                    }

                    if prefix_length > 0 {
                        length_to_decode = prefix_length;
                    }
                }
            }

            self.decode_and_process(length_to_decode.min(MAXIMUM_BYTES_TO_PROCESS_AT_ONCE));

            if self.undecoded_input_length() > 0 && Instant::now() >= deadline {
                self.queue_task_to_feed_parser();
                return;
            }
        }

        if !self.should_continue() || !self.encoding_is_tentative() {
            self.release_encoding_change_buffers();
        }

        if self.body_is_exhausted.get() {
            self.finish_body();
        }
    }

    fn process_end_of_body(&self) {
        // The body's stream lives in the realm of the document that started this navigation, and this parser stays
        // attached to the new document until its load event. So, drop the body as soon as it's exhausted, rather than
        // keeping the previous document alive until the new one has finished loading. Other browsers do this too.
        self.body_is_exhausted.set(true);
        unsafe { web_html_incremental_document_parser_did_exhaust_body(self.host) };
        if let Some(parser) = self.parser() {
            parser.did_exhaust_streaming_body();
        }

        if !self.should_continue() {
            self.discard_input_bytes();
            return;
        }

        self.continue_prescan(true);

        // Bytes held back for a still-possible encoding declaration are fed first; the implied EOF character waits for
        // them in finish_body().
        if !self.has_queued_task_to_feed_parser.get() {
            self.feed_parser();
        }
        self.process_link_headers_after_first_task();
    }

    fn finish_body(&self) {
        if self.processed_implied_eof.get() || !self.should_continue() {
            return;
        }

        assert!(self.body_is_exhausted.get());
        assert_eq!(self.undecoded_input_length(), 0);

        let decoded = self
            .decoder
            .borrow_mut()
            .as_mut()
            .expect("the parser is fed once there is a decoder")
            .decode(&[], false)
            .unwrap_or_default();
        self.append_decoded_utf16(&decoded);

        // https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-html
        // When no more bytes are available, have the parser process the implied EOF character.
        unsafe {
            web_html_incremental_document_parser_set_document_source(self.host, self.source.borrow().as_slice().into());
        }
        self.processed_implied_eof.set(true);
        self.html_parser().close_input_stream();
        self.pump();

        if !self.should_continue() {
            self.release_encoding_change_buffers();
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#change-the-encoding
    // NB: Step 5, for the parser to change to the new encoding on the fly if it can.
    fn change_encoding(&self, new_encoding: &'static Encoding) -> bool {
        // If all bytes converted so far have the same interpretation in the new encoding, retain the replacement
        // streaming decoder after feeding it those bytes. Feeding the prefix both performs the required comparison and
        // restores any decoder state needed to continue at the current byte position.
        let processed_implied_eof = self.processed_implied_eof.get();
        let mut decoder = StreamingDecoder::new(new_encoding, false, false);
        let redecoded_source = {
            let input_bytes = self.input_bytes.borrow();
            decoder.decode(&input_bytes[..self.decoded_byte_count.get()], !processed_implied_eof)
        };

        let additionally_decoded_source = match redecoded_source {
            Ok(redecoded_source) => {
                let source = self.source.borrow();
                let current_source = source.as_slice();
                let current_length = current_source.len();
                let matches = redecoded_source.len() >= current_length
                    && (!processed_implied_eof || redecoded_source.len() == current_length)
                    && Utf16View::Utf16(&redecoded_source[..current_length]) == current_source;
                matches.then(|| redecoded_source[current_length..].to_vec())
            }
            Err(_) => None,
        };

        let Some(additionally_decoded_source) = additionally_decoded_source else {
            // FIXME: A mismatch requires restarting the navigation with the new encoding, as described by step 6 of
            //        the change-the-encoding algorithm.
            self.release_encoding_change_buffers();
            return false;
        };

        if !additionally_decoded_source.is_empty() {
            assert!(!processed_implied_eof);
            self.append_decoded_utf16(&additionally_decoded_source);
        }

        *self.decoder.borrow_mut() = Some(decoder);
        self.release_encoding_change_buffers();
        true
    }

    fn decode_and_process(&self, length: usize) {
        let decoded = {
            let input_bytes = self.input_bytes.borrow();
            let start = self.decoded_byte_count.get();
            assert!(length <= input_bytes.len() - start);
            self.decoder
                .borrow_mut()
                .as_mut()
                .expect("the parser is fed once there is a decoder")
                .decode(&input_bytes[start..start + length], true)
                .unwrap_or_default()
        };

        // Count the bytes as converted before running the parser: a script it runs can deliver another body chunk, and
        // feed_parser() would otherwise convert these a second time.
        self.decoded_byte_count.set(self.decoded_byte_count.get() + length);

        self.append_decoded_utf16(&decoded);
        self.pump();
    }

    /// Changes the encoding of the input on the fly to the encoding named `new_encoding` for the HTML parser, if it
    /// can, and the document's encoding along with it, and returns whether it did.
    pub(crate) fn change_the_encoding_on_the_fly(&self, new_encoding: &str) -> bool {
        let Some(encoding) = Encoding::for_label(new_encoding.as_bytes()) else {
            return false;
        };
        if !self.change_encoding(encoding) {
            return false;
        }
        unsafe {
            web_html_incremental_document_parser_set_document_encoding(
                self.host,
                new_encoding.as_ptr(),
                new_encoding.len(),
            );
        }
        true
    }

    /// Lets go of the bytes and the decoded source kept for changing the encoding, for when the HTML parser has
    /// finished.
    pub(crate) fn parsing_complete(&self) {
        self.release_encoding_change_buffers();
        *self.source.borrow_mut() = CodeUnits::new();
    }

    fn release_encoding_change_buffers(&self) {
        // Only bytes the decoder has yet to convert are still needed; the rest were kept solely to compare decoders.
        let decoded_byte_count = self.decoded_byte_count.replace(0);
        let mut input_bytes = self.input_bytes.borrow_mut();
        input_bytes.drain(..decoded_byte_count);
        input_bytes.shrink_to_fit();
    }

    fn discard_input_bytes(&self) {
        *self.input_bytes.borrow_mut() = Vec::new();
        self.decoded_byte_count.set(0);
    }

    fn process_body_error(&self, sniff_bytes: &[u8]) {
        // An errored stream drops the bytes nobody has read, so a parser that got none has only the resource header.
        if self.should_continue() && self.input_bytes.borrow().is_empty() && self.source.borrow().is_empty() {
            *self.input_bytes.borrow_mut() = sniff_bytes.to_vec();
        }

        ak::dbgln!("FIXME: Load html page with an error if incremental read of body failed.");
        self.process_end_of_body();
    }

    fn pump(&self) {
        if !self.should_continue() {
            return;
        }

        if !self.ready_to_run_scripts() {
            self.register_deferred_start();
            return;
        }

        // NB: Running the parser runs script, which can call back into this, so no borrow of the state is live across
        //     it.
        let parser = self.html_parser();
        if parser.is_stopped() {
            return;
        }

        if parser.is_input_stream_closed() {
            parser.run_until_completion(false);
            return;
        }

        if parser.is_paused() {
            return;
        }

        parser.run(false);
    }
}

/// Creates the parser of the C++ IncrementalDocumentParser `host`, which must outlive it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_create(host: Host) -> *mut IncrementalDocumentParser {
    Box::into_raw(Box::new(IncrementalDocumentParser::new(host)))
}

/// # Safety
/// `parser` must be a pointer from `rust_html_incremental_document_parser_create`, and must not be used after this
/// call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_incremental_document_parser_destroy(parser: *mut IncrementalDocumentParser) {
    drop(unsafe { Box::from_raw(parser) });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_process_sniff_bytes(
    parser: &IncrementalDocumentParser,
    sniff_bytes: ak::Span<'_, u8>,
) {
    parser.initialize_parser(sniff_bytes.as_slice());
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_process_body_chunk(
    parser: &IncrementalDocumentParser,
    bytes: ak::Span<'_, u8>,
) {
    parser.process_body_chunk(bytes.as_slice());
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_process_end_of_body(parser: &IncrementalDocumentParser) {
    parser.process_end_of_body();
}

/// Handles an error in reading the body. `sniff_bytes` are the bytes of the body that were available for sniffing.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_process_body_error(
    parser: &IncrementalDocumentParser,
    sniff_bytes: ak::Span<'_, u8>,
) {
    parser.process_body_error(sniff_bytes.as_slice());
}

/// Runs the task that rust_html_incremental_document_parser_queue_task_to_feed_parser() queued.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_run_task_to_feed_parser(parser: &IncrementalDocumentParser) {
    parser.has_queued_task_to_feed_parser.set(false);
    parser.feed_parser();
}

/// Runs the deferred start that web_html_incremental_document_parser_register_deferred_start() registered, once
/// scripts may run for the document.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_run_deferred_start(parser: &IncrementalDocumentParser) {
    parser.pump();

    // The tokenizer can consume input again, so hand over any bytes withheld while it could not.
    parser.feed_parser();
}
