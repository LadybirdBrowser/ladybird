/*
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FormData, https://xhr.spec.whatwg.org/#interface-formdata

use core::cell;

use ak::Utf16String;
use libjs_rust::api::{DeferGc, GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, FormDataError};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::file_api::blob::{AnyBlob, BlobPropertyBag, EndingType};
use crate::file_api::file::{File, FilePropertyBag};
use crate::html::form_submission::EntryList;

/// https://xhr.spec.whatwg.org/#formdataentryvalue
#[derive(Clone, Trace)]
pub(crate) enum FormDataEntryValue {
    File(Ref<File>),
    USVString(UsvString),
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-entry
pub(crate) type Entry = (UsvString, FormDataEntryValue);

pub(crate) enum StringOrBlob {
    String(Utf16String),
    Blob(AnyBlob),
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#create-an-entry
pub(crate) fn create_an_entry(vm: &Vm, name: &Utf16String, value: StringOrBlob, filename: Option<UsvString>) -> Entry {
    // 1. Set name to the result of converting name into a scalar value string.
    let name = UsvString::from_utf16_string(name);

    let value = match value {
        // 2. If value is a string, then set value to the result of converting value into a scalar value string.
        StringOrBlob::String(string) => FormDataEntryValue::USVString(UsvString::from_utf16_string(&string)),
        // 3. Otherwise:
        StringOrBlob::Blob(blob) => {
            // 1. If value is not a File object, then set value to a new File object, representing the same bytes, whose
            //    name attribute value is "blob".
            let file = match blob {
                AnyBlob::File(file) => file,
                AnyBlob::Blob(blob) => {
                    let options = file_property_bag(blob.type_string().clone(), None);
                    let file = File::create(blob.raw_bytes().to_vec(), Utf16String::from_ascii(b"blob"), &options);
                    allocate(vm, |_| file)
                }
            };

            // 2. If filename is given, then set value to a new File object, representing the same bytes, whose name
            //    attribute is filename.
            let file = match filename {
                Some(filename) => {
                    let blob = file.parent();
                    let options = file_property_bag(blob.type_string().clone(), Some(file.last_modified_value()));
                    let file = File::create(blob.raw_bytes().to_vec(), filename.into_utf16_string(), &options);
                    allocate(vm, |_| file)
                }
                None => file,
            };

            FormDataEntryValue::File(file)
        }
    };

    // 4. Return an entry whose name is name and whose value is value.
    (name, value)
}

pub(crate) fn file_property_bag(r#type: Utf16String, last_modified: Option<i64>) -> FilePropertyBag {
    FilePropertyBag {
        parent: BlobPropertyBag {
            endings: EndingType::Transparent,
            r#type,
        },
        last_modified,
    }
}

#[derive(Trace)]
pub(crate) struct FormData {
    // https://xhr.spec.whatwg.org/#concept-formdata-entry-list
    entry_list: GcRefCell<Vec<Entry>>,
}

impl Wrappable for FormData {}

impl FormData {
    pub(crate) fn new(_: &DeferGc<'_>, entry_list: Vec<Entry>) -> Self {
        Self {
            entry_list: GcRefCell::new(entry_list),
        }
    }

    pub(crate) fn entry_list(&self) -> cell::Ref<'_, Vec<Entry>> {
        self.entry_list.borrow()
    }

    pub(crate) fn push_entry(&self, vm: &Vm, entry: Entry) {
        self.entry_list.borrow_mut(vm).push(entry);
    }

    // https://xhr.spec.whatwg.org/#dom-formdata
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        form: Option<CppInterface>,
        submitter: Option<CppInterface>,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. If form is given, then:
        let Some(form) = form else {
            return Ok(allocate(cx.vm(), |defer_gc| Self::new(defer_gc, Vec::new())));
        };
        let form = DomNode::of_wrapper(&form.wrapper(), NodeClassId::HTMLFormElement)
            .expect("the bindings pass the wrapper of an HTMLFormElement");
        let submitter = submitter.map(|submitter| {
            DomNode::of_wrapper(&submitter.wrapper(), NodeClassId::HTMLElement)
                .expect("the bindings pass the wrapper of an HTMLElement")
        });
        // NB: libweb_rust runs the substeps, see Rust/src/html/form_submission.rs, and constructs the entry list, whose
        //     clone is the FormData object that no one else references, which becomes this.
        // SAFETY: The nodes are live, and the bindings run on the main thread.
        match unsafe { dom_bindings::form_data_entry_list(form.cell(), submitter.as_ref().map(DomNode::cell)) } {
            // SAFETY: libweb_rust hands over the entry list.
            Ok(entry_list) => Ok(unsafe { EntryList::from_raw(entry_list) }.into_form_data()),
            Err(FormDataError::NotASubmitButton) => {
                Err(Exception::type_error("Submitter is not a valid submit button."))
            }
            Err(FormDataError::NotOwnedByForm) => Err(dom_exception(
                "NotFoundError",
                "Submitter does not belong to the provided form.",
            )),
            Err(FormDataError::ConstructingEntryList) => Err(dom_exception(
                "InvalidStateError",
                "Form element does not contain any entries.",
            )),
        }
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-append
    pub(crate) fn append(&self, cx: &BrandedCallContext<'_>, name: UsvString, value: UsvString) -> WebIdlResult<()> {
        // 1. Let value be value if given; otherwise blobValue.
        // 2. Let entry be the result of creating an entry with name, value, and filename if given.
        let entry = create_an_entry(
            cx.vm(),
            name.as_utf16_string(),
            StringOrBlob::String(value.into_utf16_string()),
            None,
        );

        // 3. Append entry to this’s entry list.
        self.entry_list.borrow_mut(cx.vm()).push(entry);
        Ok(())
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-append-blob
    pub(crate) fn append_blob(
        &self,
        cx: &BrandedCallContext<'_>,
        name: UsvString,
        blob_value: AnyBlob,
        filename: Option<UsvString>,
    ) -> WebIdlResult<()> {
        // 1. Let value be value if given; otherwise blobValue.
        // 2. Let entry be the result of creating an entry with name, value, and filename if given.
        let entry = create_an_entry(
            cx.vm(),
            name.as_utf16_string(),
            StringOrBlob::Blob(blob_value),
            filename,
        );

        // 3. Append entry to this’s entry list.
        self.entry_list.borrow_mut(cx.vm()).push(entry);
        Ok(())
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-delete
    pub(crate) fn delete(&self, cx: &BrandedCallContext<'_>, name: UsvString) -> WebIdlResult<()> {
        // The delete(name) method steps are to remove all entries whose name is name from this’s entry list.
        self.entry_list
            .borrow_mut(cx.vm())
            .retain(|(entry_name, _)| *entry_name != name);
        Ok(())
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-get
    pub(crate) fn get(&self, _: &BrandedCallContext<'_>, name: UsvString) -> WebIdlResult<Option<FormDataEntryValue>> {
        // 1. If there is no entry whose name is name in this’s entry list, then return null.
        // 2. Return the value of the first entry whose name is name from this’s entry list.
        Ok(self.value_named(&name))
    }

    pub(crate) fn value_named(&self, name: &UsvString) -> Option<FormDataEntryValue> {
        self.entry_list
            .borrow()
            .iter()
            .find(|(entry_name, _)| entry_name == name)
            .map(|(_, value)| value.clone())
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-getall
    pub(crate) fn get_all<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
        name: UsvString,
    ) -> WebIdlResult<MarkedVec<'vm, FormDataEntryValue>> {
        // 1. If there is no entry whose name is name in this’s entry list, then return the empty list.
        // 2. Return the values of all entries whose name is name, in order, from this’s entry list.
        let values = MarkedVec::new(cx.vm());
        for (_, value) in self
            .entry_list
            .borrow()
            .iter()
            .filter(|(entry_name, _)| *entry_name == name)
        {
            values.push(value.clone());
        }
        Ok(values)
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-has
    pub(crate) fn has(&self, _: &BrandedCallContext<'_>, name: UsvString) -> WebIdlResult<bool> {
        // The has(name) method steps are to return true if there is an entry whose name is name in this’s entry list; otherwise false.
        Ok(self.value_named(&name).is_some())
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-set
    pub(crate) fn set(&self, cx: &BrandedCallContext<'_>, name: UsvString, value: UsvString) -> WebIdlResult<()> {
        // 1. Let value be value if given; otherwise blobValue.
        // 2. Let entry be the result of creating an entry with name, value, and filename if given.
        let entry = create_an_entry(
            cx.vm(),
            name.as_utf16_string(),
            StringOrBlob::String(value.into_utf16_string()),
            None,
        );
        self.set_entry(cx.vm(), entry);
        Ok(())
    }

    // https://xhr.spec.whatwg.org/#dom-formdata-set-blob
    pub(crate) fn set_blob(
        &self,
        cx: &BrandedCallContext<'_>,
        name: UsvString,
        blob_value: AnyBlob,
        filename: Option<UsvString>,
    ) -> WebIdlResult<()> {
        // 1. Let value be value if given; otherwise blobValue.
        // 2. Let entry be the result of creating an entry with name, value, and filename if given.
        let entry = create_an_entry(
            cx.vm(),
            name.as_utf16_string(),
            StringOrBlob::Blob(blob_value),
            filename,
        );
        self.set_entry(cx.vm(), entry);
        Ok(())
    }

    fn set_entry(&self, vm: &Vm, entry: Entry) {
        let mut entry_list = self.entry_list.borrow_mut(vm);

        // 3. If there are entries in this’s entry list whose name is name, then replace the first such entry with entry
        //    and remove the others.
        if let Some(first) = entry_list.iter().position(|(entry_name, _)| *entry_name == entry.0) {
            let mut index = 0;
            entry_list.retain(|(entry_name, _)| {
                let keep = index <= first || *entry_name != entry.0;
                index += 1;
                keep
            });
            entry_list[first] = entry;
        }
        // 4. Otherwise, append entry to this’s entry list.
        else {
            entry_list.push(entry);
        }
    }
}

// NB: The conversion of a FormDataEntryValue to a JS value is in the generated bindings.
#[cfg(web_idl_bindings)]
impl crate::bindings::iterable::PairIterable for FormData {
    type Key = UsvString;
    type Value = FormDataEntryValue;
    type Target = Ref<FormData>;

    fn iteration_target(
        _: &BrandedCallContext<'_>,
        wrapper: libjs_rust::api::Gc<libjs_rust::api::Object>,
        _: crate::bindings::iterable::IterationKind,
    ) -> Self::Target {
        crate::bindings::interface::implementation_of(wrapper)
    }

    fn value_pairs_to_iterate_over(
        target: &Self::Target,
    ) -> impl core::ops::Deref<Target = [(UsvString, FormDataEntryValue)]> + '_ {
        // The value pairs to iterate over are this’s entry list’s entries with the key being the name and the value
        // being the value.
        cell::Ref::map(target.entry_list.borrow(), Vec::as_slice)
    }
}
