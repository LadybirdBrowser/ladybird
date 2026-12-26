/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::descriptor_metadata::{
    CUSTOM_DESCRIPTOR_ID, DescriptorShorthand, descriptor_metadata, descriptor_shorthand,
};
use crate::css::serialize::{
    SerializationMode, StringUnits, TextSink, serialize_an_identifier, serialize_style_value,
    shorthand_value_of_longhands,
};
use crate::css::static_data::StaticArc;
use crate::css::style_compute::expand_shorthands_with;
use crate::css::style_value::RetainedStyleValueData;
use crate::css::style_value_arc::StyleValueArc;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct DescriptorData {
    pub name: CssString,
    pub id: u8,
    pub important: bool,
    pub value: StyleValueArc,
}

impl DescriptorData {
    pub(crate) fn expand(self, at_rule: u8, mut emit: impl FnMut(Self)) {
        let Some(shorthand) = descriptor_shorthand(at_rule, self.id) else {
            emit(self);
            return;
        };
        // NB: Use the same expansion as property declarations, including CSS-wide keywords.
        let value = RetainedStyleValueData::from_arc(self.value);
        expand_shorthands_with(shorthand.property_id, &value, false, &mut |property, value, _| {
            let Some(longhand) = shorthand
                .longhands
                .iter()
                .find(|longhand| longhand.property_id == property)
            else {
                return;
            };
            emit(Self {
                id: longhand.descriptor_id,
                important: self.important,
                name: CssString::from_utf16(&longhand.name.encode_utf16().collect::<Vec<_>>()),
                value: value.clone().into_arc(),
            });
        });
    }
}

#[derive(Clone, Default)]
pub struct DescriptorBlockData {
    pub descriptors: crate::css::thin_slice::ThinSlice<DescriptorData>,
}

impl DescriptorBlockData {
    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
    pub(crate) fn shorthand_value(&self, shorthand: &DescriptorShorthand) -> Option<TextSink> {
        let mut values = Vec::with_capacity(shorthand.longhands.len());
        let mut important = None;
        for longhand in shorthand.longhands {
            let declaration = self
                .descriptors
                .iter()
                .find(|descriptor| descriptor.id == longhand.descriptor_id)?;
            if important.is_some_and(|important| important != declaration.important) {
                return None;
            }
            important = Some(declaration.important);
            values.push(RetainedStyleValueData::from_arc(declaration.value.clone()));
        }
        let value = shorthand_value_of_longhands(shorthand.property_id, values)?;
        let mut text = TextSink::new();
        serialize_style_value(&mut text, &value, SerializationMode::Normal);
        (!text.is_empty()).then_some(text)
    }

    /// The value of a descriptor of the at-rule whose descriptors these are.
    pub fn value(&self, at_rule: u8, name: &str) -> Option<&StyleValueArc> {
        let name: Vec<u16> = name.encode_utf16().collect();
        let id = descriptor_metadata(at_rule, &name)?.id;
        self.descriptors
            .iter()
            .find(|descriptor| descriptor.id == id)
            .map(|descriptor| &descriptor.value)
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DescriptorBlockData>();
};

type DescriptorBlockOwner = StaticArc<DescriptorBlockData>;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static DESCRIPTOR_OWNER_ALLOCATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

enum DescriptorBlockState {
    Immutable(StaticArc<DescriptorBlockData>),
    Mutable(Rc<RefCell<DescriptorBlockOwner>>),
}

// Native readers share immutable data without creating a mutable owner. Retained
// handles promote the same document-thread owner.
pub struct FfiDescriptorBlock {
    state: RefCell<DescriptorBlockState>,
}

impl FfiDescriptorBlock {
    /// Sets the descriptor with the id and the name to the value.
    pub fn set_value(&self, id: u8, name: &[u16], value: StyleValueArc) {
        let descriptor = DescriptorData {
            name: CssString::from_utf16(name),
            id,
            important: false,
            value,
        };
        self.mutate(|data| {
            if let Some(index) = data.descriptors.iter().position(|existing| existing.id == id) {
                data.descriptors[index] = descriptor;
            } else {
                data.descriptors.push(descriptor);
            }
            true
        });
    }

    pub fn data(&self) -> StaticArc<DescriptorBlockData> {
        match &*self.state.borrow() {
            DescriptorBlockState::Immutable(data) => data.clone(),
            DescriptorBlockState::Mutable(owner) => owner.borrow().clone(),
        }
    }

