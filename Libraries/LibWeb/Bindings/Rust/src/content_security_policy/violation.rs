/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Violations of a policy, https://w3c.github.io/webappsec-csp/#violation

use std::cell::RefCell;
use std::rc::Rc;

use ak::Utf16String;
use libfetch_rust::content_security_policy::directives::DirectiveKind;
use libfetch_rust::infrastructure::http::request::{
    CredentialsMode, Destination, RedirectMode, RequestOrigin, TraversableForUserPrompts,
};
use libhttp_rust::header::Header;
use libhttp_rust::header_list::HeaderList;
use libjs_rust::api::{Trace, Vm};
use liburl_rust::Url;
use liburl_rust::url::{BasicParseOptions, ExcludeFragment, basic_parse};

use crate::bindings::conversions::UsvString;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEventTarget, current_high_resolution_time};
use crate::bindings::global_object::{CppWindow, window_from_global_object, worker_global_scope_from_global_object};
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{TaskSource, queue_a_task};
use crate::content_security_policy::policy::{Policy, directive_name};
use crate::content_security_policy::security_policy_violation_event::{
    SecurityPolicyViolationEvent, SecurityPolicyViolationEventDisposition, SecurityPolicyViolationEventInit,
};
use crate::dom::element::CppElement;
use crate::dom::event::EventInit;
use crate::fetch::body_init::{XMLHttpRequestBodyInit, safely_extract_body};
use crate::fetch::fetching::{BodyIntent, FetchAlgorithms, UseParallelQueue, fetch};
use crate::fetch::infrastructure::http::requests::{InfrastructureRequest, materialize};
use crate::html::fetch_client::FetchClient;
use crate::html::worker_global_scope::WorkerGlobalScopeRef;
use crate::infra::json::{InfraValue, serialize_an_infra_value_to_json_bytes};

/// https://w3c.github.io/webappsec-csp/#violation-resource
/// Each violation has a resource, which is either null, "inline", "eval", "wasm-eval", "trusted-types-policy"
/// "trusted-types-sink" or a URL. It represents the resource which violated the policy.
/// Spec Note: The value null for a violation’s resource is only allowed while the violation is being populated. By the
///            time the violation is reported and its resource is used for obtaining the blocked URI, the violation’s
///            resource should be populated with a URL or one of the allowed strings.
// NB: Creating a violation takes the resource, so it is never null.
#[derive(Clone)]
pub(crate) enum Resource {
    Inline,
    Eval,
    WasmEval,
    TrustedTypesPolicy,
    TrustedTypesSink,
    Url(Url),
}

/// https://w3c.github.io/webappsec-csp/#violation-global-object
/// Each violation has a global object, which is the global object whose policy has been violated.
#[derive(Clone, Trace)]
enum ViolationGlobal {
    Window(CppWindow),
    WorkerGlobalScope(WorkerGlobalScopeRef),
}

/// https://w3c.github.io/webappsec-csp/#violation-source-file, with
/// https://w3c.github.io/webappsec-csp/#violation-line-number and
/// https://w3c.github.io/webappsec-csp/#violation-column-number.
#[derive(Clone)]
struct SourceLocation {
    file: Url,
    line_number: u32,
    column_number: u32,
}

