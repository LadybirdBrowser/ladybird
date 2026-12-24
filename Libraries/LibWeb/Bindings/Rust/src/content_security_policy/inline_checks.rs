/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The inline checks of the directives, https://w3c.github.io/webappsec-csp/#directive-inline-check

use std::cell::OnceCell;

use ak::{Base64Alphabet, Utf16String, encode_base64};
use libcrypto_rust::{ShaHashKind, sha_digest};
use libfetch_rust::content_security_policy::directives::{
    DirectiveKind, DirectiveResult, MatchResult, ShouldExecute, should_fetch_directive_execute,
};
use libfetch_rust::content_security_policy::source_expression::{Production, parse_source_expression, units_of};
use libjs_rust::api::Utf16View;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::hooks::InlineType;
use libweb_rust::dom::node_class::NodeClassId;

use crate::content_security_policy::policy::{Policy, is_keyword};
use crate::dom::element::CppElement;

/// https://w3c.github.io/webappsec-csp/#effective-directive-for-inline-check
pub(crate) fn get_the_effective_directive_for_inline_checks(r#type: InlineType) -> DirectiveKind {
    // Spec Note: While the effective directive is only defined for requests, in this algorithm it is used similarly to
    //            mean the directive that is most relevant to a particular type of inline check.

    // Switch on type:
    match r#type {
        // "script"
        // "navigation"
        //    Return script-src-elem.
        InlineType::Script | InlineType::Navigation => DirectiveKind::ScriptSrcElem,
        // "script attribute"
        //    Return script-src-attr.
        InlineType::ScriptAttribute => DirectiveKind::ScriptSrcAttr,
        // "style"
        //    Return style-src-elem.
        InlineType::Style => DirectiveKind::StyleSrcElem,
        // "style attribute"
        //    Return style-src-attr.
        InlineType::StyleAttribute => DirectiveKind::StyleSrcAttr,
    }

    // 2. Return null.
    // FIXME: File spec issue that this should be invalid, as the result of this algorithm ends up being piped into
    //        Violation's effective directive, which is defined to be a non-empty string.
}

/// https://w3c.github.io/webappsec-csp/#allow-all-inline
fn does_a_source_list_allow_all_inline_behavior_for_type(source_list: &[Utf16String], r#type: InlineType) -> bool {
    // 1. Let allow all inline be false.
    let mut allow_all_inline = false;

    // 2. For each expression of list:
    for expression in source_list {
        let expression = expression.as_units();

        // 1. If expression matches the nonce-source or hash-source grammar, return "Does Not Allow".
        if parse_source_expression(Production::NonceSource, expression).is_some()
            || parse_source_expression(Production::HashSource, expression).is_some()
        {
            return false;
        }

        // 2. If type is "script", "script attribute" or "navigation" and expression matches the keyword-source
        //    "'strict-dynamic'", return "Does Not Allow".
        if matches!(
            r#type,
            InlineType::Script | InlineType::ScriptAttribute | InlineType::Navigation
        ) && is_keyword(expression, "'strict-dynamic'")
        {
            return false;
        }

        // 3. If expression is an ASCII case-insensitive match for the keyword-source "'unsafe-inline'", set allow all
        //    inline to true.
        if is_keyword(expression, "'unsafe-inline'") {
            allow_all_inline = true;
        }
    }

    // 3. If allow all inline is true, return "Allows". Otherwise, return "Does Not Allow".
    allow_all_inline
}

