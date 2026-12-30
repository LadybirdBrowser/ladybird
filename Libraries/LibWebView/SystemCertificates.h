/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibWebView/Forward.h>
#include <RequestServer/RequestServerControlEndpoint.h>

namespace WebView {

// The certificates in the stores of the system. The UI process reads them for every RequestServer, whose sandbox can
// keep it from opening the stores.
class WEBVIEW_API SystemCertificates {
    AK_MAKE_NONCOPYABLE(SystemCertificates);
    AK_MAKE_NONMOVABLE(SystemCertificates);

public:
    AK_ALLOC_WITH_KMALLOC;

    struct Store {
        Vector<RequestServer::SystemCertificate> certificates;
        bool was_read_to_the_end { false };
    };
    struct Stores {
        Store root;
        Store ca;
        Store disallowed;
    };
    enum class Changed {
        No,
        Yes,
    };

    // read_stores runs on another thread. If that takes longer than the time limit, on_read is called with what's known
    // by then, and once more when the stores have been read.
    SystemCertificates(Function<Stores()> read_stores, Function<void(Changed)> on_read, AK::Duration time_limit = AK::Duration::from_seconds(30));
    ~SystemCertificates();

    // Starts to read the stores, and always leads to a call of on_read. Also happens once the last read is a day old.
    void read();
    AK::Duration time_until_next_read() const;

    Vector<RequestServer::SystemCertificate> const& roots() const { return m_stores.root.certificates; }
    Vector<RequestServer::SystemCertificate> const& intermediates() const { return m_stores.ca.certificates; }
    Vector<ByteBuffer> disallowed() const;
    // Whether these are all the certificates that the system distrusts, or limits the use of.
    bool know_all_restrictions() const { return m_stores.root.was_read_to_the_end && m_stores.disallowed.was_read_to_the_end; }

    bool lack_roots() const { return roots().is_empty() && !know_all_restrictions(); }

private:
    struct Reader;

    void did_read(Stores);

    NonnullRefPtr<Reader> m_reader;
    Function<void(Changed)> m_on_read;
    NonnullRefPtr<Core::Timer> m_timer;
    NonnullRefPtr<Core::Timer> m_time_limit_timer;
    AK::Duration m_time_limit;
    Stores m_stores;
    bool m_have_been_read { false };
    bool m_is_reading { false };
    bool m_should_read_again { false };
    bool m_last_read_was_complete { false };
};

#ifdef AK_OS_WINDOWS
WEBVIEW_API SystemCertificates::Stores read_certificate_stores_of_windows();
#endif

}
