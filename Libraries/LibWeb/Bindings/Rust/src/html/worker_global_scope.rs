/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WorkerGlobalScope, https://html.spec.whatwg.org/multipage/workers.html#workerglobalscope
//!
//! The global object itself stays an HTML::WorkerGlobalScope of LibWeb's C++, which holds the cell of what is here.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, RecordedCell, Trace, Value, Vm};
use liburl_rust::origin::{OpaqueOriginKind, Origin};
use liburl_rust::{FfiOrigin, RustUrl, Url};
use libweb_rust::dom::event_target::{
    EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE, EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE,
};
use libweb_rust::html::worker_global_scope::WorkerGlobalScopeCore;

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, current_settings_object, relevant_settings_object,
};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::is_dedicated_worker_global_scope;
use crate::bindings::interface::{InterfaceCell, Ref};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::wrapper::main_world_wrapper;
use crate::bindings::{Exception, WebIdlResult};
use crate::css::font_computer::font_computer_for_font_source;
use crate::css::font_face_set::FontFaceSet;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::url::is_local_url;
pub(crate) use crate::html::create_image_bitmap::{create_image_bitmap, create_image_bitmap_with_source_rectangle};
use crate::html::embedder_policy::EmbedderPolicyValue;
use crate::html::event_loop::responsible_event_loop;
use crate::html::fetching::fetch_a_classic_worker_imported_script;
use crate::html::message_event::{MessageEvent, MessageEventInit, MessageEventSource};
use crate::html::message_port::MessagePort;
use crate::html::policy_container::{CppPolicyContainer, create_a_policy_container_from_a_fetch_response};
use crate::html::running_scripts::run_a_classic_script;
pub(crate) use crate::html::window_or_worker_global_scope::{
    atob, btoa, caches, clear_interval, clear_timeout, cross_origin_isolated, crypto, fetch, indexed_db,
    is_secure_context, origin, performance, queue_microtask, report_error, set_interval, set_timeout,
    structured_clone_member as structured_clone, trusted_types_member as trusted_types,
};
use crate::html::window_or_worker_global_scope::{
    global_scope_cell, relevant_settings_object_of, wrapped_global_scope_object,
};
use crate::html::worker::WorkerType;
use crate::html::worker_location::WorkerLocation;
use crate::html::worker_navigator::WorkerNavigator;
use crate::page::page::CppPage;
use crate::service_worker::service_worker_global_scope::{
    create_import_scripts_perform_the_fetch_hook, service_worker_global_scope,
};

// https://html.spec.whatwg.org/multipage/workers.html#the-workerglobalscope-common-interface
#[derive(Trace)]
pub(crate) struct WorkerGlobalScope {
    event_target: CppEventTarget,
    page: CppPage,
    internal_port: RecordedCell<Option<Ref<MessagePort>>>,

    // https://html.spec.whatwg.org/multipage/workers.html#concept-WorkerGlobalScope-owner-set
    // A WorkerGlobalScope object has an associated owner set (a set of Document and WorkerGlobalScope objects). It is initially empty and populated when the worker is created or obtained.
    //     Note: It is a set, instead of a single owner, to accommodate SharedWorkerGlobalScope objects.
    #[gc(untraced)]
    owner_set: RefCell<Vec<Owner>>,

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-type
    // A WorkerGlobalScope object has an associated type ("classic" or "module"). It is set during creation.
    #[gc(untraced)]
    r#type: Cell<WorkerType>,

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-url
    // A WorkerGlobalScope object has an associated url (null or a URL). It is initially null.
    #[gc(untraced)]
    url: RefCell<Option<Url>>,

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-name
    // A WorkerGlobalScope object has an associated name (a string). It is set during creation.
    //  Note: The name can have different semantics for each subclass of WorkerGlobalScope.
    //        For DedicatedWorkerGlobalScope instances, it is simply a developer-supplied name, useful mostly for debugging purposes.
    //        For SharedWorkerGlobalScope instances, it allows obtaining a reference to a common shared worker via the SharedWorker() constructor.
    //        For ServiceWorkerGlobalScope objects, it doesn't make sense (and as such isn't exposed through the JavaScript API at all).
    #[gc(untraced)]
    name: RefCell<Utf16String>,

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-policy-container
    // A WorkerGlobalScope object has an associated policy container (a policy container). It is initially a new policy container.
    #[gc(untraced)]
    policy_container: RefCell<CppPolicyContainer>,

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-embedder-policy
    // A WorkerGlobalScope object has an associated embedder policy (an embedder policy).
    // FIXME: Should be removed, https://github.com/whatwg/html/issues/11316

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-module-map
    // FIXME: A WorkerGlobalScope object has an associated module map. It is a module map, initially empty.

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-cross-origin-isolated-capability
    cross_origin_isolated_capability: Cell<bool>,

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-closing
    closing: Cell<bool>,
}

