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

mod aia;
mod alternative_services;
mod byte_queue;
mod certificate_exceptions;
mod client;
mod curl;
mod curl_sys;
mod debug;
mod dns;
mod network_usage;
mod openssl;
mod openssl_sys;
mod pipe;
mod request;
mod resource_substitution;
mod response_body_filter;
mod server;
mod socket;
mod stats_log;
#[cfg(target_os = "macos")]
mod system_trust_macos;
#[cfg(windows)]
mod system_trust_windows;
mod tls;

mod websocket;
mod websocket_web_request;
mod wire_log;

#[cfg(all(test, unix))]
mod tests;

mod entry {
    use core::ffi::c_void;
    use libhttp_rust::disk_cache::{DiskCache, Mode as DiskCacheMode};
    use libipc_rust::transport::Transport;
    use std::ffi::CString;
    use std::path::{Path, PathBuf};

    use crate::curl_sys::{CURL_GLOBAL_DEFAULT, CURLE_OK, curl_global_init};
    use crate::resource_substitution::ResourceSubstitutionMap;
    use crate::server::{self, Options};
    use crate::stats_log::{SampleAllocators, StatsLog};
    use crate::tls;

    /// Takes over the connection to the UI process, which is an inherited socket that `INHERITED_HANDLES` lists as
    /// `ipc:socket:<fd>`.
    #[cfg(all(unix, not(target_vendor = "apple")))]
    fn take_over_transport(_: &str) -> Result<Transport, String> {
        use std::os::fd::{FromRawFd, RawFd};
        use std::os::unix::net::UnixStream;

        const INHERITED_HANDLES: &str = "INHERITED_HANDLES";

        let handles = std::env::var(INHERITED_HANDLES).map_err(|_| format!("{INHERITED_HANDLES} is not set"))?;
        let fd: RawFd = handles
            .split(';')
            .find_map(|entry| entry.strip_prefix("ipc:socket:"))
            .and_then(|fd| fd.parse().ok())
            .ok_or_else(|| format!("{INHERITED_HANDLES} names no socket: '{handles}'"))?;
        // NB: Our children must not think that they were handed this socket too.
        // SAFETY: No other thread is running yet, so nothing reads the environment meanwhile.
        unsafe { std::env::remove_var(INHERITED_HANDLES) };
        // SAFETY: The UI process gave this process its end of a connected socket, which nothing else here owns.
        let socket = unsafe { UnixStream::from_raw_fd(fd) };
        socket2::SockRef::from(&socket)
            .set_cloexec(true)
            .map_err(|error| format!("could not keep the socket from children: {error}"))?;
        Transport::new(socket.into()).map_err(|error| format!("could not start the transport: {error}"))
    }

    /// Takes over the connection to the UI process, which is an inherited pipe.
    #[cfg(windows)]
    fn take_over_transport(_: &str) -> Result<Transport, String> {
        use libipc_rust::transport_windows::OwnedDescriptor;
        use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

        unsafe extern "C" {
            fn ipc_windows_take_over_startup_descriptor(handle: *mut RawHandle) -> bool;
        }

        let mut handle: RawHandle = std::ptr::null_mut();
        // SAFETY: The call writes the handle that the UI process handed over to the place that it is given.
        if !unsafe { ipc_windows_take_over_startup_descriptor(&raw mut handle) } {
            return Err("the UI process handed this process no transport".to_owned());
        }
        // SAFETY: The UI process gave this process its end of a pipe, which nothing else here owns.
        let descriptor = OwnedDescriptor::from_overlapped_handle(unsafe { OwnedHandle::from_raw_handle(handle) });
        Transport::new(descriptor).map_err(|error| format!("could not start the transport: {error}"))
    }

    /// Takes over the connection to the UI process, which hands it out through the Mach bootstrap server it registered
    /// as `server_name`.
    #[cfg(target_vendor = "apple")]
    fn take_over_transport(server_name: &str) -> Result<Transport, String> {
        use libipc_rust::mach;

        if server_name.is_empty() {
            return Err("no --mach-server-name was given".to_owned());
        }
        let server_port = mach::look_up_from_bootstrap_server(server_name)
            .map_err(|error| format!("could not look up Mach server '{server_name}': {error}"))?;
        let (receive_right, send_right) = mach::bootstrap_transport_from_server_port(
            &server_port,
            mach::DEFAULT_BOOTSTRAP_REPLY_TIMEOUT_IN_MILLISECONDS,
        )
        .map_err(|error| format!("could not bootstrap the transport: {error}"))?;
        Transport::new(receive_right, send_right).map_err(|error| format!("could not start the transport: {error}"))
    }

    /// Bytes that one side of the C++ boundary lends to the other for the duration of a call.
    #[repr(C)]
    pub struct FfiBytes {
        data: *const u8,
        length: usize,
    }

