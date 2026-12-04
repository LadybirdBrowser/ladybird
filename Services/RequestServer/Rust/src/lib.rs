/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The RequestServer service: the process that makes the network requests of the browser.

#[cfg(any(feature = "allocator", test))]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

pub mod ipc_types;

#[cfg(all(unix, not(target_vendor = "apple")))]
mod aia;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod alternative_services;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod certificate_exceptions;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod client;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod curl;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod curl_sys;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod dns;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod network_usage;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod openssl_sys;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod request;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod resource_substitution;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod server;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod stats_log;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod tls;

#[cfg(all(unix, not(target_vendor = "apple")))]
mod websocket;

#[cfg(all(test, unix, not(target_vendor = "apple")))]
mod tests;

#[cfg(all(unix, not(target_vendor = "apple")))]
mod entry {
    use core::ffi::c_void;
    use std::ffi::CString;
    use std::os::fd::{FromRawFd, RawFd};
    use std::os::unix::net::UnixStream;

    use libhttp_rust::disk_cache::{DiskCache, Mode as DiskCacheMode};
    use libipc_rust::transport::Transport;

    use crate::curl_sys::{CURL_GLOBAL_DEFAULT, CURLE_OK, curl_global_init};
    use crate::resource_substitution::ResourceSubstitutionMap;
    use crate::server::{self, Options};
    use crate::stats_log::{SampleAllocators, StatsLog};
    use crate::tls;

    /// Takes over the connection to the UI process, which it hands over as an inherited socket that
    /// `SOCKET_TAKEOVER=ipc:<fd>` names.
    fn take_over_transport() -> Result<Transport, String> {
        let takeover = std::env::var("SOCKET_TAKEOVER").map_err(|_| "SOCKET_TAKEOVER is not set".to_owned())?;
        let fd: RawFd = takeover
            .split(';')
            .find_map(|entry| entry.strip_prefix("ipc:"))
            .and_then(|fd| fd.parse().ok())
            .ok_or_else(|| format!("SOCKET_TAKEOVER names no socket: '{takeover}'"))?;
        // NB: Our children must not think that they were handed this socket too.
        // SAFETY: No other thread is running yet, so nothing reads the environment meanwhile.
        unsafe { std::env::remove_var("SOCKET_TAKEOVER") };
        // SAFETY: The UI process gave this process its end of a connected socket, which nothing else here owns.
        let socket = unsafe { UnixStream::from_raw_fd(fd) };
        Transport::new(socket.into()).map_err(|error| format!("could not start the transport: {error}"))
    }

    /// Bytes that the C++ entry point lends for the length of a call.
    #[repr(C)]
    pub struct FfiBytes {
        data: *const u8,
        length: usize,
    }

    impl FfiBytes {
        /// # Safety
        /// The bytes must be readable, or the length zero.
        unsafe fn to_string(&self) -> String {
            // SAFETY: The caller promises that the bytes are readable.
            String::from_utf8_lossy(unsafe { ak::slice_from_raw_parts(self.data, self.length) }).into_owned()
        }
    }

    /// Guesses the MIME type of a file from its name, returning bytes that live as long as the process.
    type GuessMimeType = unsafe extern "C" fn(path: FfiBytes) -> FfiBytes;

    type ApplySandbox = unsafe extern "C" fn(
        context: *mut c_void,
        substituted_files: *const FfiBytes,
        substituted_file_count: usize,
        disk_cache_directory: *const FfiBytes,
    ) -> bool;

    /// What the service is started with. The C++ entry point declares the same structure.
    #[repr(C)]
    pub struct FfiOptions {
        certificate_path: FfiBytes,
        mach_server_name: FfiBytes,
        http_disk_cache_mode: FfiBytes,
        resource_map_path: FfiBytes,
        cache_path: FfiBytes,
        stats_log_directory: FfiBytes,
        is_test_mode: bool,
        curl_wakes_all_pending_transfers: bool,
        guess_mime_type: Option<GuessMimeType>,
        sample_allocators: Option<SampleAllocators>,
        apply_sandbox: Option<ApplySandbox>,
        sandbox_context: *mut c_void,
    }

    /// Confines the process to the files that the service needs.
    fn apply_sandbox(
        options: &FfiOptions,
        substituted_files: &[String],
        disk_cache_directory: Option<&str>,
    ) -> Result<(), String> {
        let Some(apply_sandbox) = options.apply_sandbox else {
            return Ok(());
        };
        let lend = |string: &str| FfiBytes {
            data: string.as_ptr(),
            length: string.len(),
        };
        let substituted_files: Vec<FfiBytes> = substituted_files.iter().map(|file| lend(file)).collect();
        let disk_cache_directory = disk_cache_directory.map(lend);
        // SAFETY: The entry point gave a function to call with its context, and reads what it is lent during the call.
        let is_confined = unsafe {
            apply_sandbox(
                options.sandbox_context,
                substituted_files.as_ptr(),
                substituted_files.len(),
                disk_cache_directory
                    .as_ref()
                    .map_or(std::ptr::null(), std::ptr::from_ref),
            )
        };
        if is_confined {
            Ok(())
        } else {
            Err("could not apply the sandbox".to_owned())
        }
    }

