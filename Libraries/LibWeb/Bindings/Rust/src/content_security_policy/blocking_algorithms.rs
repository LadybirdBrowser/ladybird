/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The blocking algorithms of Content Security Policy, https://w3c.github.io/webappsec-csp/

use core::ffi::c_void;

use ak::Utf16String;
use libfetch_rust::content_security_policy::directives::{
    DirectiveKind, DirectiveResult, MatchResult, does_url_match_source_list_in_origin_with_redirect_count,
    get_fetch_directive_fallback_list,
};
use libjs_rust::api::{CompilationType, ErrorKind, Gc, Realm, ThrowCompletionOr, Utf16View, Value, Vm};
use liburl_rust::RustUrl;
use liburl_rust::Url;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::hooks::InlineType;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::implementation_if_wrapper;
use crate::bindings::realm_data::wrapper_world_if_set_up;
use crate::content_security_policy::inline_checks::{get_the_effective_directive_for_inline_checks, inline_check};
use crate::content_security_policy::policy::{
    Directive, OnPolicy, Policy, directive_name, find_map_lent_policy, find_map_policy,
    for_each_policy_of_node_document,
};
use crate::content_security_policy::violation::{Resource, Violation};
use crate::dom::element::CppElement;
use crate::trusted_types::require_trusted_types_for_directive::{
    does_sink_require_trusted_types, require_trusted_types_for_pre_navigation_check,
};
use crate::trusted_types::trusted_script::TrustedScript;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};
use crate::web_assembly::errors::{WebAssemblyError, throw_webassembly_error};

unsafe extern "C" {
    /// Lends the policies of the CSP list of the request's policy container in order, which it keeps alive. The
    /// callback may run script.
    fn web_content_security_policy_for_each_policy_of_request(
        request: *mut c_void,
        context: *mut c_void,
        on_policy: OnPolicy,
    );
    /// Sets the request's URL to the URL, which is lent for the call.
    fn web_content_security_policy_set_request_url(request: *mut c_void, url: &RustUrl);
    /// Reports the violation of a policy of a client that another process hosts, given the index of the policy in the
    /// client's CSP list. The strings are lent for the call.
    fn web_content_security_policy_report_a_violation_of_a_remote_client(
        page: *mut c_void,
        policy_index: u64,
        directive: ak::Span<'_, u8>,
        resource: &RustUrl,
    );
}

fn throw_eval_error<T>(vm: &Vm) -> ThrowCompletionOr<T> {
    vm.throw_completion_with_message(ErrorKind::EvalError, "Blocked by Content Security Policy".to_string())
}

fn throw_compile_error<T>(vm: &Vm, realm: Gc<Realm>) -> ThrowCompletionOr<T> {
    Err(throw_webassembly_error(
        vm,
        realm,
        WebAssemblyError::Compile,
        "Blocked by Content Security Policy",
    ))
}

/// Runs the steps with each policy of the CSP list of the settings object, in order.
fn for_each_policy(settings_object: &CppEnvironmentSettingsObject, mut steps: impl FnMut(&Policy<'_>)) {
    find_map_policy(settings_object, |policy| {
        steps(policy);
        None::<()>
    });
}

/// Whether the value implements TrustedScript, with the data.
// NB: The callers assert that the data is equal to a string, which this checks instead.
fn is_trusted_script_with_data(value: Value, data: Utf16View<'_>) -> bool {
    value.is_object()
        && implementation_if_wrapper::<TrustedScript>(value.as_object())
            .is_some_and(|trusted_script| Utf16View::of_string(trusted_script.data()) == data)
}

/// Whether the wrapper world of the realm lets its script compile strings or WebAssembly bytes, or nothing if the realm
/// is of the main world, whose compilation the policies of its global govern.
///
/// INTEROP: The policies of a page do not govern the strings and WebAssembly bytes that script of another world, such
///          as the content script of an extension, compiles. That world shares the global's settings object, which
///          holds the policies of the page, so the algorithms below would apply those.
// FIXME: The content scripts of an extension should get its content script policy.
pub(crate) fn world_allows_compilation(vm: &Vm, realm: Gc<Realm>, wasm: bool) -> Option<bool> {
    let world = wrapper_world_if_set_up(vm, realm).filter(|world| !world.is_main_world())?;
    Some(world.allows_compilation(wasm))
}

/// The source list that governs the compilation of strings and WebAssembly bytes under the policy, if it has one.
fn script_source_list<'a>(policy: &'a Policy<'_>) -> Option<&'a Directive<'a>> {
    // 1. Let source-list be null.
    // 2. If policy contains a directive whose name is "script-src", then set source-list to that directive's value.
    //    Otherwise if policy contains a directive whose name is "default-src", then set source-list to that directive’s
    //    value.
    policy
        .directive(DirectiveKind::ScriptSrc)
        .or_else(|| policy.directive(DirectiveKind::DefaultSrc))
}