    pub fn new(data: StaticArc<DescriptorBlockData>) -> Self {
        Self {
            state: RefCell::new(DescriptorBlockState::Immutable(data)),
        }
    }

    fn owner(&self) -> Rc<RefCell<DescriptorBlockOwner>> {
        let mut state = self.state.borrow_mut();
        if let DescriptorBlockState::Immutable(data) = &*state {
            #[cfg(any(test, feature = "test-support"))]
            DESCRIPTOR_OWNER_ALLOCATIONS.with(|count| count.set(count.get().checked_add(1).unwrap()));
            *state = DescriptorBlockState::Mutable(Rc::new(RefCell::new(data.clone())));
        }
        let DescriptorBlockState::Mutable(owner) = &*state else {
            unreachable!()
        };
        owner.clone()
    }

    fn position(data: &DescriptorBlockData, id: u8, name: &[u16]) -> Option<usize> {
        data.descriptors
            .iter()
            .position(|existing| existing.id == id && (id != CUSTOM_DESCRIPTOR_ID || existing.name.units() == name))
    }

    pub fn get(&self, id: u8, name: &[u16]) -> Option<StyleValueArc> {
        let data = self.data();
        Self::position(&data, id, name).map(|index| data.descriptors[index].value.clone())
    }

    pub fn set(&self, descriptor: DescriptorData) -> bool {
        self.mutate(|data| {
            match Self::position(data, descriptor.id, descriptor.name.units()) {
                Some(index)
                    if data.descriptors[index].important == descriptor.important
                        && data.descriptors[index].value.as_ref() == descriptor.value.as_ref() =>
                {
                    return false;
                }
                Some(index) => data.descriptors[index] = descriptor,
                None => data.descriptors.push(descriptor),
            }
            true
        })
    }

    pub fn remove(&self, id: u8, name: &[u16]) -> bool {
        let Some(index) = Self::position(&self.data(), id, name) else {
            return false;
        };
        self.mutate(|data| {
            data.descriptors.remove(index);
            true
        })
    }

    pub fn replace(&self, data: StaticArc<DescriptorBlockData>) {
        *self.owner().borrow_mut() = data;
    }

