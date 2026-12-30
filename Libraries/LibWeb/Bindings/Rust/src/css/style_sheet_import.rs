/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Loading the style sheet of an `@import`, https://drafts.csswg.org/css-cascade-4/#fetch-an-import

use core::cell::Cell;
use core::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

use libjs_rust::api::{Trace, Vm};
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use libweb_rust::{FetchedStyleSheet, NativeRuleList, ParsedStyleSheet};
use libwebcommon_rust::fetch::mime::extract_mime_type;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::run_on_thread_pool;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::fetch::fetching::{ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::BodyBytes;

unsafe extern "C" {
    /// Gives `import` a style sheet with `rules`, which this takes a reference to.
    #[expect(improper_ctypes, reason = "C++ holds the NativeRuleList opaque, by pointer")]
    fn web_css_import_did_parse_style_sheet(
        import: *mut c_void,
        rules: *const NativeRuleList,
        url: &RustUrl,
        referrer_policy: u8,
        is_cors_same_origin: bool,
    );
    /// Reports that `import` loaded its style sheet, or failed to if it has none.
    fn web_css_import_finish_loading(import: *mut c_void);
}

/// An import whose style sheet is loading.
#[derive(Clone, Trace)]
struct ImportLoad {
    /// The cell that holds the Web::CSS::StyleSheetImport.
    import: CppCell,
    document: CppDocument,
    #[gc(untraced)]
    load_event_delayer: Rc<Cell<Option<DocumentLoadEventDelayer>>>,
}

impl ImportLoad {
    fn finish(&self) {
        // SAFETY: The cell is live.
        unsafe { web_css_import_finish_loading(self.import.as_ptr()) };
        // AD-HOC: Stop delaying the load event.
        self.load_event_delayer.take();
    }
}

/// The processResponse steps of the fetch of an import, given response response and byte stream, null or failure
/// byteStream.
#[derive(Trace)]
struct ProcessImportResponse(ImportLoad);

impl ProcessResponseConsumeBody for ProcessImportResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        let load = &self.0;

        // 1. If byteStream is not a byte stream, return.
        // AD-HOC: This means the fetch failed, so we should report this as a load failure.
        let Some(byte_stream) = body_bytes.byte_sequence() else {
            load.finish();
            return;
        };

        // 2. If parentStylesheet is in quirks mode and response is CORS-same-origin, let content type be "text/css".
        //    Otherwise, let content type be the Content Type metadata of response.
        // NB: The Content Type metadata is read from the internal response, as an opaque response has no headers.
        let described = response.describe();
        let is_cors_same_origin = described.is_cors_same_origin();
        let unsafe_response = described.unsafe_response();
        let mime_type = extract_mime_type(&*unsafe_response.header_list.borrow());

        // 3. If content type is not "text/css", return.
        // AD-HOC: A response without a valid Content-Type is used as CSS, as for a <link> style sheet.
        let cx = on_main_thread(vm);
        let is_css = (dom_bindings::is_in_quirks_mode(cx, load.document.cell()) && is_cors_same_origin)
            || mime_type
                .as_ref()
                .is_none_or(|mime_type| mime_type.essence().is("text/css"));
        if !is_css {
            load.finish();
            return;
        }

        // 4. Let importedStylesheet be the result of parsing byteStream given parsedUrl.
        // FIXME: Spec issue: parsedURL is not defined - we instead need to get that from the response.
        //        https://github.com/w3c/csswg-drafts/issues/12288
        let url = unsafe_response.url().expect("a response with a body has a URL").clone();
        // The environment encoding of an imported style sheet is the encoding of the style sheet that imported it.
        // [css-syntax-3]
        // FIXME: Save encoding on Stylesheet to get it here
        let environment_encoding = None;
        let sheet = FetchedStyleSheet::new(
            cx,
            load.document.cell(),
            environment_encoding,
            mime_type.as_ref(),
            byte_stream,
        );
        let captures = ParsedImport {
            load: load.clone(),
            url,
            referrer_policy: response.unsafe_response().parse_referrer_policy() as u8,
            is_cors_same_origin,
        };
        run_on_thread_pool(vm, || sheet.parse(), captures, ParsedImport::did_parse);
    }
}

#[derive(Clone, Trace)]
struct ParsedImport {
    load: ImportLoad,
    #[gc(untraced)]
    url: Url,
    referrer_policy: u8,
    is_cors_same_origin: bool,
}

impl ParsedImport {
    fn did_parse(_: &Vm, this: Self, parse: Arc<ParsedStyleSheet>) {
        parse.report_errors();
        let rules = Rc::into_raw(NativeRuleList::from_parsed(parse));
        // SAFETY: The cell is live, LibWeb takes the reference to the rules, and the URL is lent for the call.
        unsafe {
            web_css_import_did_parse_style_sheet(
                this.load.import.as_ptr(),
                rules,
                &RustUrl::from_url(&this.url),
                this.referrer_policy,
                this.is_cors_same_origin,
            );
        }
        this.load.finish();
    }
}

/// The steps that process the response of the fetch of the import that `import` holds, which delay the load event of
/// `document` until the import has loaded.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_import_process_response_steps_create(
    import: &LentCppCell<cpp_class::StyleSheetImportCell>,
    document: &LentCppCell<cpp_class::Document>,
) -> *mut c_void {
    let vm = import.vm();
    let document = CppDocument::from_lent(document);
    let load_event_delayer = DocumentLoadEventDelayer::for_style_sheet_import(on_main_thread(vm), document.cell());
    let load = ImportLoad {
        import: CppCell::from_lent(import),
        document,
        load_event_delayer: Rc::new(Cell::new(Some(load_event_delayer))),
    };
    ProcessResponseConsumeBodySteps::new(vm, ProcessImportResponse(load)).as_ptr()
}
