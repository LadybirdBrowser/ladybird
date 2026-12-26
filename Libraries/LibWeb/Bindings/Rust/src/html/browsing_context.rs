/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Creating browsing contexts, https://html.spec.whatwg.org/multipage/document-sequences.html#creating-browsing-contexts

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::Vm;
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, RustUrl};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::document::OriginList;
use libweb_rust::dom::document_loading::populate;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_core::{DocumentLoadTimingInfo, DocumentLoadingFlag};
use libweb_rust::html::browsing_context::BrowsingContextRef;
use libweb_rust::html::environments::CrossOriginIsolationMode;
use libwebcommon_rust::high_resolution_time::clocks::{coarsen_time, unsafe_shared_current_time};
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class, vm_of_cell};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, on_origin};
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_from, document_of};
use crate::dom::document_loading::support_light_and_dark_color_schemes;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::environments::create_a_new_javascript_realm;
use crate::html::scripts::about_blank;
use crate::html::window::{create_window, set_associated_document};
use crate::html::window_proxy::create_window_proxy;
use crate::page::fullscreen::CrossProcessId;
use crate::page::page::CppPage;

unsafe extern "C" {
    fn web_html_allocate_browsing_context(page: *mut c_void) -> NonNull<c_void>;
    /// Determines the origin given about:blank, `sandbox_flags` and `source_origin`. `child_document_id` is that of a
    /// document in a child navigable, from which the nonce of a new opaque origin is derived.
    fn web_html_determine_the_origin_of_a_new_browsing_context(
        page: *mut c_void,
        sandbox_flags: SandboxingFlagSet,
        source_origin: *const FfiOrigin,
        child_document_id: Option<&CrossProcessId>,
        origin: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    );
    /// Sets up a window environment settings object with about:blank, `realm_execution_context`, null,
    /// `top_level_creation_url` and `top_level_origin`. Its ID is `environment_id`, an HTML::EnvironmentId, or derived
    /// from `child_document_id`, or a new one if both are null.
    fn web_html_set_up_the_settings_object_of_a_new_browsing_context(
        page: *mut c_void,
        realm_execution_context: NonNull<c_void>,
        top_level_creation_url: &RustUrl,
        top_level_origin: *const FfiOrigin,
        agent_cluster_id: Option<&u64>,
        agent_cluster_cross_origin_isolation_mode: CrossOriginIsolationMode,
        environment_id: *const c_void,
        child_document_id: Option<&CrossProcessId>,
    );
    fn web_html_environment_settings_object_copy_active_service_worker(settings: *mut c_void, source: *mut c_void);
    /// Sets the members of the Document that create_a_new_browsing_context_and_document() does not set itself.
    fn web_dom_document_initialize_for_a_new_browsing_context(
        document: *mut c_void,
        browsing_context: BrowsingContextRef,
        embedder: Option<&NodeCell>,
        id: &CrossProcessId,
    );
    /// Runs the internal ancestor origin objects list creation steps given `document` and the iframe element referrer
    /// policy of `embedder`, and hands over the list.
    #[expect(improper_ctypes, reason = "C++ holds the list opaque, by pointer")]
    fn web_dom_document_internal_ancestor_origin_objects_list_creation_steps(
        document: *mut c_void,
        embedder: Option<&NodeCell>,
    ) -> NonNull<OriginList>;
    fn web_dom_document_set_policy_container_to_a_clone(document: *mut c_void, creator: *mut c_void);
    fn web_dom_document_set_opener_policy_to_that_of_the_top_level(document: *mut c_void, creator: *mut c_void);
    fn web_extensions_initial_document_was_created(document: *mut c_void);
    fn web_dom_document_mark_as_ready_for_post_load_tasks(document: *mut c_void);
}