/// Whether steps 3 to 5 of EnsureCSPDoesNotBlockStringCompilation, given the settings object of realm and sourceString,
/// result in "Blocked". For a compilation type of "TIMER", the earlier steps check nothing.
/// https://w3c.github.io/webappsec-csp/#can-compile-strings
pub(crate) fn policies_block_string_compilation(
    settings_object: &CppEnvironmentSettingsObject,
    source_string: Utf16View<'_>,
) -> bool {
    // 3. Let result be "Allowed".
    let mut blocked = false;

    // 4. Let global be realm’s global object.
    // NB: The settings object of realm is the relevant settings object of global.

    // 5. For each policy of global’s CSP list:
    for_each_policy(settings_object, |policy| {
        // NB: script_source_list() runs steps 1 and 2.
        // 3. If source-list is not null:
        let Some(source_list) = script_source_list(policy) else {
            return;
        };

        // 1. Let trustedTypesRequired be the result of executing does sink type require trusted types?, with realm,
        //    'script', and false.
        // 2. If trustedTypesRequired is true and source-list contains a source expression which is an ASCII
        //    case-insensitive match for the string "'trusted-types-eval'", then skip the following steps.
        if source_list.contains_keyword("'trusted-types-eval'")
            && does_sink_require_trusted_types(
                settings_object.global_object(),
                &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
                false,
            )
        {
            return;
        }

        // 3. If source-list contains a source expression which is an ASCII case-insensitive match for the string
        //    "'unsafe-eval'", then skip the following steps.
        if source_list.contains_keyword("'unsafe-eval'") {
            return;
        }

        // 4. Let violation be the result of executing § 2.4.1 Create a violation object for global, policy, and
        //    directive on global, policy, and "script-src".
        // 5. Set violation’s resource to "eval".
        let mut violation = Violation::create_a_violation_object_for_global_policy_and_directive(
            Some(settings_object),
            policy,
            DirectiveKind::ScriptSrc,
            Resource::Eval,
        );

        // 6. If source-list contains the expression "'report-sample'", then set violation’s sample to the substring of
        //    sourceString containing its first 40 characters.
        // FIXME: Should this be case insensitive?
        if source_list.contains_keyword("'report-sample'") {
            let length = source_string.length_in_code_units().min(40);
            violation.set_sample(source_string.substring_view(0, length).to_utf16_string());
        }

        // 7. Execute § 5.5 Report a violation on violation.
        violation.report_a_violation(settings_object);

        // 8. If policy’s disposition is "enforce", then set result to "Blocked".
        blocked |= policy.is_enforced();
    });
    blocked
}