/// https://w3c.github.io/webappsec-csp/#violation
/// A violation represents an action or resource which goes against the set of policy objects associated with a global
/// object.
#[derive(Clone, Trace)]
pub(crate) struct Violation {
    // NB: This is none for a global object that is null or a WorkletGlobalScope.
    global: Option<ViolationGlobal>,
    /// https://w3c.github.io/webappsec-csp/#violation-element
    /// Each violation has a element, which is either null or an element.
    element: Option<CppElement>,
    #[gc(untraced)]
    resource: Resource,
    /// https://w3c.github.io/webappsec-csp/#violation-referrer
    /// Each violation has a referrer, which is either null, or a URL. It represents the referrer of the resource whose
    /// policy was violated.
    #[gc(untraced)]
    referrer: Option<Url>,
    /// https://w3c.github.io/webappsec-csp/#violation-effective-directive
    /// Each violation has an effective directive which is a non-empty string representing the directive whose
    /// enforcement caused the violation.
    #[gc(untraced)]
    effective_directive: DirectiveKind,
    #[gc(untraced)]
    source_location: Option<SourceLocation>,
    /// https://w3c.github.io/webappsec-csp/#violation-sample
    /// Each violation has a sample, which is a string. It is the empty string unless otherwise specified.
    #[gc(untraced)]
    sample: Utf16String,
    // https://w3c.github.io/webappsec-csp/#violation-policy
    // Each violation has a policy, which is the policy that has been violated.
    // NB: These are what reporting the violation reads of it.
    #[gc(untraced)]
    original_policy: Utf16String,
    #[gc(untraced)]
    disposition: SecurityPolicyViolationEventDisposition,
    /// The value of the "report-uri" directive of the policy, unless it has a "report-to" directive, which takes its
    /// place.
    #[gc(untraced)]
    report_uri: Vec<Utf16String>,
}

/// https://w3c.github.io/webappsec-csp/#violation-status
/// Each violation has a status which is a non-negative integer representing the HTTP status code of the resource for
/// which the global object was instantiated.
// FIXME: 4. Set violation’s status to the HTTP status code for the resource associated with violation’s global object.
// SPEC ISSUE 2: How, exactly, do we get the status code? We don’t actually store it anywhere.
const STATUS: u16 = 0;

/// https://w3c.github.io/webappsec-csp/#strip-url-for-use-in-reports
fn strip_url_for_use_in_reports(url: &Url) -> String {
    // 1. If url’s scheme is not an HTTP(S) scheme, then return url’s scheme.
    if !matches!(url.scheme(), "http" | "https") {
        return url.scheme().to_string();
    }

    // 2. Set url’s fragment to the empty string.
    // FIXME: File spec issue about potentially meaning `null` here, as using empty string leaves a stray # at the end.
    let mut url = url.clone();
    url.set_fragment(None);

    // 3. Set url’s username to the empty string.
    url.set_username("");

    // 4. Set url’s password to the empty string.
    url.set_password("");

    // 5. Return the result of executing the URL serializer on url.
    url.serialize(ExcludeFragment::No).to_string()
}

impl Violation {
    /// https://w3c.github.io/webappsec-csp/#create-violation-for-global
    ///
    /// NB: This takes the relevant settings object of the global object, or none for a null global object. The callers
    ///     set the resource of the violation right after, so this takes it too.
    pub(crate) fn create_a_violation_object_for_global_policy_and_directive(
        global_settings_object: Option<&CppEnvironmentSettingsObject>,
        policy: &Policy<'_>,
        directive: DirectiveKind,
        resource: Resource,
    ) -> Self {
        let global = global_settings_object.and_then(|settings_object| {
            let global = settings_object.global_object();
            window_from_global_object(global)
                .map(ViolationGlobal::Window)
                .or_else(|| worker_global_scope_from_global_object(global).map(ViolationGlobal::WorkerGlobalScope))
        });

        // 1. Let violation be a new violation whose global object is global, policy is policy, effective directive is
        //    directive, and resource is null.
        // 2. If the user agent is currently executing script, and can extract a source file’s URL, line number,
        //    and column number from the global, set violation’s source file, line number, and column number
        //    accordingly.
        // SPEC ISSUE 1:  Is this kind of thing specified anywhere? I didn’t see anything that looked useful in [ECMA262].
        // NOTE: User agents need to ensure that the source file is the URL requested by the page, pre-redirects. If that’s
        //       not possible, user agents need to strip the URL down to an origin to avoid unintentional leakage.
        // NB: We use the innermost stack frame that has a source location. The name in a sourceURL comment is
        //     not a URL that the page requested.
        let source_location = Vm::of_this_thread().innermost_source_range().and_then(|source_range| {
            if source_range.code.is_named_by_its_code() {
                return None;
            }
            let file = basic_parse(source_range.filename().as_units(), BasicParseOptions::new())?;
            Some(SourceLocation {
                file,
                line_number: source_range.start.line,
                column_number: source_range.start.column,
            })
        });

        // 3. If global is a Window object, set violation’s referrer to global’s document's referrer.
        let referrer = match &global {
            Some(ViolationGlobal::Window(window)) => basic_parse(
                window.associated_document().referrer().as_units(),
                BasicParseOptions::new(),
            ),
            _ => None,
        };

        // 5. Return violation.
        let report_uri = match policy.directive(DirectiveKind::ReportUri) {
            Some(directive) if policy.directive(DirectiveKind::ReportTo).is_none() => directive.value().to_vec(),
            _ => Vec::new(),
        };
        Self {
            global,
            element: None,
            resource,
            referrer,
            effective_directive: directive,
            source_location,
            sample: Utf16String::default(),
            original_policy: Utf16String::from_utf8(policy.pre_parsed_policy_string()),
            disposition: policy.disposition,
            report_uri,
        }
    }

