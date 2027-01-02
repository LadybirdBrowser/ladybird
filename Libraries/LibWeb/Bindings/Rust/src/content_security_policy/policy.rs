/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The policies of a CSP list, https://w3c.github.io/webappsec-csp/#csp-list, which LibWebCommon keeps and lends one at
//! a time.

use core::ffi::c_void;

use ak::{Utf16String, Utf16StringUnits};
use libfetch_rust::content_security_policy::directives::DirectiveKind;
use libfetch_rust::content_security_policy::source_expression::equals_ignoring_ascii_case;
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::content_security_policy::security_policy_violation_event::SecurityPolicyViolationEventDisposition;
use crate::dom::document::CppDocument;
use crate::dom::element::CppElement;

/// What takes a policy that LibWeb lends for the call. Returns whether LibWeb is to go on with the next one.
pub(crate) type OnPolicy = unsafe extern "C" fn(context: *mut c_void, policy: &Policy<'_>) -> bool;

unsafe extern "C" {
    /// Lends the policies of the CSP list of the settings object's policy container in order. The callback must not
    /// run script, which could add a policy to the list.
    fn web_content_security_policy_for_each_policy(
        settings_object: *mut c_void,
        context: *mut c_void,
        on_policy: OnPolicy,
    );
    /// web_content_security_policy_for_each_policy(), given a node rather than the relevant settings object of its node
    /// document.
    fn web_content_security_policy_for_each_policy_of_node_document(
        node: *mut c_void,
        context: *mut c_void,
        on_policy: OnPolicy,
    );
}

/// https://w3c.github.io/webappsec-csp/#directives
/// NB: Laid out as LentDirective in Libraries/LibWeb/ContentSecurityPolicy/BlockingAlgorithms.cpp.
#[repr(C)]
pub struct Directive<'a> {
    pub(crate) kind: DirectiveKind,
    value: ak::Span<'a, Utf16String>,
}

impl Directive<'_> {
    /// https://w3c.github.io/webappsec-csp/#directive-value
    pub(crate) fn value(&self) -> &[Utf16String] {
        self.value.as_slice()
    }

    /// Whether the value contains an ASCII case-insensitive match for the keyword.
    pub(crate) fn contains_keyword(&self, keyword: &str) -> bool {
        self.value()
            .iter()
            .any(|expression| is_keyword(expression.as_units(), keyword))
    }
}

/// Whether the expression is an ASCII case-insensitive match for the keyword.
pub(crate) fn is_keyword(expression: Utf16StringUnits<'_>, keyword: &str) -> bool {
    equals_ignoring_ascii_case(expression, keyword.as_bytes())
}

/// https://w3c.github.io/webappsec-csp/#content-security-policy-object
/// NB: Laid out as LentPolicy in Libraries/LibWeb/ContentSecurityPolicy/BlockingAlgorithms.cpp.
#[repr(C)]
pub struct Policy<'a> {
    directives: ak::Span<'a, Directive<'a>>,
    self_origin: &'a FfiOrigin,
    /// The UTF-8 text that the policy was parsed from, which stands in for its serialization.
    pre_parsed_policy_string: ak::Span<'a, u8>,
    pub(crate) disposition: SecurityPolicyViolationEventDisposition,
    /// Whether the policy's source is "meta", https://w3c.github.io/webappsec-csp/#policy-source
    pub(crate) is_of_meta_element: bool,
}

impl Policy<'_> {
    /// https://w3c.github.io/webappsec-csp/#policy-directive-set
    pub(crate) fn directives(&self) -> &[Directive<'_>] {
        self.directives.as_slice()
    }

    pub(crate) fn directive(&self, kind: DirectiveKind) -> Option<&Directive<'_>> {
        self.directives().iter().find(|directive| directive.kind == kind)
    }

    /// https://w3c.github.io/webappsec-csp/#policy-self-origin
    pub(crate) fn self_origin(&self) -> Origin {
        // SAFETY: LibWeb lends the origin along with the policy.
        unsafe { self.self_origin.to_origin() }
    }

    pub(crate) fn pre_parsed_policy_string(&self) -> &str {
        core::str::from_utf8(self.pre_parsed_policy_string.as_slice()).expect("AK strings are UTF-8")
    }

    /// Whether the disposition is "enforce".
    pub(crate) fn is_enforced(&self) -> bool {
        self.disposition == SecurityPolicyViolationEventDisposition::Enforce
    }
}

