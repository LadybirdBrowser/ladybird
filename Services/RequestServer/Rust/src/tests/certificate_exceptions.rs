/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ffi::CString;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;

use super::harness::{
    TemporaryDirectory, TestService, default_options, run_test, start_request, websocket_accept_for_key, wire_url,
};
use super::tls_server::{
    ApplicationProtocol, TlsServer, client_options_after_handshake, enabled_cipher_suites, listen_on_unused_port,
    read_certificate,
};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    RequestServer_SiteBinding, Requests_CertificateError, Requests_NetworkError, request_client, request_server,
    request_server_control_client,
};
use crate::openssl_sys::{SSL_OP_LEGACY_SERVER_CONNECT, SSL_OP_NO_RENEGOTIATION};
use crate::server::Options;

// Generated certificate fixtures (EC/prime256v1, fixed validity 2020-2050):
// - SELF_SIGNED_A, SELF_SIGNED_B: certificates for localhost and 127.0.0.1, as often found on local network devices.
// - CA: "Certificate Exception Test CA", the only trusted root.
// - OTHER_NAME: issued by CA to other.test.
// - DEVICE_NAME: issued by CA to device.test, the host every request goes to.
//   NB: CA, OTHER_NAME and DEVICE_NAME are valid from 2019 instead, and the latter two are for TLS servers only. macOS
//       holds a server certificate issued after July 1, 2019 to rules that these would otherwise break, such as a
//       validity of at most 825 days, and reports that besides the errors that the tests expect.
// - EXPIRED_SELF_SIGNED: like SELF_SIGNED_A, but valid only during 2000.
// - NAME_TEST_CA: "Certificate Exception Name Test CA", trusted only by the name matching tests.
// - PARTIAL_WILDCARD: issued by NAME_TEST_CA to DNS:w*.device.test.
// - IP_AS_DNS_NAME: issued by NAME_TEST_CA to DNS:127.0.0.1, without an iPAddress name.
// - CLIENT_ONLY_SELF_SIGNED: a self-signed certificate for device.test, for TLS client authentication only.
pub(super) const SELF_SIGNED_A_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBZDCCAQqgAwIBAgIBATAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlsb2NhbGhv
c3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBQxEjAQBgNVBAMM
CWxvY2FsaG9zdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABO9Zmgz9JJ+yYsdb
68yZNCiZH7nTRbPx2x7JRn1XHiHjASAYVGUodkvAlIRshFm4oykktaRIsKj1tFVs
Y+IhwA+jSzBJMB0GA1UdDgQWBBT190sAlEy0XYzmE9mPvTY+pHrusDAaBgNVHREE
EzARgglsb2NhbGhvc3SHBH8AAAEwDAYDVR0TAQH/BAIwADAKBggqhkjOPQQDAgNI
ADBFAiAptd6uWBDjWlh8EqsB14lrQ1pz+Rf+5OaPDPgTMtxrBQIhALF84JTwcteB
a9KHLuihxdmnOEJHCOvmkyPTo5C0l+eG
-----END CERTIFICATE-----";
pub(super) const SELF_SIGNED_A_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgy9/s6BM6FpyYR9Lq
gbX/FNOKvPDW8NSdr0W2k9rHT2WhRANCAATvWZoM/SSfsmLHW+vMmTQomR+500Wz
8dseyUZ9Vx4h4wEgGFRlKHZLwJSEbIRZuKMpJLWkSLCo9bRVbGPiIcAP
-----END PRIVATE KEY-----";
pub(super) const SELF_SIGNED_B_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBZDCCAQqgAwIBAgIBATAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlsb2NhbGhv
c3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBQxEjAQBgNVBAMM
CWxvY2FsaG9zdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABO+lbIADnuw8EzYD
VxLZM5Ylb4/Bzub2K+mjBKpW2A5riYsVt8JlVVjLoDgR/A/wURFz875O4/bMllRT
Y/VLMy6jSzBJMB0GA1UdDgQWBBSN/v6hQeVmC9hdwpDiIv0gMCK/NzAaBgNVHREE
EzARgglsb2NhbGhvc3SHBH8AAAEwDAYDVR0TAQH/BAIwADAKBggqhkjOPQQDAgNI
ADBFAiBbHM0jkzqs8ayK9uudf0pDK+yBLqP+n1jjv1AwBY1wHwIhANevnjgnJYJ+
QYHtA90qRSZzF88B3WieMuZXzzszXEXM
-----END CERTIFICATE-----";
pub(super) const SELF_SIGNED_B_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgCrzyL/sUk5v7lfIU
jK3bfEkeHFQEZOai+87RG+MwneKhRANCAATvpWyAA57sPBM2A1cS2TOWJW+Pwc7m
9ivpowSqVtgOa4mLFbfCZVVYy6A4EfwP8FERc/O+TuP2zJZUU2P1SzMu
-----END PRIVATE KEY-----";
pub(super) const CA_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBgjCCASmgAwIBAgIBATAKBggqhkjOPQQDAjAoMSYwJAYDVQQDDB1DZXJ0aWZp
Y2F0ZSBFeGNlcHRpb24gVGVzdCBDQTAgFw0xOTAxMDEwMDAwMDBaGA8yMDUwMDEw
MTAwMDAwMFowKDEmMCQGA1UEAwwdQ2VydGlmaWNhdGUgRXhjZXB0aW9uIFRlc3Qg
Q0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARicKivnEopuLE0a3Ge1Q4A4QD9
8ZDhUALhSDpJCucjrMthOtIOw+n5bC0XYLdFk8Ig/Ai+rZoHltMKclY9RPZUo0Iw
QDAdBgNVHQ4EFgQUuQcDBeo9vDgiFOQlsyLjvyzspEQwDwYDVR0TAQH/BAUwAwEB
/zAOBgNVHQ8BAf8EBAMCAQYwCgYIKoZIzj0EAwIDRwAwRAIgXcUAhf5GnKqnPKOh
UE8g17iKXHmTW55ZylcGQCDvZssCIB4Tf/yg8m/H9nR9njrbcODxRA5qoO55tyEY
ZhLWbL4T
-----END CERTIFICATE-----";
const OTHER_NAME_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBiTCCAS+gAwIBAgIBAjAKBggqhkjOPQQDAjAoMSYwJAYDVQQDDB1DZXJ0aWZp
Y2F0ZSBFeGNlcHRpb24gVGVzdCBDQTAgFw0xOTAxMDEwMDAwMDBaGA8yMDUwMDEw
MTAwMDAwMFowFTETMBEGA1UEAwwKb3RoZXIudGVzdDBZMBMGByqGSM49AgEGCCqG
SM49AwEHA0IABC/Qm7lXBPBM7CoUDPMGZrBBZ8aVTGLWYU5Fj0uPUmLcvAMw9EP/
xbDSKfPXKxyxfNpOqD8c3ncjm5zODPSQy5ijWzBZMAwGA1UdEwEB/wQCMAAwFQYD
VR0RBA4wDIIKb3RoZXIudGVzdDATBgNVHSUEDDAKBggrBgEFBQcDATAdBgNVHQ4E
FgQUXXKnfe9HRQTVQffoQrOKywOD/4kwCgYIKoZIzj0EAwIDSAAwRQIhANHEao4B
D6TXfZel0jOiNus97ufSFoZ0witKkO3h7YoCAiBgFfre/8DxdZAeqnyUt0vfOihL
/+gNV78R+sWW+KI9AQ==
-----END CERTIFICATE-----";
const OTHER_NAME_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg2css9y7EQaE6QEH7
3RsB9wWwxr3ba1CZONqXFlwwF0qhRANCAAQv0Ju5VwTwTOwqFAzzBmawQWfGlUxi
1mFORY9Lj1Ji3LwDMPRD/8Ww0inz1yscsXzaTqg/HN53I5uczgz0kMuY
-----END PRIVATE KEY-----";
pub(super) const DEVICE_NAME_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBizCCATGgAwIBAgIBAjAKBggqhkjOPQQDAjAoMSYwJAYDVQQDDB1DZXJ0aWZp
Y2F0ZSBFeGNlcHRpb24gVGVzdCBDQTAgFw0xOTAxMDEwMDAwMDBaGA8yMDUwMDEw
MTAwMDAwMFowFjEUMBIGA1UEAwwLZGV2aWNlLnRlc3QwWTATBgcqhkjOPQIBBggq
hkjOPQMBBwNCAAQllHHVLlGzeW2qe2LDUxUTyqlnWad6yMNOMGUJ5d5Vjz/F801p
BHvrKtp63luYgyBHMcIswIymJ+er5Uj/For5o1wwWjAMBgNVHRMBAf8EAjAAMBYG
A1UdEQQPMA2CC2RldmljZS50ZXN0MBMGA1UdJQQMMAoGCCsGAQUFBwMBMB0GA1Ud
DgQWBBRyc9Z5czumFggHABc6P1ozj1mpCjAKBggqhkjOPQQDAgNIADBFAiEAoOL6
1QLyuzy5QiAY818tCc0t7qpOJo6UUToh0k/2sTMCIBtIyrk1DOw+M9QzsVQKTe75
s93K5XqGaoqCySaqDC6V
-----END CERTIFICATE-----";
pub(super) const DEVICE_NAME_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgsDK/7CUp/B0aeaWn
5tv8Z29tjRaXcZkXZ6NDdbXjzzqhRANCAAQllHHVLlGzeW2qe2LDUxUTyqlnWad6
yMNOMGUJ5d5Vjz/F801pBHvrKtp63luYgyBHMcIswIymJ+er5Uj/For5
-----END PRIVATE KEY-----";
const EXPIRED_SELF_SIGNED_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBYjCCAQigAwIBAgIBATAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlsb2NhbGhv
c3QwHhcNMDAwMTAxMDAwMDAwWhcNMDEwMTAxMDAwMDAwWjAUMRIwEAYDVQQDDAls
b2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQEBjjfZb5MsAjgRlGN
37BzpalJzdrzYVFJYjew4RGw3v2DxA1/RaA0cP+BvHYSQfZm8Rzb5d/NUeSxQc5W
2jrEo0swSTAdBgNVHQ4EFgQURRoQocTWe4dD4RGWWG4uZI1pygYwGgYDVR0RBBMw
EYIJbG9jYWxob3N0hwR/AAABMAwGA1UdEwEB/wQCMAAwCgYIKoZIzj0EAwIDSAAw
RQIgfUL3H3kiTmVkqFDhe4SZlldhC5u28Mfy/IHfWeGHKisCIQCGYZJHsFLw86SZ
AIz29iYsviCmrVeGHGU8dKf3qTBWlA==
-----END CERTIFICATE-----";
const EXPIRED_SELF_SIGNED_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgARDe2t0Cw7bhGF2R
WVNoBL6T0f7VohXoKklul39phsmhRANCAAQEBjjfZb5MsAjgRlGN37BzpalJzdrz
YVFJYjew4RGw3v2DxA1/RaA0cP+BvHYSQfZm8Rzb5d/NUeSxQc5W2jrE
-----END PRIVATE KEY-----";
pub(super) const NAME_TEST_CA_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBjTCCATOgAwIBAgIBATAKBggqhkjOPQQDAjAtMSswKQYDVQQDDCJDZXJ0aWZp
Y2F0ZSBFeGNlcHRpb24gTmFtZSBUZXN0IENBMCAXDTIwMDEwMTAwMDAwMFoYDzIw
NTAwMTAxMDAwMDAwWjAtMSswKQYDVQQDDCJDZXJ0aWZpY2F0ZSBFeGNlcHRpb24g
TmFtZSBUZXN0IENBMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE33kn8GusidyX
ZJQjryeTakIu3bR5t3l+pZjJLtoMXLCPnGowLz0QRlgYC72Y3ITXS5ET0JpNtRDr
PYe3mFAijqNCMEAwHQYDVR0OBBYEFGostUXUlgdCV5BohUWYhB3C3JLtMA8GA1Ud
EwEB/wQFMAMBAf8wDgYDVR0PAQH/BAQDAgIEMAoGCCqGSM49BAMCA0gAMEUCIQC/
RS3IsvtuvcYNkbKD8qNsZ4SKlAQPuVUL0yVBYPQnWQIgPGdAMao7UEMM5uDmukHC
MHGGMAGWj9WXAbtuLClBAH4=
-----END CERTIFICATE-----";
pub(super) const PARTIAL_WILDCARD_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBYjCCAQigAwIBAgIBBDAKBggqhkjOPQQDAjAtMSswKQYDVQQDDCJDZXJ0aWZp
Y2F0ZSBFeGNlcHRpb24gTmFtZSBUZXN0IENBMCAXDTIwMDEwMTAwMDAwMFoYDzIw
NTAwMTAxMDAwMDAwWjAZMRcwFQYDVQQDDA53Ki5kZXZpY2UudGVzdDBZMBMGByqG
SM49AgEGCCqGSM49AwEHA0IABKTU3Whq098R6YYEL9kzzxSEB/MrhZSqAiH4TAwD
RtJ9pRsvspz1TwrbjcVdovwLC60aTrVpx0vh05ZQnb+6tV+jKzApMBkGA1UdEQQS
MBCCDncqLmRldmljZS50ZXN0MAwGA1UdEwEB/wQCMAAwCgYIKoZIzj0EAwIDSAAw
RQIgCH+/ygRkA2V5+sHuSamsw+u1Ljy2rAV18tvMfDFwwAcCIQDQAwAggxuK4x33
sOi+3h6xHRmZCztULswCNeYo5yJ6Ng==
-----END CERTIFICATE-----";
pub(super) const PARTIAL_WILDCARD_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgtMywkaXIKfR0rgbc
l6guYImTnzidJxLlr9lEoraItwyhRANCAASk1N1oatPfEemGBC/ZM88UhAfzK4WU
qgIh+EwMA0bSfaUbL7Kc9U8K243FXaL8CwutGk61acdL4dOWUJ2/urVf
-----END PRIVATE KEY-----";
const IP_AS_DNS_NAME_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBWDCB/qADAgECAgEDMAoGCCqGSM49BAMCMC0xKzApBgNVBAMMIkNlcnRpZmlj
YXRlIEV4Y2VwdGlvbiBOYW1lIFRlc3QgQ0EwIBcNMjAwMTAxMDAwMDAwWhgPMjA1
MDAxMDEwMDAwMDBaMBQxEjAQBgNVBAMMCTEyNy4wLjAuMTBZMBMGByqGSM49AgEG
CCqGSM49AwEHA0IABPlHM3ZKAim06qymiS63nC820LbiLon5VpAaKlbMMBVgubxd
Q423Z64t9m/w3qkcs6mGLCrTR4Elbp6W8WW8ky6jJjAkMBQGA1UdEQQNMAuCCTEy
Ny4wLjAuMTAMBgNVHRMBAf8EAjAAMAoGCCqGSM49BAMCA0kAMEYCIQCCjhjoa/Ju
Z15vfWF0RBYsj59P39qpLqZDe3B2DSngpAIhAM/wbF910sHBT5ojT7te6jZcla6H
mooAyalhHgxvFzib
-----END CERTIFICATE-----";
const IP_AS_DNS_NAME_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgCGpiM3wQasG6TgSv
/oGrd8upHgYNoa73DD9nlq7mRvKhRANCAAT5RzN2SgIptOqspokut5wvNtC24i6J
+VaQGipWzDAVYLm8XUONt2euLfZv8N6pHLOphiwq00eBJW6elvFlvJMu
-----END PRIVATE KEY-----";
const CLIENT_ONLY_SELF_SIGNED_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBjDCCATKgAwIBAgIUfV5fQKawzd8vdRgYI4nPiq06/4EwCgYIKoZIzj0EAwIw
FjEUMBIGA1UEAwwLZGV2aWNlLnRlc3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAx
MDEwMDAwMDBaMBYxFDASBgNVBAMMC2RldmljZS50ZXN0MFkwEwYHKoZIzj0CAQYI
KoZIzj0DAQcDQgAEck4VQiuKUqRILimUbg599qifBKWWHK5yX9mt4Cs4y0jsFgJ2
7ih4yMNwnGl0wueRE2QNk+udKsK22A1bnekW+qNcMFowHQYDVR0OBBYEFC6Nujn6
MfFyCIWDaGSnMq3R1+ISMBYGA1UdEQQPMA2CC2RldmljZS50ZXN0MBMGA1UdJQQM
MAoGCCsGAQUFBwMCMAwGA1UdEwEB/wQCMAAwCgYIKoZIzj0EAwIDSAAwRQIgN6Au
2xiIUTZYuWzYrtGBqiKoeADpaxxLMrMI7gc6awoCIQCRretMxlYEbkLxEQH0l+da
IfB10ZH+yb6IVe6GgZevBA==
-----END CERTIFICATE-----";
const CLIENT_ONLY_SELF_SIGNED_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgK8MjHiJ3gKqXZoqk
PlmYVN+50AdEbRuiLj47Lf+kqT+hRANCAARyThVCK4pSpEguKZRuDn32qJ8EpZYc
rnJf2a3gKzjLSOwWAnbuKHjIw3CcaXTC55ETZA2T650qwrbYDVud6Rb6
-----END PRIVATE KEY-----";

