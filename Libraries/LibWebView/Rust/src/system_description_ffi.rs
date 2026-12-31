/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView describes the system it runs on.

use std::ffi::c_void;

use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::rust_panic::abort_on_panic;
use crate::system_description::{
    InstallMethod, InstallationScope, SystemFacts, current_install_method, describe_system_for_report,
};

/// What only LibWebView can tell of the system. Each string is empty if it is not known.
#[repr(C)]
pub struct FfiSystemFacts {
    pub resource_root: FfiBytes,
    /// Null if the system has no record of the installation.
    pub installation_scope: *const InstallationScope,
    pub kernel_release: FfiBytes,
    pub macos_version: FfiBytes,
    pub windows_version: FfiBytes,
    pub macos_virtual_machine: FfiBytes,
    pub logical_cpus: u64,
    pub memory_bytes: u64,
    pub ui_toolkit: FfiBytes,
    pub ui_toolkit_version: FfiBytes,
    pub ui_platform: FfiBytes,
}

impl FfiSystemFacts {
    /// # Safety
    /// The fields lend their bytes for the call.
    pub(crate) unsafe fn with<R>(&self, callback: impl FnOnce(&SystemFacts<'_>) -> R) -> R {
        // SAFETY: The caller lends the bytes.
        let (resource_root, text) = unsafe {
            (
                self.resource_root.to_path(),
                [
                    self.kernel_release,
                    self.macos_version,
                    self.windows_version,
                    self.macos_virtual_machine,
                    self.ui_toolkit,
                    self.ui_toolkit_version,
                    self.ui_platform,
                ]
                .map(|bytes| bytes.to_string_lossy()),
            )
        };
        let [
            kernel_release,
            macos_version,
            windows_version,
            macos_virtual_machine,
            ui_toolkit,
            ui_toolkit_version,
            ui_platform,
        ] = &text;
        callback(&SystemFacts {
            resource_root: &resource_root,
            // SAFETY: The caller lends the scope, if there is one.
            installation_scope: unsafe { self.installation_scope.as_ref() }.copied(),
            kernel_release,
            macos_version,
            windows_version,
            macos_virtual_machine,
            logical_cpus: self.logical_cpus,
            memory_bytes: self.memory_bytes,
            ui_toolkit,
            ui_toolkit_version,
            ui_platform,
        })
    }
}

/// Whether the running browser was installed as a package of the system's own kind.
///
/// # Safety
/// `resource_root` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_is_installed_as_native_package(resource_root: FfiBytes) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let resource_root = unsafe { resource_root.to_path() };
        // Only Linux has native packages, and it has no record of the installation.
        current_install_method(&resource_root, None).traits().is_native_package
    })
}

/// Whether the system updates a browser installed this way from a repository.
#[unsafe(no_mangle)]
pub extern "C" fn webview_updates_from_repository(install_method: InstallMethod) -> bool {
    install_method.traits().repository.is_some()
}

/// Hands `on_lines` what a report says of the system.
///
/// # Safety
/// `facts` must lend its bytes for the call, and `on_lines` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_describe_system_for_report(
    facts: &FfiSystemFacts,
    context: *mut c_void,
    on_lines: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the facts, and gives a callback that takes the context.
        unsafe {
            let lines = facts.with(describe_system_for_report);
            on_lines(context, FfiBytes::from_slice(lines.as_bytes()));
        }
    });
}
