/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::IndexedDB {

// What DevTools asks of the databases of a document. Bindings/Rust/src/indexed_db/devtools.rs answers it.
enum class InspectionRequest : u8 {
    InspectStorage,
    InspectObjects,
    DeleteDatabase,
    ClearObjectStore,
    DeleteRecord,
};

}
