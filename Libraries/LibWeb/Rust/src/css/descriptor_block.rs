/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::descriptor_metadata::CUSTOM_DESCRIPTOR_ID;
use crate::css::ffi_support::{FfiUtf16View, OwnedBox};
use crate::css::serialize::{SerializationMode, StringUnits, TextSink, serialize_an_identifier, serialize_style_value};
use crate::css::style_value::StyleValueData;
use crate::css::style_value_arc::StyleValueArc;
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct DescriptorData {
    pub(crate) name: CssString,
    pub(crate) id: u8,
    pub(crate) value: StyleValueArc,
}

#[derive(Clone, Default)]
pub(crate) struct DescriptorBlockData {
    pub(crate) descriptors: crate::css::thin_slice::ThinSlice<DescriptorData>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DescriptorBlockData>();
};

type DescriptorBlockOwner = Arc<DescriptorBlockData>;

#[cfg(test)]
thread_local! {
    pub(crate) static DESCRIPTOR_OWNER_ALLOCATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

enum DescriptorBlockState {
    Immutable(Arc<DescriptorBlockData>),
    Mutable(Rc<RefCell<DescriptorBlockOwner>>),
}

// Native readers share immutable data without creating a mutable owner. Retained
// handles promote the same document-thread owner.
pub struct FfiDescriptorBlock {
    state: RefCell<DescriptorBlockState>,
}

#[repr(C)]
pub struct FfiDescriptor<'a> {
    pub name: FfiUtf16View<'a>,
    pub id: u8,
    pub value: *const c_void,
}

impl DescriptorData {
    #[cfg(test)]
    pub(crate) fn view(&self) -> FfiDescriptor<'_> {
        FfiDescriptor {
            name: FfiUtf16View::from_utf16(self.name.units()),
            id: self.id,
            value: StyleValueArc::as_ptr(&self.value).cast(),
        }
    }
}