pub(crate) type WorkerGlobalScopeRef = Gc<EmbedderCell<WorkerGlobalScope>>;

static WORKER_GLOBAL_SCOPE_CLASS: EmbedderClass<WorkerGlobalScope> = EmbedderClass::new("WorkerGlobalScopeState");

impl EmbedderValue for WorkerGlobalScope {
    const CLASS: &'static EmbedderClass<Self> = &WORKER_GLOBAL_SCOPE_CLASS;
}

/// An owner of a worker, which can be in another process.
pub(crate) enum Owner {
    Document(SerializedDocument),
    WorkerGlobalScope(SerializedWorkerGlobalScope),
}

/// What a worker reads of an HTML::SerializedDocument.
pub(crate) struct SerializedDocument {
    site_for_cookies: Origin,
    relevant_settings_object_is_secure_context: bool,
    relevant_settings_object_policy_container: CppPolicyContainer,
}

/// An HTML::SerializedWorkerGlobalScope.
pub(crate) struct SerializedWorkerGlobalScope {
    site_for_cookies: Origin,
    relevant_settings_object_is_secure_context: bool,
    relevant_settings_object_policy_container: CppPolicyContainer,

    // https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#concept-AnimationFrameProvider-supported
    pub(crate) is_supported_animation_frame_provider: bool,
}

impl Owner {
    fn site_for_cookies(&self) -> &Origin {
        match self {
            Self::Document(document) => &document.site_for_cookies,
            Self::WorkerGlobalScope(worker) => &worker.site_for_cookies,
        }
    }

    pub(crate) fn relevant_settings_object_is_secure_context(&self) -> bool {
        match self {
            Self::Document(document) => document.relevant_settings_object_is_secure_context,
            Self::WorkerGlobalScope(worker) => worker.relevant_settings_object_is_secure_context,
        }
    }

    fn relevant_settings_object_policy_container(&self) -> &CppPolicyContainer {
        match self {
            Self::Document(document) => &document.relevant_settings_object_policy_container,
            Self::WorkerGlobalScope(worker) => &worker.relevant_settings_object_policy_container,
        }
    }
}

impl WorkerGlobalScope {
    /// The state of the WorkerGlobalScope.
    ///
    /// # Safety
    ///
    /// `global_scope` must be the start of the cell of a live WorkerGlobalScope.
    pub(crate) unsafe fn of(global_scope: *mut c_void) -> WorkerGlobalScopeRef {
        // SAFETY: Guaranteed by the caller, and a WorkerGlobalScope keeps its state alive.
        unsafe {
            let core = WorkerGlobalScopeCore::of(NonNull::new_unchecked(global_scope));
            Gc::from_non_null(core.state().cast())
        }
    }

    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    pub(crate) fn page(&self) -> &CppPage {
        &self.page
    }

    pub(crate) fn owner_set(&self) -> core::cell::Ref<'_, Vec<Owner>> {
        self.owner_set.borrow()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
    pub(crate) fn relevant_settings_object(&self) -> CppEnvironmentSettingsObject {
        let global_scope = NonNull::new(self.event_target.as_ptr()).expect("a CppEventTarget holds a cell");
        // SAFETY: The global scope is live, and is a Bindings::Wrappable.
        let wrapper = unsafe { main_world_wrapper(global_scope) }.expect("a global scope has a wrapper in its realm");
        relevant_settings_object(wrapper)
    }

    pub(crate) fn internal_port(&self) -> Ref<MessagePort> {
        self.internal_port.get().expect("a dedicated worker has an inside port")
    }

    pub(crate) fn url(&self) -> Url {
        self.url.borrow().clone().expect("a worker has a URL")
    }

    /// https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-cross-origin-isolated-capability
    pub(crate) fn cross_origin_isolated_capability(&self) -> bool {
        self.cross_origin_isolated_capability.get()
    }

    pub(crate) fn name(&self) -> Utf16String {
        self.name.borrow().clone()
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.get()
    }

