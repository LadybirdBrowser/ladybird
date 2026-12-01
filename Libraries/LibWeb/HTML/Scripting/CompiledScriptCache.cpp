/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/NumericLimits.h>
#include <LibCrypto/Hash/Hash.h>
#include <LibWeb/HTML/Scripting/CompiledScriptCache.h>

namespace Web::HTML {

static constexpr size_t compiled_script_cache_size_limit = 8 * MiB;

CompiledScriptFingerprint CompiledScriptFingerprint::of(Utf16String const& source_text)
{
    // NB: The storage width is part of what is hashed, so the same text in another width only misses the cache.
    auto view = source_text.utf16_view();
    u8 is_wide = view.has_latin1_storage() ? 0 : 1;
    Crypto::Hash::Hasher hasher { Crypto::Hash::HashKind::SHA256 };
    hasher.update(ReadonlyBytes { &is_wide, sizeof(is_wide) });
    if (is_wide) {
        auto units = view.utf16_span();
        hasher.update(ReadonlyBytes { reinterpret_cast<u8 const*>(units.data()), units.size() * sizeof(char16_t) });
    } else {
        hasher.update(view.latin1_span());
    }
    auto digest = hasher.finish();

    CompiledScriptFingerprint fingerprint;
    VERIFY(digest.size == fingerprint.sha256_digest.size());
    digest.bytes().copy_to(fingerprint.sha256_digest);
    fingerprint.length_in_code_units = source_text.length_in_code_units();
    return fingerprint;
}

CompiledScriptCache& CompiledScriptCache::the()
{
    static thread_local NeverDestroyed<CompiledScriptCache> cache;
    return *cache;
}

Optional<CompiledScriptCache::Hit> CompiledScriptCache::find(CompiledScriptCacheKey const& key, CompiledScriptFingerprint const& fingerprint)
{
    auto entry = m_entries.get(key);
    if (!entry.has_value() || entry->fingerprint != fingerprint)
        return {};

    entry->touch_serial = ++m_next_touch_serial;
    Hit hit { entry->program.clone(), nullptr };
    // NB: Loads of one script share one text, which LibJS parks for all of them at once.
    for (auto const& linked : entry->linked_source_codes) {
        if (auto source_code = linked.strong_ref()) {
            hit.source_code_to_share = move(source_code);
            break;
        }
    }

    // NB: Entries grow as their functions compile, which no store sees.
    evict_until_within_limit(key);
    return hit;
}

void CompiledScriptCache::store(CompiledScriptCacheKey key, CompiledScriptFingerprint const& fingerprint, JS::CompiledProgram const& program)
{
    if (auto entry = m_entries.take(key); entry.has_value())
        release(*entry);

    // NB: Do not pin multi-megabyte bundles in the cache; their top-level ExecutableData and precompiled IIFE bytecode
    //     would otherwise stay alive even after the page finishes executing them and code flushing runs.
    if (program.memory_size() > compiled_script_cache_size_limit)
        return;

    program.set_retains_compiled_functions(true);
    m_entries.set(key, Entry { fingerprint, program.clone(), ++m_next_touch_serial, {} });
    evict_until_within_limit(key);
}

void CompiledScriptCache::note_linked(CompiledScriptCacheKey const& key, JS::SourceCode const& source_code)
{
    auto entry = m_entries.get(key);
    if (!entry.has_value())
        return;
    entry->linked_source_codes.remove_all_matching([](auto const& linked) { return !linked.is_alive(); });
    entry->linked_source_codes.append(JS::WeakSourceCode { source_code });
    // NB: The entry was just linked, so it is never the one to go here, however much it has grown.
    evict_until_within_limit(key);
}

void CompiledScriptCache::clear()
{
    for (auto& it : m_entries)
        release(it.value);
    m_entries.clear();
}

void CompiledScriptCache::release(Entry& entry)
{
    // NB: Realms that still run the program have no use for keeping the functions they compile from here on.
    entry.program.set_retains_compiled_functions(false);
}

bool CompiledScriptCache::is_linked(Entry& entry)
{
    entry.linked_source_codes.remove_all_matching([](auto const& linked) { return !linked.is_alive(); });
    return !entry.linked_source_codes.is_empty();
}

void CompiledScriptCache::evict_until_within_limit(Optional<CompiledScriptCacheKey const&> about_to_be_linked)
{
    auto can_evict = [&](auto const& it) {
        return !about_to_be_linked.has_value() || it.key != *about_to_be_linked;
    };

    size_t size = 0;
    for (auto const& it : m_entries) {
        if (can_evict(it))
            size += it.value.program.memory_size();
    }

    while (size > compiled_script_cache_size_limit) {
        Optional<CompiledScriptCacheKey const&> victim_key;
        bool victim_is_linked = true;
        u64 victim_serial = NumericLimits<u64>::max();
        for (auto& it : m_entries) {
            if (!can_evict(it))
                continue;
            auto linked = is_linked(it.value);
            // NB: Prefer evicting unlinked entries first, then oldest linked entries so total retained bytecode stays
            //     bounded.
            if (victim_key.has_value() && linked != victim_is_linked) {
                if (linked)
                    continue;
            } else if (it.value.touch_serial >= victim_serial) {
                continue;
            }
            victim_key = it.key;
            victim_is_linked = linked;
            victim_serial = it.value.touch_serial;
        }
        if (!victim_key.has_value())
            break;

        auto entry = m_entries.take(*victim_key);
        size -= entry->program.memory_size();
        release(*entry);
    }
}

}