    pub(crate) fn set_element(&mut self, element: CppElement) {
        self.element = Some(element);
    }

    pub(crate) fn set_sample(&mut self, sample: Utf16String) {
        self.sample = sample;
    }

    /// https://w3c.github.io/webappsec-csp/#violation-url
    fn url(&self) -> Option<Url> {
        // Each violation has a url which is its global object’s URL.
        // FIXME: What do we return for a null global object?
        Some(match self.global.as_ref()? {
            ViolationGlobal::Window(window) => window.associated_document().url(),
            ViolationGlobal::WorkerGlobalScope(worker) => worker.url(),
        })
    }

    /// https://w3c.github.io/webappsec-csp/#obtain-violation-blocked-uri
    fn obtain_the_blocked_uri_of_resource(&self) -> String {
        // 1. Assert: resource is a URL or a string.
        match &self.resource {
            // 2. If resource is a URL, return the result of executing § 5.4 Strip URL for use in reports on resource.
            Resource::Url(url) => strip_url_for_use_in_reports(url),

            // 3. Return resource.
            Resource::Inline => "inline".to_string(),
            Resource::Eval => "eval".to_string(),
            Resource::WasmEval => "wasm-eval".to_string(),
            Resource::TrustedTypesPolicy => "trusted-types-policy".to_string(),
            Resource::TrustedTypesSink => "trusted-types-sink".to_string(),
        }
    }

