/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fetches of the speculative HTML parser,
//! https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parser

use ak::Utf16String;
use libhttp_rust::cache::{contains_cache_control_directive, vary_field_names};
use libhttp_rust::header_list::HeaderListView;
use libjs_rust::api::{Trace, Vm};
use liburl_rust::Url;
use libweb_html_tokenizer::preload_scanner::{
    RustFfiPreloadScannerAction, RustFfiPreloadScannerCorsSetting, RustFfiPreloadScannerDestination,
    RustFfiPreloadScannerEntry,
};
use libweb_rust::dom::bindings::{document_active_parser, document_parser_generation};
use libweb_rust::dom::hooks::SpeculativeFetch;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::http::requests::{CppRequest, Destination, ParserMetadata};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::{BodyBytes, CppResponse};
use crate::fetch::request::RequestMode;
use crate::fetch::response::is_ok_status;
use crate::html::cors_setting_attribute::{CORSSettingAttribute, cors_settings_attribute_credentials_mode};
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::{
    create_a_potential_cors_request, resolve_a_module_integrity_metadata, set_up_the_module_script_request,
};
use crate::html::html_link_element::{fetch_priority_state, referrer_policy_state};
use crate::html::preload_entry::{CppPreloadEntry, CppPreloadKey, has_preloaded_resource, set_preloaded_resource};
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::loader::resource_loader;

fn destination_from_preload_scanner(destination: RustFfiPreloadScannerDestination) -> Option<Destination> {
    match destination {
        RustFfiPreloadScannerDestination::None => None,
        RustFfiPreloadScannerDestination::Font => Some(Destination::Font),
        RustFfiPreloadScannerDestination::Image => Some(Destination::Image),
        RustFfiPreloadScannerDestination::Script => Some(Destination::Script),
        RustFfiPreloadScannerDestination::Style => Some(Destination::Style),
        RustFfiPreloadScannerDestination::Track => Some(Destination::Track),
        RustFfiPreloadScannerDestination::AudioWorklet => Some(Destination::AudioWorklet),
        RustFfiPreloadScannerDestination::JSON => Some(Destination::Json),
        RustFfiPreloadScannerDestination::PaintWorklet => Some(Destination::PaintWorklet),
        RustFfiPreloadScannerDestination::ServiceWorker => Some(Destination::ServiceWorker),
        RustFfiPreloadScannerDestination::SharedWorker => Some(Destination::SharedWorker),
        RustFfiPreloadScannerDestination::Worker => Some(Destination::Worker),
        RustFfiPreloadScannerDestination::Text => Some(Destination::Text),
    }
}

fn cors_setting_from_preload_scanner(cors_setting: RustFfiPreloadScannerCorsSetting) -> CORSSettingAttribute {
    match cors_setting {
        RustFfiPreloadScannerCorsSetting::NoCors => CORSSettingAttribute::NoCORS,
        RustFfiPreloadScannerCorsSetting::Anonymous => CORSSettingAttribute::Anonymous,
        RustFfiPreloadScannerCorsSetting::UseCredentials => CORSSettingAttribute::UseCredentials,
    }
}

#[derive(Trace)]
struct SpeculativeResourceFetch {
    document: CppDocument,
    #[gc(untraced)]
    parser_generation: u64,
    #[gc(untraced)]
    request: CppRequest,
}

fn issue_speculative_fetch(vm: &Vm, document: &CppDocument, url: &Url, entry: &RustFfiPreloadScannerEntry<'_>) {
    let request = create_a_potential_cors_request(
        url,
        destination_from_preload_scanner(entry.destination),
        cors_setting_from_preload_scanner(entry.cors_setting),
    );
    let settings_object = document.relevant_settings_object();
    request.set_client(&FetchClient::SettingsObject(settings_object.clone()));

    // AD-HOC: The spec expects caching rules, which are not yet fully specified, to stop the normal parser from fetching
    //         the same resource again. A response the HTTP cache can't store would be fetched twice, so once the
    //         speculative fetch succeeds, offer its response to the normal parser's fetch the way a preload is, through
    //         the document's map of preloaded resources. That fetch still runs main fetch's checks before using it.
    let steps = SpeculativeResourceFetch {
        document: document.clone(),
        parser_generation: document_parser_generation(on_main_thread(vm), document.cell()),
        request: request.clone(),
    };

    // The fetch stays alive via ResourceLoader's GC::Root callbacks for the duration of the
    // network request, so we don't need to retain the FetchController.
    fetch(
        &settings_object,
        &request,
        &FetchAlgorithms {
            body_intent: BodyIntent::ConsumeForCallback,
            process_response_consume_body: Some(ProcessResponseConsumeBodySteps::new(vm, steps)),
        },
        UseParallelQueue::No,
    );
}