    /// # Safety
    /// Everything that `ffi_options` lends must be readable.
    unsafe fn run(ffi_options: &FfiOptions) -> Result<(), String> {
        // SAFETY: The caller promises that the bytes are readable.
        let certificate_path = unsafe { ffi_options.certificate_path.to_string() };
        // SAFETY: The caller promises that the bytes are readable.
        let resource_map_path = unsafe { ffi_options.resource_map_path.to_string() };
        let resource_substitutions = (!resource_map_path.is_empty())
            .then(|| ResourceSubstitutionMap::load_from_file(&resource_map_path))
            .and_then(|map| {
                map.inspect_err(|error| {
                    ak::warnln!("Unable to load resource substitution map from '{resource_map_path}': {error}");
                })
                .ok()
            });
        let substituted_files = resource_substitutions
            .as_ref()
            .map(ResourceSubstitutionMap::file_paths)
            .unwrap_or_default();

        // SAFETY: The caller promises that the bytes are readable.
        let (http_disk_cache_mode, cache_path) = unsafe {
            (
                ffi_options.http_disk_cache_mode.to_string(),
                ffi_options.cache_path.to_string(),
            )
        };
        let disk_cache_mode = match http_disk_cache_mode.as_str() {
            "disabled" => None,
            "enabled" => Some(DiskCacheMode::Normal),
            "testing" => Some(DiskCacheMode::Testing),
            _ => return Err("Unrecognized disk cache mode".to_owned()),
        };
        let disk_cache = disk_cache_mode.and_then(|mode| {
            // NB: The cache has nothing to put off until the service runs, which is inside the runtime.
            let deferred_invoke = |function: Box<dyn FnOnce()>| {
                tokio::task::spawn_local(async move { function() });
            };
            DiskCache::create(mode, std::path::Path::new(&cache_path), deferred_invoke)
                .inspect_err(|error| ak::warnln!("Unable to create disk cache: {error}"))
                .ok()
                .flatten()
        });
        let disk_cache_directory = disk_cache
            .as_ref()
            .map(|disk_cache| disk_cache.cache_directory().to_string_lossy().into_owned());

        // Alternative services are no longer persisted, so this only holds history.
        if !cache_path.is_empty() {
            let _ = std::fs::remove_file(std::path::Path::new(&cache_path).join("alt-svc-cache.txt"));
        }

        // SAFETY: The caller promises that the bytes are readable.
        let stats_log_directory = unsafe { ffi_options.stats_log_directory.to_string() };
        let stats_log = StatsLog::create(&stats_log_directory, "ladybird-net", ffi_options.sample_allocators)?;

        let guess_mime_type = ffi_options.guess_mime_type;
        let options = Options {
            stats_log,
            disk_cache,
            certificate_path: (!certificate_path.is_empty())
                .then(|| CString::new(certificate_path).ok())
                .flatten(),
            is_test_mode: ffi_options.is_test_mode,
            resource_substitutions,
            curl_wakes_all_pending_transfers: ffi_options.curl_wakes_all_pending_transfers,
            wait_for_cache_timeout: crate::request::WAIT_FOR_CACHE_TIMEOUT,
            maximum_wait_for_cache: crate::request::MAXIMUM_WAIT_FOR_CACHE,
            revalidation_stall_timeout: crate::request::REVALIDATION_STALL_TIMEOUT,
            guess_mime_type: Box::new(move |path| {
                let Some(guess_mime_type) = guess_mime_type else {
                    return "application/octet-stream".to_owned();
                };
                let path = FfiBytes {
                    data: path.as_ptr(),
                    length: path.len(),
                };
                // SAFETY: The entry point gave a function that reads the path during the call, and returns bytes that
                //         stay readable.
                unsafe { guess_mime_type(path).to_string() }
            }),
        };

        // SAFETY: No other thread is running yet, which is when libcurl may be initialized.
        if unsafe { curl_global_init(CURL_GLOBAL_DEFAULT) } != CURLE_OK {
            return Err("could not initialize libcurl".to_owned());
        }

        tls::initialize();

        // NB: The sandbox goes in before the runtime starts its threads, since Landlock only confines threads that
        //     start after it is applied.
        apply_sandbox(ffi_options, &substituted_files, disk_cache_directory.as_deref())?;

        let transport = take_over_transport()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("could not start the runtime: {error}"))?;
        tokio::task::LocalSet::new().block_on(&runtime, server::run(transport, options));
        Ok(())
    }

    /// Runs the service until the UI process and every client have gone away, returning the process exit code.
    ///
    /// # Safety
    /// `options` must point to options whose bytes are readable.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn request_server_run(options: *const FfiOptions) -> i32 {
        // SAFETY: The caller promises that the options and what they lend are readable.
        match unsafe { run(&*options) } {
            Ok(()) => 0,
            Err(error) => {
                ak::warnln!("RequestServer: {error}");
                1
            }
        }
    }
}
