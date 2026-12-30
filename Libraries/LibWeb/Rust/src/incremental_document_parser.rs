/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Parsing a document from the body of its response as the body arrives, https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-html
//!
//! This decides the document's encoding, holds the bytes that arrive and converts them to characters for the HTML
//! parser, and decides when the parser runs. It's a cell that Rust lays out and allocates, and that C++ names
//! HTML::IncrementalDocumentParser.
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
use libgc_api::Trace;
use libgc_api::Visitor;
use libgc_api::capi::CellTypeInfo;
use libgc_api::cell::RustCell;
use libgc_api::cell::type_info_of;
use libtextcodec_rust::StreamingDecoder;
use libweb_html_tokenizer::code_units::CodeUnits;

use crate::dom::bindings;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_core::DocumentLoadingFlag;
use crate::dom::node_ref::NodeRef;
use crate::encoding_declaration_prescan::EncodingDeclarationPrescan;
use crate::encoding_declaration_prescan::EncodingDeclarationScanResult;
use crate::encoding_sniffing::EncodingConfidence;
use crate::encoding_sniffing::SniffedEncoding;
use crate::encoding_sniffing::sniff_encoding_after_prescan;
use crate::encoding_sniffing::sniff_encoding_before_prescan;
use crate::encoding_sniffing::with_document_facts;
use crate::html::parser::EncodingConfidence as ParserEncodingConfidence;
use crate::html::parser::HtmlParser;
use crate::html::parser::create_parser_with_open_input_stream;
use crate::html::parser::set_document_encoding;
use crate::html::parser::set_document_source;
use crate::main_thread_cell::CellHeader;
use crate::main_thread_cell::MainThreadAllocator;
use crate::stage::MainThread;
use crate::stage::OnMainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A C++ Fetch::Infrastructure::ResponseView.
type Response = NonNull<c_void>;

#[expect(improper_ctypes, reason = "C++ holds the parser opaque, by pointer")]
unsafe extern "C" {
    /// Runs rust_html_incremental_document_parser_process_sniff_bytes() once the body's bytes for sniffing are there,
    /// which can be before this returns.
    fn web_html_incremental_document_parser_wait_for_sniff_bytes(
        parser: &IncrementalDocumentParser,
        document: &NodeCell,
        response: Response,
    );
    fn web_html_incremental_document_parser_start_incremental_read(
        parser: &IncrementalDocumentParser,
        document: &NodeCell,
        response: Response,
    );
    fn web_html_incremental_document_parser_queue_task_to_feed_parser(
        parser: &IncrementalDocumentParser,
        document: &NodeCell,
    );
    fn web_html_incremental_document_parser_register_deferred_start(
        parser: &IncrementalDocumentParser,
        document: &NodeCell,
    );
    /// The bytes of the body that are available for sniffing, which live as long as the response.
    fn web_html_incremental_document_parser_sniff_bytes(response: Response, out_bytes: &mut ak::Span<'_, u8>);
    fn web_html_incremental_document_parser_process_link_headers(document: &NodeCell, response: Response);
}

// NB: A document that arrives faster than we can parse it would otherwise keep the event loop for as long as that
//     takes. The first slices are short, so that the first rendering update has little to lay out. After those,
//     longer slices spare us laying out a document over and over while it is still growing.
const MAXIMUM_BYTES_TO_PROCESS_AT_ONCE: usize = 16 * 1024;
const FIRST_SLICES_TIME_BUDGET: Duration = Duration::from_millis(10);
const LATER_SLICES_TIME_BUDGET: Duration = Duration::from_millis(500);
const NUMBER_OF_FIRST_SLICES: u32 = 6;

/// NB: C++ sees it as an HTML::IncrementalDocumentParser.
#[repr(C)]
pub struct IncrementalDocumentParser {
    cell_header: CellHeader,

    document: NodeRef,
    /// The container document of the navigable that the document is loaded into.
    container_document: Option<NodeRef>,
    transport_layer_charset: Option<String>,
    /// The response whose body is parsed, until the body ends.
    response: Cell<Option<Response>>,
    /// The HTML parser of the document, once there is one.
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

    /// Finds an encoding declaration in input_bytes, as far as prescanned_byte_count.
    prescan: RefCell<Option<EncodingDeclarationPrescan>>,
    prescanned_byte_count: Cell<usize>,
    sniff_bytes: RefCell<Vec<u8>>,
}

static TYPE_INFO: CellTypeInfo = type_info_of::<IncrementalDocumentParser>(None);

// SAFETY: The type info is that of incremental document parsers.
static ALLOCATOR: MainThreadAllocator<IncrementalDocumentParser> = unsafe { MainThreadAllocator::new(&TYPE_INFO) };

// SAFETY: Visits every cell that the parser keeps alive.
unsafe impl Trace for IncrementalDocumentParser {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit_slot(&self.document);
        if let Some(container_document) = &self.container_document {
            visitor.visit_slot(container_document);
        }
        // SAFETY: The response and the parser are live cells, which this keeps alive.
        unsafe {
            if let Some(response) = self.response.get() {
                visitor.visit_foreign_cell(response);
            }
            if let Some(parser) = self.parser.get() {
                visitor.visit_foreign_cell(parser.cast());
            }
        }
    }
}