/// https://w3c.github.io/webappsec-csp/#can-compile-strings
#[allow(
    clippy::too_many_arguments,
    reason = "the algorithm takes the arguments of HostEnsureCanCompileStrings"
)]
pub(crate) fn ensure_csp_does_not_block_string_compilation(
    vm: &Vm,
    realm: Gc<Realm>,
    parameter_strings: &[Utf16String],
    body_string: Utf16View<'_>,
    code_string: Utf16View<'_>,
    compilation_type: CompilationType,
    parameter_args: &[Value],
    body_arg: Value,
) -> ThrowCompletionOr<()> {
    if let Some(allowed) = world_allows_compilation(vm, realm, false) {
        return if allowed { Ok(()) } else { throw_eval_error(vm) };
    }

    // OPTIMIZATION: Without a policy, nothing requires Trusted Types and nothing below blocks.
    let settings_object = settings_object_of_realm(vm, realm);
    if find_map_policy(&settings_object, |_| Some(())).is_none() {
        return Ok(());
    }

    // 1. Let sourceString be codeString.
    let mut source_string = code_string.to_utf16_string();

    // 2. If compilationType is not "TIMER", then:
    if !matches!(compilation_type, CompilationType::Timer) {
        // 1. Let compilationSink be "Function" if compilationType is "FUNCTION", and "eval" otherwise.
        let compilation_sink = if matches!(compilation_type, CompilationType::Function) {
            "Function"
        } else {
            "eval"
        };

        // 2. Let isTrusted be true if bodyArg implements TrustedScript, and false otherwise.
        let mut is_trusted = is_trusted_script_with_data(body_arg, body_string);

        // 3. If isTrusted is true, then:
        if is_trusted {
            // 1. Assert: bodyString is equal to bodyArg’s data.
            // NB: is_trusted_script_with_data() also performs the data equality check from this step.

            // 2. Assert: parameterArgs’ size is equal to parameterStrings’ size.
            assert_eq!(parameter_args.len(), parameter_strings.len());

            // 3. For each index of the range 0 to parameterArgs’ size:
            //    1. Let arg be parameterArgs[index].
            //    2. If arg implements TrustedScript, then:
            //       1. Assert: parameterStrings[index] is equal to arg’s data.
            //    3. Otherwise, set isTrusted to false.
            is_trusted = parameter_args
                .iter()
                .zip(parameter_strings)
                .all(|(arg, string)| is_trusted_script_with_data(*arg, Utf16View::of_string(string)));
        }

        // 4. If isTrusted is false, then:
        if !is_trusted {
            // 1. Set sourceString to the result of executing the get trusted type compliant string algorithm,
            //    with TrustedScript, realm, codeString, compilationSink, and 'script'.
            // 2. If the algorithm throws an error, throw an EvalError.
            let Ok(compliant_string) = get_trusted_type_compliant_string(
                vm,
                TrustedTypeName::TrustedScript,
                realm.global_object(),
                &TrustedTypeOrString::String(source_string),
                &Utf16String::from_utf8(compilation_sink),
                &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
            ) else {
                return throw_eval_error(vm);
            };
            source_string = compliant_string;

            // 3. If sourceString is not equal to codeString, throw an EvalError.
            if Utf16View::of_string(&source_string) != code_string {
                return throw_eval_error(vm);
            }
        }
    }

    // 3. Let result be "Allowed".
    // 4. Let global be realm’s global object.
    // 5. For each policy of global’s CSP list:
    // 6. If result is "Blocked", throw an EvalError exception.
    if policies_block_string_compilation(&settings_object, Utf16View::of_string(&source_string)) {
        return throw_eval_error(vm);
    }
    Ok(())
}

/// https://w3c.github.io/webappsec-csp/#can-compile-wasm-bytes
pub(crate) fn ensure_csp_does_not_block_wasm_byte_compilation(vm: &Vm, realm: Gc<Realm>) -> ThrowCompletionOr<()> {
    if let Some(allowed) = world_allows_compilation(vm, realm, true) {
        return if allowed {
            Ok(())
        } else {
            throw_compile_error(vm, realm)
        };
    }

    // 1. Let global be realm’s global object.
    // 2. Let result be "Allowed".
    // 3. For each policy of global’s CSP list:
    let settings_object = settings_object_of_realm(vm, realm);
    let mut blocked = false;
    for_each_policy(&settings_object, |policy| {
        // NB: script_source_list() runs steps 1 and 2.
        // 3. If source-list is non-null, and does not contain a source expression which is an ASCII case-insensitive
        //    match for the string "'unsafe-eval'", and does not contain a source expression which is an ASCII
        //    case-insensitive match for the string "'wasm-unsafe-eval'", then:
        if script_source_list(policy).is_none_or(|source_list| {
            source_list.contains_keyword("'unsafe-eval'") || source_list.contains_keyword("'wasm-unsafe-eval'")
        }) {
            return;
        }

        // 1. Let violation be the result of executing § 2.4.1 Create a violation object for global, policy, and
        //    directive on global, policy, and "script-src".
        // 2. Set violation’s resource to "wasm-eval".
        // 3. Execute § 5.5 Report a violation on violation.
        Violation::create_a_violation_object_for_global_policy_and_directive(
            Some(&settings_object),
            policy,
            DirectiveKind::ScriptSrc,
            Resource::WasmEval,
        )
        .report_a_violation(&settings_object);

        // 4. If policy’s disposition is "enforce", then set result to "Blocked".
        blocked |= policy.is_enforced();
    });

    // 4. If result is "Blocked", throw a WebAssembly.CompileError exception.
    if blocked {
        return throw_compile_error(vm, realm);
    }
    Ok(())
}

