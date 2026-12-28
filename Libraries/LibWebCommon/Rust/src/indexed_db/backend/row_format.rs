/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use ak::Utf16View;

use super::store::KeyPath;
use crate::indexed_db::Name;
use crate::indexed_db::key::{Key, KeyType, KeyValue};

// These bytes belong to the profile format, independently of IPC. Integers and UTF-16 code units are little-endian;
// lengths count elements and occupy four bytes. Changing this encoding requires a new format and a migration.
pub(super) const FORMAT: u32 = 1;
const MAX_KEY_DEPTH: usize = 1024;

pub(super) trait Row: Sized {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()>;
    fn read(input: &mut &[u8]) -> Option<Self>;
}

pub(super) fn encode<T: Row>(value: &T) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    value.write(&mut bytes)?;
    Some(bytes)
}

pub(super) fn decode<T: Row>(mut input: &[u8]) -> Option<T> {
    let value = T::read(&mut input)?;
    input.is_empty().then_some(value)
}

fn take<'a>(input: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
    let (head, tail) = input.split_at_checked(count)?;
    *input = tail;
    Some(head)
}

macro_rules! integer {
    ($type:ty) => {
        impl Row for $type {
            fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
                bytes.extend_from_slice(&self.to_le_bytes());
                Some(())
            }

            fn read(input: &mut &[u8]) -> Option<Self> {
                Some(Self::from_le_bytes(
                    take(input, size_of::<Self>())?.try_into().ok()?,
                ))
            }
        }
    };
}

integer!(u8);
integer!(u32);
integer!(u64);

impl Row for bool {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        u8::from(*self).write(bytes)
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        match u8::read(input)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl<T: Row> Row for Option<T> {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        self.is_some().write(bytes)?;
        if let Some(value) = self {
            value.write(bytes)?;
        }
        Some(())
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        Some(if bool::read(input)? {
            Some(T::read(input)?)
        } else {
            None
        })
    }
}

fn write_length(count: usize, bytes: &mut Vec<u8>) -> Option<()> {
    u32::try_from(count).ok()?.write(bytes)
}

fn read_length(input: &mut &[u8], minimum_size: usize) -> Option<usize> {
    let count = usize::try_from(u32::read(input)?).ok()?;
    (count <= input.len() / minimum_size).then_some(count)
}

impl<T: Row> Row for Vec<T> {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        write_length(self.len(), bytes)?;
        for value in self {
            value.write(bytes)?;
        }
        Some(())
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        let count = read_length(input, 1)?;
        let mut values = Vec::new();
        for _ in 0..count {
            values.push(T::read(input)?);
        }
        Some(values)
    }
}

fn write_string(view: Utf16View<'_>, bytes: &mut Vec<u8>) -> Option<()> {
    let count = u32::try_from(view.len()).ok()?;
    let latin1 = view.fits_in_latin1();
    let source = view.as_storage_bytes();
    bytes.reserve(5 + if latin1 { view.len() } else { source.len() });
    latin1.write(bytes)?;
    count.write(bytes)?;
    match view {
        Utf16View::Utf16(units) if latin1 => bytes.extend(units.iter().map(|&unit| unit as u8)),
        #[cfg(target_endian = "big")]
        Utf16View::Utf16(units) => bytes.extend(units.iter().copied().flat_map(u16::to_le_bytes)),
        _ => bytes.extend_from_slice(source),
    }
    Some(())
}

enum StringBytes<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [[u8; 2]]),
}

fn read_string<'a>(input: &mut &'a [u8]) -> Option<StringBytes<'a>> {
    if bool::read(input)? {
        let count = read_length(input, 1)?;
        Some(StringBytes::Latin1(take(input, count)?))
    } else {
        let count = read_length(input, 2)?;
        Some(StringBytes::Utf16(take(input, count * 2)?.as_chunks::<2>().0))
    }
}

impl Row for Name {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        write_string(Utf16View::Utf16(&self.0), bytes)
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        Some(Self(match read_string(input)? {
            StringBytes::Latin1(bytes) => Utf16View::Latin1(bytes).to_utf16(),
            StringBytes::Utf16(units) => units.iter().copied().map(u16::from_le_bytes).collect(),
        }))
    }
}

impl Row for ak::Utf16String {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        write_string(Utf16View::from(self.as_units()), bytes)
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        match read_string(input)? {
            StringBytes::Latin1(bytes) if bytes.len() <= ak::MAX_LENGTH_IN_CODE_UNITS => Some(Self::from_latin1(bytes)),
            StringBytes::Utf16(units) if units.len() <= ak::MAX_LENGTH_IN_CODE_UNITS => {
                #[cfg(target_endian = "little")]
                let string = Self::from_utf16_ne_bytes(units);
                #[cfg(target_endian = "big")]
                let string = Self::from_utf16(&units.iter().copied().map(u16::from_le_bytes).collect::<Vec<_>>());
                Some(string)
            }
            _ => None,
        }
    }
}

