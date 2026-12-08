/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The speculative HTML parser, https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parser
//!
//! The preload scanner of the parser crate finds the elements whose fetches the speculative HTML parser issues, which
//! it hands over as speculative fetch candidates, so no speculative mock elements and no speculativeDoc are made. This
//! resolves the URL of each candidate, and C++ fetches it.

use core::ffi::c_void;

use ak::Utf16View;
use liburl_rust::RustUrl;
use liburl_rust::Url;
use liburl_rust::url::BasicParseOptions;
use liburl_rust::url::UrlInput;
use libweb_html_tokenizer::preload_scanner::PreloadScanner;
use libweb_html_tokenizer::preload_scanner::RustFfiPreloadScannerAction;
use libweb_html_tokenizer::preload_scanner::RustFfiPreloadScannerEntry;
use libweb_html_tokenizer::tokenizer::HtmlTokenizer;

use crate::dom::hooks::encoding_parse_url;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;

unsafe extern "C" {
    /// Calls `on_url` with `context` and the base URL of `document`, which lives for the call.
    fn web_html_speculative_html_parser_document_base_url(
        document: &NodeCell,
        context: *mut c_void,
        on_url: unsafe extern "C" fn(context: *mut c_void, url: *const RustUrl),
    );
    /// Runs steps 3 and 4 of "speculative fetch" for the element that `entry` describes, whose URL is `url`, or warms up
    /// the connection to `url` for a preconnect or dns-prefetch link, for `document`.
    fn web_html_speculative_fetch(document: &NodeCell, url: &RustUrl, entry: &RustFfiPreloadScannerEntry);
}

/// The base URL of `document`.
pub(crate) fn document_base_url(document: &NodeCell) -> Url {
    unsafe extern "C" fn on_url(context: *mut c_void, url: *const RustUrl) {
        // SAFETY: The context is the result below, and C++ lends a live URL for the call.
        unsafe { *context.cast::<Option<Url>>() = Some((*url).to_url()) };
    }
    let mut result: Option<Url> = None;
    // SAFETY: The document is live, and C++ calls on_url once, with a live URL, before it returns.
    unsafe { web_html_speculative_html_parser_document_base_url(document, (&raw mut result).cast(), on_url) };
    result.expect("a document has a base URL")
}

/// The code units of `view`, which the preload scanner lends for the call it passes `view` to.
///
/// # Safety
///
/// The view must name as many live code units as its length says.
unsafe fn code_units_of<'a>(view: libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View) -> Utf16View<'a> {
    if view.length == 0 {
        Utf16View::Latin1(&[])
    } else if !view.latin1.is_null() {
        // SAFETY: Guaranteed by the caller.
        Utf16View::Latin1(unsafe { ak::slice_from_raw_parts(view.latin1, view.length) })
    } else {
        // SAFETY: Guaranteed by the caller.
        Utf16View::Utf16(unsafe { ak::slice_from_raw_parts(view.utf16, view.length) })
    }
}

/// https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parser
pub(crate) struct SpeculativeHtmlParser {
    /// The preload scanner, which keeps its place in the parser's input from one run to the next.
    scanner: PreloadScanner,
    /// The URL that the URLs of the elements found resolve against: the base URL of the document as the scan started,
    /// or that of a base element found ahead of the parser.
    base_url: Option<Url>,
    /// The base URL of the document as the scan started.
    document_base_url: Option<Url>,
}

impl SpeculativeHtmlParser {
    /// A speculative HTML parser for a parser whose scripting is enabled if `scripting_enabled`.
    pub(crate) fn new(scripting_enabled: bool) -> Self {
        Self {
            scanner: PreloadScanner::new(scripting_enabled),
            base_url: None,
            document_base_url: None,
        }
    }

    /// Takes the input of the parser's tokenizer `tokenizer` that this hasn't scanned yet. That's the input from where
    /// the last run stopped, if the parser hasn't got past there, or else the parser's unparsed input, which a new scan
    /// starts on with `base_url`, the base URL of the parser's Document.
    pub(crate) fn take_unscanned_input(&mut self, tokenizer: &mut HtmlTokenizer, base_url: Url) {
        // NB: A scan resolves URLs against the document's base URL as it was when the scan started, so once that has
        //     changed, the scan starts over.
        let start_over = self.document_base_url.as_ref() != Some(&base_url);
        self.document_base_url = Some(base_url.clone());

        // NB: A scan that starts over leaves behind any base element the last one found ahead of the parser.
        if !self.scanner.append_parser_input(tokenizer, start_over) {
            self.base_url = Some(base_url);
        }
    }

    /// Runs the speculative HTML parser until it reaches the end of its input stream, or `is_active` says it is
    /// stopped, issuing the speculative fetches for `document`, the parser's Document.
    pub(crate) fn run(&mut self, main_thread: &mut MainThread<'_>, document: NodeRef, is_active: impl Fn() -> bool) {
        let Self { scanner, base_url, .. } = self;
        scanner.scan(&mut |entry| {
            if !is_active() {
                return false;
            }
            speculative_fetch(main_thread, document, base_url, entry);
            is_active()
        });
    }
}

/// https://html.spec.whatwg.org/multipage/parsing.html#speculative-fetch
/// NB: For the element that `entry` describes, whose URLs resolve against `base_url`.
fn speculative_fetch(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    base_url: &mut Option<Url>,
    entry: &RustFfiPreloadScannerEntry,
) {
    // SAFETY: The preload scanner lends the entry for the call.
    let url_view = unsafe { code_units_of(entry.url) };
    if url_view.is_empty() {
        return;
    }

    // 1. If the speculative HTML parser encounters one of the following elements, then act as if that element is
    //    processed for the purpose of its effect on subsequent speculative fetches.
    //    - A base element.
    if entry.action == RustFfiPreloadScannerAction::Base {
        let href = match url_view {
            Utf16View::Latin1(units) => ak::Utf16String::from_latin1(units),
            Utf16View::Utf16(units) => ak::Utf16String::from_utf16(units),
        };
        if let Some(parsed) = encoding_parse_url(main_thread, document, &href) {
            *base_url = Some(parsed);
        }
        return;
    }

    // FIXME: A meta element whose http-equiv attribute is in the Content security policy state.
    // FIXME: A meta element whose name attribute is referrer.
    // FIXME: A meta element whose name attribute is viewport.

    // 2. Let url be the URL that element would fetch if it was processed normally. If there is no such URL or if it is
    //    the empty string, then do nothing.
    // NB: URLs resolve against the speculative HTML parser's base URL, which an earlier base element found ahead of the
    //     parser may have changed, rather than the document's. The URL of a preconnect or dns-prefetch link resolves
    //     the same way.
    let Some(base_url) = base_url.as_ref() else {
        return;
    };
    let input = match url_view {
        Utf16View::Latin1(units) => UrlInput::Latin1(units),
        Utf16View::Utf16(units) => UrlInput::Utf16(units),
    };
    let Some(url) = liburl_rust::basic_parse(input, BasicParseOptions::new().base_url(base_url)) else {
        return;
    };

    // NB: C++ runs steps 3 and 4.
    // SAFETY: The document is live, and the URL and the entry live for the call.
    unsafe { web_html_speculative_fetch(document.cell(), &RustUrl::from_url(&url), entry) };
}