impl ProcessResponseConsumeBody for SpeculativeResourceFetch {
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        let document = &self.document;
        let BodyBytes::ByteSequence(byte_sequence) = body_bytes else {
            return;
        };
        if response.is_network_error() {
            return;
        }

        // NB: Only the parser that fetched it may still use the response.
        let cx = on_main_thread(vm);
        // SAFETY: The parser is only compared to null.
        let has_active_parser = unsafe { document_active_parser(cx, document.cell()) }.is_some();
        if !has_active_parser || document_parser_generation(cx, document.cell()) != self.parser_generation {
            return;
        }

        let key = CppPreloadKey::create(&self.request);
        if has_preloaded_resource(document, &key) {
            return;
        }

        // NB: The server may have changed a failed or no-store response since, so fetch it again.
        let internal_response = response.unsafe_response();
        if !is_ok_status(internal_response.status()) {
            return;
        }
        let header_list = internal_response.header_list().to_header_list();
        if header_list
            .get(b"Cache-Control")
            .is_some_and(|cache_control| contains_cache_control_directive(&cache_control, b"no-store"))
        {
            return;
        }

        // NB: The preload key doesn't hold the request headers a response varies on, and the normal parser's request
        //     may send others (e.g. a script may have set a cookie since). Accept-Encoding doesn't change in between.
        if vary_field_names(&header_list).is_none_or(|names| names.iter().any(|name| name != b"accept-encoding")) {
            return;
        }

        // NB: Keep the filtered response, which main fetch uses as is. Unfiltered, it would be treated as same-origin.
        let preloaded_response = CppResponse::clone_of(response);
        preloaded_response.set_unsafe_body(byte_sequence);

        let entry = CppPreloadEntry::create(&Utf16String::default());
        entry.set_response(&preloaded_response);
        entry.set_is_speculative();
        set_preloaded_resource(document, &key, &entry);
    }
}

/// Speculatively fetches url the way "fetch a single module script" would for a module script element or a modulepreload
/// link (a CORS-mode request carrying the script fetch options the element's attributes give) — so, the response is the
/// one the real fetch later finds in the HTTP cache. A potential-CORS request won't work here; a module script is always
/// fetched in CORS mode, and a server that only sends Access-Control-Allow-Origin in reply to an Origin header answers
/// a no-cors request without it. So the real fetch, served that response from the cache, fails its CORS check.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-module-script
fn issue_speculative_module_fetch(
    vm: &Vm,
    document: &CppDocument,
    url: &Url,
    entry: &RustFfiPreloadScannerEntry<'_>,
    destination: Destination,
    parser_metadata: ParserMetadata,
) {
    let settings_object = document.relevant_settings_object();
    let integrity_metadata = match entry.integrity {
        Some(integrity) => integrity.into(),
        None => resolve_a_module_integrity_metadata(vm, url, settings_object.realm()),
    };
    let options = ScriptFetchOptions {
        cryptographic_nonce: entry.nonce.into(),
        integrity_metadata,
        parser_metadata,
        credentials_mode: cors_settings_attribute_credentials_mode(cors_setting_from_preload_scanner(
            entry.cors_setting,
        )),
        referrer_policy: referrer_policy_state(Some(&entry.referrer_policy.into())),
        render_blocking: false,
        fetch_priority: fetch_priority_state(Some(&entry.fetch_priority.into())),
    };

    // NB: A speculative fetch must not populate the module map. A CSP meta element can appear between the parser's
    //     current position and this link, and the real modulepreload fetch must apply that policy before it can reuse
    //     the response. This request may warm the HTTP cache, while the real link remains authoritative.
    // NB: The referrer of a new request is "client".
    let request = CppRequest::create();
    request.set_url(url);
    request.set_mode(RequestMode::Cors as u8);
    request.set_client(&FetchClient::SettingsObject(settings_object.clone()));
    request.set_destination(destination);
    if matches!(
        destination,
        Destination::Worker | Destination::SharedWorker | Destination::ServiceWorker
    ) {
        request.set_mode(RequestMode::SameOrigin as u8);
    }
    // NB: The request has no initiator type: only the fetch that uses the response reports its timing.
    set_up_the_module_script_request(&request, &options);

    fetch(
        &settings_object,
        &request,
        &FetchAlgorithms {
            body_intent: BodyIntent::DrainAndDiscard,
            process_response_consume_body: None,
        },
        UseParallelQueue::No,
    );
}

