/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibThreading/Thread.h>
#include <LibWebView/SystemCertificates.h>

#ifdef AK_OS_WINDOWS
#    include <LibWebView/RustFFI.h>
#endif

namespace WebView {

static constexpr auto time_between_reads = AK::Duration::from_seconds(24 * 60 * 60);
static constexpr auto time_until_retry = AK::Duration::from_seconds(10 * 60);

struct SystemCertificates::Reader : public AtomicRefCounted<Reader> {
    explicit Reader(Function<Stores()> read_stores)
        : read_stores(move(read_stores))
    {
    }

    Function<Stores()> const read_stores;
    // Only the thread that owns the certificates uses this.
    Function<void(Stores)> on_read;
};

SystemCertificates::SystemCertificates(Function<Stores()> read_stores, Function<void(Changed)> on_read, AK::Duration time_limit)
    : m_reader(adopt_ref(*new Reader(move(read_stores))))
    , m_on_read(move(on_read))
    , m_timer(Core::Timer::create_single_shot(time_between_reads, [this] { read(); }))
    , m_time_limit_timer(Core::Timer::create_single_shot(time_limit, [this] { m_on_read(Changed::No); }))
    , m_time_limit(time_limit)
{
    m_reader->on_read = [this](Stores stores) { did_read(move(stores)); };
}

SystemCertificates::~SystemCertificates()
{
    m_timer->stop();
    m_time_limit_timer->stop();
    m_reader->on_read = nullptr;
}

void SystemCertificates::read()
{
    // The current read may already be past whatever changed since it started.
    if (m_is_reading) {
        m_should_read_again = true;
        if (!m_time_limit_timer->is_active())
            m_time_limit_timer->restart(AK::Duration::zero());
        return;
    }
    m_is_reading = true;
    m_time_limit_timer->restart(m_time_limit);

    auto finish = [reader = m_reader, event_loop = Core::EventLoop::current_weak()](Stores stores) {
        event_loop->deferred_invoke([reader, stores = move(stores)] mutable {
            if (reader->on_read)
                reader->on_read(move(stores));
        });
    };
    // Windows can take long to open a store, which must not keep a thread from the thread pool.
    auto thread = Threading::Thread::construct("Certificates"sv, [reader = m_reader, finish] {
        finish(reader->read_stores());
        return 0;
    });
    if (auto result = thread->try_start(); result.is_error()) {
        warnln("Couldn't start a thread to read the system's certificates: {}", result.error());
        finish({});
        return;
    }
    thread->detach();
}

AK::Duration SystemCertificates::time_until_next_read() const
{
    return m_last_read_was_complete ? time_between_reads : time_until_retry;
}

void SystemCertificates::did_read(Stores read)
{
    auto changed = m_have_been_read ? Changed::No : Changed::Yes;
    auto update = [&](Store& store, Store& read) {
        if (read.was_read_to_the_end) {
            if (!store.was_read_to_the_end || store.certificates != read.certificates)
                changed = Changed::Yes;
            store = move(read);
            return;
        }
        // A store that wasn't read to the end doesn't tell what was removed from it, so everything known stays.
        for (auto& certificate : read.certificates) {
            auto known = store.certificates.find_if([&](auto const& other) { return other.der == certificate.der; });
            if (known == store.certificates.end())
                store.certificates.append(move(certificate));
            else if (*known != certificate)
                *known = move(certificate);
            else
                continue;
            changed = Changed::Yes;
        }
    };
    m_last_read_was_complete = read.root.was_read_to_the_end && read.ca.was_read_to_the_end && read.disallowed.was_read_to_the_end;
    update(m_stores.root, read.root);
    update(m_stores.ca, read.ca);
    update(m_stores.disallowed, read.disallowed);

    m_have_been_read = true;
    m_is_reading = false;
    m_time_limit_timer->stop();
    m_timer->restart(time_until_next_read());
    if (exchange(m_should_read_again, false))
        this->read();
    m_on_read(changed);
}

Vector<RequestServer::SystemCertificate> SystemCertificates::installed() const
{
    // Intermediate authorities are no substitute for the roots.
    if (!m_stores.root.was_read_to_the_end && m_stores.root.certificates.is_empty())
        return {};
    auto installed = m_stores.root.certificates;
    installed.extend(m_stores.ca.certificates);
    return installed;
}

Vector<ByteBuffer> SystemCertificates::disallowed() const
{
    Vector<ByteBuffer> disallowed;
    disallowed.ensure_capacity(m_stores.disallowed.certificates.size());
    for (auto const& certificate : m_stores.disallowed.certificates)
        disallowed.unchecked_append(certificate.der);
    return disallowed;
}

#ifdef AK_OS_WINDOWS
SystemCertificates::Stores read_certificate_stores_of_windows()
{
    auto read = [](FFI::FfiCertificateStore name) {
        SystemCertificates::Store store;
        store.was_read_to_the_end = FFI::webview_read_certificate_store_of_windows(name, &store.certificates, [](void* certificates, FFI::FfiBytes der, bool is_trusted_for_servers) {
            static_cast<Vector<RequestServer::SystemCertificate>*>(certificates)->append({ MUST(ByteBuffer::copy(der.data, der.length)), is_trusted_for_servers });
        });
        return store;
    };
    return {
        .root = read(FFI::FfiCertificateStore::Root),
        .ca = read(FFI::FfiCertificateStore::Ca),
        .disallowed = read(FFI::FfiCertificateStore::Disallowed),
    };
}
#endif

}
