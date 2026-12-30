/*
 * Copyright (c) 2022-2023, networkException <networkexception@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Fetching scripts, https://html.spec.whatwg.org/multipage/webappapis.html#fetching-scripts, and resolving module
//! specifiers, https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-specifier

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use encoding_rs::{Encoding, UTF_8};
use libfetch_rust::infrastructure::http::request::{
    CredentialsMode, Destination as RecordDestination, Mode, Referrer, RequestPolicyContainer, ServiceWorkersMode,
};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, ModuleRequest, ProgramType, Realm, Trace, Utf16View, Vm,
    utf16_formatted,
};
use libtextcodec_rust::encoding_for_label;
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{RustUrl, Url};
use libweb_rust::domurl;
use libwebcommon_rust::fetch::mime::extract_mime_type;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, current_settings_object, on_url, settings_object_argument,
};
use crate::bindings::global_object::{global_object_is_window, realm_window_associated_document};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::realm_data::realm_data;
use crate::dom::document::CppDocument;
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::mime::legacy_extract_an_encoding;
use crate::fetch::infrastructure::http::requests::{
    CppRequest, Destination, InfrastructureRequest, InitiatorType, ParserMetadata, destination_to_record, materialize,
};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::{BodyBytes, CppImmutableBytes, ImmutableBytes};
use crate::fetch::request::{ReferrerPolicy, RequestCredentials, RequestPriority};
use crate::fetch::response::is_ok_status;
use crate::html::cors_setting_attribute::CORSSettingAttribute;
use crate::html::environments::{add_module_to_resolved_module_set, module_type_allowed};
use crate::html::fetch_client::{FetchClient, RawFetchClient};
use crate::html::html_link_element::LinkFetch;
use crate::html::import_map::{ImportMap, ModuleSpecifierMap};
use crate::html::module_loading::{
    ImportedModuleLoad, fetch_the_descendants_of_and_link_a_module_script, module_type_from_module_request,
    on_single_fetch_complete,
};
use crate::html::module_map::{ModuleLocationTuple, ModuleMapEntry, complete_fetch, module_script_in_module_map};
use crate::html::policy_container::CppPolicyContainer;
use crate::html::preload_entry::{PreloadEntryRef, PreloadKey, speculative_preload_entry};
use crate::html::script_compilation::ScriptCompilation;
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::{
    create_a_classic_script, create_a_classic_script_from_compilation, create_a_css_module_script,
    create_a_javascript_module_script, create_a_javascript_module_script_from_compilation, create_a_json_module_script,
    create_a_text_module_script, create_a_webassembly_module_script,
};
use crate::html::worklet::AddModule;

unsafe extern "C" {
    /// The settings object of the HTML::Script.
    fn web_html_script_settings_object(script: *mut c_void) -> *mut c_void;

    /// Runs the steps, an HTML::OnFetchScriptComplete, given the HTML::Script, or null.
    fn web_html_run_on_fetch_script_complete(on_complete: *mut c_void, script: *mut c_void);

    /// Whether the scripts of the document of the settings object fail when their fetch is stopped.
    fn web_html_settings_object_fails_stopped_script_fetches(settings_object: *mut c_void) -> bool;

    /// Runs an HTML::PerformTheFetchHook. The last cell is that of a ProcessResponseConsumeBodySteps.
    fn web_html_run_perform_fetch(
        perform_fetch: *mut c_void,
        request: *mut c_void,
        is_top_level: bool,
        process_response_consume_body: *mut c_void,
    );

    /// Spins the event loop of the settings object, or else pauses it, until `condition` is true for the cell.
    fn web_html_wait_until(
        settings_object: *mut c_void,
        spin: bool,
        cell: *mut c_void,
        condition: unsafe extern "C" fn(*mut c_void) -> bool,
    );

    /// A copy of the policy container of the settings object without the Content Security Policy and the integrity
    /// policies, which the caller gets a reference to.
    fn web_html_world_realm_module_script_policy_container(settings_object: *mut c_void) -> *mut c_void;

    /// The partition that a script compiled from the response is stored in, a string that the caller owns, if the rules
    /// of HTTP caching let a cache store the response, and the request has one.
    fn web_html_compiled_script_cache_partition(
        request: *mut c_void,
        response: *mut c_void,
        partition: *mut usize,
    ) -> bool;

    /// Compiles the script on the thread pool, and runs web_html_script_compiled() with it and the cell, that of an
    /// OffThreadCompilation, on this thread.
    fn web_html_compile_script_on_thread_pool(compilation: *mut c_void, off_thread_compilation: *mut c_void);

    /// Calls `on_url` with the base URL of the HTML::Script, if it has one.
    fn web_html_script_base_url(
        script: *mut c_void,
        base_url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#settings-object
pub(crate) fn settings_object_of_script(script: NonNull<c_void>) -> CppEnvironmentSettingsObject {
    // SAFETY: The script is live, and keeps its settings object alive.
    unsafe { CppEnvironmentSettingsObject::from_raw(web_html_script_settings_object(script.as_ptr())) }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-base-url
pub(crate) fn base_url_of_script(script: NonNull<c_void>) -> Option<Url> {
    let mut base_url: Option<Url> = None;
    // SAFETY: The script is live, and the base URL outlives the call.
    unsafe { web_html_script_base_url(script.as_ptr(), (&raw mut base_url).cast(), on_url) };
    base_url
}

/// onComplete of the script fetching algorithms.
#[derive(Clone, Trace)]
pub(crate) enum OnFetchScriptComplete {
    /// An HTML::OnFetchScriptComplete.
    Cpp(CppCell),
    FinishLoadingImportedModule(Gc<EmbedderCell<ImportedModuleLoad>>),
    FetchDescendantsAndLink(Gc<EmbedderCell<FetchDescendantsAndLink>>),
    Modulepreload(Gc<EmbedderCell<Modulepreload>>),
    FireEventAtLink(LinkFetch),
    AddModule(Gc<EmbedderCell<AddModule>>),
    EmptyAlgorithm,
}

impl OnFetchScriptComplete {
    pub(crate) fn run(&self, vm: &Vm, script: Option<&CppCell>) {
        match self {
            // SAFETY: The steps and the script are live.
            Self::Cpp(on_complete) => unsafe {
                web_html_run_on_fetch_script_complete(
                    on_complete.as_ptr(),
                    script.map_or(core::ptr::null_mut(), CppCell::as_ptr),
                );
            },
            Self::FinishLoadingImportedModule(load) => {
                on_single_fetch_complete(vm, load, script.map(CppCell::non_null));
            }
            Self::FetchDescendantsAndLink(steps) => steps.run(vm, script),
            Self::Modulepreload(steps) => steps.run(vm, script),
            Self::FireEventAtLink(fetch) => fetch.modulepreload_complete(script),
            Self::AddModule(steps) => AddModule::run(*steps, vm, script),
            Self::EmptyAlgorithm => {}
        }
    }
}

/// The steps that fetching a module script graph runs once the single module script is fetched.
#[derive(Trace)]
pub(crate) struct FetchDescendantsAndLink {
    fetch_client: FetchClient,
    #[gc(untraced)]
    destination: Destination,
    perform_fetch: Option<CppCell>,
    on_complete: OnFetchScriptComplete,
}

static FETCH_DESCENDANTS_AND_LINK_CLASS: EmbedderClass<FetchDescendantsAndLink> =
    EmbedderClass::new("HTMLFetchDescendantsAndLink");

impl EmbedderValue for FetchDescendantsAndLink {
    const CLASS: &'static EmbedderClass<Self> = &FETCH_DESCENDANTS_AND_LINK_CLASS;
}

impl FetchDescendantsAndLink {
    fn run(&self, vm: &Vm, result: Option<&CppCell>) {
        // 1. If result is null, run onComplete with null, and abort these steps.
        let Some(result) = result else {
            self.on_complete.run(vm, None);
            return;
        };

        // 2. Fetch the descendants of and link result given fetchClient, destination, and onComplete. If performFetch was
        //    given, pass it along as well.
        fetch_the_descendants_of_and_link_a_module_script(
            vm,
            result,
            &self.fetch_client,
            self.destination,
            self.perform_fetch.as_ref(),
            self.on_complete.clone(),
        );
    }
}

/// The steps that fetching a modulepreload module script graph runs once the single module script is fetched.
#[derive(Trace)]
pub(crate) struct Modulepreload {
    settings_object: CppEnvironmentSettingsObject,
    #[gc(untraced)]
    destination: Destination,
    on_complete: OnFetchScriptComplete,
}

static MODULEPRELOAD_CLASS: EmbedderClass<Modulepreload> = EmbedderClass::new("HTMLModulepreload");

impl EmbedderValue for Modulepreload {
    const CLASS: &'static EmbedderClass<Self> = &MODULEPRELOAD_CLASS;
}

impl Modulepreload {
    fn run(&self, vm: &Vm, result: Option<&CppCell>) {
        // 1. Run onComplete given result.
        self.on_complete.run(vm, result);

        // 2. Assert: settingsObject's global object implements Window.
        assert!(global_object_is_window(self.settings_object.global_object()));

        // 3. If result is not null, optionally fetch the descendants of and link result given settingsObject,
        //    destination, and an empty algorithm.
        if let Some(result) = result {
            fetch_the_descendants_of_and_link_a_module_script(
                vm,
                result,
                &FetchClient::SettingsObject(self.settings_object.clone()),
                self.destination,
                None,
                OnFetchScriptComplete::EmptyAlgorithm,
            );
        }
    }
}

/// Runs performFetch, if given, with the request, isTopLevel and processResponseConsumeBody, and otherwise fetches the
/// request with processResponseConsumeBody.
fn perform_fetch_or_fetch(
    settings_object: &CppEnvironmentSettingsObject,
    request: &CppRequest,
    perform_fetch: Option<&CppCell>,
    is_top_level: bool,
    process_response_consume_body: ProcessResponseConsumeBodySteps,
    body_intent: BodyIntent,
    use_parallel_queue: UseParallelQueue,
) -> Option<CppFetchController> {
    if let Some(perform_fetch) = perform_fetch {
        // SAFETY: The hook, the request and the cell are live.
        unsafe {
            web_html_run_perform_fetch(
                perform_fetch.as_ptr(),
                request.as_ptr(),
                is_top_level,
                process_response_consume_body.as_ptr(),
            );
        }
        return None;
    }
    let algorithms = FetchAlgorithms {
        process_response_consume_body: Some(process_response_consume_body),
        ..FetchAlgorithms::new(body_intent)
    };
    Some(fetch(settings_object, request, &algorithms, use_parallel_queue))
}

// AD-HOC: A document's abort stops the fetches of its scripts, and a stopped fetch never completes, so the end of its
//         parser waits for ever for a deferred script whose fetch was stopped after the parser reached it. For a
//         document whose script-inserted scripts wait for that end, such a script completes with no result, so that
//         the end fires its error event, runs the fetched scripts after it in order and finishes, as other browsers do.
//         The completion is a task of its own, so that no script runs inside the abort, and it does nothing for a
//         document that the abort was part of leaving, as by a navigation or as it is destroyed.
fn stopped_script_fetches_fail(settings_object: &CppEnvironmentSettingsObject) -> bool {
    // SAFETY: The settings object is live.
    unsafe { web_html_settings_object_fails_stopped_script_fetches(settings_object.as_ptr()) }
}

/// The partition and the URL without its fragment that a script compiled from the response is stored under, if it is.
fn compiled_script_cache_key(
    request: &CppRequest,
    url: &Url,
    response: &CppResponseView,
) -> Option<(Utf16String, Utf16String)> {
    let mut partition = 0;
    // SAFETY: The request and the response are live, and LibWeb hands over the partition if it returns true.
    let partition = unsafe {
        web_html_compiled_script_cache_partition(request.as_ptr(), response.as_ptr(), &raw mut partition)
            .then(|| Utf16String::from_raw_owned(partition))
    }?;
    Some((partition, Utf16String::from_utf8(url.serialize(ExcludeFragment::Yes))))
}

/// A script that is created once its source text is compiled.
#[derive(Trace)]
struct CompiledScript {
    #[gc(untraced)]
    compilation: RefCell<Option<Box<ScriptCompilation>>>,
    settings_object: CppEnvironmentSettingsObject,
    #[gc(untraced)]
    filename: Utf16String,
    #[gc(untraced)]
    base_url: Url,
    #[gc(untraced)]
    options: ScriptFetchOptions,
    kind: CompiledScriptKind,
}

#[derive(Trace)]
enum CompiledScriptKind {
    Classic {
        #[gc(untraced)]
        muted_errors: bool,
        on_complete: CppCell,
    },
    Module {
        module_map_realm: Gc<Realm>,
        location: ModuleLocationTuple,
        world_realm: Option<Gc<Realm>>,
    },
}

static COMPILED_SCRIPT_CLASS: EmbedderClass<CompiledScript> = EmbedderClass::new("HTMLCompiledScript");

impl EmbedderValue for CompiledScript {
    const CLASS: &'static EmbedderClass<Self> = &COMPILED_SCRIPT_CLASS;
}

/// A compilation on the thread pool.
#[derive(Trace)]
struct OffThreadCompilation {
    /// The script that is created once this compiled. A speculative compilation has none until a fetch asks for it.
    script: GcRefCell<Option<Gc<EmbedderCell<CompiledScript>>>>,

    /// The compilation, if it compiled before it had a script.
    #[gc(untraced)]
    compiled: RefCell<Option<Box<ScriptCompilation>>>,
}

static OFF_THREAD_COMPILATION_CLASS: EmbedderClass<OffThreadCompilation> =
    EmbedderClass::new("HTMLOffThreadCompilation");

impl EmbedderValue for OffThreadCompilation {
    const CLASS: &'static EmbedderClass<Self> = &OFF_THREAD_COMPILATION_CLASS;
}

impl OffThreadCompilation {
    fn start(
        vm: &Vm,
        compilation: Box<ScriptCompilation>,
        script: Option<Gc<EmbedderCell<CompiledScript>>>,
    ) -> Gc<EmbedderCell<Self>> {
        let off_thread_compilation = OFF_THREAD_COMPILATION_CLASS.allocate(vm, |_| Self {
            script: GcRefCell::new(script),
            compiled: RefCell::new(None),
        });
        // SAFETY: LibWeb takes the compilation, and keeps the cell alive until it is compiled.
        unsafe {
            web_html_compile_script_on_thread_pool(
                Box::into_raw(compilation).cast(),
                off_thread_compilation.as_ptr().cast(),
            );
        }
        off_thread_compilation
    }

    /// Creates the script from this, which has none yet, once it compiled.
    fn create_script(&self, vm: &Vm, script: Gc<EmbedderCell<CompiledScript>>) {
        match self.compiled.take() {
            Some(compilation) => on_compiled(vm, compilation, script),
            None => {
                self.script.replace(Some(script));
            }
        }
    }
}

/// The compilation of a classic script that the speculative HTML parser fetched, for the fetch of the normal parser.
#[derive(Trace)]
pub(crate) struct SpeculativeCompilation {
    compilation: Gc<EmbedderCell<OffThreadCompilation>>,
    /// The body and the encoding that the source text was decoded from.
    #[gc(untraced)]
    body_bytes: CppImmutableBytes,
    #[gc(untraced)]
    character_encoding: &'static Encoding,
    /// The partition and the URL that the compiled script is stored under.
    #[gc(untraced)]
    cache_key: Option<(Utf16String, Utf16String)>,
}

static SPECULATIVE_COMPILATION_CLASS: EmbedderClass<SpeculativeCompilation> =
    EmbedderClass::new("HTMLSpeculativeCompilation");

impl EmbedderValue for SpeculativeCompilation {
    const CLASS: &'static EmbedderClass<Self> = &SPECULATIVE_COMPILATION_CLASS;
}

impl SpeculativeCompilation {
    /// Whether compiling the body in the encoding, to be stored under the cache key, would give the same.
    fn is_of(
        &self,
        body_bytes: &[u8],
        character_encoding: &'static Encoding,
        cache_key: Option<&(Utf16String, Utf16String)>,
    ) -> bool {
        self.character_encoding == character_encoding
            && self.cache_key.as_ref() == cache_key
            && self.body_bytes.as_slice() == body_bytes
    }
}

/// Starts compiling the response of a speculative fetch, whose fallback encoding is `character_encoding`, unless the
/// cache of compiled scripts has it. The fetch of the normal parser decides everything else about the script.
pub(crate) fn compile_a_speculatively_fetched_classic_script(
    vm: &Vm,
    request: &CppRequest,
    character_encoding: &'static Encoding,
    response: &CppResponseView,
    body_bytes: &ImmutableBytes,
) -> Option<Gc<EmbedderCell<SpeculativeCompilation>>> {
    let described = response.describe_without_body();
    let mime_type = extract_mime_type(&*described.unsafe_response().header_list.borrow());
    let character_encoding = legacy_extract_an_encoding(mime_type.as_ref(), character_encoding);
    let (source_text, _, _) = character_encoding.decode(body_bytes.as_slice());

    let request_url = request.parsed_url();
    let cache_key = compiled_script_cache_key(request, &request_url, &response.unsafe_response());
    let compilation = ScriptCompilation::start(
        Utf16String::from_utf8(request_url.as_str()),
        Utf16String::from_utf8(&source_text),
        ProgramType::Script,
        1,
        cache_key.clone(),
    );
    if !compilation.needs_compiling() {
        return None;
    }
    let compilation = OffThreadCompilation::start(vm, compilation, None);
    Some(SPECULATIVE_COMPILATION_CLASS.allocate(vm, |_| SpeculativeCompilation {
        compilation,
        body_bytes: CppImmutableBytes::from_lent(body_bytes),
        character_encoding,
        cache_key,
    }))
}

/// Creates the script in a task of the settings object's global once its source text is compiled on the thread pool.
fn compile_off_thread(vm: &Vm, compilation: Box<ScriptCompilation>, script: Gc<EmbedderCell<CompiledScript>>) {
    if !compilation.needs_compiling() {
        on_compiled(vm, compilation, script);
        return;
    }

    OffThreadCompilation::start(vm, compilation, Some(script));
}

fn on_compiled(vm: &Vm, mut compilation: Box<ScriptCompilation>, script: Gc<EmbedderCell<CompiledScript>>) {
    compilation.finish();
    *script.compilation.borrow_mut() = Some(compilation);

    // NB: The script runs in a task, so that the microtasks it queues are drained after it, and never beside a rendering
    //     update in flight that holds back the tasks of its document.
    queue_a_global_task(
        vm,
        script.settings_object.global_object(),
        TaskSource::Networking,
        script,
        create_compiled_script,
    );
}

/// Runs once a compilation compiled on the thread pool, for C++, which gives up the compilation.
///
/// # Safety
///
/// `compilation` must be the compilation that OffThreadCompilation::start() handed over with `off_thread_compilation`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_compiled(
    off_thread_compilation: NonNull<c_void>,
    compilation: *mut ScriptCompilation,
) {
    // SAFETY: Guaranteed by the caller, which keeps the cell alive.
    let (compilation, off_thread_compilation) = unsafe {
        (
            Box::from_raw(compilation),
            Gc::<EmbedderCell<OffThreadCompilation>>::from_non_null(off_thread_compilation.cast()),
        )
    };
    match off_thread_compilation.script.replace(None) {
        Some(script) => on_compiled(Vm::of_this_thread(), compilation, script),
        None => {
            off_thread_compilation.compiled.replace(Some(compilation));
        }
    }
}

fn create_compiled_script(vm: &Vm, script: Gc<EmbedderCell<CompiledScript>>) {
    let compilation = *script.compilation.take().expect("the script compiled");
    match &script.kind {
        CompiledScriptKind::Classic {
            muted_errors,
            on_complete,
        } => {
            let classic_script = create_a_classic_script_from_compilation(
                vm,
                script.filename.clone(),
                compilation,
                &script.settings_object,
                script.base_url.clone(),
                script.options.clone(),
                *muted_errors,
                None,
            );
            OnFetchScriptComplete::Cpp(on_complete.clone()).run(vm, Some(&classic_script));
        }
        CompiledScriptKind::Module {
            module_map_realm,
            location,
            world_realm,
        } => {
            let module_script = create_a_javascript_module_script_from_compilation(
                vm,
                script.filename.clone(),
                compilation,
                &script.settings_object,
                &script.base_url,
                script.options.clone(),
                *world_realm,
            );
            complete_fetch(vm, *module_map_realm, location, Some(&module_script));
        }
    }
}

/// https://encoding.spec.whatwg.org/#utf-8-decode
fn utf8_decode(bytes: &[u8]) -> Utf16String {
    let (text, _) = UTF_8.decode_with_bom_removal(bytes);
    Utf16String::from_utf8(&text)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#set-up-the-classic-script-request
fn set_up_the_classic_script_request(request: &mut InfrastructureRequest, options: &ScriptFetchOptions) {
    // Set request's cryptographic nonce metadata to options's cryptographic nonce, its integrity metadata to options's
    // integrity metadata, its parser metadata to options's parser metadata, its referrer policy to options's referrer
    // policy, its render-blocking to options's render-blocking, and its priority to options's fetch priority.
    request.cryptographic_nonce_metadata = options.cryptographic_nonce.clone();
    request.integrity_metadata = options.integrity_metadata.clone();
    request.parser_metadata = Some(options.parser_metadata);
    request.referrer_policy = options.referrer_policy.to_record();
    request.render_blocking = options.render_blocking;
    request.priority = options.fetch_priority.to_record();
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#set-up-the-module-script-request
pub(crate) fn set_up_the_module_script_request(request: &mut InfrastructureRequest, options: &ScriptFetchOptions) {
    // Set request's cryptographic nonce metadata to options's cryptographic nonce, its integrity metadata to options's
    // integrity metadata, its parser metadata to options's parser metadata, its credentials mode to options's credentials
    // mode, its referrer policy to options's referrer policy, its render-blocking to options's render-blocking, and its
    // priority to options's fetch priority.
    request.cryptographic_nonce_metadata = options.cryptographic_nonce.clone();
    request.integrity_metadata = options.integrity_metadata.clone();
    request.parser_metadata = Some(options.parser_metadata);
    request.credentials_mode = options.credentials_mode.to_record();
    request.referrer_policy = options.referrer_policy.to_record();
    request.render_blocking = options.render_blocking;
    request.priority = options.fetch_priority.to_record();
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#get-the-descendant-script-fetch-options
pub(crate) fn get_the_descendant_script_fetch_options(
    vm: &Vm,
    original_options: &ScriptFetchOptions,
    url: &Url,
    settings_object: &CppEnvironmentSettingsObject,
    world_realm: Option<Gc<Realm>>,
) -> ScriptFetchOptions {
    // 1. Let newOptions be a copy of originalOptions.
    let mut new_options = original_options.clone();

    // 2. Let integrity be the result of resolving a module integrity metadata with url and settingsObject.
    // INTEROP: The integrity metadata of the page's import map, like the rest of the import map, does not govern the
    //          modules that script of a wrapper world other than the main one imports.
    let integrity = if world_realm.is_some() {
        Utf16String::default()
    } else {
        resolve_a_module_integrity_metadata(vm, url, settings_object.realm())
    };

    // 3. Set newOptions's integrity metadata to integrity.
    new_options.integrity_metadata = integrity;

    // 4. Set newOptions's fetch priority to "auto".
    new_options.fetch_priority = RequestPriority::Auto;

    // 5. Return newOptions.
    new_options
}

/// Returns the URL, or the message of the TypeError that the algorithm throws.
/// https://html.spec.whatwg.org/multipage/webappapis.html#resolve-a-module-specifier
pub(crate) fn resolve_a_module_specifier(
    vm: &Vm,
    referring_script: Option<NonNull<c_void>>,
    specifier: Utf16View<'_>,
    world_realm: Option<Gc<Realm>>,
) -> Result<Url, Utf16String> {
    // 1. Let settingsObject and baseURL be null.
    let (settings_object, base_url) = match referring_script {
        // 2. If referringScript is not null, then:
        Some(referring_script) => (
            // 1. Set settingsObject to referringScript's settings object.
            settings_object_of_script(referring_script),
            // 2. Set baseURL to referringScript's base URL.
            base_url_of_script(referring_script).expect("a script that imports modules has a base URL"),
        ),
        // 3. Otherwise:
        None => {
            // 1. Assert: there is a current realm.
            // NB: current_settings_object() asserts this.

            // 2. Set settingsObject to the current settings object.
            let settings_object = current_settings_object(vm);

            // 3. Set baseURL to settingsObject's API base URL.
            let base_url = settings_object.api_base_url();
            (settings_object, base_url)
        }
    };

    // INTEROP: Script of a wrapper world other than the main one, such as the content script of an extension, resolves
    //          its specifiers without the import maps of the page, which only govern the page's own script, and they do
    //          not add to the page's resolved module set.
    let is_of_another_world = world_realm.is_some();

    // 4. Let importMap be an empty import map.
    let empty_import_map = ImportMap::default();

    // 5. If settingsObject's global object implements Window, then set importMap to settingsObject's global object's
    //    import map.
    // NB: Only a Window's import map is ever modified from the initial empty one.
    let data = realm_data(vm, settings_object.realm());
    let import_map_of_global = data.import_map.borrow();
    let import_map = if is_of_another_world {
        &empty_import_map
    } else {
        &*import_map_of_global
    };

    // 6. Let serializedBaseURL be baseURL, serialized.
    let serialized_base_url = Utf16String::from_utf8(base_url.as_str());

    // 7. Let asURL be the result of resolving a URL-like module specifier given specifier and baseURL.
    let as_url = resolve_a_url_like_module_specifier(specifier, &base_url);

    // 8. Let normalizedSpecifier be the serialization of asURL, if asURL is non-null; otherwise, specifier.
    let normalized_specifier = match &as_url {
        Some(as_url) => Utf16String::from_utf8(as_url.as_str()),
        None => specifier.to_utf16_string(),
    };

    // 9. Let result be a URL-or-null, initially null.
    let mut result = None;

    // 10. For each scopePrefix → scopeImports of importMap's scopes:
    for (scope_prefix, scope_imports) in &import_map.scopes {
        // 1. If scopePrefix is serializedBaseURL, or if scopePrefix ends with U+002F (/) and scopePrefix is a code unit
        //    prefix of serializedBaseURL, then:
        if scope_prefix.applies_to(&serialized_base_url) {
            // 1. Let scopeImportsMatch be the result of resolving an imports match given normalizedSpecifier, asURL, and
            //    scopeImports.
            let scope_imports_match = resolve_an_imports_match(&normalized_specifier, as_url.as_ref(), scope_imports)?;

            // 2. If scopeImportsMatch is not null, then set result to scopeImportsMatch, and break.
            if scope_imports_match.is_some() {
                result = scope_imports_match;
                break;
            }
        }
    }

    // 11. If result is null, set result to the result of resolving an imports match given normalizedSpecifier, asURL,
    //     and importMap's imports.
    if result.is_none() {
        result = resolve_an_imports_match(&normalized_specifier, as_url.as_ref(), &import_map.imports)?;
    }

    // 12. If result is null, set it to asURL.
    // NOTE: By this point, if result was null, specifier wasn't remapped to anything by importMap, but it might have
    //       been able to be turned into a URL.
    let result = result.or_else(|| as_url.clone());

    // 13. If result is not null, then:
    if let Some(result) = result {
        // 1. Add module to resolved module set given settingsObject, serializedBaseURL, normalizedSpecifier, and asURL.
        if !is_of_another_world {
            add_module_to_resolved_module_set(
                vm,
                &settings_object,
                serialized_base_url,
                normalized_specifier,
                as_url.as_ref(),
            );
        }

        // 2. Return result.
        return Ok(result);
    }

    // 14. Throw a TypeError indicating that specifier was a bare specifier, but was not remapped to anything by
    //     importMap.
    Err(utf16_formatted(
        "Failed to resolve non relative module specifier '{}' from an import map.",
        &[&specifier],
    ))
}

/// Returns the URL or null, or the message of the TypeError that the algorithm throws.
/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-an-imports-match
fn resolve_an_imports_match(
    normalized_specifier: &Utf16String,
    as_url: Option<&Url>,
    specifier_map: &ModuleSpecifierMap,
) -> Result<Option<Url>, Utf16String> {
    let normalized_specifier = Utf16View::of_string(normalized_specifier);
    let blocked_by_a_null_entry = |specifier_key: Utf16View<'_>| {
        utf16_formatted(
            "Import resolution of '{}' was blocked by a null entry.",
            &[&specifier_key],
        )
    };

    // 1. For each specifierKey → resolutionResult of specifierMap:
    for (specifier_key, resolution_result) in specifier_map {
        // 1. If specifierKey is normalizedSpecifier, then:
        if specifier_key.view() == normalized_specifier {
            // 1. If resolutionResult is null, then throw a TypeError indicating that resolution of specifierKey was
            //    blocked by a null entry.
            let Some(resolution_result) = resolution_result else {
                return Err(blocked_by_a_null_entry(specifier_key.view()));
            };

            // 2. Assert: resolutionResult is a URL.
            // 3. Return resolutionResult.
            return Ok(Some(resolution_result.clone()));
        }

        // 2. If all of the following are true:
        //    - specifierKey ends with U+002F (/);
        //    - specifierKey is a code unit prefix of normalizedSpecifier; and
        //    - either asURL is null, or asURL is special,
        //    then:
        if specifier_key.ends_with_slash()
            && normalized_specifier.starts_with(specifier_key.view())
            && as_url.is_none_or(Url::is_special)
        {
            // 1. If resolutionResult is null, then throw a TypeError indicating that the resolution of specifierKey was
            //    blocked by a null entry.
            let Some(resolution_result) = resolution_result else {
                return Err(blocked_by_a_null_entry(specifier_key.view()));
            };

            // 2. Assert: resolutionResult is a URL.
            // 3. Let afterPrefix be the portion of normalizedSpecifier after the initial specifierKey prefix.
            // FIXME: Clarify if this is meant by the portion after the initial specifierKey prefix.
            let prefix_length = specifier_key.view().length_in_code_units();
            let after_prefix = normalized_specifier.substring_view(
                prefix_length,
                normalized_specifier.length_in_code_units() - prefix_length,
            );

            // 4. Assert: resolutionResult, serialized, ends with U+002F (/), as enforced during parsing.
            assert!(resolution_result.as_str().ends_with('/'));

            // 5. Let url be the result of URL parsing afterPrefix with resolutionResult.
            // 6. If url is failure, then throw a TypeError indicating that resolution of normalizedSpecifier was
            //    blocked since the afterPrefix portion could not be URL-parsed relative to the resolutionResult mapped
            //    to by the specifierKey prefix.
            // 7. Assert: url is a URL.
            let Some(url) = domurl::parse(after_prefix.as_units(), Some(resolution_result.as_url_ref()), None) else {
                return Err(utf16_formatted(
                    "Could not resolve '{}' as the after prefix portion could not be URL-parsed.",
                    &[&normalized_specifier],
                ));
            };

            // 8. If the serialization of resolutionResult is not a code unit prefix of the serialization of url, then
            //    throw a TypeError indicating that the resolution of normalizedSpecifier was blocked due to it
            //    backtracking above its prefix specifierKey.
            if !url.as_str().starts_with(resolution_result.as_str()) {
                return Err(utf16_formatted(
                    "Could not resolve '{}' as it backtracks above its prefix specifierKey.",
                    &[&normalized_specifier],
                ));
            }

            // 9. Return url.
            return Ok(Some(url));
        }
    }

    // 2. Return null.
    Ok(None)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-url-like-module-specifier
pub(crate) fn resolve_a_url_like_module_specifier(specifier: Utf16View<'_>, base_url: &Url) -> Option<Url> {
    // 1. If specifier starts with "/", "./", or "../", then:
    let starts_with = |prefix: &'static [u8]| specifier.starts_with(Utf16View::Ascii(prefix));
    if starts_with(b"/") || starts_with(b"./") || starts_with(b"../") {
        // 1. Let url be the result of URL parsing specifier with baseURL.
        let url = domurl::parse(specifier.as_units(), Some(base_url.as_url_ref()), None);

        // 2. If url is failure, then return null.
        let url = url?;

        // 3. Return url.
        return Some(url);
    }

    // 2. Let url be the result of URL parsing specifier (with no base URL).
    let url = domurl::parse(specifier.as_units(), None, None);

    // 3. If url is failure, then return null.
    let url = url?;

    // 4. Return url.
    Some(url)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata
pub(crate) fn resolve_a_module_integrity_metadata(vm: &Vm, url: &Url, settings_object_realm: Gc<Realm>) -> Utf16String {
    // 1. Let map be settingsObject's global object's import map.
    let data = realm_data(vm, settings_object_realm);
    let map = data.import_map.borrow();

    // 2. If map's integrity[url] does not exist, then return the empty string.
    // 3. Return map's integrity[url].
    map.integrity
        .get(url)
        .cloned()
        .unwrap_or_else(|| Utf16String::from_utf8(""))
}

/// Resolves a module integrity metadata, as a raw AK::Utf16String that the caller owns.
/// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata
///
/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_resolve_a_module_integrity_metadata(
    url: &RustUrl,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> usize {
    let (vm, realm) = settings_object_argument(settings_object);
    // SAFETY: The caller lends a valid URL.
    let url = unsafe { url.to_url() };
    resolve_a_module_integrity_metadata(vm, &url, realm).into_raw()
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#create-a-potential-cors-request
/// NB: The only caller that sets the same-origin fallback flag is the track element, which takes step 2 itself.
pub(crate) fn create_a_potential_cors_request(
    url: &Url,
    destination: Option<Destination>,
    cors_attribute_state: CORSSettingAttribute,
) -> InfrastructureRequest {
    // 1. Let mode be "no-cors" if corsAttributeState is No CORS, and "cors" otherwise.
    let mode = if matches!(cors_attribute_state, CORSSettingAttribute::NoCORS) {
        Mode::NoCors
    } else {
        Mode::Cors
    };

    // 2. If same-origin fallback flag is set and mode is "no-cors", set mode to "same-origin".

    // 3. Let credentialsMode be "include".
    // 4. If corsAttributeState is Anonymous, set credentialsMode to "same-origin".
    let credentials_mode = if matches!(cors_attribute_state, CORSSettingAttribute::Anonymous) {
        CredentialsMode::SameOrigin
    } else {
        CredentialsMode::Include
    };

    // 5. Return a new request whose URL is url, destination is destination, mode is mode, credentials mode is
    //    credentialsMode, and whose use-URL-credentials flag is set.
    let mut request = InfrastructureRequest::new(url.clone());
    request.destination = destination.map(destination_to_record);
    request.mode = mode;
    request.credentials_mode = credentials_mode;
    request.use_url_credentials = true;
    request
}

#[derive(Trace)]
struct ClassicScriptFetch {
    #[gc(untraced)]
    request: CppRequest,
    settings_object: CppEnvironmentSettingsObject,
    #[gc(untraced)]
    options: ScriptFetchOptions,
    #[gc(untraced)]
    character_encoding: &'static Encoding,
    /// The entry that offers this the response of a speculative fetch, if there is one.
    speculative_preload_entry: Option<PreloadEntryRef>,
    on_complete: CppCell,
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-script
fn fetch_a_classic_script(
    vm: &Vm,
    url: &Url,
    settings_object: &CppEnvironmentSettingsObject,
    options: ScriptFetchOptions,
    cors_setting: CORSSettingAttribute,
    character_encoding: &'static Encoding,
    on_complete: CppCell,
) {
    // 1. Let request be the result of creating a potential-CORS request given url, "script", and CORS setting.
    let mut request = create_a_potential_cors_request(url, Some(Destination::Script), cors_setting);

    // 2. Set request's client to settings object.
    request.client = Some(FetchClient::SettingsObject(settings_object.clone()));

    // 3. Set request's initiator type to "script".
    request.initiator_type = Some(InitiatorType::Script);

    // 4. Set up the classic script request given request and options.
    set_up_the_classic_script_request(&mut request, &options);

    // NB: Fetching the request takes the entry out of the map.
    let speculative_preload_entry = global_object_is_window(settings_object.global_object())
        .then(|| realm_window_associated_document(settings_object.realm()))
        // SAFETY: The Window keeps its associated document alive.
        .map(|document| unsafe { CppDocument::from_raw(document) })
        .and_then(|document| speculative_preload_entry(&document, &PreloadKey::create(&request)));
    let request = materialize(&request);

    // 5. Fetch request with the following processResponseConsumeBody steps given response response and null, failure,
    //    or a byte sequence bodyBytes:
    // NB: ClassicScriptFetch::process_response() runs these steps.
    let process_response_consume_body = ProcessResponseConsumeBodySteps::new(
        vm,
        ClassicScriptFetch {
            request: request.clone(),
            settings_object: settings_object.clone(),
            options,
            character_encoding,
            speculative_preload_entry,
            on_complete,
        },
    );
    let algorithms = FetchAlgorithms {
        process_response_consume_body: Some(process_response_consume_body),
        ..FetchAlgorithms::new(BodyIntent::ConsumeForCallback)
    };
    let controller = fetch(settings_object, &request, &algorithms, UseParallelQueue::No);
    process_response_consume_body.process_stop_if_stopped_first(vm, &controller);
}

impl ProcessResponseConsumeBody for ClassicScriptFetch {
    fn process_stop(&self, vm: &Vm, steps: ProcessResponseConsumeBodySteps) {
        queue_a_global_task(
            vm,
            self.settings_object.global_object(),
            TaskSource::Networking,
            (self.settings_object.clone(), self.on_complete.clone(), steps),
            |vm, (settings_object, on_complete, steps)| {
                if stopped_script_fetches_fail(&settings_object) && steps.complete_stopped() {
                    OnFetchScriptComplete::Cpp(on_complete).run(vm, None);
                }
            },
        );
    }

    /// Step 5 of https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-script
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        // NB: Whether response was CORS-cross-origin must be determined before unwrapping it, since the internal
        //     response of an opaque filtered response is never CORS-cross-origin itself.
        let described = response.describe();
        let response_was_cors_cross_origin = described.is_cors_cross_origin();

        // 1. Set response to response's unsafe response.
        let response = response.unsafe_response();
        let record = described.unsafe_response();

        // 2. If either of the following conditions are met:
        // - bodyBytes is null or failure; or
        // - response's status is not an ok status,
        let Some(body_bytes) = body_bytes.byte_sequence().filter(|_| is_ok_status(record.status)) else {
            // then run onComplete given null, and abort these steps.
            OnFetchScriptComplete::Cpp(self.on_complete.clone()).run(vm, None);
            return;
        };

        // 3. Let potentialMIMETypeForEncoding be the result of extracting a MIME type given response's header list.
        let potential_mime_type_for_encoding = extract_mime_type(&*record.header_list.borrow());

        // 4. Set character encoding to the result of legacy extracting an encoding given potentialMIMETypeForEncoding
        //    and character encoding.
        let character_encoding =
            legacy_extract_an_encoding(potential_mime_type_for_encoding.as_ref(), self.character_encoding);

        // 6. Let muted errors be true if response was CORS-cross-origin, and false otherwise.
        let muted_errors = response_was_cors_cross_origin;

        // 7. Let script be the result of creating a classic script given source text, settings object's realm,
        //    response's URL, options, and muted errors.
        // 8. Run onComplete given script.
        // NB: The filename is the request's URL. The response's URL could reveal where a cross-origin request was
        //     redirected.
        let request_url = self.request.parsed_url();
        let filename = Utf16String::from_utf8(request_url.as_str());
        let cache_key = compiled_script_cache_key(&self.request, &request_url, &response);
        let script = COMPILED_SCRIPT_CLASS.allocate(vm, |_| CompiledScript {
            compilation: RefCell::new(None),
            settings_object: self.settings_object.clone(),
            filename: filename.clone(),
            base_url: record.url().cloned().unwrap_or_default(),
            options: self.options.clone(),
            kind: CompiledScriptKind::Classic {
                muted_errors,
                on_complete: self.on_complete.clone(),
            },
        });

        // OPTIMIZATION: The speculative HTML parser may have started to compile the script when it fetched the response.
        if let Some(speculative) = self
            .speculative_preload_entry
            .and_then(|entry| entry.take_compilation())
            && speculative.is_of(body_bytes, character_encoding, cache_key.as_ref())
        {
            speculative.compilation.create_script(vm, script);
            return;
        }

        // 5. Let source text be the result of decoding bodyBytes to Unicode, using character encoding as the fallback
        //    encoding.
        // NB: This is out of order, as a script that compiled already needs no source text.
        let (source_text, _, _) = character_encoding.decode(body_bytes);

        let compilation = ScriptCompilation::start(
            filename,
            Utf16String::from_utf8(&source_text),
            ProgramType::Script,
            1,
            cache_key,
        );
        compile_off_thread(vm, compilation, script);
    }
}

/// Fetches a classic script, for C++, which gives up the options.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-script
///
/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_fetch_a_classic_script(
    url: &RustUrl,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    options: ScriptFetchOptions,
    cors_setting: CORSSettingAttribute,
    character_encoding: LentUtf16String<'_>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    let character_encoding = encoding_for_label(character_encoding.to_utf16_string().as_units())
        .expect("the character encoding is an encoding");
    fetch_a_classic_script(
        settings_object.vm(),
        // SAFETY: The caller lends a valid URL.
        &unsafe { url.to_url() },
        &CppEnvironmentSettingsObject::from_lent(settings_object),
        options,
        cors_setting,
        character_encoding,
        CppCell::from_lent(on_complete),
    );
}

#[derive(Trace)]
struct ClassicWorkerScriptFetch {
    settings_object: CppEnvironmentSettingsObject,
    on_complete: CppCell,
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
fn fetch_a_classic_worker_script(
    vm: &Vm,
    url: &Url,
    fetch_client: &FetchClient,
    destination: Destination,
    settings_object: &CppEnvironmentSettingsObject,
    perform_fetch: Option<&CppCell>,
    on_complete: CppCell,
) {
    // 1. Let request be a new request whose URL is url, client is fetchClient, destination is destination, initiator
    //    type is "other", mode is "same-origin", credentials mode is "same-origin", parser metadata is
    //    "not-parser-inserted", and whose use-URL-credentials flag is set.
    let mut request = InfrastructureRequest::new(url.clone());
    request.client = Some(fetch_client.clone());
    request.destination = Some(destination_to_record(destination));
    request.initiator_type = Some(InitiatorType::Other);
    request.mode = Mode::SameOrigin;
    request.credentials_mode = CredentialsMode::SameOrigin;
    request.parser_metadata = Some(ParserMetadata::NotParserInserted);
    request.use_url_credentials = true;
    let request = materialize(&request);

    // 2. If performFetch was given, run performFetch with request, true, and with processResponseConsumeBody as defined
    //    below.
    //    Otherwise, fetch request with processResponseConsumeBody set to processResponseConsumeBody as defined below.
    let process_response_consume_body = ProcessResponseConsumeBodySteps::new(
        vm,
        ClassicWorkerScriptFetch {
            settings_object: settings_object.clone(),
            on_complete,
        },
    );
    perform_fetch_or_fetch(
        settings_object,
        &request,
        perform_fetch,
        true,
        process_response_consume_body,
        BodyIntent::ConsumeForCallback,
        UseParallelQueue::No,
    );
}

impl ProcessResponseConsumeBody for ClassicWorkerScriptFetch {
    /// processResponseConsumeBody of https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        let on_complete = OnFetchScriptComplete::Cpp(self.on_complete.clone());

        // 1. Set response to response's unsafe response.
        let described = response.describe();
        let response = described.unsafe_response();

        // 2. If either of the following conditions are met:
        // - bodyBytes is null or failure; or
        // - response's status is not an ok status,
        let Some(body_bytes) = body_bytes.byte_sequence().filter(|_| is_ok_status(response.status)) else {
            // then run onComplete given null, and abort these steps.
            on_complete.run(vm, None);
            return;
        };

        // 3. If all of the following are true:
        // - response's URL's scheme is an HTTP(S) scheme; and
        // - the result of extracting a MIME type from response's header list is not a JavaScript MIME type,
        let response_url = response.url().cloned();
        if let Some(response_url) = &response_url
            && matches!(response_url.scheme(), "http" | "https")
        {
            let mime_type = extract_mime_type(&*response.header_list.borrow());
            if !mime_type
                .as_ref()
                .is_some_and(|mime_type| mime_type.essence().is_javascript())
            {
                ak::dbgln!(
                    "Invalid non-javascript mime type \"{}\" for worker script at {}",
                    mime_type.map_or_else(|| "unknown".to_owned(), |mime_type| mime_type.serialize()),
                    response_url.as_str()
                );

                // then run onComplete given null, and abort these steps.
                on_complete.run(vm, None);
                return;
            }
        }
        // NOTE: Other fetch schemes are exempted from MIME type checking for historical web-compatibility reasons. We
        //       might be able to tighten this in the future; see https://github.com/whatwg/html/issues/3255.

        // 4. Let sourceText be the result of UTF-8 decoding bodyBytes.
        let source_text = utf8_decode(body_bytes);

        // 5. Let script be the result of creating a classic script using sourceText, settingsObject, response's URL, and
        //    the default script fetch options.
        let response_url = response_url.unwrap_or_default();
        let script = create_a_classic_script(
            vm,
            Utf16String::from_utf8(response_url.as_str()),
            source_text,
            &self.settings_object,
            response_url,
            ScriptFetchOptions::default(),
            false,
            1,
            false,
            None,
        );

        // 6. Run onComplete given script.
        on_complete.run(vm, Some(&script));
    }
}

/// Fetches a classic worker script, for C++, which passes a perform the fetch hook or null.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
///
/// # Safety
///
/// `url` must be a valid URL, the member of `fetch_client` that is not null live, and `perform_fetch` null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_fetch_a_classic_worker_script(
    url: &RustUrl,
    fetch_client: RawFetchClient,
    destination: Destination,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    perform_fetch: Option<&LentCppCell<cpp_class::Cell>>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    // SAFETY: Guaranteed by the caller.
    let (url, fetch_client) = unsafe { (url.to_url(), FetchClient::from_raw(&fetch_client)) };
    fetch_a_classic_worker_script(
        settings_object.vm(),
        &url,
        &fetch_client,
        destination,
        &CppEnvironmentSettingsObject::from_lent(settings_object),
        perform_fetch.map(CppCell::from_lent).as_ref(),
        CppCell::from_lent(on_complete),
    );
}

#[derive(Trace)]
struct ClassicWorkerImportedScriptFetch {
    response: GcRefCell<Option<CppResponseView>>,
    #[gc(untraced)]
    body_bytes: RefCell<Option<Vec<u8>>>,
}

static CLASSIC_WORKER_IMPORTED_SCRIPT_FETCH_CLASS: EmbedderClass<ClassicWorkerImportedScriptFetch> =
    EmbedderClass::new("HTMLClassicWorkerImportedScriptFetch");

impl EmbedderValue for ClassicWorkerImportedScriptFetch {
    const CLASS: &'static EmbedderClass<Self> = &CLASSIC_WORKER_IMPORTED_SCRIPT_FETCH_CLASS;
}

/// Returns the script, or none if the algorithm throws a "NetworkError" DOMException.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-imported-script
pub(crate) fn fetch_a_classic_worker_imported_script(
    vm: &Vm,
    url: &Url,
    settings_object: &CppEnvironmentSettingsObject,
    perform_fetch: Option<&CppCell>,
) -> Option<CppCell> {
    // 1. Let response be null.
    // 2. Let bodyBytes be null.
    let fetch = CLASSIC_WORKER_IMPORTED_SCRIPT_FETCH_CLASS.allocate(vm, |_| ClassicWorkerImportedScriptFetch {
        response: GcRefCell::new(None),
        body_bytes: RefCell::new(None),
    });

    // 3. Let request be a new request whose URL is url, client is settingsObject, destination is "script", initiator type
    //    is "other", parser metadata is "not-parser-inserted", and whose use-URL-credentials flag is set.
    let mut request = InfrastructureRequest::new(url.clone());
    request.client = Some(FetchClient::SettingsObject(settings_object.clone()));
    request.destination = Some(RecordDestination::Script);
    request.initiator_type = Some(InitiatorType::Other);
    request.parser_metadata = Some(ParserMetadata::NotParserInserted);
    request.use_url_credentials = true;
    let request = materialize(&request);

    // 4. If performFetch was given, run performFetch with request, true, and with processResponseConsumeBody as defined
    //    below.
    //    Otherwise, fetch request with processResponseConsumeBody set to processResponseConsumeBody as defined below.
    // AD-HOC: The fetch runs on a parallel queue, since the event loop it would otherwise queue tasks on is paused below.
    perform_fetch_or_fetch(
        settings_object,
        &request,
        perform_fetch,
        true,
        ProcessResponseConsumeBodySteps::new(vm, fetch),
        BodyIntent::SyncAccumulate,
        UseParallelQueue::Yes,
    );

    // 5. Pause until response is not null.
    // AD-HOC: The event loop is spun rather than paused if performFetch was given, since a perform the fetch hook may
    //         queue tasks on it.
    let wait = match perform_fetch {
        Some(_) => Wait::Spin,
        None => Wait::Pause,
    };
    wait_until_over(settings_object, wait, fetch);
    let body_bytes = fetch.body_bytes.take();

    // NB: The event loop gives up on an aborted script before the response comes.
    let response = fetch.response.borrow().clone()?;

    // NB: Whether response was CORS-cross-origin must be determined before unwrapping it, since the internal response of
    //     an opaque filtered response is never CORS-cross-origin itself.
    let described = response.describe();
    let response_was_cors_cross_origin = described.is_cors_cross_origin();

    // 6. Set response to response's unsafe response.
    let response = described.unsafe_response();

    // 7. If any of the following are true:
    //    - bodyBytes is null or failure;
    //    - response's status is not an ok status; or
    //    - the result of extracting a MIME type from response's header list is not a JavaScript MIME type,
    //    then throw a "NetworkError" DOMException.
    let body_bytes = body_bytes?;
    if !is_ok_status(response.status)
        || !extract_mime_type(&*response.header_list.borrow())
            .is_some_and(|mime_type| mime_type.essence().is_javascript())
    {
        return None;
    }

    // 8. Let sourceText be the result of UTF-8 decoding bodyBytes.
    let source_text = utf8_decode(&body_bytes);

    // 9. Let mutedErrors be true if response was CORS-cross-origin, and false otherwise.
    let muted_errors = response_was_cors_cross_origin;

    // 10. Let script be the result of creating a classic script given sourceText, settingsObject, response's URL, the
    //     default script fetch options, and mutedErrors.
    // 11. Return script.
    Some(create_a_classic_script(
        vm,
        Utf16String::from_utf8(url.as_str()),
        source_text,
        settings_object,
        response.url().cloned().unwrap_or_default(),
        ScriptFetchOptions::default(),
        muted_errors,
        1,
        false,
        None,
    ))
}

impl ProcessResponseConsumeBody for Gc<EmbedderCell<ClassicWorkerImportedScriptFetch>> {
    /// processResponseConsumeBody of
    /// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-imported-script
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        // 1. Set bodyBytes to bb.
        *self.body_bytes.borrow_mut() = body_bytes.byte_sequence().map(<[u8]>::to_vec);

        // 2. Set response to res.
        *self.response.borrow_mut(vm) = Some(response.clone());
    }
}

impl Awaited for ClassicWorkerImportedScriptFetch {
    fn is_over(&self) -> bool {
        self.response.borrow().is_some()
    }
}

/// How an algorithm waits on an event loop.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#spin-the-event-loop
    Spin,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#pause
    Pause,
}

/// What an algorithm waits for.
pub(crate) trait Awaited: EmbedderValue {
    fn is_over(&self) -> bool;
}

/// Waits on the responsible event loop of the settings object until what the cell holds is over.
pub(crate) fn wait_until_over<T: Awaited>(
    settings_object: &CppEnvironmentSettingsObject,
    wait: Wait,
    cell: Gc<EmbedderCell<T>>,
) {
    unsafe extern "C" fn is_over<T: Awaited>(cell: *mut c_void) -> bool {
        // SAFETY: The event loop lends the condition the cell of wait_until_over(), which it keeps alive for the wait.
        unsafe { Gc::from_non_null(NonNull::new_unchecked(cell.cast::<EmbedderCell<T>>())) }.is_over()
    }
    // SAFETY: The settings object and the cell are live.
    unsafe {
        web_html_wait_until(
            settings_object.as_ptr(),
            wait == Wait::Spin,
            cell.as_ptr().cast(),
            is_over::<T>,
        );
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-worklet/module-worker-script-graph
#[expect(clippy::too_many_arguments, reason = "the algorithm has these arguments")]
pub(crate) fn fetch_a_worklet_module_worker_script_graph(
    vm: &Vm,
    url: Url,
    fetch_client: &FetchClient,
    destination: Destination,
    credentials_mode: RequestCredentials,
    settings_object: &CppEnvironmentSettingsObject,
    perform_fetch: Option<&CppCell>,
    on_complete: OnFetchScriptComplete,
) {
    // 1. Let options be a script fetch options whose cryptographic nonce is the empty string, integrity metadata is the
    //    empty string, parser metadata is "not-parser-inserted", credentials mode is credentialsMode, referrer policy is
    //    the empty string, and fetch priority is "auto".
    let options = ScriptFetchOptions {
        credentials_mode,
        ..ScriptFetchOptions::default()
    };

    // 2. Fetch a single module script given url, fetchClient, destination, options, settingsObject, "client", true, and
    //    onSingleFetchComplete as defined below. If performFetch was given, pass it along as well.
    let on_single_fetch_complete = FETCH_DESCENDANTS_AND_LINK_CLASS.allocate(vm, |_| FetchDescendantsAndLink {
        fetch_client: fetch_client.clone(),
        destination,
        perform_fetch: perform_fetch.cloned(),
        on_complete,
    });
    fetch_a_single_module_script(
        vm,
        url,
        fetch_client,
        destination,
        options,
        settings_object,
        None,
        None,
        true,
        perform_fetch,
        OnFetchScriptComplete::FetchDescendantsAndLink(on_single_fetch_complete),
        None,
    );
}

/// Fetches a worklet/module worker script graph, for C++, which passes a perform the fetch hook or null.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-worklet/module-worker-script-graph
///
/// # Safety
///
/// `url` must be a valid URL, and the member of `fetch_client` that is not null live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_fetch_a_worklet_module_worker_script_graph(
    url: &RustUrl,
    fetch_client: RawFetchClient,
    destination: Destination,
    credentials_mode: RequestCredentials,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    perform_fetch: Option<&LentCppCell<cpp_class::Cell>>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    // SAFETY: Guaranteed by the caller.
    let (url, fetch_client) = unsafe { (url.to_url(), FetchClient::from_raw(&fetch_client)) };
    fetch_a_worklet_module_worker_script_graph(
        settings_object.vm(),
        url,
        &fetch_client,
        destination,
        credentials_mode,
        &CppEnvironmentSettingsObject::from_lent(settings_object),
        perform_fetch.map(CppCell::from_lent).as_ref(),
        OnFetchScriptComplete::Cpp(CppCell::from_lent(on_complete)),
    );
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-destination-from-module-type
fn fetch_destination_from_module_type(default_destination: Destination, module_type: &Utf16String) -> Destination {
    // 1. If moduleType is "json", then return "json".
    if module_type == "json" {
        return Destination::Json;
    }

    // 2. If moduleType is "css", then return "style".
    if module_type == "css" {
        return Destination::Style;
    }

    // 3. If moduleType is "text", then return "text".
    if module_type == "text" {
        return Destination::Text;
    }

    // 4. Return defaultDestination.
    default_destination
}

#[derive(Trace)]
struct SingleModuleScriptFetch {
    #[gc(untraced)]
    request: CppRequest,
    module_map_realm: Gc<Realm>,
    location: ModuleLocationTuple,
    settings_object: CppEnvironmentSettingsObject,
    #[gc(untraced)]
    options: ScriptFetchOptions,
    world_realm: Option<Gc<Realm>>,
}

/// Fetches a single module script, given a referrer, or none for "client", and the result of running the module type from
/// module request steps given moduleRequest, if that was given. The module script is of `world_realm`, the realm of a
/// wrapper world other than the main one, if given.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-module-script
#[expect(clippy::too_many_arguments, reason = "the algorithm has these arguments")]
fn fetch_a_single_module_script(
    vm: &Vm,
    url: Url,
    fetch_client: &FetchClient,
    destination: Destination,
    options: ScriptFetchOptions,
    settings_object: &CppEnvironmentSettingsObject,
    referrer: Option<&Url>,
    module_type_of_module_request: Option<Utf16String>,
    is_top_level: bool,
    perform_fetch: Option<&CppCell>,
    on_complete: OnFetchScriptComplete,
    world_realm: Option<Gc<Realm>>,
) {
    // 1. Let moduleType be "javascript-or-wasm".
    // 2. If moduleRequest was given, then set moduleType to the result of running the module type from module request
    //    steps given moduleRequest.
    let module_type = module_type_of_module_request.unwrap_or_else(|| Utf16String::from_utf8("javascript-or-wasm"));

    // 3. Assert: the result of running the module type allowed steps given moduleType and settingsObject is true.
    //    Otherwise, we would not have reached this point because a failure would have been raised when inspecting
    //    moduleRequest.[[Attributes]] in HostLoadImportedModule or fetch a single imported module script.
    assert!(module_type_allowed(&module_type, settings_object.realm()));

    // 4. Let moduleMap be settingsObject's module map.
    // INTEROP: A module script of a wrapper world other than the main one is of the module map of the realm that the
    //          Window has in that world, so that the module instances of a world are its own.
    let module_map_realm = world_realm.unwrap_or_else(|| settings_object.realm());
    let location = ModuleLocationTuple { url, module_type };

    // 5. If moduleMap[(url, moduleType)] is a module script, run onComplete given moduleMap[(url, moduleType)], and
    //    return.
    if let Some(module_script) = module_script_in_module_map(vm, module_map_realm, &location) {
        on_complete.run(vm, Some(&module_script));
        return;
    }

    {
        let data = realm_data(vm, module_map_realm);
        let mut module_map = data.module_map.borrow_mut(vm);

        // 6. If moduleMap[(url, moduleType)] is a list, append onComplete to moduleMap[(url, moduleType)], and return.
        if let Some(ModuleMapEntry::Callbacks(callbacks)) = module_map.get_mut(&location) {
            callbacks.push(on_complete);
            return;
        }

        // 7. Set moduleMap[(url, moduleType)] to « onComplete ».
        module_map.insert(location.clone(), ModuleMapEntry::Callbacks(vec![on_complete]));
    }

    // 8. Let request be a new request whose URL is url, mode is "cors", referrer is referrer, and client is fetchClient.
    // NB: The referrer of a new request is "client".
    let mut request = InfrastructureRequest::new(location.url.clone());
    request.mode = Mode::Cors;
    if let Some(referrer) = referrer {
        request.referrer = Referrer::Url(referrer.clone());
    }
    request.client = Some(fetch_client.clone());

    // 9. Set request's destination to the result of running the fetch destination from module type steps given
    //    destination and moduleType.
    request.destination = Some(destination_to_record(fetch_destination_from_module_type(
        destination,
        &location.module_type,
    )));

    // 10. If destination is "worker", "sharedworker", or "serviceworker", and isTopLevel is true, then set request's mode
    //     to "same-origin".
    if matches!(
        destination,
        Destination::Worker | Destination::SharedWorker | Destination::ServiceWorker
    ) && is_top_level
    {
        request.mode = Mode::SameOrigin;
    }

    // 11. Set request's initiator type to "script".
    request.initiator_type = Some(InitiatorType::Script);

    // 12. Set up the module script request given request and options.
    set_up_the_module_script_request(&mut request, &options);

    // INTEROP: The page's policies do not govern the fetch of a module that script of a wrapper world other than the
    //          main one imports, as they do not govern what that script compiles: its request has a copy of the page's
    //          policy container without the Content Security Policy and the integrity policies. No service worker of the
    //          page handles the fetch either.
    if world_realm.is_some() {
        // SAFETY: The settings object is live, and LibWeb hands over a reference to the policy container.
        let policy_container = unsafe {
            CppPolicyContainer::adopt(web_html_world_realm_module_script_policy_container(
                settings_object.as_ptr(),
            ))
        };
        request.policy_container = RequestPolicyContainer::PolicyContainer(Rc::new(policy_container));
        request.service_workers_mode = ServiceWorkersMode::None;
    }
    let request = materialize(&request);

    // 13. If performFetch was given, run performFetch with request, isTopLevel, and with processResponseConsumeBody as
    //     defined below.
    //     Otherwise, fetch request with processResponseConsumeBody set to processResponseConsumeBody as defined below.
    //     In both cases, let processResponseConsumeBody given response response and null, failure, or a byte sequence
    //     bodyBytes be the following algorithm:
    // NB: SingleModuleScriptFetch::process_response() runs the algorithm.
    let process_response_consume_body = ProcessResponseConsumeBodySteps::new(
        vm,
        SingleModuleScriptFetch {
            request: request.clone(),
            module_map_realm,
            location,
            settings_object: settings_object.clone(),
            options,
            world_realm,
        },
    );
    if let Some(controller) = perform_fetch_or_fetch(
        settings_object,
        &request,
        perform_fetch,
        is_top_level,
        process_response_consume_body,
        BodyIntent::ConsumeForCallback,
        UseParallelQueue::No,
    ) {
        process_response_consume_body.process_stop_if_stopped_first(vm, &controller);
    }
}

impl ProcessResponseConsumeBody for SingleModuleScriptFetch {
    fn process_stop(&self, vm: &Vm, steps: ProcessResponseConsumeBodySteps) {
        queue_a_global_task(
            vm,
            self.settings_object.global_object(),
            TaskSource::Networking,
            (
                self.settings_object.clone(),
                self.module_map_realm,
                self.location.clone(),
                steps,
            ),
            |vm, (settings_object, module_map_realm, location, steps)| {
                if stopped_script_fetches_fail(&settings_object) && steps.complete_stopped() {
                    complete_fetch(vm, module_map_realm, &location, None);
                }
            },
        );
    }

    /// Step 13 of https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-module-script
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        let record = response.describe();

        // 1. If any of the following are true:
        //    - bodyBytes is null or failure; or
        //    - response's status is not an ok status,
        let Some(body_bytes) = body_bytes.byte_sequence().filter(|_| is_ok_status(record.status)) else {
            // then:
            // 1. Let callbacks be moduleMap[(url, moduleType)].
            // 2. Remove moduleMap[(url, moduleType)].
            // 3. For each callback of callbacks: run callback given null.
            // 4. Return.
            complete_fetch(vm, self.module_map_realm, &self.location, None);
            return;
        };

        let internal_response = response.unsafe_response();
        let ModuleLocationTuple { url, module_type } = &self.location;
        let filename = Utf16String::from_utf8(url.as_str());

        // 2. Let mimeType be the result of extracting a MIME type from response's header list.
        let mime_type = extract_mime_type(&*record.header_list.borrow());
        let mime_type_essence = mime_type.as_ref().map(MimeType::essence);

        // 3. Let moduleScript be null.
        let mut module_script = None;

        // 4. Let referrerPolicy be the result of parsing the `Referrer-Policy` header given response. [REFERRERPOLICY]
        // INTEROP: Other browsers also honor the header of a CORS cross-origin response, whose filtered header list
        //          hides it. The policy only applies to the fetches of this module's descendants, whose referrer is
        //          this module's own URL.
        let referrer_policy = internal_response.parse_referrer_policy();

        // 5. If referrerPolicy is not the empty string, set options's referrer policy to referrerPolicy.
        let mut options = self.options.clone();
        if referrer_policy != ReferrerPolicy::Empty {
            options.referrer_policy = referrer_policy;
        }

        // 6. If mimeType's essence is "application/wasm" and moduleType is "javascript-or-wasm", then set moduleScript to
        //    the result of creating a WebAssembly module script given bodyBytes, settingsObject, response's URL, and
        //    options.
        if mime_type_essence.is_some_and(|essence| essence.is("application/wasm"))
            && module_type == "javascript-or-wasm"
        {
            module_script = Some(create_a_webassembly_module_script(
                vm,
                filename,
                body_bytes,
                &self.settings_object,
                &record.url().cloned().unwrap_or_default(),
                options,
                self.world_realm,
            ));
        }
        // 7. Otherwise
        else {
            // 1. Let sourceText be the result of UTF-8 decoding bodyBytes.
            let source_text = utf8_decode(body_bytes);

            // 2. If moduleType is "text", then set moduleScript to the result of creating a text module script given
            //    sourceText and settingsObject.
            if module_type == "text" {
                module_script = Some(create_a_text_module_script(
                    vm,
                    filename.clone(),
                    &source_text,
                    &self.settings_object,
                    self.world_realm,
                ));
            }

            // 3. If mimeType is a JavaScript MIME type and moduleType is "javascript-or-wasm", then set moduleScript to
            //    the result of creating a JavaScript module script given sourceText, settingsObject, response's URL, and
            //    options.
            if mime_type_essence.is_some_and(|essence| essence.is_javascript()) && module_type == "javascript-or-wasm" {
                // NB: The script is created once its source text is compiled, which then runs steps 8 to 10.
                let compilation = ScriptCompilation::start(
                    filename.clone(),
                    source_text,
                    ProgramType::Module,
                    0,
                    compiled_script_cache_key(&self.request, url, &internal_response),
                );
                let script = COMPILED_SCRIPT_CLASS.allocate(vm, |_| CompiledScript {
                    compilation: RefCell::new(None),
                    settings_object: self.settings_object.clone(),
                    filename,
                    base_url: record.url().cloned().unwrap_or_default(),
                    options,
                    kind: CompiledScriptKind::Module {
                        module_map_realm: self.module_map_realm,
                        location: self.location.clone(),
                        world_realm: self.world_realm,
                    },
                });
                compile_off_thread(vm, compilation, script);
                return;
            }

            // 4. If the MIME type essence of mimeType is "text/css" and moduleType is "css", then set moduleScript to the
            //    result of creating a CSS module script given sourceText and settingsObject.
            if mime_type_essence.is_some_and(|essence| essence.is("text/css")) && module_type == "css" {
                module_script = Some(create_a_css_module_script(
                    vm,
                    filename.clone(),
                    &source_text,
                    &self.settings_object,
                    self.world_realm,
                ));
            }

            // 5. If mimeType is a JSON MIME type and moduleType is "json", then set moduleScript to the result of
            //    creating a JSON module script given sourceText and settingsObject.
            if mime_type_essence.is_some_and(|essence| essence.is_json()) && module_type == "json" {
                module_script = Some(create_a_json_module_script(
                    vm,
                    filename,
                    &source_text,
                    &self.settings_object,
                    self.world_realm,
                ));
            }
        }

        // 8. Let callbacks be moduleMap[(url, moduleType)].
        // 9. If moduleScript is null, then remove moduleMap[(url, moduleType)]; otherwise set
        //    moduleMap[(url, moduleType)] to moduleScript.
        // 10. For each callback of callbacks: run callback given moduleScript.
        complete_fetch(vm, self.module_map_realm, &self.location, module_script.as_ref());
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-module-script-tree
fn fetch_an_external_module_script_graph(
    vm: &Vm,
    url: Url,
    settings_object: &CppEnvironmentSettingsObject,
    options: ScriptFetchOptions,
    on_complete: CppCell,
) {
    // 1. Fetch a single module script given url, settingsObject, "script", options, settingsObject, "client", true, and
    //    with the following steps given result:
    //    1. If result is null, run onComplete given null, and abort these steps.
    //    2. Fetch the descendants of and link result given settingsObject, "script", and onComplete.
    let fetch_client = FetchClient::SettingsObject(settings_object.clone());
    let steps = FETCH_DESCENDANTS_AND_LINK_CLASS.allocate(vm, |_| FetchDescendantsAndLink {
        fetch_client: fetch_client.clone(),
        destination: Destination::Script,
        perform_fetch: None,
        on_complete: OnFetchScriptComplete::Cpp(on_complete),
    });
    fetch_a_single_module_script(
        vm,
        url,
        &fetch_client,
        Destination::Script,
        options,
        settings_object,
        None,
        None,
        true,
        None,
        OnFetchScriptComplete::FetchDescendantsAndLink(steps),
        None,
    );
}

/// Fetches an external module script graph, for C++, which gives up the options.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-module-script-tree
///
/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_fetch_an_external_module_script_graph(
    url: &RustUrl,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    options: ScriptFetchOptions,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    fetch_an_external_module_script_graph(
        settings_object.vm(),
        // SAFETY: The caller lends a valid URL.
        unsafe { url.to_url() },
        &CppEnvironmentSettingsObject::from_lent(settings_object),
        options,
        CppCell::from_lent(on_complete),
    );
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-modulepreload-module-script-graph
pub(crate) fn fetch_a_modulepreload_module_script_graph(
    vm: &Vm,
    url: Url,
    destination: Destination,
    settings_object: &CppEnvironmentSettingsObject,
    options: ScriptFetchOptions,
    on_complete: OnFetchScriptComplete,
) {
    // 1. Fetch a single module script given url, settingsObject, destination, options, settingsObject, "client", true,
    //    and with the following steps given result:
    // INTEROP: A modulepreload with an as value of "style", "json", or "text" must populate the same module map entry as
    //          an import with the corresponding type attribute. The HTML algorithm does not currently pass a module
    //          request to fetch a single module script, but this behavior is covered by web-platform-tests.
    // NB: This passes the module type of a module request whose "type" attribute is the module type.
    let module_type = match destination {
        Destination::Style => Some("css"),
        Destination::Json => Some("json"),
        Destination::Text => Some("text"),
        _ => None,
    };
    let steps = MODULEPRELOAD_CLASS.allocate(vm, |_| Modulepreload {
        settings_object: settings_object.clone(),
        destination,
        on_complete,
    });
    fetch_a_single_module_script(
        vm,
        url,
        &FetchClient::SettingsObject(settings_object.clone()),
        destination,
        options,
        settings_object,
        None,
        module_type.map(Utf16String::from_utf8),
        true,
        None,
        OnFetchScriptComplete::Modulepreload(steps),
        None,
    );
}

/// Fetches an inline module script graph, for C++, which gives up the filename, the source text and the options.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-an-inline-module-script-graph
///
/// # Safety
///
/// `base_url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_fetch_an_inline_module_script_graph(
    filename: Utf16String,
    source_text: Utf16String,
    base_url: &RustUrl,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    options: ScriptFetchOptions,
    source_line_number: usize,
    from_document_source: bool,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);

    // 1. Let script be the result of creating a JavaScript module script using sourceText, settingsObject, baseURL, and
    //    options.
    let script = create_a_javascript_module_script(
        vm,
        filename,
        source_text,
        &settings_object,
        // SAFETY: The caller lends a valid URL.
        &unsafe { base_url.to_url() },
        options,
        source_line_number,
        from_document_source,
    );

    // 2. Fetch the descendants of and link script, given settingsObject, "script", and onComplete.
    fetch_the_descendants_of_and_link_a_module_script(
        vm,
        &script,
        &FetchClient::SettingsObject(settings_object),
        Destination::Script,
        None,
        OnFetchScriptComplete::Cpp(CppCell::from_lent(on_complete)),
    );
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-imported-module-script
#[expect(clippy::too_many_arguments, reason = "the algorithm has these arguments")]
pub(crate) fn fetch_a_single_imported_module_script(
    vm: &Vm,
    url: Url,
    fetch_client: &FetchClient,
    destination: Destination,
    options: ScriptFetchOptions,
    settings_object: &CppEnvironmentSettingsObject,
    referrer: Option<&Url>,
    module_request: &ModuleRequest,
    perform_fetch: Option<&CppCell>,
    on_complete: OnFetchScriptComplete,
    world_realm: Option<Gc<Realm>>,
) {
    // 1. Assert: moduleRequest.[[Attributes]] does not contain any Record entry such that entry.[[Key]] is not "type",
    //    because we only asked for "type" attributes in HostGetSupportedImportAttributes.
    assert!(
        module_request
            .attributes()
            .iter()
            .all(|attribute| attribute.key == "type")
    );

    // 2. Let moduleType be the result of running the module type from module request steps given moduleRequest.
    let module_type = module_type_from_module_request(module_request);

    // 3. If the result of running the module type allowed steps given moduleType and settingsObject is false, then run
    //    onComplete given null, and return.
    if !module_type_allowed(&module_type, settings_object.realm()) {
        on_complete.run(vm, None);
        return;
    }

    // 4. Fetch a single module script given url, fetchClient, destination, options, settingsObject, referrer,
    //    moduleRequest, false, and onComplete. If performFetch was given, pass it along as well.
    fetch_a_single_module_script(
        vm,
        url,
        fetch_client,
        destination,
        options,
        settings_object,
        referrer,
        Some(module_type),
        false,
        perform_fetch,
        on_complete,
        world_realm,
    );
}
