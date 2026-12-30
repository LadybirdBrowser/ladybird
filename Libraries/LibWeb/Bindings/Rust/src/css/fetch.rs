/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Fetching what a style names by its URL, https://drafts.csswg.org/css-values-4/#url-processing

use ak::Utf16String;
use libfetch_rust::infrastructure::http::request::{
    CredentialsMode, Destination, InitiatorType, Mode, Referrer, RequestOrigin,
};
use libjs_rust::api::Vm;
use liburl_rust::Url;
use liburl_rust::url::UrlInput;
use libweb_rust::request_url_modifiers::{
    RetainedRequestUrlModifier, cross_origin_modifier_value, referrer_policy_modifier_value,
};
use libweb_rust::{NativeStyleSheet, NativeStyleSheetFlag, domurl};
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::{InfrastructureRequest, materialize};
use crate::html::fetch_client::FetchClient;

/// What the fetch of a style resource reads of the CSS rule or CSS declaration block that names the resource.
pub(crate) struct StyleResourceContext {
    pub(crate) settings_object: CppEnvironmentSettingsObject,
    /// https://drafts.csswg.org/css-values-4/#style-resource-base-url
    pub(crate) base_url: Url,
    /// Whether the origin-clean flag of the parent style sheet is set, or none without a parent style sheet.
    pub(crate) sheet_is_origin_clean: Option<bool>,
    /// The referrer policy of the response that the parent style sheet was fetched from, if it was fetched.
    pub(crate) sheet_referrer_policy: Option<ReferrerPolicy>,
}

impl StyleResourceContext {
    /// The context of a rule of `sheet`, or of a declaration block without a parent CSS rule.
    // https://drafts.csswg.org/css-values-4/#style-resource-base-url
    pub(crate) fn new(settings_object: CppEnvironmentSettingsObject, sheet: Option<&NativeStyleSheet>) -> Self {
        // 1. Let sheet be null.
        // 2. If cssRuleOrDeclaration is a CSS declaration block whose parent CSS rule is not null, set
        //    cssRuleOrDeclaration to cssRuleOrDeclaration’s parent CSS rule.
        // 3. If cssRuleOrDeclaration is a CSS rule, set sheet to cssRuleOrDeclaration’s parent style sheet.
        // NB: Callers name the parent style sheet of the rule that a declaration block is in.

        // 4. If sheet is not null:
        //    1. If sheet’s stylesheet base URL is not null, return sheet’s stylesheet base URL.
        //    2. If sheet’s location is not null, return sheet’s location.
        // 5. Return cssRuleOrDeclaration’s relevant settings object’s API base URL.
        let base_url = sheet
            .and_then(|sheet| sheet.source().own_base_url().cloned())
            .unwrap_or_else(|| settings_object.api_base_url());
        Self {
            settings_object,
            base_url,
            sheet_is_origin_clean: sheet.map(|sheet| sheet.flag(NativeStyleSheetFlag::OriginClean)),
            sheet_referrer_policy: sheet.and_then(|sheet| sheet.source().fetched_referrer_policy),
        }
    }

