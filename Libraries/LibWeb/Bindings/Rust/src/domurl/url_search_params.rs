/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! URLSearchParams, https://url.spec.whatwg.org/#interface-urlsearchparams

use core::cell::{self, RefCell};
use core::ops::Deref;
use std::borrow::Cow;

use ak::Utf16StringUnits;
use libjs_rust::api::{Gc, Object, RecordedCell, Trace, Value};
use libsnapshot_rust::Snapshot;
use liburl_rust::url::form_urlencoded;

use super::url::URL;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Ref, Wrappable, implementation_of};
use crate::bindings::iterable::{IterationKind, PairIterable};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// The union (sequence<sequence<USVString>> or record<USVString, USVString> or USVString) of
/// DOMURL/URLSearchParams.idl, whose members the bindings convert.
pub(crate) enum USVStringSequenceSequenceOrUSVStringUSVStringRecordOrUSVString {
    Sequence(Vec<Vec<UsvString>>),
    Record(Vec<(UsvString, UsvString)>),
    USVString(UsvString),
}

type Init = USVStringSequenceSequenceOrUSVStringUSVStringRecordOrUSVString;

/// A name-value tuple.
pub(crate) type Tuple = (UsvString, UsvString);

#[derive(Snapshot, Trace)]
pub(crate) struct URLSearchParams {
    // https://url.spec.whatwg.org/#concept-urlsearchparams-list
    #[gc(untraced)]
    #[snapshot("list")]
    list: RefCell<Vec<Tuple>>,
    // https://url.spec.whatwg.org/#concept-urlsearchparams-url-object
    #[snapshot("URL object")]
    url_object: RecordedCell<Option<Ref<URL>>>,
}

impl Wrappable for URLSearchParams {}

fn code_units(string: &UsvString) -> impl Iterator<Item = u16> + '_ {
    let (ascii, utf16) = match string.units() {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => (bytes, &[][..]),
        Utf16StringUnits::Utf16(code_units) => (&[][..], code_units),
    };
    ascii.iter().map(|byte| u16::from(*byte)).chain(utf16.iter().copied())
}

// https://url.spec.whatwg.org/#concept-urlencoded-string-parser
pub(crate) fn parse_search(input: &[u8]) -> Vec<Tuple> {
    // Both serialized searches and the string constructor input can have a leading '?'.
    let input = input.strip_prefix(b"?").unwrap_or(input);
    form_urlencoded::parse_with(input, |text| UsvString::from_utf8(text.as_ref()))
}

impl URLSearchParams {
    pub(crate) fn new(list: Vec<Tuple>, url_object: Option<Ref<URL>>) -> Self {
        Self {
            list: RefCell::new(list),
            url_object: RecordedCell::new(url_object),
        }
    }

