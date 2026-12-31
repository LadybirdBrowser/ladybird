/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether the user agent lets a document play media without the user asking for it.

use core::cell::RefCell;

use ak::Utf16String;
use libjs_rust::api::Vm;
use liburl_rust::origin::{OpaqueOriginKind, Origin};
use libweb_rust::domurl;

use super::navigable::CppNavigable;
use crate::dom::document::CppDocument;
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;

/// A copy of Web::HTML::AutoplayPolicy.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum AutoplayPolicy {
    AllowAudioAndVideo,
    BlockAudio,
    BlockAudioAndVideo,
}

impl AutoplayPolicy {
    pub(crate) fn from_name(name: &Utf16String) -> Option<Self> {
        [
            ("allow-audio-and-video", Self::AllowAudioAndVideo),
            ("block-audio", Self::BlockAudio),
            ("block-audio-and-video", Self::BlockAudioAndVideo),
        ]
        .into_iter()
        .find_map(|(known_name, policy)| (*name == *known_name).then_some(policy))
    }
}

/// The policy of the user agent, and the origins that have one of their own. The browser process sets them.
struct AutoplaySettings {
    policy: AutoplayPolicy,
    site_policies: Vec<(Origin, AutoplayPolicy)>,
}

thread_local! {
    static SETTINGS: RefCell<AutoplaySettings> = const {
        RefCell::new(AutoplaySettings {
            policy: AutoplayPolicy::BlockAudio,
            site_policies: Vec::new(),
        })
    };
}

/// Makes `policy` the one of all origins.
pub(crate) fn set_autoplay_policy(policy: AutoplayPolicy) {
    SETTINGS.set(AutoplaySettings {
        policy,
        site_policies: Vec::new(),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_set_autoplay_policy(policy: AutoplayPolicy) {
    set_autoplay_policy(policy);
}

/// Has the origin of the URL `site`, a raw string that is lent for the call, follow `policy` instead.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_add_autoplay_policy_of_site(site: usize, policy: AutoplayPolicy) {
    // SAFETY: Guaranteed by the caller.
    let site = unsafe { Utf16String::from_raw_borrowed(site) };
    let Some(url) = domurl::parse(site.as_units(), None, None) else {
        ak::dbgln!(
            "Invalid origin for autoplay exception: {}",
            ak::Utf16View::from(site.as_units()).to_utf8()
        );
        return;
    };
    SETTINGS.with_borrow_mut(|settings| settings.site_policies.push((url.origin(), policy)));
}

fn policy_of_document(document: &CppDocument) -> AutoplayPolicy {
    let origin = document.origin();
    SETTINGS.with_borrow(|settings| {
        if let Some((_, policy)) = settings
            .site_policies
            .iter()
            .find(|(site, _)| site.is_same_origin_domain(&origin))
        {
            return *policy;
        }

        // AD-HOC: Allow autoplay for documents from file:// URLs.
        if matches!(
            origin,
            Origin::Opaque {
                kind: OpaqueOriginKind::File,
                ..
            }
        ) {
            return AutoplayPolicy::AllowAudioAndVideo;
        }

        settings.policy
    })
}

pub(crate) fn system_allows_media_playback(vm: &Vm, document: &CppDocument, is_audible: bool) -> bool {
    if let Some(window) = document.window() {
        // NB: We allow playback once the document has been activated by the user, with an exception for inaudible media.
        //     Gating on transient activation instead pauses audible media once the activation expires, e.g. between ads,
        //     or media in a playlist.
        // AD-HOC: A document that is capturing from the camera, the microphone or a display may play audio, so that a
        //         call can be heard without the user activating the page first.
        if window.has_sticky_activation() || window.is_capturing_media() {
            return true;
        }
    }

    // NB: The sticky activation of an ancestor also counts if the document is allowed to use the "autoplay" feature.
    //     A cross-origin iframe is only allowed to use it if its container allows it.
    if document.is_allowed_to_use_feature(PolicyControlledFeature::Autoplay)
        && document
            .ancestor_navigables(vm)
            .values()
            .iter()
            .any(CppNavigable::active_window_has_sticky_activation)
    {
        return true;
    }

    match policy_of_document(document) {
        AutoplayPolicy::AllowAudioAndVideo => true,
        AutoplayPolicy::BlockAudio => !is_audible,
        AutoplayPolicy::BlockAudioAndVideo => false,
    }
}