pub(super) const HOST: &str = "device.test";

pub(super) const SELF_SIGNED_AND_NAME_MISMATCH: Requests_CertificateError =
    Requests_CertificateError::SELF_SIGNED.union(Requests_CertificateError::NAME_MISMATCH);

/// Serves HTTPS and WebSocket handshakes with the same certificate on a loopback port.
pub(super) fn start_server(certificate: &str, key: &str) -> TlsServer {
    TlsServer::start(certificate, key, ApplicationProtocol::Unnegotiated, |stream| {
        let Some(request) = stream.read_request_head() else {
            return;
        };

        let websocket_key = request.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("Sec-WebSocket-Key").then(|| value.trim())
        });
        let response = match websocket_key {
            Some(key) => format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {}\r\n\
                 \r\n",
                websocket_accept_for_key(key)
            ),
            None => "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
        };
        stream.write_all(response.as_bytes());
    })
}

/// What the service is started with to trust the certificates that a fixture root issued, and no others. Names under
/// the "test" top-level domain, which every request goes to, are this machine.
fn options_trusting(trusted_ca: Option<&str>, directory: &TemporaryDirectory) -> Options {
    let certificate_path = trusted_ca.map(|trusted_ca| {
        let path = directory.path().join("fixture-root.pem");
        std::fs::write(&path, trusted_ca).expect("the fixture root is written");
        CString::new(path.as_os_str().as_bytes()).expect("a path holds no NUL")
    });
    Options {
        certificate_path,
        is_test_mode: true,
        ..default_options()
    }
}

