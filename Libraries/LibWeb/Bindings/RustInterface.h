/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Concepts.h>
#include <AK/StringView.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Bindings/IntrinsicDefinitions.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Bindings {

// The cell of an object of an interface that is implemented in Rust, which the wrappers of the object hold as their
// host data. The Rust bindings in Libraries/LibWeb/Bindings/Rust create these cells and know what they hold.
//
// C++ code that holds or receives objects of such an interface names them through a class that derives from this
// one and uses WEB_RUST_INTERFACE. The class has the name and the header that the implementation class of an
// interface implemented in C++ would have, so C++ code names its objects as it names those of any other interface.
class RustInterfaceCell : public GC::ForeignCell {
};

// Says which interface a class that derives from RustInterfaceCell names the objects of.
#define WEB_RUST_INTERFACE(class_, snake_name)                                       \
public:                                                                              \
    static constexpr auto s_interface_name = ::Web::Bindings::InterfaceName::class_; \
                                                                                     \
private:

template<typename T>
concept RustInterfaceHandle = IsBaseOf<RustInterfaceCell, T> && GC::IsForeignCellHandle<T> && requires {
    { T::s_interface_name } -> ConvertibleTo<InterfaceName>;
};

}
