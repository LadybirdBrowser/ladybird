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

use libfetch_rust::infrastructure::http::request::{Destination, Mode};
use libjs_rust::api::{Trace, Vm};
use liburl_rust::Url;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use libweb_rust::fonts::ScopeSheet;
use libweb_rust::{
    FetchedStyleSheet, NativeRule, NativeRuleList, NativeStyleSheet, NativeStyleSheetFlag, ParsedStyleSheet,
    StyleSheetSource,
};
use libwebcommon_rust::fetch::mime::extract_mime_type;
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use super::fetch::StyleResourceContext;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::run_on_thread_pool;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::fetch::fetching::ProcessResponseConsumeBody;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::BodyBytes;

unsafe extern "C" {
    /// Counts `import` as pending in its document, as its style sheet starts to load.
    fn web_css_import_start_loading(import: *mut c_void);
    /// Gives `import` the style sheet `sheet`, whose reference it takes over.
    #[expect(improper_ctypes, reason = "C++ holds the NativeStyleSheet opaque, by pointer")]
    fn web_css_import_set_style_sheet(import: *mut c_void, sheet: *const NativeStyleSheet);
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
    rule: Rc<NativeRule>,
    #[gc(untraced)]
    requested_url: Url,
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
struct ProcessImportResponse {
    load: ImportLoad,
    /// The style sheet that held the import as its fetch began. The import may leave it meanwhile.
    parent_style_sheet: ScopeSheet,
}

impl ProcessResponseConsumeBody for ProcessImportResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        let load = &self.load;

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
            referrer_policy: response.unsafe_response().parse_referrer_policy().to_record(),
            // 5. Set importedStylesheet’s origin-clean flag to parentStylesheet’s origin-clean flag.
            // 6. If response is not CORS-same-origin, unset importedStylesheet’s origin-clean flag.
            is_origin_clean: self.parent_style_sheet.flag(NativeStyleSheetFlag::OriginClean) && is_cors_same_origin,
        };
        run_on_thread_pool(vm, || sheet.parse(), captures, ParsedImport::did_parse);
    }
}

#[derive(Clone, Trace)]
struct ParsedImport {
    load: ImportLoad,
    #[gc(untraced)]
    url: Url,
    #[gc(untraced)]
    referrer_policy: ReferrerPolicy,
    is_origin_clean: bool,
}

impl ParsedImport {
    fn did_parse(_: &Vm, this: Self, parse: Arc<ParsedStyleSheet>) {
        parse.report_errors();
        let load = &this.load;
        // NB: The sheet has its source as it is created, before its own imports start to load, which read it.
        let source = StyleSheetSource {
            location: Some(this.url),
            base_url: None,
            requested_url: Some(load.requested_url.clone()),
            fetched_referrer_policy: Some(this.referrer_policy),
        };
        #[cfg_attr(
            ladybird_gc_lints,
            expect(gc_container_on_stack, reason = "a new sheet holds no nodes")
        )]
        let imported_style_sheet =
            NativeStyleSheet::with_source(NativeRuleList::from_parsed(parse), load.rule.media_list(), source);

        // NB: ProcessImportResponse has steps 5 and 6.
        imported_style_sheet.set_flag(NativeStyleSheetFlag::OriginClean, this.is_origin_clean);

        // 7. Set rule’s styleSheet to importedStylesheet.
        // SAFETY: The cell is live, and takes over the reference to the sheet.
        unsafe { web_css_import_set_style_sheet(load.import.as_ptr(), Rc::into_raw(imported_style_sheet)) };
        load.finish();
    }
}

/// Fetches the style sheet that `rule`, an import rule of `parent_style_sheet`, imports into `document`, for `import`.
/// Returns whether there is one to import.
///
/// # Safety
///
/// `rule` must be a live rule.
// https://drafts.csswg.org/css-cascade-4/#fetch-an-import
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_css_fetch_an_import(
    import: &LentCppCell<cpp_class::StyleSheetImportCell>,
    document: &LentCppCell<cpp_class::Document>,
    parent_style_sheet: &NativeStyleSheet,
    rule: *const NativeRule,
) -> bool {
    let vm = import.vm();
    let document = CppDocument::from_lent(document);
    // SAFETY: Guaranteed by the caller.
    let rule = unsafe { NativeRule::retained_from_raw(rule) };
    // To fetch an @import, given an @import rule rule:

    // 1. Let parentStylesheet be rule’s parent CSS style sheet. [CSSOM]
    // 2. If rule has a <supports-condition>, and that condition is not true, return.
    if !rule.import_supports_condition_holds() {
        return false;
    }

    let context = StyleResourceContext::new(document.relevant_settings_object(), Some(parent_style_sheet));
    let url = rule.import_url_payload();
    let requested_url = context.resolve(url.url.url_input());

    // AD-HOC: An import of the style sheet the rule is in, or of a sheet that imports that one, would fetch and import
    //         that sheet again, and again without end. So it imports nothing, as an unmet supports condition does. A
    //         sheet is matched by the URL it was requested from as well as the one a redirect ended at.
    if let Some(requested_url) = &requested_url
        && parent_style_sheet.is_or_is_imported_by_a_sheet_from(requested_url)
    {
        return false;
    }

    let import = CppCell::from_lent(import);
    // SAFETY: The cell is live.
    unsafe { web_css_import_start_loading(import.as_ptr()) };

    let Some(requested_url) = requested_url else {
        // AD-HOC: An import whose URL does not parse has failed to load.
        // SAFETY: The cell is live.
        unsafe { web_css_import_finish_loading(import.as_ptr()) };
        return true;
    };

    // 3. Fetch a style resource from rule’s URL, with ruleOrDeclaration rule, destination "style", CORS mode "no-cors",
    //    and processResponse being the following steps given response response and byte stream, null or failure
    //    byteStream:
    // NB: ProcessImportResponse has the steps.
    let load_event_delayer = DocumentLoadEventDelayer::for_style_sheet_import(on_main_thread(vm), document.cell());
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "the caller holds the parent style sheet")
    )]
    let steps = ProcessImportResponse {
        load: ImportLoad {
            import,
            document,
            rule: rule.clone(),
            requested_url: requested_url.clone(),
            load_event_delayer: Rc::new(Cell::new(Some(load_event_delayer))),
        },
        parent_style_sheet: ScopeSheet::new(parent_style_sheet),
    };
    context.fetch(
        vm,
        requested_url,
        url.modifiers.as_slice(),
        Destination::Style,
        Mode::NoCors,
        steps,
    );
    true
}
