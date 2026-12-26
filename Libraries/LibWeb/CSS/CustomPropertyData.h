/*
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/RefPtr.h>
#include <AK/Types.h>
#include <LibWeb/CSS/StyleProperty.h>
#include <LibWeb/Export.h>

namespace Web::CSS {

// Whether the custom-property environment an element or pseudo-element holds is the overlay of what its own
// animations sample, over the environment its style resolves to.
enum class IsAnimationOverlay : bool {
    No,
    Yes,
};

// Chain of custom property environments with structural sharing. Each node is a Rust store, which holds the
// properties declared directly on its element, with those it took in from the chain above it, and lies over the store
// of its parent: a reference to one of these is a reference to the store, counted by the store's own count.
// NB: The style engine references the stores elements hold, and may take and give up those references on whichever
//     thread it runs on.
class WEB_API CustomPropertyData {
    AK_MAKE_NONCOPYABLE(CustomPropertyData);
    AK_MAKE_NONMOVABLE(CustomPropertyData);

public:
    static NonnullRefPtr<CustomPropertyData const> adopt(void const* rust_store);

    void ref() const;
    void unref() const;

    Optional<StyleProperty> get(Utf16FlyString const& name) const;

    // How many of the own values this element's own cascade declared. The rest were absorbed from
    // the chain above to keep it short, and are already what that chain resolved them to - so they
    // are neither this element's to declare nor its to resolve again. They sit after the declared
    // ones, because absorption appends.
    [[nodiscard]] size_t declared_count() const;

    void for_each_property(Function<void(Utf16FlyString const&, StyleProperty const&)> callback) const;

    // The node this one lies over in its chain, or, for the values an element's animations sample, the environment they
    // lie over. An environment the style engine resolved names the one it was resolved over as its parent instead,
    // instead.
    RefPtr<CustomPropertyData const> parent() const;

    // The environment's identity: the address of its store, which the style engine's catalogs keep alive for as long
    // as they name it, so no other store takes the address while they do.
    u64 identity() const { return reinterpret_cast<FlatPtr>(this); }
    void const* rust_store() const { return this; }

private:
    CustomPropertyData() = delete;
    ~CustomPropertyData() = delete;
};

}