    // https://drafts.csswg.org/css-values-4/#resolve-a-style-resource-url
    pub(crate) fn resolve<'a>(&self, url: impl Into<UrlInput<'a>>) -> Option<Url> {
        // 1. Let baseURL be the style resource base URL given cssRuleOrDeclaration.
        // 2. Return the result of the URL parser steps with urlValue’s url and base.
        domurl::parse(url, Some(self.base_url.as_url_ref()), None)
    }

    /// The request that fetches `parsed_url`, which a url() with `modifiers` resolved to.
    // https://drafts.csswg.org/css-values-4/#fetch-a-style-resource
    pub(crate) fn create_request(
        &self,
        parsed_url: Url,
        modifiers: &[RetainedRequestUrlModifier],
        destination: Destination,
        cors_mode: Mode,
    ) -> InfrastructureRequest {
        // 1. Let parsedUrl be the result of resolving urlValue given cssRuleOrDeclaration. If that failed, return.
        // NB: Callers do this.

        // 2. Let settingsObject be cssRuleOrDeclaration’s relevant settings object.
        let settings_object = &self.settings_object;

        // 3. Let req be a new request whose url is parsedUrl, whose destination is destination, mode is corsMode,
        //    origin is environmentSettings’s origin, credentials mode is "same-origin", use-url-credentials flag is
        //    set, client is environmentSettings, and whose referrer is "client".
        let mut request = InfrastructureRequest::new(parsed_url);
        request.destination = Some(destination);
        request.mode = cors_mode;
        request.origin = RequestOrigin::Origin(settings_object.origin());
        request.credentials_mode = CredentialsMode::SameOrigin;
        request.use_url_credentials = true;
        request.client = Some(FetchClient::SettingsObject(settings_object.clone()));
        request.referrer = Referrer::Client;

        // 4. If corsMode is "no-cors", set req’s credentials mode to "include".
        if request.mode == Mode::NoCors {
            request.credentials_mode = CredentialsMode::Include;
        }

        // INTEROP: Other engines fetch the resources of a style sheet that was itself fetched with the sheet's URL as
        //          the referrer, and with the referrer policy of the response that the sheet was fetched from.
        if let Some(referrer_policy) = self.sheet_referrer_policy {
            request.referrer = Referrer::Url(self.base_url.clone());
            request.referrer_policy = referrer_policy;
        }

        // 5. Apply any URL request modifier steps that apply to this request.
        apply_request_modifiers_from_url_value(modifiers, &mut request);

        // 6. If req’s mode is "cors", and sheet is not null, then set req’s referrer to the style resource base URL
        //    given cssRuleOrDeclaration. [CSSOM]
        // FIXME: Spec issue - sheet is not defined as a variable, we use the sheet determined from 'style resource base
        //        URL' instead.
        //        https://github.com/w3c/csswg-drafts/issues/12288
        if request.mode == Mode::Cors && self.sheet_is_origin_clean.is_some() {
            request.referrer = Referrer::Url(self.base_url.clone());
        }

        // 7. If sheet’s origin-clean flag is set, set req’s initiator type to "css". [CSSOM]
        // AD-HOC: If the resource is not associated with a stylesheet, we must still set an initiator type in order
        //         for this resource to be observable through a PerformanceObserver. WPT relies on this. Chrome and
        //         Firefox report such a resource, for example one from a style attribute, as initiated by CSS.
        if self.sheet_is_origin_clean.unwrap_or(true) {
            request.initiator_type = Some(InitiatorType::Css);
        }

        request
    }

    /// Fetches `parsed_url`, which a url() with `modifiers` resolved to, and has `steps` process the response.
    // https://drafts.csswg.org/css-values-4/#fetch-a-style-resource
    pub(crate) fn fetch(
        &self,
        vm: &Vm,
        parsed_url: Url,
        modifiers: &[RetainedRequestUrlModifier],
        destination: Destination,
        cors_mode: Mode,
        steps: impl ProcessResponseConsumeBody,
    ) -> CppFetchController {
        let request = self.create_request(parsed_url, modifiers, destination, cors_mode);

        // 9. Fetch req, with processresponseconsumebody set to processResponse.
        fetch(
            &self.settings_object,
            &materialize(&request),
            &FetchAlgorithms {
                process_response_consume_body: Some(ProcessResponseConsumeBodySteps::new(vm, steps)),
                ..FetchAlgorithms::new(BodyIntent::ConsumeForCallback)
            },
            UseParallelQueue::No,
        )
    }
}

// https://drafts.csswg.org/css-values-5/#apply-request-modifiers-from-url-value
fn apply_request_modifiers_from_url_value(
    modifiers: &[RetainedRequestUrlModifier],
    request: &mut InfrastructureRequest,
) {
    // To apply request modifiers from URL value given a request req and a <url> url, call the URL request modifier
    // steps for url’s <request-url-modifier>s in sequence given req.
    for modifier in modifiers {
        match modifier {
            // https://drafts.csswg.org/css-values-5/#typedef-request-url-modifier-crossorigin-modifier
            // The URL request modifier steps for this modifier given request req are:
            RetainedRequestUrlModifier::CrossOrigin(value) => {
                // 1. Set req’s mode to "cors".
                request.mode = Mode::Cors;

                // 2. If the given value is use-credentials, set req’s credentials mode to "include".
                // 3. Otherwise, set req’s credentials mode to "same-origin".
                request.credentials_mode = if *value == cross_origin_modifier_value::USE_CREDENTIALS {
                    CredentialsMode::Include
                } else {
                    CredentialsMode::SameOrigin
                };
            }
            // https://drafts.csswg.org/css-values-5/#typedef-request-url-modifier-integrity-modifier
            // The URL request modifier steps for this modifier given request req are to set request’s integrity
            // metadata to the given <string>.
            RetainedRequestUrlModifier::Integrity(value) => {
                request.integrity_metadata = Utf16String::from_utf16(value.units());
            }
            // https://drafts.csswg.org/css-values-5/#typedef-request-url-modifier-referrerpolicy-modifier
            // The URL request modifier steps for this modifier given request req are to set request’s referrer policy
            // to the ReferrerPolicy that matches the given value.
            RetainedRequestUrlModifier::ReferrerPolicy(value) => {
                request.referrer_policy = match *value {
                    referrer_policy_modifier_value::NO_REFERRER => ReferrerPolicy::NoReferrer,
                    referrer_policy_modifier_value::NO_REFERRER_WHEN_DOWNGRADE => {
                        ReferrerPolicy::NoReferrerWhenDowngrade
                    }
                    referrer_policy_modifier_value::SAME_ORIGIN => ReferrerPolicy::SameOrigin,
                    referrer_policy_modifier_value::ORIGIN => ReferrerPolicy::Origin,
                    referrer_policy_modifier_value::STRICT_ORIGIN => ReferrerPolicy::StrictOrigin,
                    referrer_policy_modifier_value::ORIGIN_WHEN_CROSS_ORIGIN => ReferrerPolicy::OriginWhenCrossOrigin,
                    referrer_policy_modifier_value::STRICT_ORIGIN_WHEN_CROSS_ORIGIN => {
                        ReferrerPolicy::StrictOriginWhenCrossOrigin
                    }
                    referrer_policy_modifier_value::UNSAFE_URL => ReferrerPolicy::UnsafeUrl,
                    _ => unreachable!("the parser keeps a referrer policy"),
                };
            }
        }
    }
}