/// https://w3c.github.io/webappsec-csp/#match-element-to-source-list
fn does_element_match_source_list_for_type_and_source(
    element: Option<&CppElement>,
    source_list: &[Utf16String],
    r#type: InlineType,
    source: Utf16View<'_>,
) -> MatchResult {
    let element_is_a = |classes: [NodeClassId; 2]| {
        element.is_some_and(|element| {
            classes
                .iter()
                .any(|class| dom_bindings::node_is_a(element.on_main_thread(), element.cell(), *class))
        })
    };

    // Spec Note: Regardless of the encoding of the document, source will be converted to UTF-8 before applying any
    //            hashing algorithms.

    // 1. If § 6.7.3.2 Does a source list allow all inline behavior for type? returns "Allows" given list and type,
    //    return "Matches".
    if does_a_source_list_allow_all_inline_behavior_for_type(source_list, r#type) {
        return MatchResult::Matches;
    }

    // 2. If type is "script" or "style", and § 6.7.3.1 Is element nonceable? returns "Nonceable" when executed upon
    //    element:
    // Spec Note: Nonces only apply to inline script and inline style, not to attributes of either element or to
    //            javascript: navigations.
    // FIXME: File spec issue that this algorithm doesn't handle `element` being null, which is it when doing a
    //        javascript: URL navigation. For now, we say that the element is not nonceable if it's null, because
    //        we simply can't pull a nonce attribute value from a null element.
    // AD-HOC: For interoperability, match a style element's internal nonce without requiring a nonce content
    //         attribute. This allows styles whose nonce was set through the IDL attribute, which intentionally does
    //         not update the content attribute. Keep applying the nonceability checks above to script elements to
    //         prevent dangling markup attacks.
    if let Some(element) = element {
        let nonce = match r#type {
            InlineType::Style if element_is_a([NodeClassId::HTMLStyleElement, NodeClassId::SVGStyleElement]) => {
                Some(dom_bindings::nonce(element.on_main_thread(), element.cell()))
            }
            InlineType::Script => {
                dom_bindings::cryptographic_nonce_if_nonceable(element.on_main_thread(), element.cell())
            }
            _ => None,
        };
        if let Some(nonce) = nonce {
            // 1. For each expression of list:
            for expression in source_list {
                // 1. If expression matches the nonce-source grammar, and element has a nonce attribute whose value is
                //    expression's base64-value part, return "Matches".
                let expression = expression.as_units();
                if let Some(nonce_source) = parse_source_expression(Production::NonceSource, expression) {
                    let base64_value = nonce_source.base64_value.expect("a nonce-source has a base64-value");
                    if Utf16View::from_units(units_of(expression, base64_value)) == Utf16View::of_string(&nonce) {
                        return MatchResult::Matches;
                    }
                }
            }
        }
    }

    // 3. Let unsafe-hashes flag be false.
    // 4. For each expression of list:
    //    1. If expression is an ASCII case-insensitive match for the keyword-source "'unsafe-hashes'", set
    //       unsafe-hashes flag to true. Break out of the loop.
    let unsafe_hashes_flag = source_list
        .iter()
        .any(|expression| is_keyword(expression.as_units(), "'unsafe-hashes'"));

    // 5. If type is "script" or "style", or unsafe-hashes flag is true:
    // NOTE: Hashes apply to inline script and inline style. If the "'unsafe-hashes'" source expression is present,
    //       they will also apply to event handlers, style attributes and javascript: navigations.
    if matches!(r#type, InlineType::Script | InlineType::Style) || unsafe_hashes_flag {
        // 1. Set source to the result of executing UTF-8 encode on the result of executing JavaScript string
        //    converting on source.
        // OPTIMIZATION: Only an expression that matches the hash-source grammar needs the bytes.
        let source_bytes = OnceCell::new();

        // 2. For each expression of list:
        for expression in source_list {
            let expression = expression.as_units();

            // 1. If expression is the "'strict-dynamic'" keyword-source:
            //    1. If type is "script", and element is not parser-inserted, return "Matches".
            if is_keyword(expression, "'strict-dynamic'")
                && r#type == InlineType::Script
                && element_is_a([NodeClassId::HTMLScriptElement, NodeClassId::SVGScriptElement])
                && element.is_some_and(|element| {
                    !dom_bindings::script_element_is_parser_inserted(element.on_main_thread(), element.cell())
                })
            {
                return MatchResult::Matches;
            }

            // 2. If expression matches the hash-source grammar:
            let Some(hash_source) = parse_source_expression(Production::HashSource, expression) else {
                continue;
            };

            // 1. Let algorithm be null.
            // 2. If expression’s hash-algorithm part is an ASCII case-insensitive match for "sha256", set algorithm to
            //    SHA-256.
            // 3. If expression’s hash-algorithm part is an ASCII case-insensitive match for "sha384", set algorithm to
            //    SHA-384.
            // 4. If expression’s hash-algorithm part is an ASCII case-insensitive match for "sha512", set algorithm to
            //    SHA-512.
            let hash_algorithm = hash_source.hash_algorithm.expect("a hash-source has a hash-algorithm");
            let hash_algorithm = units_of(expression, hash_algorithm);
            let algorithm = if is_keyword(hash_algorithm, "sha256") {
                ShaHashKind::Sha256
            } else if is_keyword(hash_algorithm, "sha384") {
                ShaHashKind::Sha384
            } else if is_keyword(hash_algorithm, "sha512") {
                ShaHashKind::Sha512
            } else {
                continue;
            };

            // 5. If algorithm is not null:
            // 1. Let actual be the result of base64 encoding the result of applying algorithm to source.
            let source_bytes = source_bytes.get_or_init(|| source.to_utf8());
            let digest = sha_digest(algorithm, source_bytes.as_bytes()).expect("the digest is supported");
            let actual = encode_base64(&digest, Base64Alphabet::Base64, false);

            // 2. Let expected be expression’s base64-value part, with all '-' characters replaced with '+', and all
            //    '_' characters replaced with '/'.
            // Spec Note: This replacement normalizes hashes expressed in base64url encoding into base64 encoding for
            //            matching.
            let base64_value = hash_source.base64_value.expect("a hash-source has a base64-value");
            let expected = Utf16View::from_units(units_of(expression, base64_value));
            let expected = expected.code_units().map(|code_unit| match u8::try_from(code_unit) {
                Ok(b'-') => u16::from(b'+'),
                Ok(b'_') => u16::from(b'/'),
                _ => code_unit,
            });

            // 3. If actual is identical to expected, return "Matches".
            if expected.eq(Utf16View::of_string(&actual).code_units()) {
                return MatchResult::Matches;
            }
        }
    }

    // 6. Return "Does Not Match".
    MatchResult::DoesNotMatch
}

