/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The types used by the service's IPC endpoints, each encoded exactly like its C++ namesake, and the endpoints
//! themselves, which the IPC compiler generates.

#![allow(non_camel_case_types)]

use libhttp_rust::cache::CacheMode;
use libhttp_rust::cookie::SameSite;
use libhttp_rust::time::{Duration, UnixDateTime as Time};
use libipc_rust::Attachment;
use libipc_rust::wire::{
    ByteString, Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, File, Utf8String, Utf16String,
};

include!(concat!(env!("OUT_DIR"), "/RequestClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/RequestServerEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/RequestServerControlEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/RequestServerControlClientEndpoint.rs"));

const NANOSECONDS_PER_SECOND: i64 = 1_000_000_000;

/// `AK::Duration`, encoded as its whole seconds, rounded down, and the nanoseconds past them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AK_Duration(pub Duration);

impl Encode for AK_Duration {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.0.to_floored_seconds())?;
        encoder.encode(&self.0.nanoseconds_within_second())
    }
}

impl Decode for AK_Duration {
    const MIN_ENCODED_SIZE: usize = size_of::<i64>() + size_of::<u32>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let seconds = decoder.decode::<i64>()?;
        let nanoseconds = decoder.decode::<u32>()?;
        if i64::from(nanoseconds) >= NANOSECONDS_PER_SECOND {
            return Err(DecodeError::InvalidValue("duration"));
        }
        Ok(Self(Duration::from_parts(seconds, nanoseconds)))
    }
}

/// `AK::UnixDateTime`, encoded as nanoseconds since the epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnixDateTime(pub Time);

impl Encode for UnixDateTime {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        // NB: A time too far from the epoch to count in nanoseconds is clamped to the nearest one that is not.
        let nanoseconds = self
            .0
            .seconds_since_epoch()
            .saturating_mul(NANOSECONDS_PER_SECOND)
            .saturating_add(i64::from(self.0.nanoseconds_within_second()));
        encoder.encode(&nanoseconds)
    }
}

impl Decode for UnixDateTime {
    const MIN_ENCODED_SIZE: usize = size_of::<i64>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let nanoseconds = decoder.decode::<i64>()?;
        Ok(Self(Time::from_parts(
            nanoseconds.div_euclid(NANOSECONDS_PER_SECOND),
            nanoseconds.rem_euclid(NANOSECONDS_PER_SECOND) as u32,
        )))
    }
}

/// `Core::AnonymousBuffer`: shared memory, encoded as its size and a descriptor, or as nothing for an empty buffer.
#[derive(Debug)]
pub struct Core_AnonymousBuffer {
    pub shared_memory: Option<(u64, File)>,
}

impl Encode for Core_AnonymousBuffer {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.shared_memory.is_some())?;
        if let Some((size, file)) = &self.shared_memory {
            encoder.encode(size)?;
            encoder.encode(file)?;
        }
        Ok(())
    }
}

impl Decode for Core_AnonymousBuffer {
    const MIN_ENCODED_SIZE: usize = size_of::<bool>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        if !decoder.decode::<bool>()? {
            return Ok(Self { shared_memory: None });
        }
        let size = decoder.decode()?;
        let file = decoder.decode()?;
        Ok(Self {
            shared_memory: Some((size, file)),
        })
    }
}

/// Converts a file into one that can be sent to another process.
pub fn file_to_send(file: std::fs::File) -> File {
    #[cfg(unix)]
    return File(file.into());
    #[cfg(windows)]
    File(std::os::windows::io::OwnedHandle::from(file).into())
}

/// `IPC::TransportHandle`: one end of a connection, along with any bytes of an incomplete message that its previous
/// owner had already read from it.
#[cfg(all(unix, not(target_vendor = "apple")))]
pub struct IPC_TransportHandle(pub libipc_rust::transport::SocketHandle);
#[cfg(target_vendor = "apple")]
pub struct IPC_TransportHandle(pub libipc_rust::transport::MachPortPair);
#[cfg(windows)]
pub struct IPC_TransportHandle(pub libipc_rust::transport::PipeHandle);

impl Encode for IPC_TransportHandle {
    fn encode(&self, _: &mut Encoder) -> Result<(), EncodeError> {
        // NB: A handle is the only owner of its end of the connection, so it can only be encoded by value.
        unreachable!("a transport handle is encoded by value")
    }

