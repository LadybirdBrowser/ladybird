/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibDatabase/Database.h>
#include <LibWebView/HSTSStore.h>

namespace WebView {

static constexpr auto DATABASE_SYNCHRONIZATION_TIMER = AK::Duration::from_seconds(30);

static constexpr u32 HSTS_SCHEMA_BASELINE_VERSION = 1u;

ErrorOr<Database::MigrationOutcome> HSTSStore::migrate_schema(Database::Database& database, Database::MigrationMode mode)
{
    auto migrations = to_array<Database::Migration>({
        {
            .version = HSTS_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS HSTSPolicies (
                    domain TEXT PRIMARY KEY,
                    expiry_time INTEGER NOT NULL,
                    include_sub_domains BOOLEAN NOT NULL,
                    last_observed_time INTEGER NOT NULL
                );
           )#"sv,
        },
    });

    return database.migrate("HSTSPolicies"sv, migrations, mode);
}

ErrorOr<NonnullOwnPtr<HSTSStore>> HSTSStore::create(Database::Database& database)
{
    Statements statements {};

    statements.insert_policy = TRY(database.prepare_statement("INSERT OR REPLACE INTO HSTSPolicies (domain, expiry_time, include_sub_domains, last_observed_time) VALUES (?, ?, ?, ?);"sv));
    statements.delete_policy = TRY(database.prepare_statement("DELETE FROM HSTSPolicies WHERE domain = ?;"sv));
    statements.delete_expired = TRY(database.prepare_statement("DELETE FROM HSTSPolicies WHERE (expiry_time < ?);"sv));
    statements.delete_observed_since = TRY(database.prepare_statement("DELETE FROM HSTSPolicies WHERE last_observed_time >= ? OR expiry_time < ?;"sv));
    statements.select_all_policies = TRY(database.prepare_statement("SELECT domain, expiry_time, include_sub_domains, last_observed_time FROM HSTSPolicies;"sv));

    return adopt_own(*new HSTSStore { PersistedStorage { database, statements } });
}

NonnullOwnPtr<HSTSStore> HSTSStore::create()
{
    return adopt_own(*new HSTSStore { OptionalNone {} });
}

HSTSStore::HSTSStore(Optional<PersistedStorage> persisted_storage)
    : m_persisted_storage(move(persisted_storage))
{
    if (!m_persisted_storage.has_value())
        return;

    auto policies = m_persisted_storage->select_all_policies();
    m_transient_storage.set_policies(move(policies));

    m_persisted_storage->synchronization_timer = Core::Timer::create_repeating(
        DATABASE_SYNCHRONIZATION_TIMER,
        [this]() {
            // A write that fails, e.g. while another process holds the database's lock, leaves its policy and the ones
            // not yet written dirty, and the expired policies in the database, for the next synchronization to try
            // again. Each write would wait out the busy timeout, so this one stops at the first failure.
            bool write_failed = false;
            for (auto& [domain, policy] : m_transient_storage.take_dirty_policies()) {
                if (!write_failed) {
                    auto result = m_persisted_storage->insert_policy(domain, policy);
                    if (!result.is_error())
                        continue;
                    dbgln("Failed to save HSTS policies: {}", result.error());
                    write_failed = true;
                }
                m_transient_storage.restore_dirty_policy(domain, policy);
            }

            auto now = m_transient_storage.purge_expired_policies();
            if (write_failed)
                return;
            if (auto result = m_persisted_storage->database->try_execute_statement(m_persisted_storage->statements.delete_expired, {}, now.milliseconds_since_epoch()); result.is_error())
                dbgln("Failed to delete expired HSTS policies: {}", result.error());
        });
    m_persisted_storage->synchronization_timer->start();
}

HSTSStore::~HSTSStore()
{
    if (!m_persisted_storage.has_value())
        return;

    m_persisted_storage->synchronization_timer->stop();
    m_persisted_storage->synchronization_timer->on_timeout();
}

