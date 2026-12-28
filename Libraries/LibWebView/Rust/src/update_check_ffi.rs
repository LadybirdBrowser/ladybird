/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView's UpdateChecker checks for updates.

use std::ffi::c_void;

use liburl_rust::url::ExcludeFragment;

use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::rust_panic::abort_on_panic;
use crate::system_description::{InstallMethod, SystemDescription};
use crate::system_description_ffi::FfiSystemFacts;
use crate::update_attestation::check_appimage_attestation;
use crate::update_check::{
    AvailableUpdate, CountedPeriods, UpdateCheckResultKind, UpdateCheckTrigger, newest_release_for_system,
    release_page_url, result_to_report, update_check_header,
};

#[repr(C)]
pub struct FfiReleaseArtifact {
    pub name: FfiBytes,
    pub url: FfiBytes,
    pub size: u64,
    pub sha256: FfiBytes,
    /// Empty if the artifact has none.
    pub attestation: FfiBytes,
}

#[repr(C)]
pub struct FfiAvailableUpdate {
    pub version: FfiBytes,
    /// Empty if the release names none.
    pub release_notes: FfiBytes,
    pub install_method: InstallMethod,
    /// Null if the release has no artifact.
    pub artifact: *const FfiReleaseArtifact,
}

/// # Safety
/// `version` must lend its bytes for the call, and `on_url` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_release_page_url(version: FfiBytes, context: *mut c_void, on_url: OnBytes) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives a callback that takes the context.
        unsafe {
            let url = release_page_url(&version.to_string_lossy());
            on_url(context, FfiBytes::from_slice(url.as_bytes()));
        }
    });
}

/// Whether the attestation proves that the AppImage of the version for this architecture has the SHA-256. Returns false
/// after a call of `on_error` if it does not. The public key is the base64 of a SubjectPublicKeyInfo.
///
/// # Safety
/// The arguments must lend their bytes for the call, and `on_error` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_check_appimage_attestation(
    attestation: FfiBytes,
    public_key: FfiBytes,
    version: FfiBytes,
    sha256: FfiBytes,
    context: *mut c_void,
    on_error: OnBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives a callback that takes the context.
        unsafe {
            let result = check_appimage_attestation(
                attestation.as_slice(),
                &public_key.to_string_lossy(),
                &version.to_string_lossy(),
                &sha256.to_string_lossy(),
            );
            if let Err(error) = result {
                on_error(context, FfiBytes::from_slice(error.as_bytes()));
            }
            result.is_ok()
        }
    })
}

/// Hands `on_header` the header that a check sends. A check that `counts_installation` counts it for the periods that
/// began since `previous_check`, or as a new one if that is null. The times are seconds since the Unix epoch.
///
/// # Safety
/// The arguments must lend their bytes for the call, `previous_check` must be null or point to a time, and `on_header`
/// must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_update_check_header(
    facts: &FfiSystemFacts,
    windows_version: FfiBytes,
    browser_version: FfiBytes,
    counts_installation: bool,
    previous_check: *const i64,
    now: i64,
    context: *mut c_void,
    on_header: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the time, and gives a callback that takes the context.
        unsafe {
            let counted = if counts_installation {
                CountedPeriods::for_check(previous_check.as_ref().copied(), now)
            } else {
                CountedPeriods::default()
            };
            let header = update_check_header(
                &facts.with(SystemDescription::current),
                Some(windows_version.to_string_lossy().as_str()),
                &browser_version.to_string_lossy(),
                counted,
            );
            on_header(context, FfiBytes::from_slice(header.as_bytes()));
        }
    });
}

/// Reads the list of releases for the checks that wait for it, and hands `on_result` what each has to report. The update
/// is null for a result that has none. Returns false after a call of `on_error` if the list cannot be read.
///
/// # Safety
/// The arguments must lend their bytes for the call, `triggers` must point to `trigger_count` triggers, and the callbacks
/// must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_update_check_results(
    releases_json: FfiBytes,
    facts: &FfiSystemFacts,
    browser_version: FfiBytes,
    skipped_version: FfiBytes,
    triggers: *const UpdateCheckTrigger,
    trigger_count: usize,
    context: *mut c_void,
    on_result: unsafe extern "C" fn(
        context: *mut c_void,
        kind: UpdateCheckResultKind,
        update: *const FfiAvailableUpdate,
        trigger: UpdateCheckTrigger,
    ),
    on_error: OnBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the triggers.
        let (releases_json, system, browser_version, skipped_version, triggers) = unsafe {
            (
                releases_json.as_slice(),
                facts.with(SystemDescription::current),
                browser_version.to_string_lossy(),
                skipped_version.to_string_lossy(),
                ak::slice_from_raw_parts(triggers, trigger_count),
            )
        };
        let newest = match newest_release_for_system(releases_json, &system) {
            Ok(newest) => newest,
            Err(error) => {
                // SAFETY: The caller gives a callback that takes the context.
                unsafe { on_error(context, FfiBytes::from_slice(error.as_bytes())) };
                return false;
            }
        };

        let artifact = newest.as_ref().and_then(|newest| newest.artifact.as_ref());
        let attestation = artifact.and_then(|artifact| artifact.attestation.as_ref());
        let attestation = attestation.map(|url| url.serialize(ExcludeFragment::No));
        let artifact = artifact.map(|artifact| FfiReleaseArtifact {
            name: FfiBytes::from_slice(artifact.name.as_bytes()),
            url: FfiBytes::from_slice(artifact.url.serialize(ExcludeFragment::No).as_bytes()),
            size: artifact.size,
            sha256: FfiBytes::from_slice(artifact.sha256.as_bytes()),
            attestation: FfiBytes::from_slice(attestation.unwrap_or_default().as_bytes()),
        });
        let update = newest.as_ref().map(|newest: &AvailableUpdate| FfiAvailableUpdate {
            version: FfiBytes::from_slice(newest.version.as_bytes()),
            release_notes: FfiBytes::from_slice(
                newest
                    .release_notes
                    .as_ref()
                    .map_or("", |url| url.serialize(ExcludeFragment::No))
                    .as_bytes(),
            ),
            install_method: newest.install_method,
            artifact: artifact.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
        });
        let update = update.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        for &trigger in triggers {
            let Some(kind) = result_to_report(trigger, newest.as_ref(), &browser_version, &skipped_version) else {
                continue;
            };
            let update = match kind {
                UpdateCheckResultKind::UpdateAvailable | UpdateCheckResultKind::NewerThanReleases => update,
                _ => std::ptr::null(),
            };
            // SAFETY: The caller gives a callback that takes the context.
            unsafe { on_result(context, kind, update, trigger) };
        }
        true
    })
}
