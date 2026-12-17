/*
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <AK/Variant.h>
#include <LibCore/Forward.h>
#include <LibGC/Weak.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/ImageBitmap.h>
#include <LibWeb/PerformanceTimeline/PerformanceEntry.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope
class WEB_API WindowOrWorkerGlobalScopeMixin {
public:
    virtual ~WindowOrWorkerGlobalScopeMixin();

    virtual DOM::EventTarget& this_impl() = 0;
    virtual DOM::EventTarget const& this_impl() const = 0;

    void clear_map_of_active_timers();

    enum class CheckIfPerformanceBufferIsFull {
        No,
        Yes,
    };

    void queue_performance_entry(GC::Ref<PerformanceTimeline::PerformanceEntry> new_entry);
    void add_performance_entry(GC::Ref<PerformanceTimeline::PerformanceEntry> new_entry, CheckIfPerformanceBufferIsFull check_if_performance_buffer_is_full = CheckIfPerformanceBufferIsFull::No);

    void register_permission_status(DOM::EventTarget&);
    void forcibly_close_all_event_sources();

    void add_strong_reference_to_broadcast_channel(GC::Ref<DOM::EventTarget>);
    void remove_strong_reference_to_broadcast_channel(GC::Ref<DOM::EventTarget>);

    void close_all_idb_connections();

    enum class AffectedAnyWebSockets {
        No,
        Yes,
    };
    AffectedAnyWebSockets make_disappear_all_web_sockets();

    void set_has_pending_activity(DOM::EventTarget&, bool);
    bool has_pending_activity(DOM::EventTarget const&) const;
    void clear_objects_with_pending_activity() { m_objects_with_pending_activity.clear(); }

    bool is_in_error_reporting_mode() const { return m_in_error_reporting_mode; }
    void set_in_error_reporting_mode(bool value) { m_in_error_reporting_mode = value; }

    static void set_experimental_interfaces_exposed(bool);
    static bool expose_experimental_interfaces();
    static bool expose_experimental_interface(EnvironmentSettingsObject const&, StringView name);

    [[nodiscard]] GC::Ref<Crypto::Crypto> crypto();
    [[nodiscard]] GC::Ref<ServiceWorker::CacheStorage> caches();
    GC::Ref<IndexedDB::IDBFactory> indexed_db();
    [[nodiscard]] GC::Ref<HighResolutionTime::Performance> performance();
    [[nodiscard]] GC::Ref<TrustedTypes::TrustedTypePolicyFactory> trusted_types();

protected:
    void visit_edges(GC::Cell::Visitor&);

    Optional<URL::Origin> window_or_worker_global_scope_extract_an_origin() const;

private:
    // https://html.spec.whatwg.org/multipage/web-messaging.html#broadcasting-to-other-browsing-contexts
    // The open BroadcastChannel objects with a message or messageerror listener, which this global keeps alive. They're
    // held here rather than rooted — so a channel that's never closed can't keep its global alive.
    HashTable<GC::Ref<DOM::EventTarget>> m_strongly_referenced_broadcast_channels;
    Vector<GC::Weak<DOM::EventTarget>> m_permission_statuses;

    GC::Ptr<IndexedDB::IDBFactory> m_indexed_db;

    GC::Ptr<Crypto::Crypto> m_crypto;

    GC::Ptr<ServiceWorker::CacheStorage> m_cache_storage;

    GC::Ptr<TrustedTypes::TrustedTypePolicyFactory> m_trusted_type_policy_factory;

    bool m_in_error_reporting_mode { false };

    // Objects with pending activity, such as a WebSocket with a listener for events still to come, which this global
    // keeps alive. They're held here rather than rooted, so they can't keep their global alive.
    HashTable<GC::Ref<DOM::EventTarget>> m_objects_with_pending_activity;
};

}