    /// https://w3c.github.io/webappsec-csp/#deprecated-serialize-violation
    fn obtain_the_deprecated_serialization(&self, vm: &Vm, settings_object: &CppEnvironmentSettingsObject) -> Vec<u8> {
        let string = |string: String| InfraValue::String(Utf16String::from_utf8(&string));
        let number = |number: u32| InfraValue::Number(number);
        let effective_directive =
            || InfraValue::String(Utf16String::from_utf8(directive_name(self.effective_directive)));

        // 1. Let body be a map with its keys initialized as follows:
        let mut body = vec![
            // "document-uri"
            //    The result of executing § 5.4 Strip URL for use in reports on violation's url.
            (
                "document-uri",
                string(
                    self.url()
                        .as_ref()
                        .map(strip_url_for_use_in_reports)
                        .unwrap_or_default(),
                ),
            ),
            // "referrer"
            //    The result of executing § 5.4 Strip URL for use in reports on violation's referrer.
            // FIXME: File spec issue that referrer can be null here.
            (
                "referrer",
                self.referrer.as_ref().map_or(InfraValue::Null, |referrer| {
                    string(strip_url_for_use_in_reports(referrer))
                }),
            ),
            // "blocked-uri"
            //    The result of executing § 5.2 Obtain the blockedURI of a violation’s resource on violation’s resource.
            ("blocked_uri", string(self.obtain_the_blocked_uri_of_resource())),
            // "effective-directive"
            //    violation's effective directive
            ("effective-directive", effective_directive()),
            // "violated-directive"
            //    violation's effective directive
            ("violated-directive", effective_directive()),
            // "original-policy"
            //    The serialization of violation's policy
            ("original-policy", InfraValue::String(self.original_policy.clone())),
            // "disposition"
            //    The disposition of violation's policy
            (
                "disposition",
                InfraValue::String(Utf16String::from_utf8(match self.disposition {
                    SecurityPolicyViolationEventDisposition::Enforce => "enforce",
                    SecurityPolicyViolationEventDisposition::Report => "report",
                })),
            ),
            // "status-code"
            //    violation's status
            ("status-code", number(u32::from(STATUS))),
            // "script-sample"
            //    violation's sample
            // Spec Note: The name script-sample was chosen for compatibility with an earlier iteration of this feature
            //            which has shipped in Firefox since its initial implementation of CSP. Despite the name, this
            //            field will contain samples for non-script violations, like stylesheets. The data contained in a
            //            SecurityPolicyViolationEvent object, and in reports generated via the new report-to directive,
            //            is named in a more encompassing fashion: sample.
            ("script-sample", InfraValue::String(self.sample.clone())),
        ];

        // 2. If violation’s source file is not null:
        if let Some(source_location) = &self.source_location {
            // 1. Set body["source-file'] to the result of executing § 5.4 Strip URL for use in reports on violation’s
            //    source file.
            body.push((
                "source-file",
                string(strip_url_for_use_in_reports(&source_location.file)),
            ));

            // 2. Set body["line-number"] to violation’s line number.
            body.push(("line-number", number(source_location.line_number)));

            // 3. Set body["column-number"] to violation’s column number.
            body.push(("column-number", number(source_location.column_number)));
        }

        // 3. Assert: If body["blocked-uri"] is not "inline", then body["sample"] is the empty string.
        // FIXME: File spec issue that body["sample"] should be body["script-sample"]
        // FIXME: This is not a valid assertion, since Eval, TrustedTypesSink and TrustedTypesPolicy provide a sample. https://github.com/w3c/webappsec-csp/issues/788
        assert!(
            matches!(
                self.resource,
                Resource::Inline | Resource::Eval | Resource::TrustedTypesSink | Resource::TrustedTypesPolicy
            ) || self.sample.is_empty()
        );

        // 4. Return the result of serialize an infra value to JSON bytes given «[ "csp-report" → body ]».
        serialize_an_infra_value_to_json_bytes(
            vm,
            settings_object.realm(),
            &InfraValue::Map(vec![("csp-report", InfraValue::Map(body))]),
        )
    }

    /// https://w3c.github.io/webappsec-csp/#report-violation
    ///
    /// NB: The violation is reported with the settings object.
    pub(crate) fn report_a_violation(self, settings_object: &CppEnvironmentSettingsObject) {
        ak::dbgln!(
            "Content Security Policy violation{}: Refusing access to resource '{}' because it does not appear in the '{}' directive.",
            match self.disposition {
                SecurityPolicyViolationEventDisposition::Enforce => "",
                SecurityPolicyViolationEventDisposition::Report => " (report only)",
            },
            self.obtain_the_blocked_uri_of_resource(),
            directive_name(self.effective_directive)
        );

        // 1. Let global be violation’s global object.
        // 2. Let target be violation’s element.
        // 3. Queue a task to run the following steps:
        // Spec Note: We "queue a task" here to ensure that the event targeting and dispatch happens after JavaScript
        //            completes execution of the task responsible for a given violation (which might manipulate the DOM).
        queue_a_task(
            Vm::of_this_thread(),
            TaskSource::Unspecified,
            (self, settings_object.clone()),
            |vm, (violation, settings_object)| {
                violation.fire_an_event(vm, &settings_object);
                violation.send_reports(vm, &settings_object);
            },
        );
    }