/// The first 40 characters of the source.
fn first_40_code_points(source: Utf16View<'_>) -> Utf16String {
    let is_high_surrogate = |code_unit: u16| (0xD800..=0xDBFF).contains(&code_unit);
    let is_low_surrogate = |code_unit: u16| (0xDC00..=0xDFFF).contains(&code_unit);
    let length = source.length_in_code_units();
    let mut end = 0;
    for _ in 0..40 {
        if end == length {
            break;
        }
        let starts_pair = is_high_surrogate(source.code_unit_at(end))
            && end + 1 < length
            && is_low_surrogate(source.code_unit_at(end + 1));
        end += if starts_pair { 2 } else { 1 };
    }
    source.substring_view(0, end).to_utf16_string()
}

/// Whether should element's inline type behavior be blocked by Content Security Policy? returns "Blocked".
/// https://w3c.github.io/webappsec-csp/#should-block-inline
fn should_elements_inline_type_behavior_be_blocked_by_content_security_policy(
    element: &CppElement,
    r#type: InlineType,
    source: Utf16View<'_>,
) -> bool {
    // Spec Note: The valid values for type are "script", "script attribute", "style", and "style attribute".
    assert!(r#type != InlineType::Navigation);

    // 1. Assert: element is not null.

    // AD-HOC: The spec has no notion of the user agent's own content. The content of a user agent shadow tree belongs
    //         to the user agent, not to the document and its policies. The exception is the shadow tree of a use
    //         element, which holds clones of the document's own content.
    if dom_bindings::is_in_shadow_tree_with_user_agent_content(element.on_main_thread(), element.cell()) {
        return false;
    }

    // 2. Let result be "Allowed".
    let mut blocked = false;

    // 3. For each policy of element’s Document's global object’s CSP list:
    for_each_policy_of_node_document(element, |policy| {
        // 1. For each directive of policy’s directive set:
        for directive in policy.directives() {
            // 1. If directive’s inline check returns "Allowed" when executed upon element, type, policy and source,
            //    skip to the next directive.
            if inline_check(directive.kind, directive.value(), Some(element), r#type, policy, source)
                == DirectiveResult::Allowed
            {
                continue;
            }

            // 2. Let directive-name be the result of executing § 6.8.2 Get the effective directive for inline checks
            //    on type.
            let directive_name = get_the_effective_directive_for_inline_checks(r#type);

            // 3. Otherwise, let violation be the result of executing § 2.4.1 Create a violation object for global,
            //    policy, and directive on the current settings object’s global object, policy, and directive-name.
            // FIXME: File spec issue about using "current settings object" here, as it can run outside of a script
            //        context (for example, a just parsed inline script being prepared)
            // 4. Set violation’s resource to "inline".
            let settings_object = element.relevant_settings_object();
            let mut violation = Violation::create_a_violation_object_for_global_policy_and_directive(
                Some(&settings_object),
                policy,
                directive_name,
                Resource::Inline,
            );

            // 5. Set violation’s element to element.
            violation.set_element(element.clone());

            // 6. If directive’s value contains the expression "'report-sample'", then set violation’s sample to the
            //    substring of source containing its first 40 characters.
            // FIXME: Should this be case insensitive?
            if directive.contains_keyword("'report-sample'") {
                violation.set_sample(first_40_code_points(source));
            }

            // 7. Execute § 5.5 Report a violation on violation.
            violation.report_a_violation(&settings_object);

            // 8. If policy’s disposition is "enforce", then set result to "Blocked".
            blocked |= policy.is_enforced();
        }
    });

    // 4. Return result.
    blocked
}

/// Whether a policy of the element's document, which may only report, does not allow `value` as the style attribute of
/// the element. Reports nothing.
pub(crate) fn does_style_attribute_violate_a_policy(element: &CppElement, value: Utf16View<'_>) -> bool {
    let mut is_violation = false;
    for_each_policy_of_node_document(element, |policy| {
        is_violation |= policy.directives().iter().any(|directive| {
            inline_check(
                directive.kind,
                directive.value(),
                Some(element),
                InlineType::StyleAttribute,
                policy,
                value,
            ) == DirectiveResult::Blocked
        });
    });
    is_violation
}

/// See SecurityHooks::inline_behavior_is_blocked.
pub(crate) fn inline_behavior_is_blocked(element: &NodeCell, r#type: InlineType, source: &Utf16String) -> bool {
    // SAFETY: The element is live.
    let element = unsafe { CppElement::from_raw(core::ptr::from_ref(element).cast_mut().cast()) };
    should_elements_inline_type_behavior_be_blocked_by_content_security_policy(
        &element,
        r#type,
        Utf16View::of_string(source),
    )
}

/// Whether is base allowed for document? returns "Blocked", given the base and the relevant settings object of the
/// document. https://w3c.github.io/webappsec-csp/#allow-base-for-document
///
/// # Safety
///
/// `base` must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_content_security_policy_base_is_blocked_for_document(
    base: &RustUrl,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let base = unsafe { base.to_url() };
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);

    // 1. For each policy of document’s global object’s csp list:
    find_map_policy(&settings_object, |policy| {
        // 1. Let source list be null.
        // 2. If a directive whose name is "base-uri" is present in policy’s directive set, set source list to that
        //    directive’s value.
        // 3. If source list is null, skip to the next policy.
        let source_list = policy.directive(DirectiveKind::BaseUri)?;

        // 4. If the result of executing § 6.7.2.7 Does url match source list in origin with redirect count? on base,
        //    source list, policy’s self-origin, and 0 is "Does Not Match":
        // Spec Note: We compare against the fallback base URL in order to deal correctly with things like an iframe
        //            srcdoc Document which has been sandboxed into an opaque origin.
        if url_matches_source_list_of(&base, source_list, policy, 0) {
            return None;
        }

        // 1. Let violation be the result of executing § 2.4.1 Create a violation object for global, policy, and
        //    directive on document’s global object, policy, and "base-uri".
        // 2. Set violation’s resource to "inline".
        // 3. Execute § 5.5 Report a violation on violation.
        Violation::create_a_violation_object_for_global_policy_and_directive(
            Some(&settings_object),
            policy,
            DirectiveKind::BaseUri,
            Resource::Inline,
        )
        .report_a_violation(&settings_object);

        // 4. If policy’s disposition is "enforce", return "Blocked".
        policy.is_enforced().then_some(())
    })
    .is_some()

    // 2. Return "Allowed".
}

/// Whether the URL matches the directive's source list in the policy's self-origin with the redirect count.
fn url_matches_source_list_of(url: &Url, directive: &Directive<'_>, policy: &Policy<'_>, redirect_count: u8) -> bool {
    let source_list: Vec<_> = directive.value().iter().map(Utf16String::as_units).collect();
    does_url_match_source_list_in_origin_with_redirect_count(url, &source_list, &policy.self_origin(), redirect_count)
        == MatchResult::Matches
}

/// Whether should navigation request of type be blocked by Content Security Policy? returns "Blocked", given the
/// navigation request, its URL, which this can change, whether type is "form-submission", the request's client, null if
/// another process hosts it, and the page that reports the violations of such a client.
/// https://w3c.github.io/webappsec-csp/#should-block-navigation-request
///
/// # Safety
///
/// `navigation_request` and `page` must be live, and `url` lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_content_security_policy_navigation_request_is_blocked(
    navigation_request: *mut c_void,
    url: &RustUrl,
    type_is_form_submission: bool,
    client: Option<&LentCppCell<cpp_class::EnvironmentSettingsObject>>,
    page: *mut c_void,
) -> bool {
    // NB: The request was not redirected, so its URL is its current URL.
    // SAFETY: Guaranteed by the caller.
    let mut url = unsafe { url.to_url() };
    let client = client.map(CppEnvironmentSettingsObject::from_lent);

    let for_each_policy_of_request = |steps: &mut dyn FnMut(u64, &Policy<'_>)| {
        let mut policy_index = 0;
        find_map_lent_policy(
            // SAFETY: The request is live, and the context and the callback belong together.
            |context, on_policy| unsafe {
                web_content_security_policy_for_each_policy_of_request(navigation_request, context, on_policy);
            },
            |policy| {
                steps(policy_index, policy);
                policy_index += 1;
                None::<()>
            },
        );
    };
    let report = |policy_index: u64, policy: &Policy<'_>, directive: DirectiveKind, url: &Url, resource: Resource| {
        let Some(client) = &client else {
            // AD-HOC: A client another process hosts has its global object there, so its page reports the violation to
            //         that process, by the violated policy's index in the client's CSP list.
            // SAFETY: The page is live, and the name and the URL are lent for the call.
            unsafe {
                web_content_security_policy_report_a_violation_of_a_remote_client(
                    page,
                    policy_index,
                    ak::Span::new(directive_name(directive).as_bytes()),
                    &RustUrl::from_url(url),
                );
            }
            return;
        };
        Violation::create_a_violation_object_for_global_policy_and_directive(Some(client), policy, directive, resource)
            .report_a_violation(client);
    };

    // 1. Let result be "Allowed".
    let mut blocked = false;

    // 2. For each policy of navigation request’s policy container’s CSP list:
    for_each_policy_of_request(&mut |policy_index, policy| {
        // 1. For each directive of policy:
        for directive in policy.directives() {
            // 1. If directive’s pre-navigation check returns "Allowed" when executed upon navigation request, type, and
            //    policy skip to the next directive.
            let result = match directive.kind {
                // https://w3c.github.io/webappsec-csp/#form-action-pre-navigate
                // 1. Assert: policy is unused in this algorithm.
                // FIXME: File spec issue, because this is not the case. The policy is required to resolve 'self'.
                // 2. If navigation type is "form-submission":
                //    1. If the result of executing § 6.7.2.5 Does request match source list? on request, this
                //       directive’s value, and a policy, is "Does Not Match", return "Blocked".
                // 3. Return "Allowed".
                DirectiveKind::FormAction
                    if type_is_form_submission && !url_matches_source_list_of(&url, directive, policy, 0) =>
                {
                    DirectiveResult::Blocked
                }
                DirectiveKind::RequireTrustedTypesFor => {
                    let result = require_trusted_types_for_pre_navigation_check(&mut url, client.as_ref());
                    if result == DirectiveResult::Allowed && url.scheme() == "javascript" {
                        // SAFETY: The request is live, and the URL is lent for the call.
                        unsafe {
                            web_content_security_policy_set_request_url(navigation_request, &RustUrl::from_url(&url));
                        }
                    }
                    result
                }
                _ => DirectiveResult::Allowed,
            };
            if result == DirectiveResult::Allowed {
                continue;
            }

            // 2. Otherwise, let violation be the result of executing § 2.4.1 Create a violation object for global,
            //    policy, and directive on navigation request’s client’s global object, policy, and directive’s name.
            // 3. Set violation’s resource to navigation request’s URL.
            // 4. Execute § 5.5 Report a violation on violation.
            report(policy_index, policy, directive.kind, &url, Resource::Url(url.clone()));

            // 5. If policy’s disposition is "enforce", then set result to "Blocked".
            blocked |= policy.is_enforced();
        }
    });

    // 3. If result is "Allowed", and if navigation request’s current URL’s scheme is javascript:
    if !blocked && url.scheme() == "javascript" {
        // FIXME: File spec issue that current URL is a URL object and not a string, therefore they must use a spec
        //        operation to serialize the URL.
        let source = Utf16String::from_utf8(url.as_str());

        // 1. For each policy of navigation request’s policy container’s CSP list:
        for_each_policy_of_request(&mut |policy_index, policy| {
            // 1. For each directive of policy:
            for directive in policy.directives() {
                // 1. Let directive-name be the result of executing § 6.8.2 Get the effective directive for inline
                //    checks on type.
                // FIXME: File spec issue that the type should probably always be "navigation", as NavigationType would
                //        cause this algorithm to return null, making directive-name null, then piping directive-name
                //        into a Violation object where the directive name is defined to be a non-empty string.
                //        Other parts of the spec seem to refer to the "navigation" inline type as being for
                //        javascript: URLs. Additionally, this doesn't have an impact on the security decision here,
                //        just which directive is reported to have been violated.
                let directive_name = get_the_effective_directive_for_inline_checks(InlineType::Navigation);

                // 2. If directive’s inline check returns "Allowed" when executed upon null, "navigation", policy, and
                //    navigation request’s current URL, skip to the next directive.
                if inline_check(
                    directive.kind,
                    directive.value(),
                    None,
                    InlineType::Navigation,
                    policy,
                    Utf16View::of_string(&source),
                ) == DirectiveResult::Allowed
                {
                    continue;
                }

                // 3. Otherwise, let violation be the result of executing § 2.4.1 Create a violation object for global,
                //    policy, and directive on navigation request’s client’s global object, policy, and directive-name.
                // 4. Set violation’s resource to "inline".
                // 5. Execute § 5.5 Report a violation on violation.
                report(policy_index, policy, directive_name, &url, Resource::Inline);

                // 6. If policy’s disposition is "enforce", then set result to "Blocked".
                blocked |= policy.is_enforced();
            }
        });
    }

    // 4. Return result.
    blocked
}