/// Runs the inline check of the directive of the kind and the value on element, type, policy and source.
/// https://w3c.github.io/webappsec-csp/#directive-inline-check
pub(crate) fn inline_check(
    kind: DirectiveKind,
    value: &[Utf16String],
    element: Option<&CppElement>,
    r#type: InlineType,
    policy: &Policy<'_>,
    source: Utf16View<'_>,
) -> DirectiveResult {
    match kind {
        // https://w3c.github.io/webappsec-csp/#default-src-inline
        DirectiveKind::DefaultSrc => {
            // 1. Let name be the result of executing § 6.8.2 Get the effective directive for inline checks on type.
            let name = get_the_effective_directive_for_inline_checks(r#type);

            // 2. If the result of executing § 6.8.4 Should fetch directive execute on name, default-src and policy is
            //    "No", return "Allowed".
            if should_execute(name, DirectiveKind::DefaultSrc, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 3. Otherwise, return the result of executing the inline check for the directive whose name is name on
            //    element, type, policy and source, using this directive’s value for the comparison.
            inline_check(name, value, element, r#type, policy, source)
        }

        // https://w3c.github.io/webappsec-csp/#script-src-inline
        // https://w3c.github.io/webappsec-csp/#script-src-elem-inline
        // https://w3c.github.io/webappsec-csp/#script-src-attr-inline
        // https://w3c.github.io/webappsec-csp/#style-src-inline
        // https://w3c.github.io/webappsec-csp/#style-src-elem-inline
        // https://w3c.github.io/webappsec-csp/#style-src-attr-inline
        // NB: The six checks differ in the name of the directive, and in the assertion, which those of the style
        //     directives leave out.
        DirectiveKind::ScriptSrc
        | DirectiveKind::ScriptSrcElem
        | DirectiveKind::ScriptSrcAttr
        | DirectiveKind::StyleSrc
        | DirectiveKind::StyleSrcElem
        | DirectiveKind::StyleSrcAttr => {
            // 1. Assert: element is not null or type is "navigation".
            assert!(element.is_some() || r#type == InlineType::Navigation);

            // 2. Let name be the result of executing § 6.8.2 Get the effective directive for inline checks on type.
            let name = get_the_effective_directive_for_inline_checks(r#type);

            // 3. If the result of executing § 6.8.4 Should fetch directive execute on name, script-src and policy is
            //    "No", return "Allowed".
            if should_execute(name, kind, policy) == ShouldExecute::No {
                return DirectiveResult::Allowed;
            }

            // 4. If the result of executing § 6.7.3.3 Does element match source list for type and source? on element,
            //    this directive’s value, type, and source, is "Does Not Match", return "Blocked".
            if does_element_match_source_list_for_type_and_source(element, value, r#type, source)
                == MatchResult::DoesNotMatch
            {
                return DirectiveResult::Blocked;
            }

            // 5. Return "Allowed".
            DirectiveResult::Allowed
        }

        _ => DirectiveResult::Allowed,
    }
}

fn should_execute(name: DirectiveKind, directive: DirectiveKind, policy: &Policy<'_>) -> ShouldExecute {
    should_fetch_directive_execute(
        Some(name),
        directive,
        policy.directives().iter().map(|directive| directive.kind),
    )
}