    /// The target that the steps of reporting the violation fire the event at.
    fn event_target(&self) -> Option<CppEventTarget> {
        // SAFETY: An Element and a Document are EventTargets, whose cells start where theirs do, as EventTarget is
        //         their primary base class.
        let event_target = |node| unsafe { CppEventTarget::from_raw(node) };

        // 1. If target is not null, and global is a Window, and target’s shadow-including root is not global’s
        //    associated Document, set target to null.
        // Spec Note: This ensures that we fire events only at elements connected to violation’s policy’s Document.
        //            If a violation is caused by an element which isn’t connected to that document, we’ll fire the
        //            event at the document rather than the element in order to ensure that the violation is visible
        //            to the document’s listeners.
        if let Some(element) = &self.element {
            let is_connected_to_document_of_global = match &self.global {
                Some(ViolationGlobal::Window(window)) => {
                    element.shadow_including_root_is(&window.associated_document())
                }
                _ => true,
            };
            if is_connected_to_document_of_global {
                return Some(event_target(element.as_ptr()));
            }
        }

        // 2. If target is null:
        //    1. Set target to violation’s global object.
        //    2. If target is a Window, set target to target’s associated Document.
        match &self.global {
            Some(ViolationGlobal::Window(window)) => Some(event_target(window.associated_document().as_ptr())),
            Some(ViolationGlobal::WorkerGlobalScope(worker)) => Some(worker.event_target().clone()),
            None => None,
        }
    }

    /// Steps 3.1 to 3.3 of reporting the violation.
    fn fire_an_event(&self, vm: &Vm, settings_object: &CppEnvironmentSettingsObject) {
        // 3. If target implements EventTarget, fire an event named securitypolicyviolation that uses the
        //    SecurityPolicyViolationEvent interface at target with its attributes initialized as follows:
        let Some(event_target) = self.event_target() else {
            return;
        };
        let stripped_url =
            |url: Option<&Url>| UsvString::from_utf8(&url.map(strip_url_for_use_in_reports).unwrap_or_default());
        let effective_directive = Utf16String::from_utf8(directive_name(self.effective_directive));
        let source_location = self.source_location.as_ref();
        let event_init = SecurityPolicyViolationEventInit {
            parent: EventInit {
                // bubbles
                //    true
                bubbles: true,
                cancelable: false,
                // composed
                //    true
                // Spec Note: We set the composed attribute, which means that this event can be captured on its way
                //            into, and will bubble its way out of a shadow tree. target, et al will be automagically
                //            scoped correctly for the main tree.
                composed: true,
            },
            // documentURI
            //    The result of executing § 5.4 Strip URL for use in reports on violation's url.
            document_uri: stripped_url(self.url().as_ref()),
            // referrer
            //    The result of executing § 5.4 Strip URL for use in reports on violation's referrer.
            // FIXME: File spec issue for referrer being potentially null.
            referrer: stripped_url(self.referrer.as_ref()),
            // blockedURI
            //    The result of executing § 5.2 Obtain the blockedURI of a violation's resource on violation’s
            //    resource.
            blocked_uri: UsvString::from_utf8(&self.obtain_the_blocked_uri_of_resource()),
            // effectiveDirective
            //    violation's effective directive
            effective_directive: effective_directive.clone(),
            // violatedDirective
            //    violation's effective directive
            // Spec Note: Both effectiveDirective and violatedDirective are the same value. This is intentional
            //            to maintain backwards compatibility.
            violated_directive: effective_directive,
            // originalPolicy
            //    The serialization of violation's policy
            original_policy: self.original_policy.clone(),
            // disposition
            //    violation's disposition
            disposition: self.disposition,
            // sourceFile
            //    The result of executing § 5.4 Strip URL for use in reports on violation’s source file, if
            //    violation's source file is not null, or null otherwise.
            source_file: stripped_url(source_location.map(|location| &location.file)),
            // statusCode
            //    violation's status
            status_code: STATUS,
            // lineNumber
            //    violation’s line number
            line_number: source_location.map_or(0, |location| location.line_number),
            // columnNumber
            //    violation’s column number
            column_number: source_location.map_or(0, |location| location.column_number),
            // sample
            //    violation's sample
            sample: self.sample.clone(),
        };
        let event = SecurityPolicyViolationEvent::create(
            vm,
            current_high_resolution_time(settings_object.realm()),
            &Utf16String::from_ascii(b"securitypolicyviolation"),
            event_init,
        );
        event_target.dispatch_event(event);
    }