/// Runs the service with a fixture root as the only root that it trusts, and then `test`.
pub(super) fn run_test_trusting<Test: Future<Output = ()>>(trusted_ca: &str, test: impl FnOnce(TestService) -> Test) {
    let directory = TemporaryDirectory::new("certificate-exceptions");
    run_test(options_trusting(Some(trusted_ca), &directory), test);
}

struct FetchResult {
    network_error: Option<Requests_NetworkError>,
    rejected_certificate: Option<request_server_control_client::messages::RejectedCertificate>,
}

impl FetchResult {
    fn is_ok(&self) -> bool {
        self.network_error.is_none()
    }

    /// Whether the request failed because the service refused the certificate of the server.
    fn failed_verification(&self) -> bool {
        matches!(
            self.network_error,
            Some(
                Requests_NetworkError::SSLVerificationFailed
                    | Requests_NetworkError::SSLSelfSignedCertificate
                    | Requests_NetworkError::SSLCertificateUnknownIssuer
                    | Requests_NetworkError::SSLCertificateExpired
                    | Requests_NetworkError::SSLCertificateNotYetValid
                    | Requests_NetworkError::SSLCertificateNameMismatch
                    | Requests_NetworkError::SSLCertificateInvalid
            )
        )
    }

    fn rejected(&self) -> &request_server_control_client::messages::RejectedCertificate {
        self.rejected_certificate
            .as_ref()
            .expect("the service tells the UI process of the certificate that it refused")
    }
}

