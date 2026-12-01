/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <RequestServer/SystemTrustWindows.h>

#include <AK/Windows.h>
#include <wincrypt.h>

// NB: OpenSSL is kept out of this file, as it has types by the names of macros that wincrypt.h defines.

namespace RequestServer {

// Whether a certificate may vouch for a server, as far as the uses that Windows keeps for it go.
static bool may_vouch_for_servers(PCCERT_CONTEXT certificate)
{
    DWORD size = 0;
    if (!CertGetEnhancedKeyUsage(certificate, 0, nullptr, &size))
        return false;
    auto buffer = ByteBuffer::create_zeroed(max(static_cast<size_t>(size), sizeof(CERT_ENHKEY_USAGE)));
    if (buffer.is_error())
        return false;
    auto* usage = reinterpret_cast<CERT_ENHKEY_USAGE*>(buffer.value().data());
    if (!CertGetEnhancedKeyUsage(certificate, 0, usage, &size))
        return false;

    // A certificate without a list of uses says through the last error whether it is good for every use or for none.
    if (usage->cUsageIdentifier == 0)
        return static_cast<HRESULT>(GetLastError()) == CRYPT_E_NOT_FOUND;

    for (DWORD i = 0; i < usage->cUsageIdentifier; ++i) {
        if (StringView { usage->rgpszUsageIdentifier[i], strlen(usage->rgpszUsageIdentifier[i]) } == szOID_PKIX_KP_SERVER_AUTH)
            return true;
    }
    return false;
}

// Reads the certificates of a store that vouch for servers today. These are the ones that curl takes from a store when
// it is asked for the certificates of the system.
static void read_certificates_of_store(wchar_t const* name, Vector<ByteBuffer>& certificates)
{
    // NB: The store is opened to be read. A process of low integrity may not write to the stores of the user, and
    //     RequestServer is one in its sandbox.
    auto* store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_READONLY_FLAG, name);
    if (!store)
        return;
    ScopeGuard close_store = [&] { CertCloseStore(store, 0); };

    FILETIME now {};
    GetSystemTimeAsFileTime(&now);

    PCCERT_CONTEXT certificate = nullptr;
    while ((certificate = CertEnumCertificatesInStore(store, certificate))) {
        if (!certificate->pbCertEncoded)
            continue;
        if (CompareFileTime(&certificate->pCertInfo->NotBefore, &now) > 0 || CompareFileTime(&now, &certificate->pCertInfo->NotAfter) > 0)
            continue;

        // A certificate that says what its key is for has to say that it is for signing certificates.
        BYTE key_usage[2] {};
        if (CertGetIntendedKeyUsage(certificate->dwCertEncodingType, certificate->pCertInfo, key_usage, sizeof(key_usage))) {
            if (!(key_usage[0] & CERT_KEY_CERT_SIGN_KEY_USAGE))
                continue;
        } else if (GetLastError() != 0) {
            continue;
        }

        if (!may_vouch_for_servers(certificate))
            continue;

        if (auto encoded_certificate = ByteBuffer::copy(certificate->pbCertEncoded, certificate->cbCertEncoded); !encoded_certificate.is_error())
            certificates.append(encoded_certificate.release_value());
    }
}

Vector<ByteBuffer> certificates_trusted_by_system()
{
    Vector<ByteBuffer> certificates;
    // The roots, and then the authorities between a root and a server.
    for (auto const* name : { L"ROOT", L"CA" })
        read_certificates_of_store(name, certificates);
    return certificates;
}

}