    #[cfg(all(unix, not(target_vendor = "apple")))]
    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let handle = self.0;
        encoder.append_attachment(Attachment::from_fd(handle.socket).map_err(EncodeError::Attachment)?);
        encoder.encode(&handle.unprocessed_bytes)?;
        encoder.encode_size(handle.unprocessed_attachments.len())?;
        for attachment in handle.unprocessed_attachments {
            encoder.append_attachment(attachment);
        }
        Ok(())
    }

    #[cfg(target_vendor = "apple")]
    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        use libipc_rust::mach::{MACH_MSG_TYPE_MOVE_RECEIVE, MACH_MSG_TYPE_MOVE_SEND};

        let handle = self.0;
        encoder.append_attachment(Attachment::from_mach_port(
            handle.receive_right,
            MACH_MSG_TYPE_MOVE_RECEIVE,
        ));
        encoder.append_attachment(Attachment::from_mach_port(handle.send_right, MACH_MSG_TYPE_MOVE_SEND));
        // NB: Nothing has been read from a connection whose rights are still in a handle.
        encoder.encode(&Vec::<u8>::new())?;
        encoder.encode_size(0)
    }

    #[cfg(windows)]
    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let handle = self.0;
        encoder.append_attachment(Attachment::from_descriptor(handle.descriptor));
        encoder.encode(&handle.unprocessed_bytes)?;
        encoder.encode_size(0)
    }
}

impl Decode for IPC_TransportHandle {
    #[cfg(all(unix, not(target_vendor = "apple")))]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let socket = decoder
            .take_attachment()?
            .into_fd()
            .map_err(|error| DecodeError::Attachment(error.to_string()))?;
        let unprocessed_bytes = decoder.decode()?;
        let attachment_count = decoder.decode_size()?;
        let unprocessed_attachments = (0..attachment_count)
            .map(|_| decoder.take_attachment())
            .collect::<Result<_, _>>()?;
        Ok(Self(libipc_rust::transport::SocketHandle {
            socket,
            unprocessed_bytes,
            unprocessed_attachments,
        }))
    }

    #[cfg(target_vendor = "apple")]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        use libipc_rust::mach::{MACH_MSG_TYPE_MOVE_RECEIVE, MACH_MSG_TYPE_MOVE_SEND, MACH_PORT_DEAD, MACH_PORT_NULL};

        let (receive_right, receive_disposition) = decoder.take_attachment()?.into_mach_port();
        let (send_right, send_disposition) = decoder.take_attachment()?.into_mach_port();
        if receive_disposition != MACH_MSG_TYPE_MOVE_RECEIVE
            || send_disposition != MACH_MSG_TYPE_MOVE_SEND
            || [MACH_PORT_NULL, MACH_PORT_DEAD].contains(&receive_right.name())
            || send_right.name() == MACH_PORT_NULL
        {
            return Err(DecodeError::InvalidValue("invalid transport handle right"));
        }

        // NB: Nothing can have been read from a connection whose rights arrive in a handle, so the handle carries no
        //     unprocessed bytes or attachments.
        let unprocessed_bytes: Vec<u8> = decoder.decode()?;
        let attachment_count = decoder.decode_size()?;
        if !unprocessed_bytes.is_empty() || attachment_count != 0 {
            return Err(DecodeError::InvalidValue("transport handle with unprocessed data"));
        }
        Ok(Self(libipc_rust::transport::MachPortPair {
            receive_right,
            send_right,
        }))
    }

    #[cfg(windows)]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let descriptor = decoder.take_attachment()?.into_descriptor();
        let unprocessed_bytes = decoder.decode()?;
        if decoder.decode_size()? != 0 {
            return Err(DecodeError::InvalidValue(
                "transport handle with unprocessed attachments",
            ));
        }
        Ok(Self(libipc_rust::transport::PipeHandle {
            descriptor,
            unprocessed_bytes,
        }))
    }
}

/// `URL::Host`, encoded as the `AK::Variant` it holds.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum URL_Host {
    IPv4Address(u32),
    IPv6Address(Vec<u8>),
    Domain(Utf8String),
    Opaque(Utf8String),
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum URL_OpaqueOriginType {
    Standard,
    File,
    SandboxedFile,
}