    // https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#dedicated-and-shared-requests
    fn site_for_cookies(&self) -> Origin {
        // 1. Let site be worker's origin.
        let site = self.relevant_settings_object().origin();

        // 2. For each document in worker's Documents:
        // NB: A worker owner represents the sites for cookies of its own Documents.
        for owner in &*self.owner_set.borrow() {
            // 1. Let document-site be document's "site for cookies" (as defined in Section 5.2.1).
            let document_site = owner.site_for_cookies();

            // 2. If document-site is not same-site with site, return an origin set to an opaque origin.
            if !document_site.is_same_site(&site) {
                return Origin::new_opaque(OpaqueOriginKind::Standard);
            }
        }

        // 3. Return site.
        site
    }

    // https://html.spec.whatwg.org/multipage/workers.html#close-a-worker
    pub(crate) fn close_a_worker(&self) {
        let event_loop = responsible_event_loop(&self.relevant_settings_object());

        // 1. Discard any tasks that have been added to workerGlobal's relevant agent's event loop's task queues.
        event_loop.remove_all_tasks();

        // 2. Set workerGlobal's closing flag to true. (This prevents any further tasks from being queued.)
        self.closing.set(true);
        event_loop.discard_further_tasks();

        // NB: The event loop is destroyed once it has no more to do after the closing flag is set.
        event_loop.destroy_once_script_has_finished();
    }

    // https://html.spec.whatwg.org/multipage/workers.html#terminate-a-worker
    fn terminate_a_worker(&self, vm: &Vm) {
        // 1. Set the worker's WorkerGlobalScope object's closing flag to true.
        // 2. If there are any tasks queued in the WorkerGlobalScope object's relevant agent's event loop's task queues,
        //    discard them without processing them.
        self.close_a_worker();

        // 3. Abort the script currently running in the worker.
        vm.request_interrupt();

        // 4. If the worker's WorkerGlobalScope object is actually a DedicatedWorkerGlobalScope object (i.e. the worker is
        //    a dedicated worker), then empty the port message queue of the port that the worker's implicit port is
        //    entangled with.
        // NB: That port is in the owner, whose Worker::terminate() empties its queue.
    }

    // https://html.spec.whatwg.org/multipage/workers.html#import-scripts-into-worker-global-scope
    fn import_scripts(&self, vm: &Vm, urls: &[UsvString], perform_fetch: Option<&CppCell>) -> WebIdlResult<()> {
        // The algorithm may optionally be customized by supplying custom perform the fetch hooks,
        // which if provided will be used when invoking fetch a classic worker-imported script.
        // NOTE: Service Workers is an example of a specification that runs this algorithm with its own options for the perform the fetch hook.

        // 1. If worker global scope's type is "module", throw a TypeError exception.
        if self.r#type.get() == WorkerType::Module {
            return Err(Exception::type_error(
                "importScripts() is not allowed in module workers",
            ));
        }

        // 2. Let settings object be the current settings object.
        let settings_object = current_settings_object(vm);

        // 3. If urls is empty, return.
        if urls.is_empty() {
            return Ok(());
        }

        // 4. Let urlRecords be « ».
        let mut url_records = Vec::with_capacity(urls.len());

        // 5. For each url of urls:
        for url in urls {
            // 1. Let urlRecord be the result of encoding-parsing a URL given url, relative to settings object.
            let url_record = settings_object.encoding_parse_url(url.as_utf16_string());

            // 2. If urlRecord is failure, then throw a "SyntaxError" DOMException.
            let Some(url_record) = url_record else {
                return Err(Exception::dom("SyntaxError", "Invalid URL"));
            };

            // 3. Append urlRecord to urlRecords.
            url_records.push(url_record);
        }

