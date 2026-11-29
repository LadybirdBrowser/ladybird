/*
 * Copyright (c) 2021-2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace Web::DOM {

// https://dom.spec.whatwg.org/#childnode
// NB: The Rust bindings run the method steps, see Bindings/Rust/src/dom/node.rs. HTMLSelectElement's remove() runs
//     those of remove() here.
template<typename NodeType>
class ChildNode {
public:
    // https://dom.spec.whatwg.org/#dom-childnode-remove
    void remove_from_parent()
    {
        auto* node = static_cast<NodeType*>(this);

        // 1. If this’s parent is null, then return.
        if (!node->parent())
            return;

        // 2. Remove this.
        node->remove();
    }

protected:
    ChildNode() = default;
};

}