/// `URL::Origin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum URL_Origin {
    Opaque {
        nonce: [u8; 16],
        kind: URL_OpaqueOriginType,
    },
    Tuple {
        scheme: Option<Utf8String>,
        host: URL_Host,
        port: Option<u16>,
        domain: Option<URL_Host>,
    },
}

impl Encode for URL_Origin {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        match self {
            Self::Opaque { nonce, kind } => {
                encoder.encode(&true)?;
                encoder.encode(nonce)?;
                encoder.encode(kind)
            }
            Self::Tuple {
                scheme,
                host,
                port,
                domain,
            } => {
                encoder.encode(&false)?;
                encoder.encode(scheme)?;
                encoder.encode(host)?;
                encoder.encode(port)?;
                encoder.encode(domain)
            }
        }
    }
}

impl Decode for URL_Origin {
    const MIN_ENCODED_SIZE: usize = size_of::<bool>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        if decoder.decode::<bool>()? {
            return Ok(Self::Opaque {
                nonce: decoder.decode()?,
                kind: decoder.decode()?,
            });
        }
        Ok(Self::Tuple {
            scheme: decoder.decode()?,
            host: decoder.decode()?,
            port: decoder.decode()?,
            domain: decoder.decode()?,
        })
    }
}

/// `URL::BlobURLEntry`, of which only the token of a blob and the origin of the environment are sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct URL_BlobURLEntry {
    pub blob_token: Option<u64>,
    pub origin: URL_Origin,
}

impl Encode for URL_BlobURLEntry {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.blob_token.is_some())?;
        if let Some(token) = &self.blob_token {
            encoder.encode(token)?;
        }
        encoder.encode(&self.origin)
    }
}

impl Decode for URL_BlobURLEntry {
    const MIN_ENCODED_SIZE: usize = size_of::<bool>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let blob_token = if decoder.decode::<bool>()? {
            Some(decoder.decode()?)
        } else {
            None
        };
        Ok(Self {
            blob_token,
            origin: decoder.decode()?,
        })
    }
}

/// `URL::URL`, encoded as its serialization and its blob URL entry, if any.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct URL_URL {
    pub serialized: ByteString,
    pub blob_url_entry: Option<URL_BlobURLEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_Header {
    pub name: ByteString,
    pub value: ByteString,
}

/// `HTTP::CacheMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HTTP_CacheMode(pub CacheMode);

impl Encode for HTTP_CacheMode {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&(self.0 as u8))
    }
}

impl Decode for HTTP_CacheMode {
    const MIN_ENCODED_SIZE: usize = size_of::<u8>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let value = decoder.decode::<u8>()?;
        let cache_mode = CacheMode::from_u8(value);
        if cache_mode as u8 != value {
            return Err(DecodeError::InvalidValue("cache mode"));
        }
        Ok(Self(cache_mode))
    }
}

fn is_valid_site(site: &Utf16String) -> bool {
    !site.0.is_empty() && !site.0.contains(&u16::from(b' '))
}

/// `HTTP::NetworkIsolationKey`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HTTP_NetworkIsolationKey {
    pub top_level_site: Utf16String,
    pub frame_site: Option<Utf16String>,
    pub is_subframe_document: bool,
    pub is_cross_site_main_frame_navigation: bool,
    pub has_cross_site_ancestor: bool,
}

impl Encode for HTTP_NetworkIsolationKey {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.top_level_site)?;
        encoder.encode(&self.frame_site)?;
        encoder.encode(&self.is_subframe_document)?;
        encoder.encode(&self.is_cross_site_main_frame_navigation)?;
        encoder.encode(&self.has_cross_site_ancestor)
    }
}

impl Decode for HTTP_NetworkIsolationKey {
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let top_level_site: Utf16String = decoder.decode()?;
        let frame_site: Option<Utf16String> = decoder.decode()?;
        let is_subframe_document = decoder.decode()?;
        let is_cross_site_main_frame_navigation = decoder.decode()?;
        let mut has_cross_site_ancestor = decoder.decode()?;

        if !is_valid_site(&top_level_site) || frame_site.as_ref().is_some_and(|site| !is_valid_site(site)) {
            return Err(DecodeError::InvalidValue("network isolation key with an invalid site"));
        }

