/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fetches of the speculative HTML parser,
//! https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parser

use ak::Utf16String;
use encoding_rs::{Encoding, UTF_8};
use libjs_rust::api::{Trace, Vm};
use libtextcodec_rust::encoding_for_label;
use liburl_rust::Url;
use libweb_html_tokenizer::preload_scanner::{
    PreloadScannerAction, PreloadScannerCorsSetting, PreloadScannerDestination, PreloadScannerEntry,
};
use libweb_rust::dom::hooks::SpeculativeFetch;

use libfetch_rust::infrastructure::http::request::Mode;
use libhttp_rust::cache::vary_field_names;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::dom::document::CppDocument;
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps,
    ProcessResponseSteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::http::requests::{
    CppRequest, Destination, InfrastructureRequest, ParserMetadata, destination_to_record, materialize,
};
use crate::fetch::infrastructure::http::response_view::{CppResponseView, ResponseFields};
use crate::fetch::infrastructure::http::responses::{BodyBytes, CppResponse};
use crate::fetch::response::is_ok_status;
use crate::html::cors_setting_attribute::{CORSSettingAttribute, cors_settings_attribute_credentials_mode};
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::{
    compile_a_speculatively_fetched_classic_script, create_a_potential_cors_request,
    resolve_a_module_integrity_metadata, set_up_the_module_script_request,
};
use crate::html::html_link_element::{fetch_priority_state, referrer_policy_state};
use crate::html::preload_entry::{
    PreloadEntry, PreloadEntryRef, PreloadKey, RequestFields, has_preloaded_resource, set_preloaded_resource,
};
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::loader::resource_loader;

fn destination_from_preload_scanner(destination: PreloadScannerDestination) -> Option<Destination> {
    match destination {
        PreloadScannerDestination::None => None,
        PreloadScannerDestination::Font => Some(Destination::Font),
        PreloadScannerDestination::Image => Some(Destination::Image),
        PreloadScannerDestination::Script => Some(Destination::Script),
        PreloadScannerDestination::Style => Some(Destination::Style),
        PreloadScannerDestination::Track => Some(Destination::Track),
        PreloadScannerDestination::AudioWorklet => Some(Destination::AudioWorklet),
        PreloadScannerDestination::JSON => Some(Destination::Json),
        PreloadScannerDestination::PaintWorklet => Some(Destination::PaintWorklet),
        PreloadScannerDestination::ServiceWorker => Some(Destination::ServiceWorker),
        PreloadScannerDestination::SharedWorker => Some(Destination::SharedWorker),
        PreloadScannerDestination::Worker => Some(Destination::Worker),
        PreloadScannerDestination::Text => Some(Destination::Text),
    }
}

fn cors_setting_from_preload_scanner(cors_setting: PreloadScannerCorsSetting) -> CORSSettingAttribute {
    match cors_setting {
        PreloadScannerCorsSetting::NoCors => CORSSettingAttribute::NoCORS,
        PreloadScannerCorsSetting::Anonymous => CORSSettingAttribute::Anonymous,
        PreloadScannerCorsSetting::UseCredentials => CORSSettingAttribute::UseCredentials,
    }
}

#[derive(Clone, Trace)]
struct SpeculativeResourceFetch {
    entry: PreloadEntryRef,

    /// What compiling the response takes, if it is a classic script.
    #[gc(untraced)]
    classic_script: Option<SpeculativeClassicScript>,
}

#[derive(Clone)]
struct SpeculativeClassicScript {
    request: CppRequest,
    character_encoding: &'static Encoding,
}

fn issue_speculative_fetch(vm: &Vm, document: &CppDocument, url: &Url, entry: &PreloadScannerEntry<'_>) {
    let mut request = create_a_potential_cors_request(
        url,
        destination_from_preload_scanner(entry.destination),
        cors_setting_from_preload_scanner(entry.cors_setting),
    );
    request.client = Some(FetchClient::SettingsObject(document.relevant_settings_object()));
    request.referrer_policy = referrer_policy_state(Some(&entry.referrer_policy.into())).to_record();

    // https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
    // 23. If el has a charset attribute, then let encoding be the result of getting an encoding from the value of the
    //     charset attribute.
    //     If el does not have a charset attribute, or if getting an encoding failed, then let encoding be el's node
    //     document's the encoding.
    let classic_script_encoding = (entry.action == PreloadScannerAction::ClassicScript).then(|| {
        entry
            .charset
            .and_then(|charset| encoding_for_label(Utf16String::from(charset).as_units()))
            .or_else(|| Encoding::for_label(document.character_encoding().as_bytes()))
            .unwrap_or(UTF_8)
    });

    start_speculative_fetch(vm, document, &request, classic_script_encoding);
}