// https://www.rfc-editor.org/rfc/rfc6797#section-8.1
void HSTSStore::store_policy(String const& domain, HTTP::HSTS::ParsedHSTSPolicy const& policy)
{
    // NB: The caller is responsible for ensuring this is only called for responses received over
    //     secure transport, and that the host is a domain (not an IP address).

    auto now = UnixDateTime::now();
    StoredPolicy stored_policy;

    // A max-age value of zero (i.e., "max-age=0") signals the UA to cease regarding the host as a Known HSTS Host,
    // including the includeSubDomains directive (if asserted for that HSTS Host).
    if (policy.max_age == AK::Duration::zero()) {
        stored_policy = StoredPolicy {
            .expiry = UnixDateTime::earliest(),
            .include_sub_domains = false,
            .last_observed_time = now,
        };
    } else {
        stored_policy = StoredPolicy {
            .expiry = now + policy.max_age,
            .include_sub_domains = policy.include_sub_domains,
            .last_observed_time = now,
        };
    }

    m_transient_storage.set_policy(HTTP::HSTS::canonicalize_domain_name(domain), stored_policy);
    m_transient_storage.purge_expired_policies();
}

// https://www.rfc-editor.org/rfc/rfc6797#section-8.2
bool HSTSStore::is_known_hsts_host(StringView domain)
{
    m_transient_storage.purge_expired_policies();

    // Compare the given domain name with the domain name of each of the UA's unexpired Known HSTS Hosts.
    // For each Known HSTS Host's domain name, the comparison is done with the given domain name label-by-label
    // (comparing only labels) using an ASCII case-insensitive comparison beginning with the rightmost label,
    // and continuing right-to-left.
    auto canonical = HTTP::HSTS::canonicalize_domain_name(domain);

    // Congruent Match: If a label-for-label match between a Known HSTS Host's domain name and the given domain name
    // is found -- i.e., there are no further labels to compare -- then the given domain name congruently matches
    // this Known HSTS Host.
    if (auto policy = m_transient_storage.get_policy(canonical); policy.has_value()) {
        m_transient_storage.update_last_observed_time(canonical);
        return true;
    }

    // Superdomain Match: If a label-for-label match between an entire Known HSTS Host's domain name and a right-hand
    // portion of the given domain name is found, then this Known HSTS Host's domain name is a superdomain match for
    // the given domain name. There could be multiple superdomain matches for a given domain name.
    auto remaining = canonical.bytes_as_string_view();
    while (true) {
        auto dot = remaining.find('.');
        if (!dot.has_value())
            break;
        remaining = remaining.substring_view(*dot + 1);
        if (auto policy = m_transient_storage.get_policy(remaining); policy.has_value() && policy->include_sub_domains) {
            m_transient_storage.update_last_observed_time(remaining);
            return true;
        }
    }

    // Otherwise, if no matches are found, the given domain name does not represent a Known HSTS Host.
    return false;
}

ErrorOr<void> HSTSStore::remove_policies_observed_since(UnixDateTime since)
{
    return m_transient_storage.remove_policies_observed_since(since, m_persisted_storage.ptr());
}

void HSTSStore::TransientStorage::set_policies(Policies policies)
{
    m_policies = move(policies);
    purge_expired_policies();

    // Lookups go by the canonical name of a domain, so a policy saved under a name with a trailing dot would never
    // match.
    Vector<String> names_with_trailing_dot;
    for (auto const& [domain, policy] : m_policies) {
        if (domain.bytes_as_string_view().ends_with('.'))
            names_with_trailing_dot.append(domain);
    }
    for (auto const& domain : names_with_trailing_dot) {
        auto policy = m_policies.take(domain).release_value();
        auto canonical = HTTP::HSTS::canonicalize_domain_name(domain);
        if (auto other = get_policy(canonical); other.has_value()) {
            auto last_observed_time = max(policy.last_observed_time, other->last_observed_time);
            if (other->expiry > policy.expiry || (other->expiry == policy.expiry && other->include_sub_domains))
                policy = *other;
            policy.last_observed_time = last_observed_time;
        }
        set_policy(canonical, policy);

        // Saving the policy as expired has the next synchronization delete it from the database.
        policy.expiry = UnixDateTime::earliest();
        m_dirty_policies.set(domain, policy);
    }
}