/// Fetches from the server under a name, with a client that has connected to nothing before.
async fn fetch_from(service: &mut TestService, server: &TlsServer, hostname: &str) -> FetchResult {
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(request_server::messages::StartRequest {
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        ..start_request(1, &format!("https://{hostname}:{}/", server.port()))
    });
    let finished = client.wait_for_request_finished(1).await;

    // NB: The service tells the UI process of a certificate that it refused before it tells the client that the
    //     request failed, so that is among what the UI process hears before the answer to what it asks now.
    let mut rejected_certificate = None;
    service
        .observe_until_messages_are_handled(|(message, _)| {
            if let request_server_control_client::Message::RejectedCertificate(rejected) = message {
                assert_eq!(rejected.host.0, hostname.as_bytes());
                assert_eq!(rejected.port, server.port());
                rejected_certificate = Some(rejected);
            }
        })
        .await;

    FetchResult {
        network_error: finished.network_error,
        rejected_certificate,
    }
}

async fn fetch(service: &mut TestService, server: &TlsServer) -> FetchResult {
    fetch_from(service, server, HOST).await
}

async fn add_certificate_exception(
    service: &mut TestService,
    hostname: &str,
    server: &TlsServer,
    fingerprint: &str,
    errors: Requests_CertificateError,
    error_details: &str,
) {
    service
        .trust_certificate(hostname, server.port(), fingerprint, errors, error_details)
        .await;
}