// SAFETY: The parser is #[repr(C)], and starts with the header of its cell.
unsafe impl RustCell for IncrementalDocumentParser {
    const NAME: &'static str = "IncrementalDocumentParser";
}

fn is_utf16(encoding: &'static Encoding) -> bool {
    encoding == encoding_rs::UTF_16BE || encoding == encoding_rs::UTF_16LE
}

fn encoding_independent_prefix_length(bytes: &[u8]) -> usize {
    // https://encoding.spec.whatwg.org/#iso-2022-jp-decoder
    // NB: In the ASCII state, ISO-2022-JP treats SO and SI as errors. ESC can also change the
    //     interpretation of subsequent bytes. Keep all three with the undecoded non-ASCII input.
    bytes
        .iter()
        .position(|&byte| !byte.is_ascii() || matches!(byte, 0x0E | 0x0F | 0x1B))
        .unwrap_or(bytes.len())
}

impl IncrementalDocumentParser {
    fn create(
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        response: Response,
        container_document: Option<NodeRef>,
        transport_layer_charset: Option<&str>,
    ) -> NonNull<Self> {
        let parser = Self {
            cell_header: CellHeader::new(),
            document,
            container_document,
            transport_layer_charset: transport_layer_charset.map(String::from),
            response: Cell::new(Some(response)),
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
        };
        ALLOCATOR.allocate(main_thread, document, parser)
    }

    fn start(&self) {
        // https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-html
        // The user agent may wait for more bytes of the resource to be available while determining the
        // encoding. Body::wait_for_sniff_bytes waits until its sniff-byte threshold is available, or
        // until the stream closes.
        //
        // FIXME: The spec allows starting the parse after 500 ms or 1024 bytes, whichever comes first.
        // We only honor the byte threshold.
        // SAFETY: The document and the response are live.
        unsafe {
            web_html_incremental_document_parser_wait_for_sniff_bytes(self, self.document.cell(), self.response());
        }
    }

    /// The response, which the caller knows hasn't ended.
    fn response(&self) -> Response {
        self.response.get().expect("the body of the response has not ended")
    }

