/*
 * Copyright (c) 2021-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, David Tuin <davidot@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Concepts.h>
#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibJS/Export.h>
#include <LibJS/Heap/EngineCell.h>
#include <LibJS/Runtime/Completion.h>
#include <LibJS/Runtime/Environment.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Script.h>

namespace JS {

struct ResolvedBinding {
    enum Type {
        BindingName,
        Namespace,
        Ambiguous,
        Null,
    };

    static ResolvedBinding null()
    {
        return {};
    }

    static ResolvedBinding ambiguous()
    {
        ResolvedBinding binding;
        binding.type = Ambiguous;
        return binding;
    }

    Type type { Null };
    GC::Ptr<Module> module;
    Utf16FlyString export_name;

    bool is_valid() const
    {
        return type == BindingName || type == Namespace;
    }

    bool is_namespace() const
    {
        return type == Namespace;
    }

    bool is_ambiguous() const
    {
        return type == Ambiguous;
    }
};

// 16.2.1.4 Abstract Module Records, https://tc39.es/ecma262/#sec-abstract-module-records
// A Module Record of the Rust runtime. The facade types of its kinds derive from Module. The abstract methods dispatch
// to the record's kind inside the runtime.
class JS_API Module : public EngineCell {
public:
    Realm& realm();
    Realm const& realm() const;

    GC::Ptr<ModuleEnvironment> environment();

    GC::Ptr<GC::Cell> host_defined() const;

    ThrowCompletionOr<void> link(VM& vm);
    ThrowCompletionOr<GC::Ref<PromiseCapability>> evaluate(VM& vm);

    PromiseCapability& load_requested_modules(GC::Ptr<GC::Cell> host_defined);
};

}