        // NB: The top-level document is an ancestor of every other document under it, so a document of another site
        //     has a cross-site ancestor, whatever the sender claims. Otherwise a process could use the unpartitioned
        //     cookies of the top-level site in a frame of its own site.
        if frame_site.as_ref().is_some_and(|site| *site != top_level_site) {
            has_cross_site_ancestor = true;
        }

        Ok(Self {
            top_level_site,
            frame_site,
            is_subframe_document,
            is_cross_site_main_frame_navigation,
            has_cross_site_ancestor,
        })
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum HTTP_Cookie_IncludeCredentials {
    No,
    Yes,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum HTTP_Cookie_SameSiteStatus {
    CrossSite,
    SameSite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_Cookie_SameSiteContext {
    pub status: HTTP_Cookie_SameSiteStatus,
    pub is_top_level_navigation: bool,
    pub is_safe_method: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_Cookie_PartitionContext {
    pub top_level_site: Utf16String,
    pub has_cross_site_ancestor: bool,
}

/// `HTTP::Cookie::SameSite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HTTP_Cookie_SameSite(pub SameSite);

impl Encode for HTTP_Cookie_SameSite {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&(self.0 as u8))
    }
}

impl Decode for HTTP_Cookie_SameSite {
    const MIN_ENCODED_SIZE: usize = size_of::<u8>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(Self(match decoder.decode::<u8>()? {
            0 => SameSite::Default,
            1 => SameSite::None,
            2 => SameSite::Strict,
            3 => SameSite::Lax,
            _ => return Err(DecodeError::InvalidValue("same-site attribute")),
        }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_Cookie_ParsedCookie {
    pub name: Utf8String,
    pub value: Utf8String,
    pub expiry_time_from_expires_attribute: Option<UnixDateTime>,
    pub expiry_time_from_max_age_attribute: Option<UnixDateTime>,
    pub domain: Option<Utf8String>,
    pub path: Option<Utf8String>,
    pub secure_attribute_present: bool,
    pub http_only_attribute_present: bool,
    pub same_site_attribute: HTTP_Cookie_SameSite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_HSTS_ParsedHSTSPolicy {
    pub max_age: AK_Duration,
    pub include_sub_domains: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_DiskCacheSettings {
    pub maximum_size: u64,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum HTTP_ProxyType {
    HTTP,
    HTTPS,
    SOCKS4,
    SOCKS4A,
    SOCKS5,
    SOCKS5Hostname,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_Proxy {
    pub kind: HTTP_ProxyType,
    pub host: ByteString,
    pub port: u16,
    pub userinfo: ByteString,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct HTTP_ProxyConfiguration {
    pub http_proxy: Option<HTTP_Proxy>,
    pub https_proxy: Option<HTTP_Proxy>,
    pub no_proxy: Vec<ByteString>,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum RequestServer_RequestType {
    Fetch,
    Connect,
    BackgroundRevalidation,
    WebSocket,
    /// A response another RequestServer is streaming to this one.
    Imported,
}

/// Whether a client may make requests with any network isolation key, or only with the keys of the sites that the UI
/// process binds it to. Only the UI process's own clients are unrestricted.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum RequestServer_SiteBinding {
    Unrestricted,
    Bound,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum RequestServer_IsPrivate {
    No,
    Yes,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum RequestServer_CacheLevel {
    ResolveOnly,
    CreateConnection,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Requests_CacheState {
    NotCached,
    Local,
    Validated,
}

/// `Requests::CertificateError`: the errors of a certificate, each a bit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Requests_CertificateError(pub u8);

impl Requests_CertificateError {
    pub const NONE: Self = Self(0);
    /// The certificate is self-signed, or its chain ends at a self-signed root that isn't trusted.
    pub const SELF_SIGNED: Self = Self(1 << 0);
    pub const UNKNOWN_ISSUER: Self = Self(1 << 1);
    pub const EXPIRED: Self = Self(1 << 2);
    pub const NOT_YET_VALID: Self = Self(1 << 3);
    pub const NAME_MISMATCH: Self = Self(1 << 4);
    pub const OTHER: Self = Self(1 << 5);

    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// Whether every error of `flags` is among these errors.
    pub const fn has_flag(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }

    /// Whether any error of `flags` is among these errors.
    pub const fn has_any_flag(self, flags: Self) -> bool {
        self.0 & flags.0 != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// These errors without those of `other`.
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    // NB: Devices on a local network often come with a self-signed certificate for another name, such as localhost.
    pub const fn is_only_self_signed(self) -> bool {
        self.has_flag(Self::SELF_SIGNED) && self.difference(Self::SELF_SIGNED.union(Self::NAME_MISMATCH)).is_none()
    }

    /// The network error that a request fails with when the certificate of its server has these errors.
    pub const fn network_error(self) -> Requests_NetworkError {
        if self.is_only_self_signed() {
            return Requests_NetworkError::SSLSelfSignedCertificate;
        }
        if self.has_flag(Self::EXPIRED) {
            return Requests_NetworkError::SSLCertificateExpired;
        }
        if self.has_flag(Self::NOT_YET_VALID) {
            return Requests_NetworkError::SSLCertificateNotYetValid;
        }
        if self.has_any_flag(Self::SELF_SIGNED.union(Self::UNKNOWN_ISSUER)) {
            return Requests_NetworkError::SSLCertificateUnknownIssuer;
        }
        if self.has_flag(Self::NAME_MISMATCH) {
            return Requests_NetworkError::SSLCertificateNameMismatch;
        }
        Requests_NetworkError::SSLCertificateInvalid
    }
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Requests_NetworkError {
    UnableToResolveProxy,
    UnableToResolveHost,
    UnableToConnect,
    TimeoutReached,
    TooManyRedirects,
    SSLHandshakeFailed,
    SSLVerificationFailed,
    SSLSelfSignedCertificate,
    SSLCertificateUnknownIssuer,
    SSLCertificateExpired,
    SSLCertificateNotYetValid,
    SSLCertificateNameMismatch,
    SSLCertificateInvalid,
    SSLRootCertificatesUnavailable,
    MalformedUrl,
    IncompleteContent,
    InvalidContentEncoding,
    RequestServerDied,
    CacheReadFailed,
    Unknown,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub enum Requests_ALPNHttpVersion {
    #[default]
    None,
    Http1_0,
    Http1_1,
    Http2_TLS,
    Http2_TCP,
    Http3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Requests_RequestTimingInfo {
    pub domain_lookup_start_microseconds: i64,
    pub domain_lookup_end_microseconds: i64,
    pub connect_start_microseconds: i64,
    pub connect_end_microseconds: i64,
    pub secure_connect_start_microseconds: i64,
    pub request_start_microseconds: i64,
    pub request_end_microseconds: i64,
    pub response_start_microseconds: i64,
    pub response_end_microseconds: i64,
    pub encoded_body_size: i64,
    pub http_version_alpn_identifier: Requests_ALPNHttpVersion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Requests_CacheSizes {
    pub since_requested_time: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Requests_CacheAccessBucket {
    pub last_access_time: UnixDateTime,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Requests_NetworkUsage {
    pub client_id: i32,
    pub page_id: u64,
    pub download_bytes: u64,
    pub upload_bytes: u64,
}

/// `Requests::ExportedRequest`: a response on its way from the RequestServer that fetched it to the one whose site
/// navigates to it.
#[derive(Debug, Encode, Decode)]
pub struct Requests_ExportedRequest {
    pub network_isolation_key: Option<HTTP_NetworkIsolationKey>,
    pub url: URL_URL,
    pub method: ByteString,
    pub request_headers: Vec<HTTP_Header>,
    pub request_start_time: UnixDateTime,
    pub status_code: Option<u32>,
    pub reason_phrase: Option<Utf8String>,
    pub response_headers: Vec<HTTP_Header>,
    pub may_rely_on_certificate_exception: bool,
    pub is_changed_by_extension: bool,
    pub sent_stored_authorization: bool,
    pub body: Requests_ExportedRequestBody,
}

/// `Requests::ExportedRequest`'s body: a pipe that streams it and a pipe for the transfer's outcome, or the file that
/// holds a complete response from the disk cache.
#[derive(Debug, Encode, Decode)]
pub enum Requests_ExportedRequestBody {
    Streamed {
        body: File,
        status: File,
    },
    File {
        file: File,
        offset: u64,
        size: u64,
        timing_info: Requests_RequestTimingInfo,
    },
}