/// What the Hub process determined for a new browsing context and its document, or null for what is determined here.
/// NB: Laid out as NewBrowsingContextInitializationABI in HTML/BrowsingContext.cpp.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NewBrowsingContextInitializationAbi<'a> {
    origin: Option<&'a FfiOrigin>,
    document_id: Option<&'a CrossProcessId>,
    /// An HTML::EnvironmentId.
    environment_id: *const c_void,
    popup_sandboxing_flags: SandboxingFlagSet,
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-auxiliary-browsing-context
///
/// NB: The browsing context is that of the document that this returns.
///
/// # Safety
///
/// The members of `initialization` must be as NewBrowsingContextInitializationAbi says, and valid for the call.
unsafe fn create_a_new_auxiliary_browsing_context_and_document(
    vm: &Vm,
    page: &CppPage,
    opener: BrowsingContextRef,
    initialization: NewBrowsingContextInitializationAbi<'_>,
) -> CppDocument {
    // 1. Let openerTopLevelBrowsingContext be opener's top-level traversable's active browsing context.
    // 2. Let group be openerTopLevelBrowsingContext's group.
    // 3. Assert: group is non-null, as navigating invokes this directly.
    // NB: The Hub process holds the group.

    // 4. Let browsingContext and document be the result of creating a new browsing context and document with opener's
    //    active document, null, and group.
    let creator = opener.active_document().map(document_from);
    // SAFETY: Guaranteed by the caller.
    let document =
        unsafe { create_a_new_browsing_context_and_document(vm, page, creator.as_ref(), None, None, initialization) };
    let browsing_context = document
        .browsing_context()
        .expect("the document was created with a browsing context")
        .as_browsing_context_ref();

    // 5. Set browsingContext's is auxiliary to true.
    browsing_context.set_is_auxiliary(true);

    // 6. Append browsingContext to group.
    // NB: The Hub process appends its browsing context to the group.

    // 7. Set browsingContext's opener browsing context to opener.
    browsing_context.set_opener_browsing_context(Some(opener));

    // 8. Set browsingContext's virtual browsing context group ID to openerTopLevelBrowsingContext's virtual browsing
    //    context group ID.
    // 9. Set browsingContext's opener origin at creation to opener's active document's origin.
    // NB: The Hub process holds these on the canonical browsing context.

    // 10. Return browsingContext and document.
    document
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-browsing-context
///
/// NB: The browsing context is that of the document that this returns. The Hub process holds group.
///
/// # Safety
///
/// `existing_window_proxy` must be null or a live HTML::WindowProxy, and the members of `initialization` as
/// NewBrowsingContextInitializationAbi says, and valid for the call.
unsafe fn create_a_new_browsing_context_and_document(
    vm: &Vm,
    page: &CppPage,
    creator: Option<&CppDocument>,
    embedder: Option<&NodeCell>,
    existing_window_proxy: Option<NonNull<c_void>>,
    initialization: NewBrowsingContextInitializationAbi<'_>,
) -> CppDocument {
    let main_thread = on_main_thread(vm);

    // 1. Let browsingContext be a new browsing context.
    // SAFETY: The page is live, and LibWeb returns a live browsing context.
    let browsing_context = unsafe { BrowsingContextRef::from_cell(web_html_allocate_browsing_context(page.as_ptr())) };

    // AD-HOC: Set before the sandboxing flags below are determined. See https://github.com/whatwg/html/issues/13334
    browsing_context.set_popup_sandboxing_flag_set(initialization.popup_sandboxing_flags);

    // 2. Let unsafeContextCreationTime be the unsafe shared current time.
    let unsafe_context_creation_time = unsafe_shared_current_time();

    // 3. Let creatorOrigin be null.
    let mut creator_origin = None;

    // 4. Let creatorBaseURL be null.
    let mut creator_base_url = None;

    // 5. If creator is non-null:
    if let Some(creator) = creator {
        // 1. Set creatorOrigin to creator's origin.
        creator_origin = Some(creator.origin());

        // 2. Set creatorBaseURL to creator's document base URL.
        creator_base_url = Some(creator.base_url());

        // 3. Set browsingContext's virtual browsing context group ID to creator's browsing context's top-level browsing
        //    context's virtual browsing context group ID.
        // NB: The Hub process holds this on the canonical browsing context.
    }

    // 6. Let sandboxFlags be the result of determining the creation sandboxing flags given browsingContext and embedder.
    let sandbox_flags = dom_bindings::determine_the_creation_sandboxing_flags(main_thread, browsing_context, embedder);

    // NB: The Hub derives the nonce of a child navigable's new opaque origin and the ID of its window's environment from
    //     the document's ID, as it hears of the document only once it is created.
    let document_id = initialization
        .document_id
        .copied()
        .unwrap_or_else(|| page.client().allocate_cross_process_id());
    let child_document_id = embedder.is_some().then_some(&document_id);

    // 7. Let origin be the result of determining the origin given about:blank, sandboxFlags, and creatorOrigin.
    // NB: The Hub may have already determined the origin.
    let origin = match initialization.origin {
        // SAFETY: Guaranteed by the caller.
        Some(origin) => unsafe { origin.to_origin() },
        None => determine_the_origin(page, sandbox_flags, creator_origin.as_ref(), child_document_id),
    };

    // 8. Let permissionsPolicy be the result of creating a permissions policy given embedder and origin.
    //    [PERMISSIONSPOLICY]
    // NB: This step runs as document is initialized.

    // 9. Let agent be the result of obtaining a similar-origin window agent given origin, group, and false.
    // NB: The Hub process obtains the agent. For creator's origin, that is creator's agent. Any other origin is a new
    //     opaque one, whose agent cluster nothing else can reach. Either agent cluster has the cross-origin isolation
    //     mode of group, which is creator's group.
    let creator_settings = creator.map(CppDocument::relevant_settings_object);
    let settings_in_agent = creator_settings.as_ref().filter(|_| {
        creator_origin
            .as_ref()
            .is_some_and(|creator_origin| origin.is_same_origin(creator_origin))
    });
    let agent_cluster_id = settings_in_agent.and_then(|settings| settings.core().agent_cluster_id());
    let agent_cluster_cross_origin_isolation_mode = creator_settings
        .as_ref()
        .map_or(CrossOriginIsolationMode::None, |settings| {
            settings.core().agent_cluster_cross_origin_isolation_mode()
        });

    // 10. Let realm execution context be the result of creating a new realm given agent and the following customizations:
    //     - For the global object, create a new Window object.
    //     - For the global this binding, use browsingContext's WindowProxy object.
    // NB: A container whose content navigable's document comes back from another process keeps the WindowProxy scripts
    //     hold for it.
    // SAFETY: The new WindowProxy and Window are live, and the caller guarantees that the WindowProxy it passes is.
    let realm_execution_context = unsafe {
        let window_proxy = existing_window_proxy.unwrap_or_else(create_window_proxy);
        browsing_context.set_window_proxy(window_proxy);
        create_a_new_javascript_realm(
            vm,
            agent_cluster_cross_origin_isolation_mode == CrossOriginIsolationMode::None,
            create_window(),
            Some(window_proxy),
        )
    };

    // 11. Let topLevelCreationURL be the return value of running these steps:
    let embedder_settings = embedder.map(|embedder| document_of(vm, embedder).relevant_settings_object());
    let top_level_creation_url = {
        // 1. If embedder is non-null, then return embedder's relevant settings object's top-level creation URL.
        if let Some(settings) = &embedder_settings {
            settings
                .core()
                .top_level_creation_url()
                .clone()
                .expect("the environment of an embedder has a top-level creation URL")
        }
        // 2. If creator is non-null, then return creator's relevant settings object's top-level creation URL.
        // AD-HOC: A popup does not take its creator's top-level creation URL: https://github.com/whatwg/html/pull/13110

        // 3. Return about:blank.
        else {
            about_blank()
        }
    };

    // 12. Let topLevelOrigin be origin if embedder is null; otherwise embedder's relevant settings object's top-level
    //     origin.
    let top_level_origin = match &embedder_settings {
        None => origin.clone(),
        Some(settings) => settings
            .top_level_origin()
            .expect("the environment of an embedder has a top-level origin"),
    };

    // 13. Set up a window environment settings object with about:blank, realm execution context, null,
    //     topLevelCreationURL, and topLevelOrigin.
    FfiOrigin::with_origin(&top_level_origin, |top_level_origin| {
        // SAFETY: The page and the realm execution context are live, the rest lives for the call, and the caller
        //         guarantees that the environment ID is one.
        unsafe {
            web_html_set_up_the_settings_object_of_a_new_browsing_context(
                page.as_ptr(),
                realm_execution_context.as_non_null().cast(),
                &RustUrl::from_url(&top_level_creation_url),
                top_level_origin,
                agent_cluster_id.as_ref(),
                agent_cluster_cross_origin_isolation_mode,
                initialization.environment_id,
                child_document_id,
            );
        };
    });

    // 14. Let loadTimingInfo be a new document load timing info.
    // NB: Steps 16 and 18 run before document is created, as document copies loadTimingInfo.

    // 16. Let window be the global object of realm execution context's Realm component.
    let window = window_from_global_object(realm_execution_context.realm().global_object())
        .expect("the global object of the realm is a Window");
    let settings = window.relevant_settings_object();
    settings.core().set_agent_cluster_is_origin_keyed(
        origin.is_opaque()
            || settings_in_agent.is_some_and(CppEnvironmentSettingsObject::agent_cluster_is_origin_keyed),
    );

    // https://w3c.github.io/ServiceWorker/#control-and-use-window-client
    // When a window client is created in the process of a browsing context creation:
    // If the browsing context's initial active document's origin is an opaque origin, the window client's active
    // service worker is set to null. Otherwise, it is set to the creator document's service worker client's active
    // service worker.
    if let Some(creator_settings) = &creator_settings
        && !origin.is_opaque()
    {
        // SAFETY: The settings objects are live.
        unsafe {
            web_html_environment_settings_object_copy_active_service_worker(
                settings.as_ptr(),
                creator_settings.as_ptr(),
            );
        }
    }

    // 18. Set loadTimingInfo's navigation start time to the result of calling coarsen time with
    //     unsafeContextCreationTime and window's relevant settings object's cross-origin isolated capability.
    let load_timing_info = DocumentLoadTimingInfo {
        navigation_start_time: coarsen_time(
            unsafe_context_creation_time,
            settings.cross_origin_isolated_capability(),
        ),
        ..DocumentLoadTimingInfo::default()
    };

    // 15. Let document be a new Document, with:
    //     type: "html"
    //     content type: "text/html"
    //     mode: "quirks"
    //     origin: origin
    //     browsing context: browsingContext
    //     permissions policy: permissionsPolicy
    //     active sandboxing flag set: sandboxFlags
    //     load timing info: loadTimingInfo
    //     is initial about:blank: true
    //     about base URL: creatorBaseURL
    //     allow declarative shadow roots: true
    //     custom element registry: a new CustomElementRegistry object
    let document = CppDocument::create_in_window(&window, true);
    let cell = document.cell();
    dom_bindings::set_document_content_type(main_thread, cell, Utf16FlyString::from_utf8("text/html"));
    document.set_origin(origin);
    // SAFETY: The document, the browsing context and the embedder are live.
    unsafe {
        web_dom_document_initialize_for_a_new_browsing_context(
            document.as_ptr(),
            browsing_context,
            embedder,
            &document_id,
        );
    }
    dom_bindings::set_document_active_sandboxing_flag_set(main_thread, cell, sandbox_flags);
    dom_bindings::set_document_load_timing_info(main_thread, cell, load_timing_info);
    dom_bindings::document_set_is_initial_about_blank(main_thread, cell, true);
    // Spec issue: https://github.com/whatwg/html/issues/10261
    dom_bindings::document_set_loading_flag(main_thread, cell, DocumentLoadingFlag::ReadyToRunScripts, true);
    dom_bindings::set_document_about_base_url(main_thread, cell, creator_base_url);
    dom_bindings::document_set_loading_flag(
        main_thread,
        cell,
        DocumentLoadingFlag::AllowDeclarativeShadowRoots,
        true,
    );
    document.set_custom_element_registry(CustomElementRegistry::create(vm, Some(document.clone()), false));

    // 17. Set window's associated Document to document.
    set_associated_document(vm, &window, &document);

    // 19. Let iframeReferrerPolicy be the result of determining the iframe element referrer policy given embedder.
    // 20. Set document's internal ancestor origin objects list to the result of running the internal ancestor origin
    //     objects list creation steps given document and iframeReferrerPolicy.
    // SAFETY: The document and the embedder are live, and LibWeb hands over the list.
    let internal_ancestor_origin_objects_list = unsafe {
        OriginList::into_origins(web_dom_document_internal_ancestor_origin_objects_list_creation_steps(
            document.as_ptr(),
            embedder,
        ))
    };
    dom_bindings::set_document_internal_ancestor_origin_objects_list(
        main_thread,
        cell,
        internal_ancestor_origin_objects_list,
    );

    // 21. Set document's ancestor origins list to the result of running the ancestor origins list creation steps given
    //     document.
    document.set_ancestor_origins_list(document.ancestor_origins_list_creation_steps(vm));

    // 22. If creator is non-null:
    if let (Some(creator), Some(creator_settings)) = (creator, &creator_settings) {
        // 1. Set document's referrer to the serialization of creator's URL.
        dom_bindings::set_document_referrer(
            main_thread,
            cell,
            dom_bindings::serialized_document_url(main_thread, creator.cell()),
        );

        // 2. Set document's policy container to a clone of creator's policy container.
        // SAFETY: The documents are live.
        unsafe { web_dom_document_set_policy_container_to_a_clone(document.as_ptr(), creator.as_ptr()) };

        // 3. If creator's origin is same origin with creator's relevant settings object's top-level origin, then set
        //    document's opener policy to creator's browsing context's top-level browsing context's active document's
        //    opener policy.
        let creator_top_level_origin = creator_settings
            .top_level_origin()
            .expect("the environment of a creator has a top-level origin");
        if creator.origin().is_same_origin(&creator_top_level_origin) {
            // SAFETY: The documents are live.
            unsafe { web_dom_document_set_opener_policy_to_that_of_the_top_level(document.as_ptr(), creator.as_ptr()) };
        }
    }

    // 23. Assert: document's URL and document's relevant settings object's creation URL are about:blank.
    assert_eq!(document.url().as_str(), "about:blank");
    assert_eq!(settings.creation_url().as_str(), "about:blank");

    // AD-HOC: A document of a WebExtension's origin gets the extension's API before any script of it runs.
    // SAFETY: The document is live.
    unsafe { web_extensions_initial_document_was_created(document.as_ptr()) };

    // 24. Mark document as ready for post-load tasks.
    // SAFETY: The document is live.
    unsafe { web_dom_document_mark_as_ready_for_post_load_tasks(document.as_ptr()) };

    // 25. Populate with html/head/body given document.
    populate(main_thread, cell);
    if embedder.is_none() {
        support_light_and_dark_color_schemes(&document);
    }

    // 26. Make active document.
    dom_bindings::make_active(main_thread, cell);

    // 27. Completely finish loading document.
    dom_bindings::completely_finish_loading(main_thread, cell);

    // 28. Return browsingContext and document.
    document
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#determining-the-origin
fn determine_the_origin(
    page: &CppPage,
    sandbox_flags: SandboxingFlagSet,
    source_origin: Option<&Origin>,
    child_document_id: Option<&CrossProcessId>,
) -> Origin {
    let mut origin: Option<Origin> = None;
    let mut determine = |source_origin: *const FfiOrigin| {
        // SAFETY: The page is live, and the rest outlives the call.
        unsafe {
            web_html_determine_the_origin_of_a_new_browsing_context(
                page.as_ptr(),
                sandbox_flags,
                source_origin,
                child_document_id,
                (&raw mut origin).cast(),
                on_origin,
            );
        }
    };
    match source_origin {
        Some(source_origin) => FfiOrigin::with_origin(source_origin, |source_origin| determine(source_origin)),
        None => determine(core::ptr::null()),
    }
    origin.expect("LibWeb calls back with the origin")
}

/// # Safety
///
/// `opener` must be a live browsing context, and the members of `initialization` as NewBrowsingContextInitializationAbi
/// says, and valid for the call.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_html_create_a_new_auxiliary_browsing_context_and_document(
    page: &LentCppCell<cpp_class::Page>,
    opener: BrowsingContextRef,
    initialization: NewBrowsingContextInitializationAbi<'_>,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let document = unsafe {
        create_a_new_auxiliary_browsing_context_and_document(
            page.vm(),
            &CppPage::from_lent(page),
            opener,
            initialization,
        )
    };
    document.as_ptr()
}

