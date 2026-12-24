/*
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Integration with Content Security Policy, https://w3c.github.io/trusted-types/dist/spec/#integration-with-content-security-policy

use ak::Utf16String;
use libfetch_rust::content_security_policy::directives::{DirectiveKind, DirectiveResult};
use libjs_rust::api::{Gc, Object, Realm, Utf16View, Vm, utf16_formatted};
use liburl_rust::Url;
use liburl_rust::url::{BasicParseOptions, basic_parse};

use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, relevant_settings_object, settings_object_of_realm,
};
use crate::bindings::global_object::window_or_worker_global_scope_from_global_object;
use crate::content_security_policy::policy::{Policy, find_map_policy, is_keyword};
use crate::content_security_policy::violation::{Resource, Violation};
use crate::trusted_types::trusted_type_policy::{
    TrustedType, TrustedTypeName, TrustedTypeOrString, process_value_with_a_default_policy,
};

/// Whether the policy's "require-trusted-types-for" directive, if it has one, has a trusted-types-sink-group which is a
/// match for sinkGroup.
fn policy_requires_trusted_types_for(policy: &Policy<'_>, sink_group: &Utf16String) -> bool {
    // INTEROP: Match the complete quoted token case-sensitively, as other browsers do. The Trusted Types draft uses
    //          case-insensitive ABNF for this keyword.
    policy
        .directive(DirectiveKind::RequireTrustedTypesFor)
        .is_some_and(|directive| directive.value().contains(sink_group))
}

/// The substring of the sample, containing its first 40 characters.
fn first_40_characters(sample: Utf16View<'_>) -> Utf16View<'_> {
    // INTEROP: Count UTF-16 code units, but don't split a surrogate pair, as Firefox and WPT do.
    //          https://github.com/w3c/webappsec-csp/issues/704
    let mut length = sample.length_in_code_units().min(40);
    if length < sample.length_in_code_units()
        && (0xD800..=0xDBFF).contains(&sample.code_unit_at(length - 1))
        && (0xDC00..=0xDFFF).contains(&sample.code_unit_at(length))
    {
        length += 1;
    }
    sample.substring_view(0, length)
}

// https://w3c.github.io/trusted-types/dist/spec/#tt-policy-name
fn is_tt_policy_name(token: &Utf16String) -> bool {
    // tt-policy-name = 1*( ALPHA / DIGIT / "-" / "#" / "=" / "_" / "/" / "@" / "." / "%")
    !token.is_empty()
        && Utf16View::of_string(token).code_units().all(|code_unit| {
            u8::try_from(code_unit).is_ok_and(|byte| byte.is_ascii_alphanumeric() || b"-#=_/@.%".contains(&byte))
        })
}

/// https://www.w3.org/TR/trusted-types/#require-trusted-types-for-pre-navigation-check
///
/// NB: This takes the request's URL and its client, none if another process hosts it.
pub(crate) fn require_trusted_types_for_pre_navigation_check(
    url: &mut Url,
    client: Option<&CppEnvironmentSettingsObject>,
) -> DirectiveResult {
    // 1. If request’s url’s scheme is not "javascript", return "Allowed" and abort further steps.
    if url.scheme() != "javascript" {
        return DirectiveResult::Allowed;
    }

    // 2. Let urlString be the result of running the URL serializer on request’s url.
    // 3. Let encodedScriptSource be the result of removing the leading "javascript:" from urlString.
    let encoded_script_source = Utf16String::from_utf8(&url.as_str()["javascript:".len()..]);

    // AD-HOC: The global object of a client another process hosts is in that process, so its default policy cannot
    //         convert the script source here.
    let Some(client) = client else {
        return DirectiveResult::Blocked;
    };

    // 4. Let convertedScriptSource be the result of executing Process value with a default policy algorithm, with the following arguments:
    //    expectedType:
    //      TrustedScript
    //    global:
    //      request’s clients’s global object:
    //    input:
    //      encodedScriptSource:
    //    sink:
    //      "Location href":
    // If that algorithm threw an error or convertedScriptSource is not a TrustedScript object, return "Blocked" and abort further steps.
    let Ok(Some(TrustedType::TrustedScript(converted_script_source))) = process_value_with_a_default_policy(
        Vm::of_this_thread(),
        TrustedTypeName::TrustedScript,
        client.global_object(),
        &TrustedTypeOrString::String(encoded_script_source),
        &Utf16String::from_utf8("Location href"),
    ) else {
        return DirectiveResult::Blocked;
    };

    // 5. Set urlString to be the result of prepending "javascript:" to stringified convertedScriptSource.
    let url_string = utf16_formatted("javascript:{}", &[converted_script_source.data()]);

    // 6. Let newURL be the result of running the URL parser on urlString. If the parser returns a failure, return "Blocked" and abort further steps.
    let Some(new_url) = basic_parse(url_string.as_units(), BasicParseOptions::new()) else {
        return DirectiveResult::Blocked;
    };

    // 7. Set request’s url to newURL.
    *url = new_url;

    // 8. Return "Allowed".
    DirectiveResult::Allowed
}

// https://w3c.github.io/trusted-types/dist/spec/#does-sink-require-trusted-types
pub(crate) fn does_sink_require_trusted_types(
    global: Gc<Object>,
    sink_group: &Utf16String,
    include_report_only_policies: bool,
) -> bool {
    // 1. For each policy in global’s CSP list:
    let requires_trusted_types = find_map_policy(&relevant_settings_object(global), |policy| {
        // 1. If policy’s directive set does not contain a directive whose name is "require-trusted-types-for", skip to the next policy.
        // 2. Let directive be the policy’s directive set’s directive whose name is "require-trusted-types-for"
        // 3. If directive’s value does not contain a trusted-types-sink-group which is a match for sinkGroup, skip to the next policy.
        if !policy_requires_trusted_types_for(policy, sink_group) {
            return None;
        }

        // 4. Let enforced be true if policy’s disposition is "enforce", and false otherwise.
        // 5. If enforced is true, return true.
        // 6. If includeReportOnlyPolicies is true, return true.
        (policy.is_enforced() || include_report_only_policies).then_some(())
    })
    .is_some();

    // 2. Return false.
    // AD-HOC: The policies that the settings object of a worklet has do not require Trusted Types.
    requires_trusted_types && window_or_worker_global_scope_from_global_object(global).is_some()
}

/// Whether should sink type mismatch violation be blocked by Content Security Policy? returns "Blocked".
/// https://w3c.github.io/trusted-types/dist/spec/#should-block-sink-type-mismatch
pub(crate) fn should_sink_type_mismatch_violation_be_blocked_by_content_security_policy(
    global: Gc<Object>,
    sink: &Utf16String,
    sink_group: &Utf16String,
    source: &Utf16String,
) -> bool {
    let settings_object = relevant_settings_object(global);

    // 1. Let result be "Allowed".
    let mut blocked = false;

    // 2. Let sample be source.
    let mut sample = Utf16View::of_string(source);

    // 3. If sink is "Function", then:
    if Utf16View::of_string(sink) == "Function" {
        // 1. If sample starts with "function anonymous", strip that from sample.
        // 2. Otherwise if sample starts with "async function anonymous", strip that from sample.
        // 3. Otherwise if sample starts with "function* anonymous", strip that from sample.
        // 4. Otherwise if sample starts with "async function* anonymous", strip that from sample.
        for prefix in [
            "function anonymous",
            "async function anonymous",
            "function* anonymous",
            "async function* anonymous",
        ] {
            if sample.starts_with(Utf16View::Ascii(prefix.as_bytes())) {
                sample = sample.substring_view(prefix.len(), sample.length_in_code_units() - prefix.len());
                break;
            }
        }
    }

    // 4. For each policy in global’s CSP list:
    find_map_policy(&settings_object, |policy| {
        // 1. If policy’s directive set does not contain a directive whose name is "require-trusted-types-for", skip to the next policy.
        // 2. Let directive be the policy’s directive set’s directive whose name is "require-trusted-types-for"
        // 3. If directive’s value does not contain a trusted-types-sink-group which is a match for sinkGroup, skip to the next policy.
        if !policy_requires_trusted_types_for(policy, sink_group) {
            return None::<()>;
        }

        // 4. Let violation be the result of executing Create a violation object for global, policy, and directive on global, policy and "require-trusted-types-for"
        // 5. Set violation’s resource to "trusted-types-sink".
        let mut violation = Violation::create_a_violation_object_for_global_policy_and_directive(
            Some(&settings_object),
            policy,
            DirectiveKind::RequireTrustedTypesFor,
            Resource::TrustedTypesSink,
        );

        // 6. Let trimmedSample be the substring of sample, containing its first 40 characters.
        let trimmed_sample = first_40_characters(sample);

        // 7. Set violation’s sample to be the result of concatenating the list « sink, trimmedSample « using "|" as a separator.
        violation.set_sample(utf16_formatted("{}|{}", &[sink, &trimmed_sample]));

        // 8. Execute Report a violation on violation.
        violation.report_a_violation(&settings_object);

        // 9. If policy’s disposition is "enforce", then set result to "Blocked".
        blocked |= policy.is_enforced();
        None
    });

    // 5. Return result.
    blocked
}

/// Whether should Trusted Type policy creation be blocked by Content Security Policy? returns "Blocked".
/// https://w3c.github.io/trusted-types/dist/spec/#should-block-create-policy
pub(crate) fn should_trusted_type_policy_creation_be_blocked_by_content_security_policy(
    realm: Gc<Realm>,
    global: Gc<Object>,
    policy_name: &Utf16String,
    created_policy_names: &[Utf16String],
) -> bool {
    let reporting_settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
    let global_settings_object = relevant_settings_object(global);

    // 1. Let result be "Allowed".
    let mut blocked = false;

    // 2. For each policy in global’s CSP list:
    find_map_policy(&global_settings_object, |policy| {
        // 1. Let createViolation be false.
        let mut create_violation = false;

        // 2. If policy’s directive set does not contain a directive which name is "trusted-types", skip to the next policy.
        // 3. Let directive be the policy’s directive set’s directive which name is "trusted-types"
        let directive = policy.directive(DirectiveKind::TrustedTypes)?;

        // 4. If directive’s value only contains a tt-keyword which is a match for a value 'none', set createViolation to true.
        if let [expression] = directive.value()
            && is_keyword(expression.as_units(), "'none'")
        {
            create_violation = true;
        }

        // 5. If createdPolicyNames contains policyName and directive’s value does not contain a tt-keyword which is a match for a value 'allow-duplicates', set createViolation to true.
        if created_policy_names.contains(policy_name) && !directive.contains_keyword("'allow-duplicates'") {
            create_violation = true;
        }

        // 6. If directive’s value does not contain a tt-policy-name, which value is policyName, and directive’s value does not contain a tt-wildcard, set createViolation to true.
        if !(is_tt_policy_name(policy_name) && directive.value().contains(policy_name))
            && !directive.contains_keyword("*")
        {
            create_violation = true;
        }

        // 7. If createViolation is false, skip to the next policy.
        if !create_violation {
            return None::<()>;
        }

        // 8. Let violation be the result of executing Create a violation object for global, policy, and directive on global, policy and "trusted-types"
        // 9. Set violation’s resource to "trusted-types-policy".
        let mut violation = Violation::create_a_violation_object_for_global_policy_and_directive(
            Some(&global_settings_object),
            policy,
            DirectiveKind::TrustedTypes,
            Resource::TrustedTypesPolicy,
        );

        // 10. Set violation’s sample to the substring of policyName, containing its first 40 characters.
        violation.set_sample(first_40_characters(Utf16View::of_string(policy_name)).to_utf16_string());

        // 11. Execute Report a violation on violation.
        violation.report_a_violation(&reporting_settings_object);

        // 12. If policy’s disposition is "enforce", then set result to "Blocked".
        blocked |= policy.is_enforced();
        None
    });

    // 3. Return result.
    blocked
}