/// Runs the steps with each policy of the CSP list of the settings object, in order, until they return a value, which
/// this returns.
pub(crate) fn find_map_policy<R>(
    settings_object: &CppEnvironmentSettingsObject,
    steps: impl FnMut(&Policy<'_>) -> Option<R>,
) -> Option<R> {
    find_map_lent_policy(
        // SAFETY: The settings object is live, and the context and the callback belong together.
        |context, on_policy| unsafe {
            web_content_security_policy_for_each_policy(settings_object.as_ptr(), context, on_policy);
        },
        steps,
    )
}

/// Runs the steps with each policy of the CSP list of the global object of the element's node document, in order.
/// OPTIMIZATION: This asks LibWeb once, where getting the settings object first would ask it twice. Few documents have a
///               policy, and those that have none ask for every inline event handler that the parser sets.
pub(crate) fn for_each_policy_of_node_document(element: &CppElement, steps: impl FnMut(&Policy<'_>)) {
    // SAFETY: The element is live.
    unsafe { for_each_policy_of_document_of(element.as_ptr(), steps) };
}

/// Runs the steps with each policy of the CSP list of the document's global object, in order.
pub(crate) fn for_each_policy_of_document(document: &CppDocument, steps: impl FnMut(&Policy<'_>)) {
    // SAFETY: The document is live.
    unsafe { for_each_policy_of_document_of(document.as_ptr(), steps) };
}

/// # Safety
///
/// `node` must be a live Node.
unsafe fn for_each_policy_of_document_of(node: *mut c_void, mut steps: impl FnMut(&Policy<'_>)) {
    find_map_lent_policy(
        // SAFETY: The node is live, and the context and the callback belong together.
        |context, on_policy| unsafe {
            web_content_security_policy_for_each_policy_of_node_document(node, context, on_policy);
        },
        |policy| {
            steps(policy);
            None::<()>
        },
    );
}

/// find_map_policy(), given the call that lends the policies.
pub(crate) fn find_map_lent_policy<R, F: FnMut(&Policy<'_>) -> Option<R>>(
    lend_policies: impl FnOnce(*mut c_void, OnPolicy),
    steps: F,
) -> Option<R> {
    struct Context<R, F> {
        steps: F,
        result: Option<R>,
    }

    unsafe extern "C" fn on_policy<R, F: FnMut(&Policy<'_>) -> Option<R>>(
        context: *mut c_void,
        policy: &Policy<'_>,
    ) -> bool {
        // SAFETY: The context is the one below, which nothing else uses while LibWeb lends the policies.
        let context = unsafe { &mut *context.cast::<Context<R, F>>() };
        context.result = (context.steps)(policy);
        context.result.is_none()
    }

    let mut context = Context { steps, result: None };
    lend_policies((&raw mut context).cast(), on_policy::<R, F>);
    context.result
}

/// https://w3c.github.io/webappsec-csp/#directive-name
pub(crate) const fn directive_name(kind: DirectiveKind) -> &'static str {
    match kind {
        DirectiveKind::BaseUri => "base-uri",
        DirectiveKind::ChildSrc => "child-src",
        DirectiveKind::ConnectSrc => "connect-src",
        DirectiveKind::DefaultSrc => "default-src",
        DirectiveKind::FontSrc => "font-src",
        DirectiveKind::FormAction => "form-action",
        DirectiveKind::FrameAncestors => "frame-ancestors",
        DirectiveKind::FrameSrc => "frame-src",
        DirectiveKind::ImgSrc => "img-src",
        DirectiveKind::ManifestSrc => "manifest-src",
        DirectiveKind::MediaSrc => "media-src",
        DirectiveKind::ObjectSrc => "object-src",
        DirectiveKind::ReportTo => "report-to",
        DirectiveKind::ReportUri => "report-uri",
        DirectiveKind::RequireTrustedTypesFor => "require-trusted-types-for",
        DirectiveKind::Sandbox => "sandbox",
        DirectiveKind::ScriptSrc => "script-src",
        DirectiveKind::ScriptSrcElem => "script-src-elem",
        DirectiveKind::ScriptSrcAttr => "script-src-attr",
        DirectiveKind::StyleSrc => "style-src",
        DirectiveKind::StyleSrcElem => "style-src-elem",
        DirectiveKind::StyleSrcAttr => "style-src-attr",
        DirectiveKind::TrustedTypes => "trusted-types",
        DirectiveKind::UpgradeInsecureRequests => "upgrade-insecure-requests",
        DirectiveKind::WebRTC => "webrtc",
        DirectiveKind::WorkerSrc => "worker-src",
        DirectiveKind::Unrecognized => "",
    }
}