    /// Step 3.4 of reporting the violation.
    fn send_reports(&self, vm: &Vm, settings_object: &CppEnvironmentSettingsObject) {
        // 4. If violation’s policy’s directive set contains a directive named "report-uri" directive:
        //    1. If violation’s policy’s directive set contains a directive named "report-to", skip the remaining
        //       substeps.
        // NB: The violation has no tokens then.
        //    1. For each token of directive’s value:
        let url = self.url();
        for token in &self.report_uri {
            // 1. Let endpoint be the result of executing the URL parser with token as the input, and violation’s url as
            //    the base URL.
            // 2. If endpoint is not a valid URL, skip the remaining substeps.
            let options = match &url {
                Some(url) => BasicParseOptions::new().base_url(url),
                None => BasicParseOptions::new(),
            };
            let Some(endpoint) = basic_parse(token.as_units(), options) else {
                continue;
            };

            // 3. Let request be a new request, initialized as follows:
            // url
            //    violation’s url
            // FIXME: File spec issue that this is incorrect, it should be `endpoint` instead.
            let mut request = InfrastructureRequest::new(endpoint);

            // method
            //    "POST"
            request.method = b"POST".to_vec();

            // origin
            //    violation's global object's relevant settings object's origin
            // FIXME: File spec issue that global object can be null, so we use the settings object we report with instead.
            request.origin = RequestOrigin::Origin(settings_object.origin());

            // traversable for user prompts
            //    "no-traversable"
            request.traversable_for_user_prompts = TraversableForUserPrompts::NoTraversable;

            // client
            //    violation's global object's relevant settings object
            request.client = Some(FetchClient::SettingsObject(settings_object.clone()));

            // destination
            //    "report"
            request.destination = Some(Destination::Report);

            // initiator
            //    ""
            request.initiator = None;

            // credentials mode
            //    "same-origin"
            request.credentials_mode = CredentialsMode::SameOrigin;

            // keepalive
            //    "true"
            request.keepalive = true;

            // header list
            //    A header list containing a single header whose name is "Content-Type", and value is
            //    "application/csp-report"
            let mut header_list = HeaderList::default();
            header_list.append(Header::new(
                b"Content-Type".as_slice(),
                b"application/csp-report".as_slice(),
            ));
            request.header_list = Rc::new(RefCell::new(header_list));

            // body
            //    The result of executing § 5.3 Obtain the deprecated serialization of violation on
            //    violation
            let body = XMLHttpRequestBodyInit::Bytes(self.obtain_the_deprecated_serialization(vm, settings_object));
            let realm = settings_object.realm();
            request.body = Some(with_temporary_execution_context_and_callbacks(realm, || {
                safely_extract_body(realm, &body).body
            }));

            // redirect mode
            //    "error"
            request.redirect_mode = RedirectMode::Error;

            // 4. Fetch request. The result will be ignored.
            fetch(
                settings_object,
                &materialize(&request),
                &FetchAlgorithms {
                    body_intent: BodyIntent::DrainAndDiscard,
                    process_response: None,
                    process_response_consume_body: None,
                },
                UseParallelQueue::No,
            );
        }

        // FIXME: 5. If violation's policy's directive set contains a directive named "report-to" directive:
    }
}
