/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AddOnlyAtomicSet.h>
#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/Types.h>
#include <LibGfx/Font/RecentFonts.h>
#include <LibGfx/RustFFI.h>

// The process-wide state the Rust graphics crate needs exactly one copy of.
//
// `libgfx_rust` is compiled into more than one library: LibGfx links it, and the Rust crates of
// LibWeb and LibCompositing depend on it, so its code and every `static` in it end up in each of
// them. A dynamic linker with a flat namespace binds most calls to one copy and the duplication
// stays invisible; one with two-level namespaces, as macOS has, gives each library its own copy of
// every `static`, and LibCompositing hides its copy's symbols everywhere. A counter one library
// increments is then not the counter the other reads, and nothing about the Rust says so.
//
// So the crate keeps no process-wide state of its own. What has to be shared lives here, in a
// library there is only one of, and the crate reaches it through `extern "C"` entry points. The
// same goes for LibCompositing's crate, which LibWeb's crate depends on.

namespace Gfx {

// NB: Declared in the namespace the definitions below are in, so each has a previous declaration.
extern "C" {
u64 ladybird_gfx_process_next_path_identity();
void ladybird_gfx_process_set_typeface_destruction_observer(void (*)(u64 typeface_id));
u64 ladybird_gfx_process_next_structural_epoch();
u64 ladybird_gfx_process_next_display_list_id();
u64 ladybird_gfx_process_next_font_id();
u64 ladybird_gfx_process_next_typeface_id();
void ladybird_gfx_process_typeface_destroyed(u64 typeface_id);
void const* ladybird_gfx_process_keep_recent_font(void const*);
void ladybird_gfx_process_note_crate_copy(void const* marker);
size_t ladybird_gfx_process_crate_copies_seen();
void ladybird_gfx_process_install_font_database(void const*);
void const* ladybird_gfx_process_font_database();
}

namespace {

Atomic<u64> s_next_path_identity { 1 };

// LibCompositing's crate is compiled into more than one library too, and it numbers the visual
// context trees it builds with these.
Atomic<u64> s_next_structural_epoch { 1 };

// LibCompositing's crate names display lists with these.
Atomic<u64> s_next_display_list_id { 1 };

Atomic<u64> s_next_font_id { 1 };
Atomic<u64> s_next_typeface_id { 1 };
Atomic<void (*)(u64 typeface_id)> s_typeface_destruction_observer { nullptr };

// The fonts that were made last. Text asks for the same fonts again and again, so a font stays alive for a while after
// its last holder drops it, and keeps its id and the data of its rasterizer when it comes back.
struct RecentFonts {
    static constexpr size_t capacity = 256;

    Mutex mutex;
    Array<void const*, capacity> fonts {};
    size_t next_index { 0 };

    static RecentFonts& the()
    {
        static NeverDestroyed<RecentFonts> recent_fonts;
        return *recent_fonts;
    }
};

// The marker of every copy of the crate that has reported itself. There are three at most:
// LibGfx's, LibWeb's and LibCompositing's.
AddOnlyAtomicSet<FlatPtr, 3> s_crate_copies;

// The installed fonts of the process, which LibGfx's copy of the crate makes and every copy uses.
Atomic<void const*> s_font_database { nullptr };

}

extern "C" u64 ladybird_gfx_process_next_path_identity()
{
    return s_next_path_identity.fetch_add(1, AK::memory_order_relaxed);
}

extern "C" u64 ladybird_gfx_process_next_structural_epoch()
{
    return s_next_structural_epoch.fetch_add(1, AK::memory_order_relaxed);
}

extern "C" u64 ladybird_gfx_process_next_display_list_id()
{
    return s_next_display_list_id.fetch_add(1, AK::memory_order_relaxed);
}

extern "C" u64 ladybird_gfx_process_next_font_id()
{
    return s_next_font_id.fetch_add(1, AK::memory_order_relaxed);
}

extern "C" u64 ladybird_gfx_process_next_typeface_id()
{
    return s_next_typeface_id.fetch_add(1, AK::memory_order_relaxed);
}

extern "C" void ladybird_gfx_process_set_typeface_destruction_observer(void (*observer)(u64 typeface_id))
{
    s_typeface_destruction_observer.store(observer, AK::memory_order_release);
}

extern "C" void ladybird_gfx_process_typeface_destroyed(u64 typeface_id)
{
    if (auto observer = s_typeface_destruction_observer.load(AK::memory_order_acquire))
        observer(typeface_id);
}

// Takes over a reference to the font, and gives up the one to the font that it replaces, if any. The caller releases that
// font without the lock, because releasing it can destroy the font and its typeface.
extern "C" void const* ladybird_gfx_process_keep_recent_font(void const* font)
{
    auto& recent_fonts = RecentFonts::the();
    MutexLocker locker { recent_fonts.mutex };
    auto const* oldest_font = exchange(recent_fonts.fonts[recent_fonts.next_index], font);
    recent_fonts.next_index = (recent_fonts.next_index + 1) % RecentFonts::capacity;
    return oldest_font;
}

void release_recent_fonts()
{
    Array<void const*, RecentFonts::capacity> fonts {};
    {
        auto& recent_fonts = RecentFonts::the();
        MutexLocker locker { recent_fonts.mutex };
        swap(fonts, recent_fonts.fonts);
    }
    // NB: Without the lock, as releasing a font can destroy it and its typeface.
    for (auto const* font : fonts) {
        if (font)
            FFI::font_rust_unref(static_cast<FFI::FontFacts const*>(font));
    }
}

extern "C" void ladybird_gfx_process_note_crate_copy(void const* marker)
{
    s_crate_copies.add(bit_cast<FlatPtr>(marker));
}

// Reachable by name, so that a test can ask how many copies have reported themselves through each
// library's own copy of the crate, and so prove there is one store.
extern "C" size_t ladybird_gfx_process_crate_copies_seen()
{
    size_t seen = 0;
    s_crate_copies.for_each([&](FlatPtr) {
        ++seen;
        return IterationDecision::Continue;
    });
    return seen;
}

extern "C" void ladybird_gfx_process_install_font_database(void const* database)
{
    auto const* previous_database = s_font_database.exchange(database, AK::memory_order_acq_rel);
    VERIFY(!previous_database);
}

extern "C" void const* ladybird_gfx_process_font_database()
{
    return s_font_database.load(AK::memory_order_acquire);
}

}