impl FfiDescriptorBlock {
    /// Sets the descriptor with the id and the name to the value.
    pub(crate) fn set_value(&self, id: u8, name: &[u16], value: StyleValueArc) {
        let descriptor = DescriptorData {
            name: CssString::from_utf16(name),
            id,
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

    pub(crate) fn data(&self) -> Arc<DescriptorBlockData> {
        match &*self.state.borrow() {
            DescriptorBlockState::Immutable(data) => data.clone(),
            DescriptorBlockState::Mutable(owner) => owner.borrow().clone(),
        }
    }

    pub(crate) fn new(data: Arc<DescriptorBlockData>) -> Self {
        Self {
            state: RefCell::new(DescriptorBlockState::Immutable(data)),
        }
    }

    fn owner(&self) -> Rc<RefCell<DescriptorBlockOwner>> {
        let mut state = self.state.borrow_mut();
        if let DescriptorBlockState::Immutable(data) = &*state {
            #[cfg(test)]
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

    pub(crate) fn get(&self, id: u8, name: &[u16]) -> Option<StyleValueArc> {
        let data = self.data();
        Self::position(&data, id, name).map(|index| data.descriptors[index].value.clone())
    }

    pub(crate) fn set(&self, descriptor: DescriptorData) -> bool {
        self.mutate(|data| {
            match Self::position(data, descriptor.id, descriptor.name.units()) {
                Some(index) if data.descriptors[index].value.as_ref() == descriptor.value.as_ref() => return false,
                Some(index) => data.descriptors[index] = descriptor,
                None => data.descriptors.push(descriptor),
            }
            true
        })
    }

    pub(crate) fn remove(&self, id: u8, name: &[u16]) -> bool {
        let Some(index) = Self::position(&self.data(), id, name) else {
            return false;
        };
        self.mutate(|data| {
            data.descriptors.remove(index);
            true
        })
    }

    pub(crate) fn replace(&self, data: Arc<DescriptorBlockData>) {
        *self.owner().borrow_mut() = data;
    }

    fn mutate(&self, mutation: impl FnOnce(&mut DescriptorBlockData) -> bool) -> bool {
        let owner = self.owner();
        let mut owner = owner.borrow_mut();
        mutation(Arc::make_mut(&mut owner))
    }
}

unsafe fn descriptor_from_view(view: &FfiDescriptor) -> DescriptorData {
    let name = CssString::from_utf16(&view.name.to_utf16().unwrap());
    assert!(!view.value.is_null());
    let value = view.value.cast::<StyleValueData>();
    let value = unsafe {
        StyleValueArc::increment_strong_count(value);
        StyleValueArc::from_raw(value)
    };
    DescriptorData {
        name,
        id: view.id,
        value,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_descriptor_block_retain(block: &FfiDescriptorBlock) -> *mut FfiDescriptorBlock {
    Box::into_raw(Box::new(FfiDescriptorBlock {
        state: RefCell::new(DescriptorBlockState::Mutable(block.owner())),
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_descriptor_block_destroy(block: OwnedBox<FfiDescriptorBlock>) {
    drop(block);
}

// The block owns the returned value until its next mutation.
#[unsafe(no_mangle)]
pub extern "C" fn rust_descriptor_block_get(
    block: &FfiDescriptorBlock,
    id: u8,
    name: FfiUtf16View,
) -> *const StyleValueData {
    let name = name.units().unwrap();
    block
        .data()
        .descriptors
        .iter()
        .find(|descriptor| {
            descriptor.id == id
                && (id != CUSTOM_DESCRIPTOR_ID
                    || (descriptor.name.units().len() == name.len()
                        && descriptor
                            .name
                            .units()
                            .iter()
                            .enumerate()
                            .all(|(index, unit)| *unit == name.code_unit_at(index))))
        })
        .map_or(std::ptr::null(), |descriptor| StyleValueArc::as_ptr(&descriptor.value))
}

pub(crate) fn serialize_descriptors(data: &DescriptorBlockData) -> TextSink {
    let mut sink = TextSink::new();
    for (index, descriptor) in data.descriptors.iter().enumerate() {
        if index != 0 {
            sink.push_ascii(" ");
        }
        // AD-HOC: Descriptors have no shorthand serialization or important flags.
        // Escape names consistently with serialize a CSS declaration.
        serialize_an_identifier(&mut sink, &StringUnits::Utf16(descriptor.name.units()));
        sink.push_ascii(": ");
        let mut value = TextSink::new();
        serialize_style_value(&mut value, &descriptor.value, SerializationMode::Normal);
        if !value.is_ascii_whitespace() {
            sink.push_sink(&value);
        }
        sink.push_ascii(";");
    }
    sink
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_descriptor_block_set(block: &mut FfiDescriptorBlock, descriptor: &FfiDescriptor) -> bool {
    block.set(unsafe { descriptor_from_view(descriptor) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parser::syntax_parser::parse_shared_stylesheet;
    use crate::css::parser::value_parser::ParseContext;
    use crate::css::rule::rust_rule_payload;

    #[test]
    fn descriptor_snapshots_can_be_mutated_on_a_worker() {
        let descriptor = |name: &str, value| DescriptorData {
            name: CssString::from_utf16(&name.encode_utf16().collect::<Vec<_>>()),
            id: CUSTOM_DESCRIPTOR_ID,
            value: StyleValueArc::new(StyleValueData::Number { value }),
        };
        let data = Arc::new(DescriptorBlockData {
            descriptors: [descriptor("--first", 13.0), descriptor("--色", 29.0)]
                .into_iter()
                .collect(),
        });
        let snapshot = data.clone();
        std::thread::spawn(move || {
            let mut block = FfiDescriptorBlock::new(data.clone());
            let mut first = data.descriptors[0].view();
            first.value = StyleValueArc::as_ptr(&data.descriptors[1].value).cast();
            assert!(unsafe { rust_descriptor_block_set(&mut block, &first) });
            let second = data.descriptors[1].view();
            assert!(block.remove(second.id, &second.name.to_utf16().unwrap()));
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
        let block = unsafe { &*rust_rule_payload(&rule).descriptors };
        let snapshot = block.data();
        let old_data = Arc::downgrade(&snapshot);
        assert_eq!(snapshot.descriptors.len(), 2);
        assert_eq!(block.data().descriptors.len(), 2);
        let allocations = DESCRIPTOR_OWNER_ALLOCATIONS.get();
        let descriptor = snapshot.descriptors[0].view();
        let value = rust_descriptor_block_get(block, descriptor.id, descriptor.name);
        assert_eq!(value.cast(), descriptor.value);
        assert_eq!(
            serialize_descriptors(&block.data()).into_utf16(),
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
        assert!(Arc::ptr_eq(&snapshot, &fork.data()));

        let retained = unsafe { Box::from_raw(rust_descriptor_block_retain(block)) };
        assert!(Rc::ptr_eq(&block.owner(), &retained.owner()));
        let descriptor = snapshot.descriptors[0].view();
        assert!(retained.remove(descriptor.id, &descriptor.name.to_utf16().unwrap()));
        assert_eq!(block.data().descriptors.len(), 1);
        // The pinned snapshot still owns the removed descriptor.
        assert_eq!(
            descriptor.name.to_utf16().unwrap(),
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
        drop(snapshot);
        assert!(old_data.upgrade().is_none());
    }
}
