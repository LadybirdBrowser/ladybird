/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The speculative HTML parser, https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parser
//!
//! The preload scanner of the parser crate finds the elements whose fetches the speculative HTML parser issues, which
//! it hands over as speculative fetch candidates, so no speculative mock elements and no speculativeDoc are made. This
//! resolves the URL of each candidate, which the bindings crate's html::speculative_html_parser fetches.

use core::cell::OnceCell;
use core::cell::RefCell;
use std::collections::HashSet;

use ak::Utf16View;
use liburl_rust::Url;
use liburl_rust::url::BasicParseOptions;
use libweb_html_tokenizer::preload_scanner::PreloadScanner;
use libweb_html_tokenizer::preload_scanner::PreloadScannerAction;
use libweb_html_tokenizer::preload_scanner::PreloadScannerDestination;
use libweb_html_tokenizer::preload_scanner::PreloadScannerEntry;
use libweb_html_tokenizer::tokenizer::HtmlTokenizer;

use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::html::image_hooks;
use crate::html::image_hooks::SpeculativeFetch;
use crate::html::link::RequestDestination;
use crate::html::link::type_matches_destination;
use crate::html::source_set::SourceElementAttributes;
use crate::html::source_set::media_matches_the_environment;
use crate::html::source_set::select_an_image_source_ahead_of_its_element;
use crate::stage::MainThread;

/// https://html.spec.whatwg.org/multipage/parsing.html#list-of-speculative-fetch-urls
#[derive(Default)]
pub(crate) struct SpeculativeFetchUrlsField(OnceCell<Box<RefCell<HashSet<Url>>>>);

impl SpeculativeFetchUrlsField {
    fn list(&self) -> &RefCell<HashSet<Url>> {
        self.0.get_or_init(Box::default)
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
    /// Whether the scanner has started on new input that it hasn't scanned any of.
    is_at_start_of_scan: bool,
}

impl SpeculativeHtmlParser {
    /// A speculative HTML parser for a parser whose scripting is enabled if `scripting_enabled`.
    pub(crate) fn new(scripting_enabled: bool) -> Self {
        Self {
            scanner: PreloadScanner::new(scripting_enabled),
            base_url: None,
            document_base_url: None,
            is_at_start_of_scan: true,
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
            self.is_at_start_of_scan = true;
        }
    }