/// https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload
fn issue_speculative_modulepreload_fetch(
    vm: &Vm,
    document: &CppDocument,
    url: &Url,
    entry: &RustFfiPreloadScannerEntry<'_>,
) {
    let destination =
        destination_from_preload_scanner(entry.destination).expect("a modulepreload link has a destination");

    // The link's script fetch options have parser metadata "not-parser-inserted".
    issue_speculative_module_fetch(vm, document, url, entry, destination, ParserMetadata::NotParserInserted);
}

/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
/// A module script element's src is fetched as an external module script graph, whose root request "fetch a single
/// module script" builds with destination "script" — and with parser metadata "parser-inserted", since the parser
/// inserts the element the speculative parser found.
fn issue_speculative_module_script_fetch(
    vm: &Vm,
    document: &CppDocument,
    url: &Url,
    entry: &RustFfiPreloadScannerEntry<'_>,
) {
    issue_speculative_module_fetch(
        vm,
        document,
        url,
        entry,
        Destination::Script,
        ParserMetadata::ParserInserted,
    );
}

/// NB: A preconnect or dns-prefetch link fetches nothing, so it never goes into the list of speculative fetch URLs. Its
///     effect is what the link element has when the normal HTML parser processes it.
fn warm_up_connection(document: &CppDocument, action: RustFfiPreloadScannerAction, url: &Url) {
    if document.is_decoded_svg() {
        return;
    }

    // https://html.spec.whatwg.org/multipage/links.html#preconnect
    // https://html.spec.whatwg.org/multipage/links.html#link-type-dns-prefetch:fetch-and-process-the-linked-resource-2
    if action == RustFfiPreloadScannerAction::Preconnect {
        // 4. If url's scheme is not an HTTP(S) scheme, then return.
        if !matches!(url.scheme(), "http" | "https") {
            return;
        }
        resource_loader::preconnect(Some(document), url, &document.fallback_base_url());
        return;
    }

    resource_loader::prefetch_dns(document, url, &document.fallback_base_url());
}

/// https://html.spec.whatwg.org/multipage/parsing.html#speculative-fetch
#[unsafe(no_mangle)]
pub extern "C" fn web_html_issue_speculative_fetch(
    document: &LentCppCell<cpp_class::Document>,
    speculative_fetch: &SpeculativeFetch<'_>,
) {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    let &SpeculativeFetch { url, entry } = speculative_fetch;

    match entry.action {
        RustFfiPreloadScannerAction::Base => unreachable!("a base element fetches nothing"),
        RustFfiPreloadScannerAction::Preconnect | RustFfiPreloadScannerAction::DnsPrefetch => {
            warm_up_connection(&document, entry.action, url);
        }
        RustFfiPreloadScannerAction::ModulePreload => issue_speculative_modulepreload_fetch(vm, &document, url, entry),
        RustFfiPreloadScannerAction::ModuleScript => issue_speculative_module_script_fetch(vm, &document, url, entry),
        RustFfiPreloadScannerAction::Fetch => issue_speculative_fetch(vm, &document, url, entry),
    }
}