/// # Safety
///
/// `existing_window_proxy` must be null or a live HTML::WindowProxy, and the members of `initialization` as
/// NewBrowsingContextInitializationAbi says, and valid for the call.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_html_create_a_new_browsing_context_and_document(
    page: &LentCppCell<cpp_class::Page>,
    creator: Option<&LentCppCell<cpp_class::Document>>,
    embedder: Option<&NodeCell>,
    existing_window_proxy: Option<NonNull<c_void>>,
    initialization: NewBrowsingContextInitializationAbi<'_>,
) -> *mut c_void {
    let creator = creator.map(CppDocument::from_lent);
    // SAFETY: Guaranteed by the caller.
    let document = unsafe {
        create_a_new_browsing_context_and_document(
            page.vm(),
            &CppPage::from_lent(page),
            creator.as_ref(),
            embedder,
            existing_window_proxy,
            initialization,
        )
    };
    document.as_ptr()
}

/// Creates a new browsing context and document given the node document of `embedder`, `embedder` and the group of its
/// top-level browsing context, for Rust/src/html/navigable_container.rs.
#[unsafe(no_mangle)]
extern "C" fn web_html_create_the_browsing_context_and_document_of_a_container(
    embedder: &NodeCell,
) -> NonNull<NodeCell> {
    // SAFETY: The element is live.
    let vm = unsafe { vm_of_cell(core::ptr::from_ref(embedder).cast_mut().cast()) };
    let creator = document_of(vm, embedder);
    // SAFETY: The initialization has no pointers.
    let document = unsafe {
        create_a_new_browsing_context_and_document(
            vm,
            &creator.page(),
            Some(&creator),
            Some(embedder),
            None,
            NewBrowsingContextInitializationAbi {
                origin: None,
                document_id: None,
                environment_id: core::ptr::null(),
                popup_sandboxing_flags: SandboxingFlagSet::default(),
            },
        )
    };
    NonNull::from(document.cell())
}