/// Trusts the certificate that the service refused, for the server and the errors that it was refused for.
async fn trust(
    service: &mut TestService,
    server: &TlsServer,
    rejected: &request_server_control_client::messages::RejectedCertificate,
) {
    add_certificate_exception(
        service,
        HOST,
        server,
        &String::from_utf8_lossy(&rejected.fingerprint.0),
        rejected.errors,
        &String::from_utf8_lossy(&rejected.details.0),
    )
    .await;
}

/// Returns whether a WebSocket to the server under a name completes its opening handshake.
async fn connect_websocket_to(service: &mut TestService, server: &TlsServer, hostname: &str) -> bool {
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(request_server::messages::WebsocketConnect {
        websocket_id: 1,
        url: wire_url(&format!("wss://{hostname}:{}/", server.port())),
        network_isolation_key: None,
        origin: ByteString(format!("https://{hostname}").into_bytes()),
        protocols: Vec::new(),
        extensions: Vec::new(),
        additional_request_headers: Vec::new(),
        originating_page_id: 0,
        same_site_context: HTTP_Cookie_SameSiteContext {
            status: HTTP_Cookie_SameSiteStatus::CrossSite,
            is_top_level_navigation: false,
            is_safe_method: false,
        },
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        web_request_type: ByteString(Vec::new()),
        web_request_document_url: None,
        web_request_document_namespace_id: None,
        web_request_document_local_id: None,
    });
    client
        .wait_for(|message| match message {
            request_client::Message::WebsocketConnected(connected) if connected.websocket_id == 1 => Some(true),
            request_client::Message::WebsocketErrored(errored) if errored.websocket_id == 1 => Some(false),
            _ => None,
        })
        .await
}