impl Row for KeyPath {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::String(path) => {
                0u8.write(bytes)?;
                path.write(bytes)
            }
            Self::Sequence(paths) => {
                1u8.write(bytes)?;
                paths.write(bytes)
            }
        }
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        match u8::read(input)? {
            0 => Some(Self::String(Name::read(input)?)),
            1 => Some(Self::Sequence(Vec::read(input)?)),
            _ => None,
        }
    }
}

fn write_key(key: &Key, bytes: &mut Vec<u8>, depth: usize) -> Option<()> {
    if depth > MAX_KEY_DEPTH {
        return None;
    }
    match (key.r#type(), key.value()) {
        (KeyType::Number | KeyType::Date, KeyValue::Double(value)) if !value.is_nan() => {
            u8::from(key.r#type() == KeyType::Date).write(bytes)?;
            value.to_bits().write(bytes)
        }
        (KeyType::String, KeyValue::String(value)) => {
            2u8.write(bytes)?;
            value.write(bytes)
        }
        (KeyType::Binary, KeyValue::Bytes(value)) => {
            3u8.write(bytes)?;
            write_length(value.len(), bytes)?;
            bytes.extend_from_slice(value);
            Some(())
        }
        (KeyType::Array, KeyValue::Keys(keys)) => {
            4u8.write(bytes)?;
            write_length(keys.len(), bytes)?;
            for key in keys {
                write_key(key, bytes, depth + 1)?;
            }
            Some(())
        }
        _ => None,
    }
}

fn read_key(input: &mut &[u8], depth: usize) -> Option<Key> {
    if depth > MAX_KEY_DEPTH {
        return None;
    }
    let key = match u8::read(input)? {
        tag @ (0 | 1) => {
            let value = f64::from_bits(u64::read(input)?);
            if value.is_nan() {
                return None;
            }
            if tag == 0 {
                Key::create_number(value)
            } else {
                Key::create_date(value)
            }
        }
        2 => Key::create_string(ak::Utf16String::read(input)?),
        3 => {
            let count = read_length(input, 1)?;
            Key::create_binary(take(input, count)?.to_vec())
        }
        4 => {
            let count = read_length(input, 1)?;
            let mut keys = Vec::new();
            for _ in 0..count {
                keys.push(Rc::new(read_key(input, depth + 1)?));
            }
            Key::create_array(keys)
        }
        _ => return None,
    };
    Some(Rc::unwrap_or_clone(key))
}

impl Row for Key {
    fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
        write_key(self, bytes, 0)
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        read_key(input, 0)
    }
}

macro_rules! row {
    ($name:ident { $($field:ident: $type:ty),* $(,)? }) => {
        pub(super) struct $name {
            $(pub(super) $field: $type,)*
        }

        impl Row for $name {
            fn write(&self, bytes: &mut Vec<u8>) -> Option<()> {
                $(self.$field.write(bytes)?;)*
                Some(())
            }

            fn read(input: &mut &[u8]) -> Option<Self> {
                Some(Self { $($field: <$type>::read(input)?,)* })
            }
        }
    };
}

row!(PersistedIndex {
    id: u64,
    name: Name,
    key_path: KeyPath,
    unique: bool,
    multi_entry: bool,
});

row!(PersistedObjectStore {
    id: u64,
    name: Name,
    key_path: Option<KeyPath>,
    key_generator: Option<u64>,
    indexes: Vec<PersistedIndex>,
});

row!(PersistedDatabase {
    format: u32,
    version: u64,
    next_id: u64,
    object_stores: Vec<PersistedObjectStore>,
});