    pub(crate) fn set_list(&self, list: Vec<Tuple>) {
        *self.list.borrow_mut() = list;
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-urlsearchparams
    pub(crate) fn construct(_: &BrandedCallContext<'_>, init: Init) -> WebIdlResult<Self> {
        // 1. If init is a string and starts with U+003F (?), then remove the first code point from init.
        //    This is handled by parse_search while the input is borrowed.
        // 2. Initialize this with init.
        Ok(Self::new(Self::initialize(init)?, None))
    }

    // https://url.spec.whatwg.org/#urlsearchparams-initialize
    fn initialize(init: Init) -> WebIdlResult<Vec<Tuple>> {
        match init {
            // 1. If init is a sequence, then for each innerSequence of init:
            Init::Sequence(sequence) => sequence
                .into_iter()
                .map(|inner_sequence| {
                    // 1. If innerSequence's size is not 2, then throw a TypeError.
                    let [name, value]: [UsvString; 2] = inner_sequence
                        .try_into()
                        .map_err(|_| Exception::type_error("Expected each pair to contain exactly 2 items"))?;

                    // 2. Append (innerSequence[0], innerSequence[1]) to query's list.
                    Ok((name, value))
                })
                .collect(),
            // 2. Otherwise, if init is a record, then for each name → value of init, append (name, value) to query's
            //    list.
            Init::Record(record) => Ok(record),
            // 3. Otherwise:
            //     1. Assert: init is a string.
            //     2. Set query's list to the result of parsing init.
            Init::USVString(string) => Ok(match string.units() {
                Utf16StringUnits::Ascii(bytes) => parse_search(bytes),
                _ => parse_search(string.to_utf8().as_bytes()),
            }),
        }
    }

    // https://url.spec.whatwg.org/#concept-urlsearchparams-update
    fn update(&self) {
        // 1. If query's URL object is null, then return.
        let Some(url_object) = self.url_object.get() else {
            return;
        };

        // 2. Let serializedQuery be the serialization of query's list.
        self.with_serialization(|text| {
            // 3. If serializedQuery is the empty string, then set serializedQuery to null.
            let serialized_query = (!text.is_empty()).then_some(text.as_ref());

            // 4. Set query's URL object's URL's query to serializedQuery.
            url_object.set_query(serialized_query);
        });
    }

    // https://url.spec.whatwg.org/#concept-urlencoded-serializer
    fn with_serialization<T>(&self, consume: impl FnOnce(Cow<'_, str>) -> T) -> T {
        let list = self.list.borrow();
        form_urlencoded::serialize_utf16_with(list.iter().map(|(name, value)| (name.units(), value.units())), consume)
    }

    pub(crate) fn serialize(&self) -> String {
        self.with_serialization(|text| text.into_owned())
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-size
    pub(crate) fn size(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The size getter steps are to return this's list's size.
        Ok(u32::try_from(self.list.borrow().len()).unwrap_or(u32::MAX))
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-append
    pub(crate) fn append(&self, _: &BrandedCallContext<'_>, name: UsvString, value: UsvString) -> WebIdlResult<()> {
        // 1. Append (name, value) to this's list.
        self.list.borrow_mut().push((name, value));

        // 2. Update this.
        self.update();
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-delete
    pub(crate) fn delete(
        &self,
        _: &BrandedCallContext<'_>,
        name: UsvString,
        value: Option<UsvString>,
    ) -> WebIdlResult<()> {
        match value {
            // 1. If value is given, then remove all tuples whose name is name and value is value from this's list.
            Some(value) => self
                .list
                .borrow_mut()
                .retain(|(tuple_name, tuple_value)| *tuple_name != name || *tuple_value != value),
            // 2. Otherwise, remove all tuples whose name is name from this's list.
            None => self.list.borrow_mut().retain(|(tuple_name, _)| *tuple_name != name),
        }

        // 3. Update this.
        self.update();
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-get
    pub(crate) fn get(&self, _: &BrandedCallContext<'_>, name: UsvString) -> WebIdlResult<Option<UsvString>> {
        // The get(name) method steps are to return the value of the first tuple whose name is name in this's list, if
        // there is such a tuple; otherwise null.
        Ok(self
            .list
            .borrow()
            .iter()
            .find(|(tuple_name, _)| *tuple_name == name)
            .map(|(_, tuple_value)| tuple_value.clone()))
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-getall
    pub(crate) fn get_all(&self, _: &BrandedCallContext<'_>, name: UsvString) -> WebIdlResult<Vec<UsvString>> {
        // The getAll(name) method steps are to return the values of all tuples whose name is name in this's list, in
        // list order; otherwise the empty sequence.
        Ok(self
            .list
            .borrow()
            .iter()
            .filter(|(tuple_name, _)| *tuple_name == name)
            .map(|(_, tuple_value)| tuple_value.clone())
            .collect())
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-has
    pub(crate) fn has(
        &self,
        _: &BrandedCallContext<'_>,
        name: UsvString,
        value: Option<UsvString>,
    ) -> WebIdlResult<bool> {
        let list = self.list.borrow();
        match value {
            // 1. If value is given and there is a tuple whose name is name and value is value in this's list, then
            //    return true.
            Some(value)
                if list
                    .iter()
                    .any(|(tuple_name, tuple_value)| *tuple_name == name && *tuple_value == value) =>
            {
                return Ok(true);
            }
            // 2. If value is not given and there is a tuple whose name is name in this's list, then return true.
            None if list.iter().any(|(tuple_name, _)| *tuple_name == name) => return Ok(true),
            _ => {}
        }

        // 3. Return false.
        Ok(false)
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-set
    pub(crate) fn set(&self, _: &BrandedCallContext<'_>, name: UsvString, value: UsvString) -> WebIdlResult<()> {
        {
            let mut list = self.list.borrow_mut();

            // 1. If this's list contains any tuples whose name is name, then set the value of the first such tuple
            //    to value and remove the others.
            if list.iter().any(|(tuple_name, _)| *tuple_name == name) {
                let mut is_first = true;
                list.retain_mut(|(tuple_name, tuple_value)| {
                    if *tuple_name != name {
                        return true;
                    }
                    if is_first {
                        is_first = false;
                        *tuple_value = value.clone();
                        return true;
                    }
                    false
                });
            }
            // 2. Otherwise, append (name, value) to this's list.
            else {
                list.push((name, value));
            }
        }

        // 3. Update this.
        self.update();
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-urlsearchparams-sort
    pub(crate) fn sort(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. Set this's list to the result of sorting in ascending order this's list, with a being less than b if a's
        //    name is code unit less than b's name.
        self.list
            .borrow_mut()
            .sort_by(|(a_name, _), (b_name, _)| code_units(a_name).cmp(code_units(b_name)));

        // 2. Update this.
        self.update();
        Ok(())
    }

    // https://url.spec.whatwg.org/#urlsearchparams-stringification-behavior
    pub(crate) fn to_string(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The stringification behavior steps are to return the serialization of this's list.
        self.with_serialization(|text| super::url::js_string(cx.vm(), text.as_bytes()))
    }
}

impl PairIterable for URLSearchParams {
    type Key = UsvString;
    type Value = UsvString;
    type Target = Ref<URLSearchParams>;

    fn iteration_target(_: &BrandedCallContext<'_>, wrapper: Gc<Object>, _: IterationKind) -> Self::Target {
        implementation_of(wrapper)
    }

    // https://url.spec.whatwg.org/#ref-for-dfn-value-pairs-to-iterate-over
    fn value_pairs_to_iterate_over(target: &Self::Target) -> impl Deref<Target = [(UsvString, UsvString)]> + '_ {
        // The value pairs to iterate over are this's list's tuples with the key being the name and the value being the
        // value.
        cell::Ref::map(target.list.borrow(), Vec::as_slice)
    }
}
