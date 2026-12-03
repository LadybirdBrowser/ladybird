/*
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/RootVector.h>
#include <LibWeb/Bindings/FormData.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/XHR/FormDataEntry.h>

namespace Web::XHR {

// https://xhr.spec.whatwg.org/#interface-formdata
// The C++ side of a FormData, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/xhr): what C++ creates
// and reads.
class WEB_API FormData final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(FormData, form_data)

public:
    static GC::Ref<FormData> create(GC::RootVector<FormDataEntry> const& entry_list);

    GC::RootVector<FormDataEntry> entry_list() const;
};

}