/// Fetches `request`, and offers the response to the normal parser's fetch of the same resource. The response is a
/// classic script in `classic_script_encoding`, if given, unless the response tells its encoding.
fn start_speculative_fetch(
    vm: &Vm,
    document: &CppDocument,
    request: &InfrastructureRequest,
    classic_script_encoding: Option<&'static Encoding>,
) {
    let key = PreloadKey::create(request);

    // NB: A preload with the same key already is this document's request for the resource, and its entry is there for
    //     the normal parser's fetch. This fetch would consume that entry like any other fetch, and then the normal
    //     parser's fetch would get the response of the preload only if a speculative fetch's response may be used.
    if has_preloaded_resource(document, &key) {
        return;
    }
    let request = materialize(request);

    // AD-HOC: The spec expects caching rules, which are not yet fully specified, to stop the normal parser from fetching
    //         the same resource again. The HTTP cache can't do that for a response it may not store, nor for one that
    //         is still on its way when the normal parser asks for it. So offer the response to the normal parser's fetch
    //         the way a preload is, through the document's map of preloaded resources, from the moment the speculative
    //         fetch starts: the normal parser's fetch then waits for this one instead of starting its own. That fetch
    //         still runs main fetch's checks before using the response.
    let preload_entry = PreloadEntry::create_speculative(vm, RequestFields::of(&request));
    let steps = SpeculativeResourceFetch {
        entry: preload_entry,
        classic_script: classic_script_encoding.map(|character_encoding| SpeculativeClassicScript {
            request: request.clone(),
            character_encoding,
        }),
    };

    // The fetch stays alive via ResourceLoader's GC::Root callbacks for the duration of the
    // network request, so we don't need to retain the FetchController.
    let controller = fetch(
        &document.relevant_settings_object(),
        &request,
        &FetchAlgorithms {
            body_intent: BodyIntent::ConsumeForCallback,
            process_response: Some(ProcessResponseSteps::new(vm, steps.clone())),
            process_response_consume_body: Some(ProcessResponseConsumeBodySteps::new(vm, steps)),
        },
        UseParallelQueue::No,
    );
    preload_entry.set_controller(controller.clone());

    // A stopped speculative fetch cancels its entry, so no consumer waits for a response that may never come.
    controller.set_stop_steps(vm, preload_entry, |_, entry| entry.cancel());

    set_preloaded_resource(vm, document, key, preload_entry);
}

/// Whether the normal parser's fetch may use `response`, the response of the speculative fetch that `entry` is for.
fn normal_parser_may_use(response: &ResponseFields, entry: &PreloadEntry) -> bool {
    // NB: A failed response may differ the next time, for example when a script before the element is what makes the
    //     resource available.
    if response.is_network_error() {
        return false;
    }
    let response = response.unsafe_response();
    if !is_ok_status(response.status) {
        return false;
    }

    // NB: The preload key doesn't hold the request headers a response varies on, and the normal parser's request
    //     may send others. The entry compares them, except for cookies, which a script may have set since: They are not
    //     known here, so a response that varies on them has no field names, as one that varies on everything.
    let Some(varied_names) = vary_field_names(&*response.header_list.borrow()) else {
        return false;
    };

    // NB: The entry compares what the requests send to the first server. A redirect can change the referrer on the way,
    //     by the referrer policy of the document, which may be another one by the time of the normal parser's request.
    if response.url_list.len() > 1 && varied_names.iter().any(|name| name == b"referer") {
        return false;
    }
    entry.set_varied_names(varied_names)
}

impl ProcessResponse for SpeculativeResourceFetch {
    fn process_response(&self, _vm: &Vm, response: &CppResponseView) {
        // NB: The normal parser's fetch gets no response it may not use, and fetches on its own. The headers tell, so it
        //     doesn't wait for the body. The speculative fetch goes on, as the HTTP cache may store its response.
        if !normal_parser_may_use(&response.describe_without_body(), &self.entry) {
            self.entry.cancel();
        }
    }
}

impl ProcessResponseConsumeBody for SpeculativeResourceFetch {
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        // NB: A response that the HTTP cache may not store is still the response to this document's one request for the
        //     resource, as it is for a preload link, so it is handed over like any other.
        let BodyBytes::ByteSequence(byte_sequence) = body_bytes else {
            self.entry.cancel();
            return;
        };

