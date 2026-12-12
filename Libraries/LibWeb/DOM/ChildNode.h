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
protected:
    ChildNode() = default;
};

}