    impl FfiBytes {
        fn lend(bytes: &[u8]) -> Self {
            Self {
                data: bytes.as_ptr(),
                length: bytes.len(),
            }
        }

        /// # Safety
        /// The bytes must be readable, or the length zero.
        unsafe fn as_slice(&self) -> &[u8] {
            // SAFETY: The caller promises that the bytes are readable.
            unsafe { ak::slice_from_raw_parts(self.data, self.length) }
        }

        /// # Safety
        /// The bytes must be readable, or the length zero.
        unsafe fn to_string(&self) -> String {
            // SAFETY: The caller promises that the bytes are readable.
            String::from_utf8_lossy(unsafe { self.as_slice() }).into_owned()
        }

        /// Interprets the bytes as a path, which need not be UTF-8 on Unix.
        ///
        /// # Safety
        /// The bytes must be readable, or the length zero.
        unsafe fn to_path(&self) -> PathBuf {
            // SAFETY: The caller promises that the bytes are readable.
            let bytes = unsafe { self.as_slice() };
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
            }
            #[cfg(not(unix))]
            {
                PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
            }
        }
    }

    /// The native bytes of a path, for the C++ entry point.
    fn path_bytes(path: &Path) -> Vec<u8> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            path.as_os_str().as_bytes().to_vec()
        }
        #[cfg(not(unix))]
        {
            path.to_string_lossy().into_owned().into_bytes()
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
        disk_cache_directory: Option<&[u8]>,
    ) -> Result<(), String> {
        let Some(apply_sandbox) = options.apply_sandbox else {
            return Ok(());
        };
        let substituted_files: Vec<FfiBytes> = substituted_files
            .iter()
            .map(|file| FfiBytes::lend(file.as_bytes()))
            .collect();
        let disk_cache_directory = disk_cache_directory.map(FfiBytes::lend);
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
        // NB: libcurl takes the path as raw bytes, so it is not converted to a string.
        // SAFETY: The caller promises that the bytes are readable.
        let certificate_path = unsafe { ffi_options.certificate_path.as_slice() }.to_vec();
        // SAFETY: The caller promises that the bytes are readable.
        let resource_map_path = unsafe { ffi_options.resource_map_path.to_path() };
        let resource_substitutions = (!resource_map_path.as_os_str().is_empty())
            .then(|| ResourceSubstitutionMap::load_from_file(&resource_map_path))
            .and_then(|map| {
                map.inspect_err(|error| {
                    ak::warnln!(
                        "Unable to load resource substitution map from '{}': {error}",
                        resource_map_path.display()
                    );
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
                ffi_options.cache_path.to_path(),
            )
        };
        let disk_cache_mode = match http_disk_cache_mode.as_str() {
            "disabled" => None,
            "enabled" => Some(DiskCacheMode::Normal),
            "testing" => Some(DiskCacheMode::Testing),
            _ => return Err("Unrecognized disk cache mode".to_owned()),
        };
        let disk_cache = disk_cache_mode.and_then(|mode| {
            // NB: The cache only defers work once the service is running, which is inside the runtime.
            let deferred_invoke = |function: Box<dyn FnOnce()>| {
                tokio::task::spawn_local(async move { function() });
            };
            DiskCache::create(mode, &cache_path, deferred_invoke)
                .inspect_err(|error| ak::warnln!("Unable to create disk cache: {error}"))
                .ok()
                .flatten()
        });
        let disk_cache_directory = disk_cache
            .as_ref()
            .map(|disk_cache| path_bytes(disk_cache.cache_directory()));

        // Alternative services are no longer persisted, so remove the file that older versions left behind.
        if !cache_path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(cache_path.join("alt-svc-cache.txt"));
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
            response_body_filter_budget: Default::default(),
            guess_mime_type: Box::new(move |path| {
                let Some(guess_mime_type) = guess_mime_type else {
                    return "application/octet-stream".to_owned();
                };
                // SAFETY: The entry point gave a function that reads the path during the call, and returns bytes that
                //         stay readable.
                unsafe { guess_mime_type(FfiBytes::lend(path.as_bytes())).to_string() }
            }),
        };

        // SAFETY: No other thread is running yet, which is when libcurl may be initialized.
        if unsafe { curl_global_init(CURL_GLOBAL_DEFAULT) } != CURLE_OK {
            return Err("could not initialize libcurl".to_owned());
        }

        tls::initialize(options.certificate_path.is_some());

        // NB: The sandbox goes in before the runtime starts its threads, since Landlock only confines threads that
        //     start after it is applied.
        apply_sandbox(ffi_options, &substituted_files, disk_cache_directory.as_deref())?;

        // SAFETY: The caller promises that the bytes are readable.
        let mach_server_name = unsafe { ffi_options.mach_server_name.to_string() };
        let transport = take_over_transport(&mach_server_name)?;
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
                ak::report_main_returned_error(&error);
                1
            }
        }
    }
}
