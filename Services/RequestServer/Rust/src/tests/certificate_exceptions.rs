/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

use libhttp_rust::cache::CacheMode;
use libhttp_rust::time::UnixDateTime as HttpTime;
use libipc_rust::wire::ByteString;

use super::harness::{
    TemporaryDirectory, TestService, default_options, run_test, start_request, websocket_accept_for_key, wire_url,
};
use super::tls_server::{ApplicationProtocol, TlsServer, enabled_cipher_suites, read_certificate};
use crate::certificate_exceptions::certificate_fingerprint;
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    RequestServer_SiteBinding, Requests_CertificateError, Requests_NetworkError, UnixDateTime, request_client,
    request_server, request_server_control, request_server_control_client,
};
use crate::openssl_sys::X509_free;
use crate::server::Options;

// Generated certificate fixtures (EC/prime256v1, fixed validity 2020-2050):
// - SELF_SIGNED_A, SELF_SIGNED_B: certificates for localhost and 127.0.0.1, as often found on local network devices.
// - CA: "Certificate Exception Test CA", the only trusted root.
// - OTHER_NAME: issued by CA to other.test.
// - DEVICE_NAME: issued by CA to device.test, the host every request goes to.
// - EXPIRED_SELF_SIGNED: like SELF_SIGNED_A, but valid only during 2000.
// - NAME_TEST_CA: "Certificate Exception Name Test CA", trusted only by the name matching tests.
// - PARTIAL_WILDCARD: issued by NAME_TEST_CA to DNS:w*.device.test.
// - IP_AS_DNS_NAME: issued by NAME_TEST_CA to DNS:127.0.0.1, without an iPAddress name.
// - CLIENT_ONLY_SELF_SIGNED: a self-signed certificate for device.test, for TLS client authentication only.
const SELF_SIGNED_A_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBZDCCAQqgAwIBAgIBATAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlsb2NhbGhv
c3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBQxEjAQBgNVBAMM
CWxvY2FsaG9zdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABO9Zmgz9JJ+yYsdb
68yZNCiZH7nTRbPx2x7JRn1XHiHjASAYVGUodkvAlIRshFm4oykktaRIsKj1tFVs
Y+IhwA+jSzBJMB0GA1UdDgQWBBT190sAlEy0XYzmE9mPvTY+pHrusDAaBgNVHREE
EzARgglsb2NhbGhvc3SHBH8AAAEwDAYDVR0TAQH/BAIwADAKBggqhkjOPQQDAgNI
ADBFAiAptd6uWBDjWlh8EqsB14lrQ1pz+Rf+5OaPDPgTMtxrBQIhALF84JTwcteB
a9KHLuihxdmnOEJHCOvmkyPTo5C0l+eG
-----END CERTIFICATE-----";
const SELF_SIGNED_A_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgy9/s6BM6FpyYR9Lq
gbX/FNOKvPDW8NSdr0W2k9rHT2WhRANCAATvWZoM/SSfsmLHW+vMmTQomR+500Wz
8dseyUZ9Vx4h4wEgGFRlKHZLwJSEbIRZuKMpJLWkSLCo9bRVbGPiIcAP
-----END PRIVATE KEY-----";
const SELF_SIGNED_B_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBZDCCAQqgAwIBAgIBATAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlsb2NhbGhv
c3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBQxEjAQBgNVBAMM
CWxvY2FsaG9zdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABO+lbIADnuw8EzYD
VxLZM5Ylb4/Bzub2K+mjBKpW2A5riYsVt8JlVVjLoDgR/A/wURFz875O4/bMllRT
Y/VLMy6jSzBJMB0GA1UdDgQWBBSN/v6hQeVmC9hdwpDiIv0gMCK/NzAaBgNVHREE
EzARgglsb2NhbGhvc3SHBH8AAAEwDAYDVR0TAQH/BAIwADAKBggqhkjOPQQDAgNI
ADBFAiBbHM0jkzqs8ayK9uudf0pDK+yBLqP+n1jjv1AwBY1wHwIhANevnjgnJYJ+
QYHtA90qRSZzF88B3WieMuZXzzszXEXM
-----END CERTIFICATE-----";
const SELF_SIGNED_B_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgCrzyL/sUk5v7lfIU
jK3bfEkeHFQEZOai+87RG+MwneKhRANCAATvpWyAA57sPBM2A1cS2TOWJW+Pwc7m
9ivpowSqVtgOa4mLFbfCZVVYy6A4EfwP8FERc/O+TuP2zJZUU2P1SzMu
-----END PRIVATE KEY-----";
pub(super) const CA_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBdDCCARmgAwIBAgIBATAKBggqhkjOPQQDAjAoMSYwJAYDVQQDDB1DZXJ0aWZp
Y2F0ZSBFeGNlcHRpb24gVGVzdCBDQTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEw
MTAwMDAwMFowKDEmMCQGA1UEAwwdQ2VydGlmaWNhdGUgRXhjZXB0aW9uIFRlc3Qg
Q0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATEEi1yk5a7Sxn3oAC7KR8FPPAJ
qfOQXFxopx97KL3+llTlqWixgpxYcNm+WHryfAgTGo52y0OGKtAMqQp8xiLdozIw
MDAdBgNVHQ4EFgQU2xKqM4jS50/iBg0ClmBTVoKav7owDwYDVR0TAQH/BAUwAwEB
/zAKBggqhkjOPQQDAgNJADBGAiEAoYypwtjKWGMJWq3owgdvmMkRFUfxyFkq6Rb6
Ki145MkCIQDl+r81A2QTv68DQXITfh0KweDR/su9BcHjfPcoN6Kp7w==
-----END CERTIFICATE-----";
const OTHER_NAME_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBVTCB+6ADAgECAgECMAoGCCqGSM49BAMCMCgxJjAkBgNVBAMMHUNlcnRpZmlj
YXRlIEV4Y2VwdGlvbiBUZXN0IENBMCAXDTIwMDEwMTAwMDAwMFoYDzIwNTAwMTAx
MDAwMDAwWjAVMRMwEQYDVQQDDApvdGhlci50ZXN0MFkwEwYHKoZIzj0CAQYIKoZI
zj0DAQcDQgAE7Ie4T89950YWnYRiu/5tyIwPXEMkbX9Sh4tJds9U9FV/t3vf+ctw
LgP+ZlAOV2vrQHUmQxNMXt/vQiy1VxRAeKMnMCUwFQYDVR0RBA4wDIIKb3RoZXIu
dGVzdDAMBgNVHRMBAf8EAjAAMAoGCCqGSM49BAMCA0kAMEYCIQDhFTG2aruG4zor
PfaP1XzYuxuccAbe4FrDV2sC88gxzwIhAKKL4hQvPvGqzjS+ywwLRDyGaYikQxRU
NgSESoKH0saU
-----END CERTIFICATE-----";
const OTHER_NAME_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQglCB7+ZM1i/yF6sEH
mNmxWC7HIAKz6//mUkuLtAYJhLyhRANCAATsh7hPz33nRhadhGK7/m3IjA9cQyRt
f1KHi0l2z1T0VX+3e9/5y3AuA/5mUA5Xa+tAdSZDE0xe3+9CLLVXFEB4
-----END PRIVATE KEY-----";
pub(super) const DEVICE_NAME_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBVjCB/aADAgECAgECMAoGCCqGSM49BAMCMCgxJjAkBgNVBAMMHUNlcnRpZmlj
YXRlIEV4Y2VwdGlvbiBUZXN0IENBMCAXDTIwMDEwMTAwMDAwMFoYDzIwNTAwMTAx
MDAwMDAwWjAWMRQwEgYDVQQDDAtkZXZpY2UudGVzdDBZMBMGByqGSM49AgEGCCqG
SM49AwEHA0IABBp8Gr7JlmkYUyIg8blVKdDebqE2af/OjjAUFjFv1Y8Mswi8gDW3
6JRWhCV4wxPWhJ000b7WVfv9GkRTOKhp52OjKDAmMBYGA1UdEQQPMA2CC2Rldmlj
ZS50ZXN0MAwGA1UdEwEB/wQCMAAwCgYIKoZIzj0EAwIDSAAwRQIhAJLsK1rTUs3o
zg5qBMBnPx2PR9W88Vvb1VIiJR3L7FHaAiBER0MVsgsJagepf7V27sQpU8gZPGKy
SsZNJ2jsOiQ40g==
-----END CERTIFICATE-----";
pub(super) const DEVICE_NAME_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgTS9Xd7fs6qsAyqCu
7g6UKt+UqB8/PmOuaFLEzDmDM/ihRANCAAQafBq+yZZpGFMiIPG5VSnQ3m6hNmn/
zo4wFBYxb9WPDLMIvIA1t+iUVoQleMMT1oSdNNG+1lX7/RpEUzioaedj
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
const NAME_TEST_CA_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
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
const PARTIAL_WILDCARD_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----
MIIBYjCCAQigAwIBAgIBBDAKBggqhkjOPQQDAjAtMSswKQYDVQQDDCJDZXJ0aWZp
Y2F0ZSBFeGNlcHRpb24gTmFtZSBUZXN0IENBMCAXDTIwMDEwMTAwMDAwMFoYDzIw
NTAwMTAxMDAwMDAwWjAZMRcwFQYDVQQDDA53Ki5kZXZpY2UudGVzdDBZMBMGByqG
SM49AgEGCCqGSM49AwEHA0IABKTU3Whq098R6YYEL9kzzxSEB/MrhZSqAiH4TAwD
RtJ9pRsvspz1TwrbjcVdovwLC60aTrVpx0vh05ZQnb+6tV+jKzApMBkGA1UdEQQS
MBCCDncqLmRldmljZS50ZXN0MAwGA1UdEwEB/wQCMAAwCgYIKoZIzj0EAwIDSAAw
RQIgCH+/ygRkA2V5+sHuSamsw+u1Ljy2rAV18tvMfDFwwAcCIQDQAwAggxuK4x33
sOi+3h6xHRmZCztULswCNeYo5yJ6Ng==
-----END CERTIFICATE-----";
const PARTIAL_WILDCARD_KEY: &str = "-----BEGIN PRIVATE KEY-----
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