pub(super) async fn connect_websocket(service: &mut TestService, server: &TlsServer) -> bool {
    connect_websocket_to(service, server, HOST).await
}

pub(super) fn fingerprint_of(pem: &str) -> String {
    read_certificate(pem).as_ref().fingerprint()
}

#[test]
fn self_signed_certificate_for_another_name_can_be_trusted() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);

        let rejected = fetch(&mut service, &server).await;
        assert!(rejected.failed_verification());
        assert_eq!(rejected.rejected().errors, SELF_SIGNED_AND_NAME_MISMATCH);

        trust(&mut service, &server, rejected.rejected()).await;
        let trusted = fetch(&mut service, &server).await;
        assert!(trusted.is_ok());
        assert!(trusted.rejected_certificate.is_none());

        let same_certificate_elsewhere = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);
        assert!(
            fetch(&mut service, &same_certificate_elsewhere)
                .await
                .failed_verification()
        );
    });
}

#[test]
fn exception_does_not_cover_another_self_signed_certificate() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(SELF_SIGNED_B_CERTIFICATE, SELF_SIGNED_B_KEY);
        add_certificate_exception(
            &mut service,
            HOST,
            &server,
            "00",
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;

        // Still offered to the user, who may want to trust the new certificate instead.
        let result = fetch(&mut service, &server).await;
        assert!(result.failed_verification());
        assert!(result.rejected_certificate.is_some());
    });
}

#[test]
fn exception_does_not_lift_the_name_check_for_other_certificates() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(OTHER_NAME_CERTIFICATE, OTHER_NAME_KEY);
        add_certificate_exception(
            &mut service,
            HOST,
            &server,
            "00",
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;

        let result = fetch(&mut service, &server).await;
        assert_eq!(
            result.network_error,
            Some(Requests_NetworkError::SSLCertificateNameMismatch)
        );
        assert_eq!(result.rejected().errors, Requests_CertificateError::NAME_MISMATCH);
    });
}

// OpenSSL reports a self-signed certificate before it checks validity periods.
#[test]
fn exception_for_a_self_signed_certificate_does_not_accept_it_once_expired() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(EXPIRED_SELF_SIGNED_CERTIFICATE, EXPIRED_SELF_SIGNED_KEY);
        add_certificate_exception(
            &mut service,
            HOST,
            &server,
            &fingerprint_of(EXPIRED_SELF_SIGNED_CERTIFICATE),
            SELF_SIGNED_AND_NAME_MISMATCH,
            "",
        )
        .await;

        let result = fetch(&mut service, &server).await;
        assert!(result.failed_verification());
        assert_eq!(
            result.rejected().errors,
            SELF_SIGNED_AND_NAME_MISMATCH.union(Requests_CertificateError::EXPIRED)
        );

        // The user may trust it again, now that they know it has expired.
        trust(&mut service, &server, result.rejected()).await;
        assert!(fetch(&mut service, &server).await.is_ok());
    });
}

#[test]
fn certificate_for_another_name_can_be_trusted() {
    let server = start_server(OTHER_NAME_CERTIFICATE, OTHER_NAME_KEY);

    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        // NB: curl checks the name here, as no exception exists for the host yet.
        let rejected = fetch(&mut service, &server).await;
        assert!(rejected.failed_verification());
        assert_eq!(rejected.rejected().errors, Requests_CertificateError::NAME_MISMATCH);
        assert_eq!(
            rejected.rejected().fingerprint.0,
            fingerprint_of(OTHER_NAME_CERTIFICATE).as_bytes()
        );

        trust(&mut service, &server, rejected.rejected()).await;
        assert!(fetch(&mut service, &server).await.is_ok());
    });

    // A service that doesn't trust the fixture's root refuses the certificate for an error the user hasn't reviewed.
    // NB: An exception lasts for as long as the process does, so this service has the one that the other was given.
    let directory = TemporaryDirectory::new("certificate-exceptions");
    run_test(options_trusting(None, &directory), async |mut service| {
        assert!(!connect_websocket(&mut service, &server).await);
    });
}