row!(PersistedIndexKeys {
    index: u64,
    keys: Vec<Key>,
});

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_bytes<T: Row>(value: &T, expected: &[u8]) {
        assert_eq!(encode(value).unwrap(), expected);
        assert_eq!(encode(&decode::<T>(expected).unwrap()).unwrap(), expected);
        for end in 0..expected.len() {
            assert!(decode::<T>(&expected[..end]).is_none());
        }
        let mut trailing = expected.to_vec();
        trailing.push(0);
        assert!(decode::<T>(&trailing).is_none());
    }

    #[test]
    fn names_keep_their_format() {
        let mut name = Name::from("");
        name.0 = vec![0, 0xff];
        assert_bytes(&name, &[1, 2, 0, 0, 0, 0, 255]);
        name.0 = vec![0x100, 0xd800];
        assert_bytes(&name, &[0, 2, 0, 0, 0, 0, 1, 0, 216]);
        assert_bytes(&Name::from(""), &[1, 0, 0, 0, 0]);
    }

    #[test]
    fn metadata_keeps_its_format() {
        let shape = PersistedDatabase {
            format: FORMAT,
            version: 5,
            next_id: 3,
            object_stores: vec![PersistedObjectStore {
                id: 1,
                name: Name::from("s"),
                key_path: Some(KeyPath::String(Name::from("id"))),
                key_generator: Some(5),
                indexes: vec![PersistedIndex {
                    id: 2,
                    name: Name::from("i"),
                    key_path: KeyPath::Sequence(vec![Name::from("a")]),
                    unique: true,
                    multi_entry: false,
                }],
            }],
        };
        assert_bytes(
            &shape,
            &[
                1, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 1,
                0, 0, 0, 115, 1, 0, 1, 2, 0, 0, 0, 105, 100, 1, 5, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0,
                0, 0, 1, 1, 0, 0, 0, 105, 1, 1, 0, 0, 0, 1, 1, 0, 0, 0, 97, 1, 0,
            ],
        );
        assert_bytes(
            &PersistedObjectStore {
                id: 1,
                name: Name::from("s"),
                key_path: None,
                key_generator: None,
                indexes: Vec::new(),
            },
            &[1, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 115, 0, 0, 0, 0, 0, 0],
        );
        assert_bytes(
            &Some(KeyPath::Sequence(vec![Name::from("a"), Name::from("b")])),
            &[1, 1, 2, 0, 0, 0, 1, 1, 0, 0, 0, 97, 1, 1, 0, 0, 0, 98],
        );
        assert_bytes(&KeyPath::Sequence(Vec::new()), &[1, 0, 0, 0, 0]);
        assert_bytes(&Some(0x0102_0304_0506_0708u64), &[1, 8, 7, 6, 5, 4, 3, 2, 1]);
    }

    #[test]
    fn keys_keep_their_format() {
        let key = Key::create_array(vec![
            Key::create_number(1.5),
            Key::create_date(-2.0),
            Key::create_string(ak::Utf16String::from_utf8("ab")),
            Key::create_binary(vec![1, 2]),
            Key::create_array(vec![Key::create_array(Vec::new())]),
        ]);
        assert_bytes(
            key.as_ref(),
            &[
                4, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 248, 63, 1, 0, 0, 0, 0, 0, 0, 0, 192, 2, 1, 2, 0, 0, 0, 97, 98, 3,
                2, 0, 0, 0, 1, 2, 4, 1, 0, 0, 0, 4, 0, 0, 0, 0,
            ],
        );
        assert_bytes(Key::create_number(-0.0).as_ref(), &[0, 0, 0, 0, 0, 0, 0, 0, 128]);
        assert_bytes(Key::create_binary(Vec::new()).as_ref(), &[3, 0, 0, 0, 0]);
        assert_bytes(
            Key::create_string(ak::Utf16String::from_latin1(&[0xe9, 0, 0xff])).as_ref(),
            &[2, 1, 3, 0, 0, 0, 0xe9, 0, 0xff],
        );
        assert_bytes(
            Key::create_string(ak::Utf16String::from_utf16(&[0xd800, 0, 0xdc00])).as_ref(),
            &[2, 0, 3, 0, 0, 0, 0, 0xd8, 0, 0, 0, 0xdc],
        );
    }

    #[test]
    fn index_keys_keep_their_format() {
        assert_bytes(
            &vec![PersistedIndexKeys {
                index: 2,
                keys: vec![Key::create_number(7.0).as_ref().clone()],
            }],
            &[
                1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 28, 64,
            ],
        );
        assert_bytes(&Vec::<PersistedIndexKeys>::new(), &[0, 0, 0, 0]);
        assert_bytes(
            &vec![PersistedIndexKeys {
                index: 1,
                keys: Vec::new(),
            }],
            &[1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        );
    }

    #[test]
    fn malformed_rows_are_rejected() {
        assert!(decode::<bool>(&[2]).is_none());
        assert!(decode::<Option<u64>>(&[2]).is_none());
        assert!(decode::<KeyPath>(&[2]).is_none());
        assert!(decode::<Name>(&[2, 0, 0, 0, 0]).is_none());
        assert!(decode::<Key>(&[5]).is_none());
        assert!(decode::<Name>(&[0, 255, 255, 255, 255]).is_none());
        assert!(decode::<Name>(&[1, 255, 255, 255, 255]).is_none());
        assert!(decode::<Name>(&[0, 1, 0, 0, 0, 0]).is_none());
        assert!(decode::<Key>(&[3, 255, 255, 255, 255]).is_none());
        assert!(decode::<Key>(&[4, 255, 255, 255, 255]).is_none());
        assert!(decode::<Vec<PersistedIndexKeys>>(&[255, 255, 255, 255]).is_none());
        for tag in [0, 1] {
            assert!(decode::<Key>(&[tag, 0, 0, 0, 0, 0, 0, 248, 127]).is_none());
        }
        let mut nested = [4, 1, 0, 0, 0].repeat(MAX_KEY_DEPTH + 1);
        nested.extend_from_slice(&[4, 0, 0, 0, 0]);
        assert!(decode::<Key>(&nested).is_none());
    }
}