        // NB: The scripts that block the parser one after the other would otherwise also compile one after the other. The
        //     entry holds the compilation, so one that no fetch asks for goes with it.
        if let Some(classic_script) = &self.classic_script
            && !self.entry.cancelled()
            && !self.entry.discarded()
        {
            self.entry
                .set_compilation(compile_a_speculatively_fetched_classic_script(
                    vm,
                    &classic_script.request,
                    classic_script.character_encoding,
                    response,
                    byte_sequence,
                ));
        }

        // NB: Keep the filtered response, which main fetch uses as is. Unfiltered, it would be treated as same-origin.
        let preloaded_response = CppResponse::clone_of(response);
        preloaded_response.set_unsafe_body(byte_sequence);

        // NB: As for a preload: a fetch that waits for the entry gets the response now, and otherwise the entry keeps
        //     it for the fetch that consumes it. A cancelled entry takes no response, and an entry gives its response
        //     once. An entry that the parser has discarded in the meantime is in no map, so nothing consumes it.
        if let Some(on_response_available) = self.entry.take_on_response_available() {
            on_response_available.call(Some(&preloaded_response));
        } else if !self.entry.cancelled() {
            self.entry.set_response(preloaded_response);
        }
    }
}

/// Speculatively fetches url the way "fetch a single module script" would for a module script element or a modulepreload
/// link (a CORS-mode request carrying the script fetch options the element's attributes give) — so, the real fetch can
/// use the response. A potential-CORS request won't work here; a module script is always fetched in CORS mode, and a
/// server that only sends Access-Control-Allow-Origin in reply to an Origin header answers a no-cors request without it.
/// So the real fetch, served that response from the HTTP cache, fails its CORS check.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-module-script
fn issue_speculative_module_fetch(
    vm: &Vm,
    document: &CppDocument,
    url: &Url,
    entry: &PreloadScannerEntry<'_>,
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
    //     the response. That fetch runs main fetch's checks before it uses the response it gets from this one.
    // NB: The referrer of a new request is "client".
    let mut request = InfrastructureRequest::new(url.clone());
    request.mode = Mode::Cors;
    request.client = Some(FetchClient::SettingsObject(settings_object));
    request.destination = Some(destination_to_record(destination));
    if matches!(
        destination,
        Destination::Worker | Destination::SharedWorker | Destination::ServiceWorker
    ) {
        request.mode = Mode::SameOrigin;
    }
    // NB: The request has no initiator type: only the fetch that uses the response reports its timing.
    set_up_the_module_script_request(&mut request, &options);

    start_speculative_fetch(vm, document, &request, None);
}

/// https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload
fn issue_speculative_modulepreload_fetch(vm: &Vm, document: &CppDocument, url: &Url, entry: &PreloadScannerEntry<'_>) {
    let destination =
        destination_from_preload_scanner(entry.destination).expect("a modulepreload link has a destination");

    // The link's script fetch options have parser metadata "not-parser-inserted".
    issue_speculative_module_fetch(vm, document, url, entry, destination, ParserMetadata::NotParserInserted);
}

/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
/// A module script element's src is fetched as an external module script graph, whose root request "fetch a single
/// module script" builds with destination "script" — and with parser metadata "parser-inserted", since the parser
/// inserts the element the speculative parser found.
fn issue_speculative_module_script_fetch(vm: &Vm, document: &CppDocument, url: &Url, entry: &PreloadScannerEntry<'_>) {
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
fn warm_up_connection(document: &CppDocument, action: PreloadScannerAction, url: &Url) {
    if document.is_decoded_svg() {
        return;
    }

    // https://html.spec.whatwg.org/multipage/links.html#preconnect
    // https://html.spec.whatwg.org/multipage/links.html#link-type-dns-prefetch:fetch-and-process-the-linked-resource-2
    if action == PreloadScannerAction::Preconnect {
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
        PreloadScannerAction::Base => unreachable!("a base element fetches nothing"),
        PreloadScannerAction::Preconnect | PreloadScannerAction::DnsPrefetch => {
            warm_up_connection(&document, entry.action, url);
        }
        PreloadScannerAction::ModulePreload => issue_speculative_modulepreload_fetch(vm, &document, url, entry),
        PreloadScannerAction::ModuleScript => issue_speculative_module_script_fetch(vm, &document, url, entry),
        PreloadScannerAction::Fetch | PreloadScannerAction::ClassicScript => {
            issue_speculative_fetch(vm, &document, url, entry);
        }
    }
}