        // 6. For each urlRecord of urlRecords:
        for url_record in &url_records {
            // 1. Fetch a classic worker-imported script given urlRecord and settings object, passing along performFetch if provided.
            //    If this succeeds, let script be the result. Otherwise, rethrow the exception.
            let script = fetch_a_classic_worker_imported_script(vm, url_record, &settings_object, perform_fetch)
                .ok_or_else(|| Exception::dom("NetworkError", "Network error"))?;

            // 2. Run the classic script script, with rethrow errors set to true.
            // NOTE: script will run until it either returns, fails to parse, fails to catch an exception,
            //       or gets prematurely aborted by the terminate a worker algorithm defined above.
            // If an exception was thrown or if the script was prematurely aborted, then abort all these steps,
            // letting the exception or aborting continue to be processed by the calling script.
            run_a_classic_script(vm, script.non_null(), true, None)?;
        }
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#initialize-worker-policy-container
    fn initialize_policy_container(&self, response: &CppResponseView, environment: &CppEnvironmentSettingsObject) {
        let owner_set = self.owner_set.borrow();

        // 1. If workerGlobalScope's url is local but its scheme is not "blob":
        if self
            .url
            .borrow()
            .as_ref()
            .is_some_and(|url| is_local_url(url) && url.scheme() != "blob")
        {
            // 1. Assert: workerGlobalScope's owner set's size is 1.
            assert_eq!(owner_set.len(), 1);

            // 2. Set workerGlobalScope's policy container to a clone of workerGlobalScope's owner set[0]'s relevant
            //    settings object's policy container.
            *self.policy_container.borrow_mut() = owner_set[0]
                .relevant_settings_object_policy_container()
                .clone_policy_container();
            return;
        }

        // 2. Otherwise, set workerGlobalScope's policy container to the result of creating a policy container from a fetch
        //    response given response and environment.
        let policy_container = create_a_policy_container_from_a_fetch_response(response, environment);

        // https://w3c.github.io/webappsec-upgrade-insecure-requests/#nesting
        // AD-HOC: Upgrade Insecure Requests has a worker inherit the insecure requests policy of its inherited responsible
        //         browsing context, which HTML no longer has. It inherits that of owner set[0]'s relevant settings object,
        //         which is outside settings, here instead. The clone in step 1 holds it already.
        policy_container.inherit_insecure_requests_policy(owner_set[0].relevant_settings_object_policy_container());
        *self.policy_container.borrow_mut() = policy_container;
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#check-a-global-object's-embedder-policy
    // NB: response is only used for violation reports, which are not queued. owner is given as its embedder policy.
    fn check_embedder_policy(&self, owner_policy: EmbedderPolicyValue) -> bool {
        // 1. If workerGlobalScope is not a DedicatedWorkerGlobalScope object, then return true.
        if !is_dedicated_worker_global_scope(self.relevant_settings_object().global_object()) {
            return true;
        }

        // 2. Let policy be workerGlobalScope's embedder policy.
        // AD-HOC: Nothing sets workerGlobalScope's embedder policy. This reads its policy container's embedder policy
        //         instead. See https://github.com/whatwg/html/issues/11316.
        let policy = self.policy_container.borrow().embedder_policy_value();

        // 3. Let ownerPolicy be owner's policy container's embedder policy.

        // FIXME: 4. If ownerPolicy's report-only value is compatible with cross-origin isolation and policy's value is
        //           not, then queue a cross-origin embedder policy inheritance violation with response, "worker
        //           initialization", ownerPolicy's report-only reporting endpoint, "reporting", and owner.

        // 5. If ownerPolicy's value is not compatible with cross-origin isolation or policy's value is compatible with
        //    cross-origin isolation, then return true.
        if !owner_policy.is_compatible_with_cross_origin_isolation()
            || policy.is_compatible_with_cross_origin_isolation()
        {
            return true;
        }

        // FIXME: 6. Queue a cross-origin embedder policy inheritance violation with response, "worker initialization",
        //           ownerPolicy's reporting endpoint, "enforce", and owner.

        // 7. Return false.
        false
    }
}

/// The WorkerGlobalScope that the event target is.
pub(crate) fn worker_global_scope(this: &DomEventTarget) -> WorkerGlobalScopeRef {
    assert!(this.has_flag(EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE));
    // SAFETY: The event target is a live WorkerGlobalScope.
    unsafe { WorkerGlobalScope::of(global_scope_cell(this)) }
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-self
pub(crate) fn self_(_: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The self attribute must return the WorkerGlobalScope object itself.
    // NB: The object is the global object of its realm.
    Ok(Value::from_object(cx.realm().global_object()))
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-location
pub(crate) fn location(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The location attribute must return the WorkerLocation object whose associated WorkerGlobalScope object is the WorkerGlobalScope object.
    wrapped_global_scope_object(
        this,
        cx,
        |objects| &objects.worker_location,
        |vm, _| WorkerLocation::create(vm, worker_global_scope(this)),
    )
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-worker-navigator
pub(crate) fn navigator(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The navigator attribute of the WorkerGlobalScope interface must return an instance of the WorkerNavigator interface,
    // which represents the identity and state of the user agent (the client).
    wrapped_global_scope_object(
        this,
        cx,
        |objects| &objects.worker_navigator,
        |vm, _| WorkerNavigator::create(vm, worker_global_scope(this)),
    )
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-importscripts
pub(crate) fn import_scripts(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    urls: Vec<UsvString>,
) -> WebIdlResult<()> {
    // FIXME: 1. Let urlStrings be « ».
    // FIXME: 2. For each url of urls:
    //           1. Append the result of invoking the get trusted type compliant string algorithm with TrustedScriptURL,
    //              this's relevant global object, url, "WorkerGlobalScope importScripts", and "script" to urlStrings.

    // 3. Import scripts into worker global scope given this and urlStrings.
    let perform_fetch = this
        .has_flag(EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE)
        .then(|| create_import_scripts_perform_the_fetch_hook(service_worker_global_scope(this)));
    worker_global_scope(this).import_scripts(cx.vm(), &urls, perform_fetch.as_ref())
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontfacesource-fonts
pub(crate) fn fonts(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FontFaceSet>> {
    let font_computer = font_computer_for_font_source(cx.vm(), &relevant_settings_object_of(this))
        .expect("a worker's global has a font source");
    Ok(font_computer.fonts())
}

/// # Safety
///
/// `policy_container` must be a policy container that LibWeb hands over a reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_worker_global_scope_create(
    global_scope: &LentCppCell<cpp_class::EventTarget>,
    page: &LentCppCell<cpp_class::Page>,
    policy_container: NonNull<c_void>,
) -> WorkerGlobalScopeRef {
    WORKER_GLOBAL_SCOPE_CLASS.allocate(global_scope.vm(), |_| WorkerGlobalScope {
        event_target: CppEventTarget::from_lent(global_scope),
        page: CppPage::from_lent(page),
        internal_port: RecordedCell::new(None),
        owner_set: RefCell::new(Vec::new()),
        r#type: Cell::new(WorkerType::Classic),
        url: RefCell::new(None),
        name: RefCell::new(Utf16String::default()),
        // SAFETY: Guaranteed by the caller.
        policy_container: RefCell::new(unsafe { CppPolicyContainer::adopt(policy_container.as_ptr()) }),
        cross_origin_isolated_capability: Cell::new(false),
        closing: Cell::new(false),
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_page(global_scope: WorkerGlobalScopeRef) -> *mut c_void {
    global_scope.page.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_set_internal_port(
    global_scope: WorkerGlobalScopeRef,
    port: &InterfaceCell,
) {
    global_scope.internal_port.set(Some(port.object()));
}

/// Step 11.5.7 of the SharedWorker constructor, https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworker
#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_queue_a_connect_event(
    global_scope: WorkerGlobalScopeRef,
    inside_port: &InterfaceCell,
) {
    // 7. Queue a global task on the DOM manipulation task source given workerGlobalScope to fire an event named connect
    //    at workerGlobalScope, using MessageEvent, with the data attribute initialized to the empty string, the ports
    //    attribute initialized to a new frozen array containing only insidePort, and the source attribute initialized
    //    to insidePort.
    queue_a_global_task(
        inside_port.vm(),
        global_scope.relevant_settings_object().global_object(),
        TaskSource::DOMManipulation,
        (global_scope, inside_port.object::<MessagePort>()),
        |vm, (global_scope, inside_port)| {
            let mut event_init = MessageEventInit::new(vm);
            event_init.data = Value::from_utf16_string(vm, Utf16String::from_utf8("")).into();
            event_init.ports.push(inside_port);
            event_init.source = Some(MessageEventSource::MessagePort(inside_port));
            let event = MessageEvent::create(vm, &Utf16String::from_utf8("connect"), event_init, None);
            global_scope.event_target().dispatch_event(event);
        },
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_set_type(global_scope: WorkerGlobalScopeRef, r#type: WorkerType) {
    global_scope.r#type.set(r#type);
}

/// Calls `on_url` with the URL of the worker, which it lends for the call.
///
/// # Safety
///
/// `on_url` must be safe to call with `url`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_worker_global_scope_url(
    global_scope: WorkerGlobalScopeRef,
    url: *mut c_void,
    on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
) {
    let worker_url = global_scope.url();
    // SAFETY: Guaranteed by the caller.
    unsafe { on_url(url, &RustUrl::from_url(&worker_url)) };
}

/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_worker_global_scope_set_url(global_scope: WorkerGlobalScopeRef, url: &RustUrl) {
    // SAFETY: Guaranteed by the caller.
    *global_scope.url.borrow_mut() = Some(unsafe { url.to_url() });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_set_name(global_scope: WorkerGlobalScopeRef, name: LentUtf16String<'_>) {
    *global_scope.name.borrow_mut() = name.to_utf16_string();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_set_cross_origin_isolated_capability(
    global_scope: WorkerGlobalScopeRef,
    cross_origin_isolated_capability: bool,
) {
    global_scope
        .cross_origin_isolated_capability
        .set(cross_origin_isolated_capability);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_is_closing(global_scope: WorkerGlobalScopeRef) -> bool {
    global_scope.is_closing()
}

/// The policy container, which the global scope holds the reference to.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_policy_container(global_scope: WorkerGlobalScopeRef) -> *mut c_void {
    global_scope.policy_container.borrow().as_ptr()
}

/// # Safety
///
/// `policy_container` must be a policy container that LibWeb hands over a reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_worker_global_scope_set_policy_container(
    global_scope: WorkerGlobalScopeRef,
    policy_container: NonNull<c_void>,
) {
    // SAFETY: Guaranteed by the caller.
    *global_scope.policy_container.borrow_mut() = unsafe { CppPolicyContainer::adopt(policy_container.as_ptr()) };
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_initialize_policy_container(
    global_scope: WorkerGlobalScopeRef,
    response: &LentCppCell<cpp_class::ResponseView>,
    environment: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    global_scope.initialize_policy_container(
        &CppResponseView::from_lent(response),
        &CppEnvironmentSettingsObject::from_lent(environment),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_check_embedder_policy(
    global_scope: WorkerGlobalScopeRef,
    owner_policy: EmbedderPolicyValue,
) -> bool {
    global_scope.check_embedder_policy(owner_policy)
}

/// # Safety
///
/// `site_for_cookies` must be a valid origin, and `policy_container` a policy container that LibWeb hands over a
/// reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_worker_global_scope_append_document_to_owner_set(
    global_scope: WorkerGlobalScopeRef,
    site_for_cookies: &FfiOrigin,
    relevant_settings_object_is_secure_context: bool,
    policy_container: NonNull<c_void>,
) {
    // SAFETY: Guaranteed by the caller.
    let owner = unsafe {
        Owner::Document(SerializedDocument {
            site_for_cookies: site_for_cookies.to_origin(),
            relevant_settings_object_is_secure_context,
            relevant_settings_object_policy_container: CppPolicyContainer::adopt(policy_container.as_ptr()),
        })
    };
    global_scope.owner_set.borrow_mut().push(owner);
}

/// # Safety
///
/// `site_for_cookies` must be a valid origin, and `policy_container` a policy container that LibWeb hands over a
/// reference to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_worker_global_scope_append_worker_global_scope_to_owner_set(
    global_scope: WorkerGlobalScopeRef,
    site_for_cookies: &FfiOrigin,
    relevant_settings_object_is_secure_context: bool,
    policy_container: NonNull<c_void>,
    is_supported_animation_frame_provider: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let owner = unsafe {
        Owner::WorkerGlobalScope(SerializedWorkerGlobalScope {
            site_for_cookies: site_for_cookies.to_origin(),
            relevant_settings_object_is_secure_context,
            relevant_settings_object_policy_container: CppPolicyContainer::adopt(policy_container.as_ptr()),
            is_supported_animation_frame_provider,
        })
    };
    global_scope.owner_set.borrow_mut().push(owner);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_worker_global_scope_clear_owner_set(global_scope: WorkerGlobalScopeRef) {
    global_scope.owner_set.borrow_mut().clear();
}

/// Calls `on_origin` with the site for cookies of the worker, which it lends for the call.
///
/// # Safety
///
/// `on_origin` must be safe to call with `origin`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_worker_global_scope_site_for_cookies(
    global_scope: WorkerGlobalScopeRef,
    origin: *mut c_void,
    on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) {
    // SAFETY: Guaranteed by the caller.
    FfiOrigin::with_origin(&global_scope.site_for_cookies(), |site| unsafe {
        on_origin(origin, site);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_terminate_a_worker(global_scope: WorkerGlobalScopeRef) {
    global_scope.terminate_a_worker(Vm::of_this_thread());
}