    fn mutate(&self, mutation: impl FnOnce(&mut DescriptorBlockData) -> bool) -> bool {
        let owner = self.owner();
        let mut owner = owner.borrow_mut();
        mutation(StaticArc::make_mut(&mut owner))
    }
}

#[cfg(test)]
pub(crate) fn rust_descriptor_block_retain(block: &FfiDescriptorBlock) -> *mut FfiDescriptorBlock {
    Box::into_raw(Box::new(FfiDescriptorBlock {
        state: RefCell::new(DescriptorBlockState::Mutable(block.owner())),
    }))
}

// https://drafts.csswg.org/cssom/#serialize-a-css-declaration-block
pub(crate) fn serialize_descriptors(data: &DescriptorBlockData, shorthands: &[DescriptorShorthand]) -> TextSink {
    let mut sink = TextSink::new();
    let mut serialized = Vec::new();
    for descriptor in &data.descriptors {
        if serialized.contains(&descriptor.id) {
            continue;
        }
        if !sink.is_empty() {
            sink.push_ascii(" ");
        }
        if let Some(shorthand) = shorthands.iter().find(|shorthand| {
            shorthand
                .longhands
                .iter()
                .any(|longhand| longhand.descriptor_id == descriptor.id)
        }) && let Some(value) = data.shorthand_value(shorthand)
        {
            serialized.extend(shorthand.longhands.iter().map(|longhand| longhand.descriptor_id));
            sink.push_ascii(shorthand.name);
            sink.push_ascii(": ");
            sink.push_sink(&value);
        } else {
            serialize_an_identifier(&mut sink, &StringUnits::Utf16(descriptor.name.units()));
            sink.push_ascii(": ");
            let mut value = TextSink::new();
            serialize_style_value(&mut value, &descriptor.value, SerializationMode::Normal);
            if !value.is_ascii_whitespace() {
                sink.push_sink(&value);
            }
        }
        if descriptor.important {
            sink.push_ascii(" !important");
        }
        sink.push_ascii(";");
    }
    sink
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parser::syntax_parser::parse_shared_stylesheet;
    use crate::css::parser::value_parser::ParseContext;
    use crate::css::style_value::StyleValueData;

    #[test]
    fn descriptor_snapshots_can_be_mutated_on_a_worker() {
        let descriptor = |name: &str, value| DescriptorData {
            name: CssString::from_utf16(&name.encode_utf16().collect::<Vec<_>>()),
            id: CUSTOM_DESCRIPTOR_ID,
            important: false,
            value: StyleValueArc::new(StyleValueData::Number { value }),
        };
        let data = StaticArc::new(DescriptorBlockData {
            descriptors: [descriptor("--first", 13.0), descriptor("--色", 29.0)]
                .into_iter()
                .collect(),
        });
        let snapshot = data.clone();
        std::thread::spawn(move || {
            let block = FfiDescriptorBlock::new(data.clone());
            let second = &data.descriptors[1];
            assert!(block.set(DescriptorData {
                value: second.value.clone(),
                ..data.descriptors[0].clone()
            }));
            assert!(block.remove(second.id, second.name.units()));
            assert_eq!(block.data().descriptors.len(), 1);
            assert!(StyleValueArc::ptr_eq(
                &block.data().descriptors[0].value,
                &data.descriptors[1].value
            ));
            assert_eq!(crate::css::ffi_stats::CPP_CALLBACK_COUNT.get(), 0);
        })
        .join()
        .unwrap();
        assert_eq!(snapshot.descriptors.len(), 2);
        assert!(matches!(
            &*snapshot.descriptors[0].value,
            StyleValueData::Number { value: 13.0 }
        ));
    }

    #[test]
    fn native_descriptors_keep_readers_immutable_and_retained_handles_live() {
        let units: Vec<_> = "@font-face { font-family: 文字; src: url(font.woff); }"
            .encode_utf16()
            .collect();
        let input = crate::css::css_tokenizer::TokenizerInput::Utf16(&units);
        // All context fields are booleans, integers, or nullable pointers.
        let context = ParseContext::default();
        let parse = parse_shared_stylesheet(input, Some(&context));
        let rules = crate::css::rule::NativeRuleList::from_parsed(parse);
        let rule = rules.rule_at(0);
        let block = rule.descriptor_block();
        let snapshot = block.data();
        assert_eq!(snapshot.descriptors.len(), 2);
        assert_eq!(block.data().descriptors.len(), 2);
        let allocations = DESCRIPTOR_OWNER_ALLOCATIONS.get();
        let descriptor = &snapshot.descriptors[0];
        let value = block.get(descriptor.id, descriptor.name.units()).unwrap();
        assert!(StyleValueArc::ptr_eq(&value, &descriptor.value));
        assert_eq!(
            serialize_descriptors(&block.data(), &[]).into_utf16(),
            "font-family: 文字; src: url(\"font.woff\");"
                .encode_utf16()
                .collect::<Vec<_>>()
        );
        assert_eq!(DESCRIPTOR_OWNER_ALLOCATIONS.get(), allocations);
        assert!(matches!(*block.state.borrow(), DescriptorBlockState::Immutable(_)));
        let fork = FfiDescriptorBlock::new(block.data());
        assert!(!fork.remove(CUSTOM_DESCRIPTOR_ID, &[]));
        assert!(matches!(*block.state.borrow(), DescriptorBlockState::Immutable(_)));
        assert!(matches!(*fork.state.borrow(), DescriptorBlockState::Immutable(_)));
        assert!(StaticArc::ptr_eq(&snapshot, &fork.data()));

        let retained = unsafe { Box::from_raw(rust_descriptor_block_retain(block)) };
        assert!(Rc::ptr_eq(&block.owner(), &retained.owner()));
        assert!(retained.remove(descriptor.id, descriptor.name.units()));
        assert_eq!(block.data().descriptors.len(), 1);
        // The pinned snapshot still owns the removed descriptor.
        assert_eq!(
            descriptor.name.units(),
            "font-family".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(fork.data().descriptors.len(), 2);
        retained.replace(fork.data());
        assert_eq!(block.data().descriptors.len(), 2);
        assert!(matches!(*fork.state.borrow(), DescriptorBlockState::Immutable(_)));
        drop((rule, rules));
        let first = &snapshot.descriptors[0];
        assert!(fork.remove(first.id, &[]));
        assert!(matches!(*fork.state.borrow(), DescriptorBlockState::Mutable(_)));
        assert_eq!(fork.data().descriptors.len(), 1);
        assert_eq!(retained.data().descriptors.len(), 2);
        assert_eq!(snapshot.descriptors.len(), 2);
        drop(retained);
        assert_eq!(StaticArc::strong_count(&snapshot), 1);
        drop(snapshot);
    }
}
