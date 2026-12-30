/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibWebView/SystemCertificates.h>

using WebView::SystemCertificates;

static ByteBuffer der(StringView name)
{
    return MUST(ByteBuffer::copy(name.bytes()));
}

static SystemCertificates::Store store(std::initializer_list<StringView> names, bool was_read_to_the_end = true)
{
    SystemCertificates::Store store { .certificates = {}, .was_read_to_the_end = was_read_to_the_end };
    for (auto name : names)
        store.certificates.append({ der(name), true });
    return store;
}

static SystemCertificates::Store part_of_store(std::initializer_list<StringView> names)
{
    return store(names, false);
}

struct Fixture {
    Core::EventLoop loop;
    // What the next read finds. No read runs while a test changes this.
    SystemCertificates::Stores stores;
    Vector<SystemCertificates::Changed> reads;
    SystemCertificates certificates { [this] { return stores; }, [this](auto changed) { reads.append(changed); } };

    void wait_for_reads(size_t count)
    {
        loop.spin_until([&] { return reads.size() >= count; });
        EXPECT_EQ(reads.size(), count);
    }

    bool read(SystemCertificates::Stores next_stores)
    {
        stores = move(next_stores);
        certificates.read();
        wait_for_reads(reads.size() + 1);
        return reads.last() == SystemCertificates::Changed::Yes;
    }

    static Vector<ByteString> names_of(Vector<RequestServer::SystemCertificate> const& certificates)
    {
        Vector<ByteString> names;
        for (auto const& certificate : certificates)
            names.append(ByteString { certificate.der.bytes() });
        return names;
    }

    Vector<ByteString> roots() const { return names_of(certificates.roots()); }
    Vector<ByteString> intermediates() const { return names_of(certificates.intermediates()); }

    Vector<ByteString> disallowed() const
    {
        Vector<ByteString> names;
        for (auto const& der : certificates.disallowed())
            names.append(ByteString { der.bytes() });
        return names;
    }
};

TEST_CASE(later_read_replaces_the_certificates)
{
    Fixture fixture;
    EXPECT(fixture.read({ .root = store({ "old"sv }), .ca = store({ "ca"sv }), .disallowed = store({}) }));
    EXPECT_EQ(fixture.roots(), (Vector<ByteString> { "old" }));
    EXPECT_EQ(fixture.intermediates(), (Vector<ByteString> { "ca" }));
    EXPECT(fixture.certificates.know_all_restrictions());

    EXPECT(!fixture.read({ .root = store({ "old"sv }), .ca = store({ "ca"sv }), .disallowed = store({}) }));

    EXPECT(fixture.read({ .root = store({ "new"sv }), .ca = store({}), .disallowed = store({ "old"sv }) }));
    EXPECT_EQ(fixture.roots(), (Vector<ByteString> { "new" }));
    EXPECT(fixture.intermediates().is_empty());
    EXPECT_EQ(fixture.disallowed(), (Vector<ByteString> { "old" }));
}

TEST_CASE(incomplete_read_only_adds_certificates)
{
    Fixture fixture;
    fixture.read({ .root = store({ "root"sv }), .ca = store({ "ca"sv }), .disallowed = store({ "bad"sv }) });
    auto time_between_reads = fixture.certificates.time_until_next_read();

    EXPECT(fixture.read({ .root = part_of_store({}), .ca = store({ "new"sv }), .disallowed = part_of_store({ "worse"sv }) }));
    EXPECT_EQ(fixture.roots(), (Vector<ByteString> { "root" }));
    EXPECT_EQ(fixture.intermediates(), (Vector<ByteString> { "new" }));
    EXPECT_EQ(fixture.disallowed(), (Vector<ByteString> { "bad", "worse" }));
    EXPECT(fixture.certificates.know_all_restrictions());
    EXPECT(fixture.certificates.time_until_next_read() < time_between_reads);
}

TEST_CASE(nothing_is_trusted_without_the_roots)
{
    Fixture fixture;
    fixture.read({ .root = part_of_store({}), .ca = store({ "ca"sv }), .disallowed = store({}) });
    EXPECT(fixture.certificates.lack_roots());
    EXPECT(!fixture.certificates.know_all_restrictions());

    // An empty store isn't the same as one that couldn't be read.
    EXPECT(fixture.read({ .root = store({}), .ca = store({ "ca"sv }), .disallowed = store({}) }));
    EXPECT(!fixture.certificates.lack_roots());
    EXPECT(fixture.certificates.know_all_restrictions());
}

TEST_CASE(disallowed_certificates_are_known_whatever_else_could_not_be_read)
{
    Fixture fixture;
    fixture.read({ .root = part_of_store({ "root"sv }), .ca = store({}), .disallowed = store({ "bad"sv }) });
    EXPECT_EQ(fixture.roots(), (Vector<ByteString> { "root" }));
    EXPECT_EQ(fixture.disallowed(), (Vector<ByteString> { "bad" }));
    EXPECT(!fixture.certificates.know_all_restrictions());

    fixture.read({ .root = store({ "root"sv }), .ca = store({}), .disallowed = store({ "bad"sv }) });
    EXPECT(fixture.certificates.know_all_restrictions());
}

TEST_CASE(read_that_is_asked_for_during_another_follows_it)
{
    Fixture fixture;
    fixture.stores = { .root = store({ "root"sv }), .ca = store({}), .disallowed = store({}) };
    fixture.certificates.read();
    fixture.certificates.read();
    fixture.certificates.read();
    fixture.wait_for_reads(2);
    EXPECT_EQ(fixture.reads, (Vector { SystemCertificates::Changed::Yes, SystemCertificates::Changed::No }));
}

TEST_CASE(slow_read_is_answered_with_what_is_known)
{
    struct State : public AtomicRefCounted<State> {
        Atomic<bool> can_finish { false };
    };
    Core::EventLoop loop;
    // A read may still run when the test ends.
    auto state = adopt_ref(*new State);
    Vector<SystemCertificates::Changed> answers;
    SystemCertificates certificates {
        [state] {
            while (!state->can_finish)
                MUST(Core::System::sleep_ms(1));
            return SystemCertificates::Stores { .root = store({ "root"sv }), .ca = store({}), .disallowed = store({}) };
        },
        [&](auto changed) { answers.append(changed); },
        AK::Duration::from_milliseconds(20),
    };

    certificates.read();
    loop.spin_until([&] { return answers.size() >= 1; });
    EXPECT_EQ(answers[0], SystemCertificates::Changed::No);
    EXPECT(certificates.lack_roots());

    // The same read still isn't done, so there's nothing to wait for.
    certificates.read();
    loop.spin_until([&] { return answers.size() >= 2; });
    EXPECT_EQ(answers[1], SystemCertificates::Changed::No);
    EXPECT(certificates.lack_roots());

    state->can_finish = true;
    loop.spin_until([&] { return answers.contains_slow(SystemCertificates::Changed::Yes); });
    EXPECT_EQ(certificates.roots().size(), 1u);
    EXPECT(!certificates.lack_roots());
}

#ifdef AK_OS_WINDOWS
TEST_CASE(stores_of_windows_are_read_to_the_end)
{
    auto stores = WebView::read_certificate_stores_of_windows();
    EXPECT(stores.root.was_read_to_the_end);
    EXPECT(stores.ca.was_read_to_the_end);
    EXPECT(stores.disallowed.was_read_to_the_end);
    EXPECT(any_of(stores.root.certificates, [](auto const& certificate) { return certificate.is_trusted_for_servers; }));
}
#endif
