/*
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/FileAPI/File.h>
#include <LibWeb/XHR/FormData.h>

namespace Web::XHR {

extern "C" {

// Defined in Bindings/Rust/src/xhr/exports.rs.
void* web_form_data_create(JSVM*, ReadonlySpan<FormDataEntryABI> entries);
size_t web_form_data_entry_count(void* form_data);
FormDataEntryABI web_form_data_entry(void* form_data, size_t index);
bool web_form_data_value_named(void* form_data, FlatPtr name, FormDataEntryValueABI* out_value);
}

void FormDataEntry::visit_edges(GC::Cell::Visitor& visitor) const
{
    visitor.visit(value);
}

FormDataEntryABI form_data_entry_to_abi(FormDataEntry const& entry)
{
    FormDataEntryABI abi { .name = Utf16String { entry.name }.into_raw(), .value = { .file = nullptr, .string = 0 } };
    entry.value.visit(
        [&](GC::Ref<FileAPI::File> file) { abi.value.file = file.ptr(); },
        [&](Utf16String const& string) { abi.value.string = Utf16String { string }.into_raw(); });
    return abi;
}

FormDataEntry::Value form_data_entry_value_from_abi(FormDataEntryValueABI value)
{
    if (value.file)
        return GC::Ref { *static_cast<FileAPI::File*>(value.file) };
    return Utf16String::adopt_raw(value.string);
}

FormDataEntry form_data_entry_from_abi(FormDataEntryABI entry)
{
    return { .name = Utf16String::adopt_raw(entry.name), .value = form_data_entry_value_from_abi(entry.value) };
}

GC::Ref<FormData> FormData::create(GC::RootVector<FormDataEntry> const& entry_list)
{
    Vector<FormDataEntryABI> entries;
    entries.ensure_capacity(entry_list.size());
    for (auto const& entry : entry_list)
        entries.unchecked_append(form_data_entry_to_abi(entry));
    return GC::Ref { *static_cast<FormData*>(web_form_data_create(JS::HostABI::vm_to_abi(JS::VM::the()), entries)) };
}

GC::Ref<FormData> FormData::create(Vector<DOMURL::QueryParam> const& entry_list)
{
    GC::RootVector<FormDataEntry> list;
    list.ensure_capacity(entry_list.size());
    for (auto const& entry : entry_list)
        list.unchecked_append({ .name = entry.name, .value = entry.value });
    return create(list);
}

Variant<GC::Ref<FileAPI::File>, Utf16String, Empty> FormData::get(Utf16String const& name) const
{
    FormDataEntryValueABI value {};
    if (!web_form_data_value_named(const_cast<FormData*>(this), Utf16String { name }.into_raw(), &value))
        return Empty {};
    return form_data_entry_value_from_abi(value).visit([](auto value) -> Variant<GC::Ref<FileAPI::File>, Utf16String, Empty> { return value; });
}

bool FormData::has(Utf16String const& name) const
{
    return !get(name).has<Empty>();
}

GC::RootVector<FormDataEntry> FormData::entry_list() const
{
    auto count = web_form_data_entry_count(const_cast<FormData*>(this));
    GC::RootVector<FormDataEntry> entry_list;
    entry_list.ensure_capacity(count);
    for (size_t index = 0; index < count; ++index)
        entry_list.unchecked_append(form_data_entry_from_abi(web_form_data_entry(const_cast<FormData*>(this), index)));
    return entry_list;
}

}