    /// Runs the speculative HTML parser until it reaches the end of its input stream, or `is_active` says it is
    /// stopped, issuing the speculative fetches for `document`, the parser's Document.
    pub(crate) fn run(&mut self, main_thread: &mut MainThread<'_>, document: NodeRef, is_active: impl Fn() -> bool) {
        let Self { scanner, base_url, .. } = self;
        // NB: What the parser inserted last is at the end of the document, such as the script that blocks it.
        if core::mem::take(&mut self.is_at_start_of_scan) {
            for node in core::iter::successors(document.last_child(), |node| node.last_child()) {
                if node.class_id() == NodeClassId::HTMLPictureElement {
                    scanner.start_in_unknown_picture();
                }
            }
        }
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
    entry: &PreloadScannerEntry<'_>,
) {
    // 1. If the speculative HTML parser encounters one of the following elements, then act as if that element is
    //    processed for the purpose of its effect on subsequent speculative fetches.
    //    - A base element.
    if entry.action == PreloadScannerAction::Base {
        if !entry.url.is_empty()
            && let Some(parsed) = document.document_object().encoding_parse_url(entry.url)
        {
            *base_url = Some(parsed);
        }
        return;
    }

    // FIXME: A meta element whose http-equiv attribute is in the Content security policy state.
    // FIXME: A meta element whose name attribute is referrer.
    // FIXME: A meta element whose name attribute is viewport.

    // 2. Let url be the URL that element would fetch if it was processed normally. If there is no such URL or if it is
    //    the empty string, then do nothing.
    let selected_source;
    let source = match entry.action {
        PreloadScannerAction::Fetch if !link_applies(main_thread, document, entry) => None,
        PreloadScannerAction::Image | PreloadScannerAction::Fetch
            if entry.destination == PreloadScannerDestination::Image =>
        {
            selected_source = selected_image_source(main_thread, document, entry);
            selected_source.as_ref().map(|source| source.as_units().into())
        }
        _ => Some(entry.url),
    };
    let Some(source) = source.filter(|source: &Utf16View<'_>| !source.is_empty()) else {
        return;
    };

    // NB: URLs resolve against the speculative HTML parser's base URL, which an earlier base element found ahead of the
    //     parser may have changed, rather than the document's. The URL of a preconnect or dns-prefetch link resolves
    //     the same way.
    let Some(base_url) = base_url.as_ref() else {
        return;
    };
    // NB: Link elements parse their URLs as UTF-8, and the others in the encoding of the document.
    let encoding = matches!(
        entry.action,
        PreloadScannerAction::Image | PreloadScannerAction::ClassicScript | PreloadScannerAction::ModuleScript
    )
    .then(|| document.document_object().encoding_or_default());
    let options = BasicParseOptions::new().base_url(base_url).encoding(encoding);
    let Some(url) = liburl_rust::basic_parse(source, options) else {
        return;
    };

    let fetch = SpeculativeFetch { url: &url, entry };

    match entry.action {
        PreloadScannerAction::Base => unreachable!("a base element has no speculative fetch"),
        PreloadScannerAction::Preconnect | PreloadScannerAction::DnsPrefetch => {
            (image_hooks::hooks(main_thread).issue_speculative_fetch)(document.cell(), &fetch);
            return;
        }
        PreloadScannerAction::Fetch
        | PreloadScannerAction::Image
        | PreloadScannerAction::ClassicScript
        | PreloadScannerAction::ModuleScript => {}
        PreloadScannerAction::ModulePreload => {
            if !media_matches_the_environment(main_thread, document, &entry.media.into()) {
                return;
            }
        }
    }

    // 3. Otherwise, if url is already in the list of speculative fetch URLs, then do nothing.
    let speculative_fetch_urls = ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .speculative_fetch_urls
        .list();
    if speculative_fetch_urls.borrow().contains(&url) {
        return;
    }

    // 4. Otherwise, fetch url as if the element was processed normally, and add url to the list of speculative fetch
    //    URLs.
    speculative_fetch_urls.borrow_mut().insert(url.clone());
    (image_hooks::hooks(main_thread).issue_speculative_fetch)(document.cell(), &fetch);
}

/// The source that the img element or the image preload link that `entry` describes selects, if any.
fn selected_image_source(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    entry: &PreloadScannerEntry<'_>,
) -> Option<ak::Utf16String> {
    let source_elements = entry.picture_sources.iter().map(|source| SourceElementAttributes {
        srcset: Some(source.srcset().into()),
        sizes: source.sizes().map(Into::into),
        media: source.media().map(Into::into),
        type_: source.mime_type().map(Into::into),
    });
    select_an_image_source_ahead_of_its_element(
        main_thread,
        document,
        source_elements,
        entry.url.into(),
        entry.srcset.into(),
        &entry.sizes.into(),
    )
}

/// Whether the style sheet or preload link that `entry` describes is worth fetching now. The element fetches no preload
/// whose media or type doesn't match, nor a style sheet of another type. It does fetch a style sheet whose media doesn't
/// match, but nothing waits for that one.
fn link_applies(main_thread: &mut MainThread<'_>, document: NodeRef, entry: &PreloadScannerEntry<'_>) -> bool {
    let mime_type: ak::Utf16String = entry.mime_type.map_or_else(Default::default, Into::into);
    type_matches_destination(
        mime_type.as_units(),
        destination_from_preload_scanner(entry.destination),
    ) && (entry.media.is_empty() || media_matches_the_environment(main_thread, document, &entry.media.into()))
}

pub fn destination_from_preload_scanner(destination: PreloadScannerDestination) -> Option<RequestDestination> {
    match destination {
        PreloadScannerDestination::None => None,
        PreloadScannerDestination::Font => Some(RequestDestination::Font),
        PreloadScannerDestination::Image => Some(RequestDestination::Image),
        PreloadScannerDestination::Script => Some(RequestDestination::Script),
        PreloadScannerDestination::Style => Some(RequestDestination::Style),
        PreloadScannerDestination::Track => Some(RequestDestination::Track),
        PreloadScannerDestination::AudioWorklet => Some(RequestDestination::AudioWorklet),
        PreloadScannerDestination::JSON => Some(RequestDestination::Json),
        PreloadScannerDestination::PaintWorklet => Some(RequestDestination::PaintWorklet),
        PreloadScannerDestination::ServiceWorker => Some(RequestDestination::ServiceWorker),
        PreloadScannerDestination::SharedWorker => Some(RequestDestination::SharedWorker),
        PreloadScannerDestination::Worker => Some(RequestDestination::Worker),
        PreloadScannerDestination::Text => Some(RequestDestination::Text),
    }
}