    /// The HTML parser of the document, once there is one.
    fn parser(&self) -> Option<&HtmlParser> {
        // SAFETY: This keeps the parser alive.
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

    fn can_change_encoding(&self) -> bool {
        // NB: document.write() can affect the tokens seen by the tree builder, but the
        //     prescan still sees only response bytes.
        if self.prescan.borrow().is_some() {
            self.encoding_is_tentative()
        } else {
            self.html_parser().can_change_encoding_from_meta()
        }
    }

    fn ready_to_run_scripts(&self) -> bool {
        self.document
            .document_core()
            .has_loading_flag(DocumentLoadingFlag::ReadyToRunScripts)
    }

    fn register_deferred_start(&self) {
        // SAFETY: The document is live.
        unsafe { web_html_incremental_document_parser_register_deferred_start(self, self.document.cell()) }
    }

    fn undecoded_input_length(&self) -> usize {
        self.input_bytes.borrow().len() - self.decoded_byte_count.get()
    }

    /// Runs once the bytes for sniffing the encoding are available, or the body has ended before there are as many.
    fn initialize_parser(&self, main_thread: &mut MainThread<'_>, sniff_bytes: &[u8]) {
        // The parser exists while the prescan runs, so that aborting the document aborts it. Its encoding confidence
        // is set along with its encoding.
        let parser =
            create_parser_with_open_input_stream(main_thread, self.document, ParserEncodingConfidence::Tentative);
        self.parser.set(Some(parser));
        self.html_parser().set_allow_declarative_shadow_roots(true);
        self.html_parser().set_owner(self);

        // https://html.spec.whatwg.org/multipage/parsing.html#parsing-with-a-known-character-encoding
        // https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
        if let Some(encoding) = self.document.document_object().encoding() {
            self.set_encoding(SniffedEncoding {
                encoding,
                confidence: EncodingConfidence::Certain,
            });
        } else if let Some(result) =
            sniff_encoding_before_prescan(sniff_bytes, self.transport_layer_charset.as_deref().map(str::as_bytes))
        {
            self.set_encoding(result);
        } else {
            // NB: The prescan may need more bytes than were available for sniffing. The parser can
            //     consume encoding-independent body text while the prescan waits for the next tag.
            *self.sniff_bytes.borrow_mut() = sniff_bytes.to_vec();
            let scripting_enabled = !hooks::scripting_is_disabled(main_thread, self.document);
            *self.prescan.borrow_mut() = Some(EncodingDeclarationPrescan::new(scripting_enabled));
        }

        // SAFETY: The document and the response are live.
        unsafe {
            web_html_incremental_document_parser_start_incremental_read(self, self.document.cell(), self.response());
        }
    }

    fn continue_prescan(&self, input_complete: bool) {
        let result = {
            let input_bytes = self.input_bytes.borrow();
            let mut prescan = self.prescan.borrow_mut();
            let Some(prescan) = prescan.as_mut() else {
                return;
            };
            if !self.encoding_is_tentative() {
                return;
            }
            let new_bytes = &input_bytes[self.prescanned_byte_count.get()..];
            self.prescanned_byte_count.set(input_bytes.len());
            let result = prescan.scan(new_bytes, input_complete);
            if result == EncodingDeclarationScanResult::NeedMoreInput
                && (self.decoder.borrow().is_some() || !prescan.can_start_parsing())
            {
                return;
            }
            result
        };

        let encoding = match result {
            EncodingDeclarationScanResult::Found(encoding) => SniffedEncoding {
                encoding,
                confidence: EncodingConfidence::Tentative,
            },
            EncodingDeclarationScanResult::NeedMoreInput | EncodingDeclarationScanResult::NotFound => {
                let mut encoding = with_document_facts(self.document, self.container_document, |facts| {
                    sniff_encoding_after_prescan(&self.sniff_bytes.borrow(), facts)
                });
                // NB: The fallback encoding is provisional while the prescan can still find a declaration.
                if result == EncodingDeclarationScanResult::NeedMoreInput {
                    encoding.confidence = EncodingConfidence::Tentative;
                }
                encoding
            }
        };
        if result != EncodingDeclarationScanResult::NeedMoreInput {
            self.finish_prescan();
        }
        self.set_encoding(encoding);
    }

    fn finish_prescan(&self) {
        *self.prescan.borrow_mut() = None;
        *self.sniff_bytes.borrow_mut() = Vec::new();
    }

    fn set_encoding(&self, sniffed: SniffedEncoding) {
        let encoding = Encoding::for_label(sniffed.encoding.as_bytes()).expect("the sniffed encoding is an encoding");
        // NB: The prescan may finish after we decoded an ASCII prefix. A U+FEFF at the start of
        //     the next chunk is part of the text even if we need to switch decoders.
        if self
            .decoder
            .borrow()
            .as_ref()
            .is_none_or(|decoder| decoder.encoding() != encoding)
        {
            let ignore_bom = self.decoded_byte_count.get() != 0;
            *self.decoder.borrow_mut() = Some(StreamingDecoder::new(encoding, false, ignore_bom));
        }

        // https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
        // The document's character encoding must immediately be set to the value returned from this algorithm, at the
        // same time as the user agent uses the returned value to select the decoder to use for the input byte stream.
        set_document_encoding(self.document, encoding.name());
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
        // SAFETY: The document and the response are live.
        unsafe { web_html_incremental_document_parser_process_link_headers(self.document.cell(), self.response()) };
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
        // SAFETY: The document is live.
        unsafe { web_html_incremental_document_parser_queue_task_to_feed_parser(self, self.document.cell()) };
    }

    /// Hands the parser the bytes withheld while its tokenizer could not consume them, for when it can again.
    pub(crate) fn feed_parser(&self) {
        if self.decoder.borrow().is_none() {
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

            if self.can_change_encoding() {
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

                    // NB: Keep encoding-sensitive bytes for the prescan, even if the tokenizer has
                    //     caught up. A declaration in a later chunk can still select a different decoder.
                    if prefix_length == 0 && self.prescan.borrow().is_some() {
                        return;
                    }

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

        if !self.should_continue() || !self.can_change_encoding() {
            self.release_encoding_change_buffers();
        }

        if self.body_is_exhausted.get() {
            self.finish_body();
        }
    }

    fn process_end_of_body(&self) {
        self.body_is_exhausted.set(true);
        self.feed_parser_the_end_of_the_body();

        // The body's stream lives in the realm of the document that started this navigation, and this parser stays
        // attached to the new document until its load event. So, drop the body as soon as it's exhausted, rather than
        // keeping the previous document alive until the new one has finished loading. Other browsers do this too.
        self.response.set(None);
    }

    fn feed_parser_the_end_of_the_body(&self) {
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
        set_document_source(self.document, &self.source.borrow().as_slice().into());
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
        {
            let input_bytes = self.input_bytes.borrow();
            let start = self.decoded_byte_count.get();
            assert!(length <= input_bytes.len() - start);
            let bytes = &input_bytes[start..start + length];
            let mut decoder = self.decoder.borrow_mut();
            let decoder = decoder.as_mut().expect("the parser is fed once there is a decoder");
            // OPTIMIZATION: The tokenizer and document source can both take Latin-1. Avoid widening a chunk of
            //               ASCII in a UTF-8 document to UTF-16 just to narrow it again.
            if let Some(decoded) = decoder.try_decode_chunk_as_ascii(bytes) {
                self.append_decoded(Utf16View::Latin1(decoded));
            } else {
                let decoded = decoder.decode(bytes, true).unwrap_or_default();
                self.append_decoded_utf16(&decoded);
            }

            // Count the bytes as converted before running the parser: a script it runs can deliver another body chunk,
            // and feed_parser() would otherwise convert these a second time.
            self.decoded_byte_count.set(start + length);
        }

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
        set_document_encoding(self.document, new_encoding);
        true
    }

    /// Lets go of the bytes and the decoded source kept for changing the encoding, for when the HTML parser has
    /// finished.
    pub(crate) fn parsing_complete(&self) {
        self.release_encoding_change_buffers();
        *self.source.borrow_mut() = CodeUnits::new();
    }

    fn release_encoding_change_buffers(&self) {
        self.finish_prescan();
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

    fn process_body_error(&self) {
        // An errored stream drops the bytes nobody has read, so a parser that got none has only the resource header.
        if self.should_continue()
            && self.input_bytes.borrow().is_empty()
            && self.source.borrow().is_empty()
            && let Some(response) = self.response.get()
        {
            let mut sniff_bytes = ak::Span::default();
            // SAFETY: The response is live.
            unsafe { web_html_incremental_document_parser_sniff_bytes(response, &mut sniff_bytes) };
            *self.input_bytes.borrow_mut() = sniff_bytes.as_slice().to_vec();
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

        // The parser goes on once the script that blocks it has run. Until then, look for resources to fetch in the input
        // that has just arrived.
        if parser.is_paused() {
            parser.continue_the_speculative_html_parser();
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

/// Parses `document` from the body of `response` as the body arrives. `container_document` is the container document of
/// the navigable that the document is loaded into.
///
/// # Safety
///
/// `response` must be a live C++ Fetch::Infrastructure::ResponseView that has a body.
pub unsafe fn start_incremental_document_parser(
    cx: impl OnMainThread,
    document: &NodeCell,
    response: NonNull<c_void>,
    container_document: Option<&NodeCell>,
    transport_layer_charset: Option<&str>,
) {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    let container_document = container_document.map(|document| bindings::main_thread_and_node(cx, document).1);
    let parser = IncrementalDocumentParser::create(
        &mut main_thread,
        document,
        response,
        container_document,
        transport_layer_charset,
    );
    // SAFETY: The new parser is live, as the stack holds it.
    unsafe { parser.as_ref() }.start();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_process_sniff_bytes(
    parser: &IncrementalDocumentParser,
    sniff_bytes: ak::Span<'_, u8>,
) {
    // SAFETY: This is called on the main thread.
    let mut main_thread = unsafe { main_thread() };
    parser.initialize_parser(&mut main_thread, sniff_bytes.as_slice());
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

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_incremental_document_parser_process_body_error(parser: &IncrementalDocumentParser) {
    parser.process_body_error();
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