#[test]
fn certificate_from_an_unknown_issuer_can_be_trusted() {
    run_test_trusting(NAME_TEST_CA_CERTIFICATE, async |mut service| {
        let server = start_server(DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY);

        let rejected = fetch(&mut service, &server).await;
        assert!(rejected.failed_verification());
        assert_eq!(rejected.rejected().errors, Requests_CertificateError::UNKNOWN_ISSUER);

        trust(&mut service, &server, rejected.rejected()).await;
        assert!(fetch(&mut service, &server).await.is_ok());
    });
}

#[test]
fn exception_does_not_cover_errors_the_user_did_not_review() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);
        add_certificate_exception(
            &mut service,
            HOST,
            &server,
            &fingerprint_of(SELF_SIGNED_A_CERTIFICATE),
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;

        // The certificate is for localhost, which the exception doesn't say.
        let result = fetch(&mut service, &server).await;
        assert!(result.failed_verification());
        assert_eq!(result.rejected().errors, SELF_SIGNED_AND_NAME_MISMATCH);
    });
}

// OpenSSL stops at an untrusted certificate before it checks its purpose.
#[test]
fn exception_does_not_cover_an_unreviewed_purpose() {
    const SELF_SIGNED_AND_OTHER: Requests_CertificateError =
        Requests_CertificateError::SELF_SIGNED.union(Requests_CertificateError::OTHER);

    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(CLIENT_ONLY_SELF_SIGNED_CERTIFICATE, CLIENT_ONLY_SELF_SIGNED_KEY);
        let fingerprint = fingerprint_of(CLIENT_ONLY_SELF_SIGNED_CERTIFICATE);
        add_certificate_exception(
            &mut service,
            HOST,
            &server,
            &fingerprint,
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;

        let result = fetch(&mut service, &server).await;
        assert!(result.failed_verification());
        assert_eq!(result.rejected().errors, SELF_SIGNED_AND_OTHER);
        assert_eq!(result.rejected().details.0, b"unsuitable certificate purpose");

        // Trusting one Other error must not cover a different one.
        add_certificate_exception(
            &mut service,
            HOST,
            &server,
            &fingerprint,
            SELF_SIGNED_AND_OTHER,
            "certificate signature failure",
        )
        .await;
        assert!(fetch(&mut service, &server).await.failed_verification());

        trust(&mut service, &server, result.rejected()).await;
        assert!(fetch(&mut service, &server).await.is_ok());
    });
}

// curl matches a fully qualified name without its trailing dot.
#[test]
fn exception_keeps_a_trailing_dot_name_working() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY);
        add_certificate_exception(
            &mut service,
            "device.test.",
            &server,
            "00",
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;

        assert!(fetch_from(&mut service, &server, "device.test.").await.is_ok());
    });
}

// Match curl's rejection of partial wildcards.
#[test]
fn exception_does_not_allow_partial_wildcards_for_other_certificates() {
    run_test_trusting(NAME_TEST_CA_CERTIFICATE, async |mut service| {
        let server = start_server(PARTIAL_WILDCARD_CERTIFICATE, PARTIAL_WILDCARD_KEY);
        add_certificate_exception(
            &mut service,
            "www.device.test",
            &server,
            "00",
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;

        let result = fetch_from(&mut service, &server, "www.device.test").await;
        assert_eq!(
            result.network_error,
            Some(Requests_NetworkError::SSLCertificateNameMismatch)
        );
    });
}

// curl matches an IP address only against iPAddress names.
#[test]
fn exception_does_not_match_an_ip_address_against_dns_names() {
    run_test_trusting(NAME_TEST_CA_CERTIFICATE, async |mut service| {
        let server = start_server(IP_AS_DNS_NAME_CERTIFICATE, IP_AS_DNS_NAME_KEY);
        add_certificate_exception(
            &mut service,
            "127.0.0.1",
            &server,
            "00",
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;

        let result = fetch_from(&mut service, &server, "127.0.0.1").await;
        assert_eq!(
            result.network_error,
            Some(Requests_NetworkError::SSLCertificateNameMismatch)
        );
    });
}

#[test]
fn exception_keeps_certificates_for_the_right_name_working() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY);
        assert!(fetch(&mut service, &server).await.is_ok());

        add_certificate_exception(
            &mut service,
            HOST,
            &server,
            "00",
            Requests_CertificateError::SELF_SIGNED,
            "",
        )
        .await;
        assert!(fetch(&mut service, &server).await.is_ok());
    });
}

