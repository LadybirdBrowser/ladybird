/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How an incremental document parser gets at the body of the response it parses, and has its steps run later.

use core::ops::Deref;

use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::incremental_document_parser::{IncrementalDocumentParser, IncrementalDocumentParserHost};

use super::document_loading::{ResponseLinkHeaders, defer_parser_start};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::fetch::body::{ProcessBodyIncrementally, incrementally_read};
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::response_view::CppResponseView;

/// The cell of a parser, for steps that run later to capture.
#[derive(Clone, Trace)]
struct ParserCell(CppCell);

impl ParserCell {
    fn of(parser: &IncrementalDocumentParser) -> Self {
        // SAFETY: Every parser is a live cell.
        Self(unsafe { CppCell::from_raw(core::ptr::from_ref(parser).cast_mut().cast()) })
    }
}

impl Deref for ParserCell {
    type Target = IncrementalDocumentParser;

    fn deref(&self) -> &Self::Target {
        // SAFETY: The cell is a parser, and whoever holds this keeps it alive.
        unsafe { &*self.0.as_ptr().cast() }
    }
}

impl ProcessBodyIncrementally for ParserCell {
    fn process_body_chunk(&self, vm: &Vm, bytes: &[u8]) {
        (**self).process_body_chunk(on_main_thread(vm), bytes);
    }

    fn process_end_of_body(&self, vm: &Vm) {
        (**self).process_end_of_body(on_main_thread(vm));
    }

    fn process_body_error(&self, vm: &Vm) {
        (**self).process_body_error(on_main_thread(vm));
    }
}

#[derive(Trace)]
pub(super) struct ParserHost {
    document: CppDocument,
    /// The response whose body is parsed, until the body ends.
    response: GcRefCell<Option<CppResponseView>>,
}

impl ParserHost {
    /// The response must have a body.
    pub(super) fn new(document: CppDocument, response: CppResponseView) -> Self {
        Self {
            document,
            response: GcRefCell::new(Some(response)),
        }
    }

    fn response(&self) -> CppResponseView {
        self.response
            .borrow()
            .clone()
            .expect("the body of the response has not ended")
    }

    fn body(&self) -> CppBody {
        self.response().body().expect("the response has a body")
    }
}

impl IncrementalDocumentParserHost for ParserHost {
    fn wait_for_sniff_bytes(&self, parser: &IncrementalDocumentParser) {
        self.body().wait_for_sniff_bytes(
            Vm::of_this_thread(),
            (ParserCell::of(parser), self.body()),
            |vm, (parser, body)| parser.process_sniff_bytes(on_main_thread(vm), &body.sniff_bytes()),
        );
    }

    fn sniff_bytes(&self) -> Vec<u8> {
        self.response
            .borrow()
            .as_ref()
            .and_then(CppResponseView::body)
            .map(|body| body.sniff_bytes())
            .unwrap_or_default()
    }

    fn start_incremental_read(&self, parser: &IncrementalDocumentParser) {
        incrementally_read(
            Vm::of_this_thread(),
            &self.body(),
            ParserCell::of(parser),
            self.document.relevant_settings_object().realm(),
        );
    }

    fn process_link_headers(&self) {
        ResponseLinkHeaders::of(&self.response().describe()).process(Vm::of_this_thread(), &self.document);
    }

    fn forget_response(&self) {
        *self.response.borrow_mut(Vm::of_this_thread()) = None;
    }

    fn queue_task_to_feed_parser(&self, parser: &IncrementalDocumentParser) {
        queue_a_global_task(
            Vm::of_this_thread(),
            self.document.relevant_settings_object().realm().global_object(),
            TaskSource::Networking,
            ParserCell::of(parser),
            |vm, parser| parser.run_task_to_feed_parser(on_main_thread(vm)),
        );
    }

    fn register_deferred_start(&self, parser: &IncrementalDocumentParser) {
        defer_parser_start(
            Vm::of_this_thread(),
            &self.document,
            ParserCell::of(parser),
            |vm, parser| parser.run_deferred_start(on_main_thread(vm)),
        );
    }
}