/// Reports with the settings object the violation of the directive of the policy, given the relevant settings object of
/// the global object, null for a null global object, and the URL that violates it.
///
/// # Safety
///
/// The policy and the URL must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_content_security_policy_report_a_violation(
    global_settings_object: Option<&LentCppCell<cpp_class::EnvironmentSettingsObject>>,
    policy: &Policy<'_>,
    directive: DirectiveKind,
    resource: &RustUrl,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    // SAFETY: Guaranteed by the caller.
    let resource = Resource::Url(unsafe { resource.to_url() });
    let global_settings_object = global_settings_object.map(CppEnvironmentSettingsObject::from_lent);
    Violation::create_a_violation_object_for_global_policy_and_directive(
        global_settings_object.as_ref(),
        policy,
        directive,
        resource,
    )
    .report_a_violation(&CppEnvironmentSettingsObject::from_lent(settings_object));
}

/// AD-HOC: A fetch in another process found the violation of a policy of a client this process hosts. The report is
///         that process's claim, so it is reported only for a policy of the client governing its directive.
///
/// # Safety
///
/// `resource` must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_content_security_policy_report_a_violation_found_in_another_process(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    policy_index: u64,
    directive: DirectiveKind,
    resource: &RustUrl,
) {
    if directive == DirectiveKind::Unrecognized {
        return;
    }
    // SAFETY: Guaranteed by the caller.
    let resource = unsafe { resource.to_url() };
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);

    // NB: The other process's copy of the client's CSP list lists its policies in the same order, and the list only
    //     grows while the client keeps its document, so while it does, policy_index names the violated policy.
    let mut index = 0;
    find_map_policy(&settings_object, |policy| {
        if index != policy_index {
            index += 1;
            return None;
        }
        let governing_directives = match get_fetch_directive_fallback_list(Some(directive)) {
            [] => &[directive],
            governing_directives => governing_directives,
        };
        if governing_directives
            .iter()
            .any(|governing_directive| policy.directive(*governing_directive).is_some())
        {
            Violation::create_a_violation_object_for_global_policy_and_directive(
                Some(&settings_object),
                policy,
                directive,
                Resource::Url(resource.clone()),
            )
            .report_a_violation(&settings_object);
        }
        Some(())
    });
}