// NB: The service tells nobody how a preconnect went, and libcurl completes the TLS handshake before it verifies the
//     certificate, so neither end of a preconnect can tell whether the certificate was accepted. Only WebSockets are
//     checked here.
#[test]
fn certificate_exception_allows_secure_websockets() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);
        let rejected = fetch(&mut service, &server).await;
        assert!(rejected.failed_verification());
        assert!(!connect_websocket(&mut service, &server).await);

        trust(&mut service, &server, rejected.rejected()).await;
        assert!(connect_websocket(&mut service, &server).await);
        assert!(!connect_websocket_to(&mut service, &server, "other.test").await);

        let another_port = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);
        assert!(!connect_websocket(&mut service, &another_port).await);
    });
}

#[test]
fn certificate_exception_does_not_allow_other_websocket_certificates() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let trusted = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);
        let rejected = fetch(&mut service, &trusted).await;

        let another_certificate = start_server(SELF_SIGNED_B_CERTIFICATE, SELF_SIGNED_B_KEY);
        trust(&mut service, &another_certificate, rejected.rejected()).await;
        assert!(!connect_websocket(&mut service, &another_certificate).await);
    });
}

#[test]
fn offers_the_cipher_suites_that_browsers_offer() {
    // The host's OpenSSL configuration can disable some of these.
    let enabled = enabled_cipher_suites();
    let expected: Vec<&str> = [
        "TLS_AES_128_GCM_SHA256",
        "TLS_AES_256_GCM_SHA384",
        "TLS_CHACHA20_POLY1305_SHA256",
        "ECDHE-ECDSA-AES128-GCM-SHA256",
        "ECDHE-RSA-AES128-GCM-SHA256",
        "ECDHE-ECDSA-AES256-GCM-SHA384",
        "ECDHE-RSA-AES256-GCM-SHA384",
        "ECDHE-ECDSA-CHACHA20-POLY1305",
        "ECDHE-RSA-CHACHA20-POLY1305",
        "ECDHE-RSA-AES128-SHA",
        "ECDHE-RSA-AES256-SHA",
        "AES128-GCM-SHA256",
        "AES256-GCM-SHA384",
        "AES128-SHA",
        "AES256-SHA",
    ]
    .into_iter()
    .filter(|name| enabled.iter().any(|enabled_name| enabled_name == name))
    .collect();

    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = start_server(DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY);
        assert!(fetch(&mut service, &server).await.is_ok());
        assert_eq!(server.offered_cipher_suites(), expected);
    });
}

#[test]
fn connects_to_a_server_without_secure_renegotiation() {
    const FATAL: u8 = 2;
    const UNEXPECTED_MESSAGE: u8 = 10;

    let listener = listen_on_unused_port();
    let port = listener.local_addr().expect("the address of the listener").port();
    let server = std::thread::spawn(move || {
        let (mut connection, _) = listener.accept().expect("the service connects");
        connection
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("the connection takes a timeout");

        let mut record_header = [0; 5];
        connection
            .read_exact(&mut record_header)
            .expect("the client sends a record");
        let mut client_hello = vec![0; usize::from(u16::from_be_bytes([record_header[3], record_header[4]]))];
        connection
            .read_exact(&mut client_hello)
            .expect("the client sends a ClientHello");

        // A ServerHello without the renegotiation_info extension, and a ServerHelloDone that comes too early.
        let mut messages = vec![0x02, 0, 0, 38, 0x03, 0x03];
        messages.extend([0x5a; 32]);
        messages.extend([0, 0xc0, 0x2f, 0]);
        messages.extend([0x0e, 0, 0, 0]);
        let mut record = vec![0x16, 0x03, 0x03, 0, messages.len() as u8];
        record.extend(messages);
        connection.write_all(&record).expect("the client is connected");

        let mut alert = [0; 7];
        connection.read_exact(&mut alert).expect("the client sends an alert");
        alert
    });

    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(1, &format!("https://{HOST}:{port}/"))
        });
        client.wait_for_request_finished(1).await;
    });

    // Wake up accept() if the service never connected.
    let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
    let alert = server.join().expect("the server finishes");
    assert_eq!(alert, [0x15, 0x03, 0x03, 0, 2, FATAL, UNEXPECTED_MESSAGE]);
}

#[test]
fn allows_only_secure_renegotiation_after_the_handshake() {
    let server = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);
    let with_secure_renegotiation = client_options_after_handshake(Some(&server));
    let without_secure_renegotiation = client_options_after_handshake(None);

    let restrictions = SSL_OP_LEGACY_SERVER_CONNECT | SSL_OP_NO_RENEGOTIATION;
    assert_eq!(with_secure_renegotiation & restrictions, 0);
    assert_eq!(without_secure_renegotiation & restrictions, SSL_OP_NO_RENEGOTIATION);
}