void HSTSStore::TransientStorage::restore_dirty_policy(String const& domain, StoredPolicy const& policy)
{
    // A policy that changed again since it was taken is dirty already, and in its newer state.
    m_dirty_policies.ensure(domain, [&] { return policy; });
}

void HSTSStore::TransientStorage::set_policy(String const& domain, StoredPolicy policy)
{
    // Like a lookup, a renewal after a clock rollback must leave the policy in range for a timed clear.
    if (auto existing = get_policy(domain); existing.has_value())
        policy.last_observed_time = max(policy.last_observed_time, existing->last_observed_time);
    else if (policy.expiry < UnixDateTime::now())
        return;

    m_policies.set(domain, policy);
    m_dirty_policies.set(domain, policy);
}

Optional<HSTSStore::StoredPolicy const&> HSTSStore::TransientStorage::get_policy(StringView domain) const
{
    auto it = m_policies.find(domain);
    if (it == m_policies.end())
        return {};
    return it->value;
}

void HSTSStore::TransientStorage::update_last_observed_time(StringView domain)
{
    auto it = m_policies.find(domain);
    if (it == m_policies.end())
        return;

    // A clock rollback must not move this policy out of a pending timed clear.
    it->value.last_observed_time = max(it->value.last_observed_time, UnixDateTime::now());
    m_dirty_policies.set(it->key, it->value);
}

ErrorOr<void> HSTSStore::TransientStorage::remove_policies_observed_since(UnixDateTime since, PersistedStorage* storage)
{
    // The last observation may be newer than the one on disk. A policy that has already
    // expired in memory may also still have an unexpired row there.
    auto now = UnixDateTime::now();
    auto should_remove = [&](auto const&, StoredPolicy const& policy) {
        return policy.last_observed_time >= since || policy.expiry < now;
    };
    if (storage) {
        TRY(storage->database->transaction([&]() -> ErrorOr<void> {
            for (auto const& [domain, policy] : m_policies) {
                if (should_remove(domain, policy))
                    TRY(storage->database->try_execute_statement(storage->statements.delete_policy, {}, domain));
            }
            for (auto const& [domain, policy] : m_dirty_policies) {
                if (!m_policies.contains(domain) && should_remove(domain, policy))
                    TRY(storage->database->try_execute_statement(storage->statements.delete_policy, {}, domain));
            }
            // An expired policy evicted since the last sync can look unexpired on disk after a clock rollback.
            return storage->database->try_execute_statement(storage->statements.delete_observed_since, {}, since, now);
        }));
    }

    m_policies.remove_all_matching(should_remove);
    m_dirty_policies.remove_all_matching(should_remove);
    return {};
}

UnixDateTime HSTSStore::TransientStorage::purge_expired_policies()
{
    // A Known HSTS Host is "expired" if its cache entry has an expiry date
    // in the past. The UA MUST evict all expired Known HSTS Hosts from its
    // cache if, at any time, an expired Known HSTS Host exists in the
    // cache.
    auto now = UnixDateTime::now();
    auto is_expired = [&](auto const&, auto const& policy) { return policy.expiry < now; };
    m_policies.remove_all_matching(is_expired);
    return now;
}

ErrorOr<void> HSTSStore::PersistedStorage::insert_policy(String const& domain, StoredPolicy const& policy)
{
    return database->try_execute_statement(statements.insert_policy, {}, domain, policy.expiry, policy.include_sub_domains, policy.last_observed_time);
}

HSTSStore::TransientStorage::Policies HSTSStore::PersistedStorage::select_all_policies()
{
    TransientStorage::Policies policies;

    database->execute_statement(statements.select_all_policies, [&](auto row) -> ErrorOr<void> {
        auto domain = database->result_column<String>(row, 0);
        StoredPolicy stored_policy {
            .expiry = database->result_column<UnixDateTime>(row, 1),
            .include_sub_domains = database->result_column<bool>(row, 2),
            .last_observed_time = database->result_column<UnixDateTime>(row, 3),
        };
        policies.set(move(domain), stored_policy);
        return {};
    });

    return policies;
}

}