const HOST: &str = "device.test";

const SELF_SIGNED_AND_NAME_MISMATCH: Requests_CertificateError =
    Requests_CertificateError::SELF_SIGNED.union(Requests_CertificateError::NAME_MISMATCH);

/// Serves HTTPS and WebSocket handshakes with the same certificate on a loopback port.
fn start_server(certificate: &str, key: &str) -> TlsServer {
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
    const CACHE_SIZE_ESTIMATION_ID: u64 = 1;
    service.post(request_server_control::messages::EstimateCacheSizeAccessedSince {
        cache_size_estimation_id: CACHE_SIZE_ESTIMATION_ID,
        since: UnixDateTime(HttpTime::from_parts(0, 0)),
    });
    let mut rejected_certificate = None;
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::RejectedCertificate(rejected) => {
                assert_eq!(rejected.host.0, hostname.as_bytes());
                assert_eq!(rejected.port, server.port());
                rejected_certificate = Some(rejected);
                None
            }
            request_server_control_client::Message::EstimatedCacheSize(estimated)
                if estimated.cache_size_estimation_id == CACHE_SIZE_ESTIMATION_ID =>
            {
                Some(())
            }
            _ => None,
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
    });
    client
        .wait_for(|message| match message {
            request_client::Message::WebsocketConnected(connected) if connected.websocket_id == 1 => Some(true),
            request_client::Message::WebsocketErrored(errored) if errored.websocket_id == 1 => Some(false),
            _ => None,
        })
        .await
}

async fn connect_websocket(service: &mut TestService, server: &TlsServer) -> bool {
    connect_websocket_to(service, server, HOST).await
}

fn fingerprint_of(pem: &str) -> String {
    let certificate = read_certificate(pem);
    // SAFETY: The certificate is alive until it is freed here.
    unsafe {
        let fingerprint = certificate_fingerprint(certificate);
        X509_free(certificate);
        fingerprint
    }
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
