/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reads the files of a ZIP archive, as a packed extension is, without unpacking it.
//!
//! The archive is untrusted, so it is read strictly: anything that this reader does not take apart in exactly one way
//! makes the whole archive invalid, rather than some of its files. Zip64, archives that span disks, encryption and
//! compression methods other than stored and deflate are refused. Every length and offset is checked against the
//! archive, the records of the files may not overlap, and the sizes that the central directory gives are kept to
//! limits, which reading a file checks again as it decompresses.
//!
//! The names of the files are looked up as they are, case and all, and never reach a file system. A name must be UTF-8
//! and made of segments separated by "/", none of them empty, "." or "..", and none with "\" or NUL in it. A name may
//! not be given twice, nor name both a file and a directory.

use std::collections::{HashMap, HashSet};
use std::fmt;

use libcompress_rust::{Decompressor, Format};

/// The longest archive that the browser reads.
pub const MAX_ARCHIVE_LENGTH: u64 = 128 * 1024 * 1024;
/// The most entries that an archive may have.
pub const MAX_ENTRY_COUNT: usize = 20_000;
/// The longest name of an entry, in bytes.
pub const MAX_NAME_LENGTH: usize = 1024;
/// The longest file of an archive, once it is decompressed.
pub const MAX_FILE_LENGTH: u64 = 64 * 1024 * 1024;
/// The most bytes that the files of an archive may decompress to together.
pub const MAX_TOTAL_LENGTH: u64 = 512 * 1024 * 1024;
/// How many times larger than it is a file may decompress to, if it decompresses to more than SMALL_FILE_LENGTH.
pub const MAX_COMPRESSION_RATIO: u64 = 200;
const SMALL_FILE_LENGTH: u64 = 64 * 1024;

const END_OF_CENTRAL_DIRECTORY_SIGNATURE: u32 = 0x0605_4b50;
const END_OF_CENTRAL_DIRECTORY_LENGTH: usize = 22;
const ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR_LENGTH: usize = 20;
const CENTRAL_DIRECTORY_HEADER_SIGNATURE: u32 = 0x0201_4b50;
const CENTRAL_DIRECTORY_HEADER_LENGTH: usize = 46;
const LOCAL_FILE_HEADER_SIGNATURE: u32 = 0x0403_4b50;
const LOCAL_FILE_HEADER_LENGTH: usize = 30;
const ZIP64_EXTRA_FIELD_ID: u16 = 0x0001;

const FLAG_ENCRYPTED: u16 = 1 << 0;
const FLAG_DATA_DESCRIPTOR: u16 = 1 << 3;
const FLAG_STRONG_ENCRYPTION: u16 = 1 << 6;
const FLAG_ENCRYPTED_CENTRAL_DIRECTORY: u16 = 1 << 13;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

/// Why an archive, or a file of it, cannot be read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ArchiveError {
    /// The archive is not a ZIP archive that this reader takes apart in one way.
    Invalid(&'static str),
    /// The archive uses something that this reader does not read.
    Unsupported(&'static str),
    /// The archive is larger than one of the limits.
    TooLarge(&'static str),
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => write!(formatter, "Not a valid ZIP archive: {reason}"),
            Self::Unsupported(what) => write!(formatter, "The archive uses {what}, which is not supported"),
            Self::TooLarge(what) => write!(formatter, "The archive is too large: {what}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Method {
    Stored,
    Deflate,
}

#[derive(Debug)]
struct Entry {
    data_offset: usize,
    compressed_length: usize,
    length: u64,
    method: Method,
    crc32: u32,
}

/// A ZIP archive in memory, with an index of its files.
#[derive(Debug)]
pub struct ZipArchive {
    bytes: Vec<u8>,
    files: HashMap<String, Entry>,
    /// The names of the files, and of the directories that have entries of their own with a "/" after them, in order. A
    /// directory is there if a name starts with its name and a "/", so the directories that no entry names need not be
    /// kept, which an archive of deep paths could make many of.
    sorted_names: Vec<String>,
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    Some(u16::from_le_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    Some(u32::from_le_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

fn truncated() -> ArchiveError {
    ArchiveError::Invalid("a record is cut off")
}

// Whether the name is a path of segments separated by "/", none of them empty, "." or "..", and none with "\" or NUL.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', '\0'])
        && name
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

// Whether the extra field of a central directory header has a Zip64 field in it. Fails if it is not a list of fields.
fn has_zip64_extra_field(mut extra: &[u8]) -> Result<bool, ArchiveError> {
    while !extra.is_empty() {
        let (Some(id), Some(length)) = (u16_at(extra, 0), u16_at(extra, 2)) else {
            return Err(ArchiveError::Invalid("an extra field is cut off"));
        };
        if id == ZIP64_EXTRA_FIELD_ID {
            return Ok(true);
        }
        let Some(rest) = extra.get(4 + usize::from(length)..) else {
            return Err(ArchiveError::Invalid("an extra field is cut off"));
        };
        extra = rest;
    }
    Ok(false)
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 != 0 {
                0xedb8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

// The CRC-32 that ZIP archives use, of ISO 3309.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, byte| {
        CRC32_TABLE[usize::from((crc as u8) ^ byte)] ^ (crc >> 8)
    })
}

const DATA_DESCRIPTOR_SIGNATURE: u32 = 0x0807_4b50;
const DATA_DESCRIPTOR_LENGTH: usize = 12;

// The end of the data descriptor that starts at the offset, with or without its optional signature, which must give the
// CRC-32 and the lengths that the central directory does.
fn data_descriptor_end(bytes: &[u8], offset: usize, central_values: (u32, u32, u32)) -> Result<usize, ArchiveError> {
    let values_at = |offset: usize| {
        Some((
            u32_at(bytes, offset)?,
            u32_at(bytes, offset + 4)?,
            u32_at(bytes, offset + 8)?,
        ))
    };
    // NB: Without the signature, the CRC-32 comes first, and it can be equal to the signature, so both are tried.
    if u32_at(bytes, offset) == Some(DATA_DESCRIPTOR_SIGNATURE) && values_at(offset + 4) == Some(central_values) {
        return Ok(offset + 4 + DATA_DESCRIPTOR_LENGTH);
    }
    if values_at(offset) == Some(central_values) {
        return Ok(offset + DATA_DESCRIPTOR_LENGTH);
    }
    Err(ArchiveError::Invalid(
        "a data descriptor differs from its central header",
    ))
}

// Finds the end of central directory record, which is the last one whose comment ends where the archive does.
fn find_end_of_central_directory(bytes: &[u8]) -> Result<usize, ArchiveError> {
    let last = bytes
        .len()
        .checked_sub(END_OF_CENTRAL_DIRECTORY_LENGTH)
        .ok_or(ArchiveError::Invalid("there is no end of central directory record"))?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let mut candidates = (first..=last).rev().filter(|&offset| {
        u32_at(bytes, offset) == Some(END_OF_CENTRAL_DIRECTORY_SIGNATURE)
            && u16_at(bytes, offset + 20).is_some_and(|comment_length| {
                offset + END_OF_CENTRAL_DIRECTORY_LENGTH + usize::from(comment_length) == bytes.len()
            })
    });
    let end = candidates
        .next()
        .ok_or(ArchiveError::Invalid("there is no end of central directory record"))?;
    // NB: A record inside the comment of another one that also ends where the archive does would make readers that
    //     search differently see different files.
    if candidates.next().is_some() {
        return Err(ArchiveError::Invalid("there are two end of central directory records"));
    }
    Ok(end)
}

impl ZipArchive {
    /// Indexes the archive, which must be no longer than MAX_ARCHIVE_LENGTH.
    pub fn new(bytes: Vec<u8>) -> Result<Self, ArchiveError> {
        if bytes.len() as u64 > MAX_ARCHIVE_LENGTH {
            return Err(ArchiveError::TooLarge("the archive is longer than the browser reads"));
        }
        let end = find_end_of_central_directory(&bytes)?;
        let field16 = |offset| u16_at(&bytes, end + offset).ok_or_else(truncated);
        let field32 = |offset| u32_at(&bytes, end + offset).ok_or_else(truncated);
        let (disk, central_directory_disk) = (field16(4)?, field16(6)?);
        let (entries_on_disk, entry_count) = (field16(8)?, field16(10)?);
        let (central_directory_length, central_directory_offset) = (field32(12)?, field32(16)?);
        if [disk, central_directory_disk, entries_on_disk, entry_count].contains(&u16::MAX)
            || [central_directory_length, central_directory_offset].contains(&u32::MAX)
        {
            return Err(ArchiveError::Unsupported("Zip64"));
        }
        if disk != 0 || central_directory_disk != 0 || entries_on_disk != entry_count {
            return Err(ArchiveError::Unsupported("more than one disk"));
        }
        let entry_count = usize::from(entry_count);
        if entry_count > MAX_ENTRY_COUNT {
            return Err(ArchiveError::TooLarge("the archive has too many entries"));
        }
        let central_directory_offset = central_directory_offset as usize;
        if central_directory_offset.checked_add(central_directory_length as usize) != Some(end) {
            // NB: Zip64 puts a locator record between the central directory and the end record.
            if end >= ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR_LENGTH
                && u32_at(&bytes, end - ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR_LENGTH)
                    == Some(ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR_SIGNATURE)
            {
                return Err(ArchiveError::Unsupported("Zip64"));
            }
            return Err(ArchiveError::Invalid(
                "the central directory does not end where its end record starts",
            ));
        }

        let mut files = HashMap::new();
        let mut directories = HashSet::new();
        // The start of the local header and the end of the data of each entry, so that no two can overlap.
        let mut records = Vec::with_capacity(entry_count);
        let mut total_length = 0u64;
        let mut offset = central_directory_offset;
        for _ in 0..entry_count {
            if u32_at(&bytes, offset) != Some(CENTRAL_DIRECTORY_HEADER_SIGNATURE) {
                return Err(ArchiveError::Invalid("a central directory header is missing"));
            }
            let header = offset;
            let field16 = |field| u16_at(&bytes, header + field).ok_or_else(truncated);
            let field32 = |field| u32_at(&bytes, header + field).ok_or_else(truncated);
            let (flags, raw_method, crc32) = (field16(8)?, field16(10)?, field32(16)?);
            let (compressed_length, length) = (field32(20)?, field32(24)?);
            let (name_length, extra_length, comment_length) = (field16(28)?, field16(30)?, field16(32)?);
            let (start_disk, local_header_offset) = (field16(34)?, field32(42)?);

            let name_start = header + CENTRAL_DIRECTORY_HEADER_LENGTH;
            let extra_start = name_start + usize::from(name_length);
            let next = extra_start + usize::from(extra_length) + usize::from(comment_length);
            if next > end {
                return Err(ArchiveError::Invalid("a central directory header is cut off"));
            }
            let name_bytes = &bytes[name_start..extra_start];
            let extra = &bytes[extra_start..extra_start + usize::from(extra_length)];
            offset = next;

            if [compressed_length, length, local_header_offset].contains(&u32::MAX)
                || start_disk == u16::MAX
                || has_zip64_extra_field(extra)?
            {
                return Err(ArchiveError::Unsupported("Zip64"));
            }
            if start_disk != 0 {
                return Err(ArchiveError::Unsupported("more than one disk"));
            }
            if flags & (FLAG_ENCRYPTED | FLAG_STRONG_ENCRYPTION | FLAG_ENCRYPTED_CENTRAL_DIRECTORY) != 0 {
                return Err(ArchiveError::Unsupported("encryption"));
            }
            let method = match raw_method {
                METHOD_STORED => Method::Stored,
                METHOD_DEFLATE => Method::Deflate,
                _ => {
                    return Err(ArchiveError::Unsupported(
                        "a compression method other than stored and deflate",
                    ));
                }
            };
            if name_bytes.len() > MAX_NAME_LENGTH {
                return Err(ArchiveError::TooLarge("the name of an entry is too long"));
            }
            let name = std::str::from_utf8(name_bytes).map_err(|_| ArchiveError::Invalid("a name is not UTF-8"))?;

            // NB: The data of the entry is found through its local header, which must agree with the central one.
            let local_header_offset = local_header_offset as usize;
            if u32_at(&bytes, local_header_offset) != Some(LOCAL_FILE_HEADER_SIGNATURE) {
                return Err(ArchiveError::Invalid("a local file header is missing"));
            }
            let local16 = |field| u16_at(&bytes, local_header_offset + field).ok_or_else(truncated);
            let local32 = |field| u32_at(&bytes, local_header_offset + field).ok_or_else(truncated);
            let (local_flags, local_method) = (local16(6)?, local16(8)?);
            let (local_crc32, local_compressed_length, local_length) = (local32(14)?, local32(18)?, local32(22)?);
            let (local_name_length, local_extra_length) = (local16(26)?, local16(28)?);
            // NB: With a data descriptor after the data, the local header has zeros for the CRC-32 and the lengths.
            let local_values = if flags & FLAG_DATA_DESCRIPTOR != 0 {
                (0, 0, 0)
            } else {
                (crc32, compressed_length, length)
            };
            if local_flags != flags
                || local_method != raw_method
                || local_name_length != name_length
                || (local_crc32, local_compressed_length, local_length) != local_values
            {
                return Err(ArchiveError::Invalid(
                    "a local file header differs from its central one",
                ));
            }
            let local_name_start = local_header_offset + LOCAL_FILE_HEADER_LENGTH;
            let data_offset = local_name_start + usize::from(local_name_length) + usize::from(local_extra_length);
            let data_end = data_offset
                .checked_add(compressed_length as usize)
                .ok_or(ArchiveError::Invalid("the data of an entry is cut off"))?;
            if bytes.get(local_name_start..local_name_start + usize::from(local_name_length)) != Some(name_bytes) {
                return Err(ArchiveError::Invalid(
                    "a local file header differs from its central one",
                ));
            }
            let record_end = if flags & FLAG_DATA_DESCRIPTOR != 0 {
                data_descriptor_end(&bytes, data_end, (crc32, compressed_length, length))?
            } else {
                data_end
            };
            if record_end > central_directory_offset {
                return Err(ArchiveError::Invalid("the data of an entry is cut off"));
            }
            records.push((local_header_offset, record_end));
            if method == Method::Stored && length != compressed_length {
                return Err(ArchiveError::Invalid("a stored entry has two lengths"));
            }

            if let Some(directory) = name.strip_suffix('/') {
                if !is_valid_name(directory) {
                    return Err(ArchiveError::Invalid("a name is not a relative path"));
                }
                if length != 0 || compressed_length != 0 {
                    return Err(ArchiveError::Invalid("a directory has contents"));
                }
                if !directories.insert(directory.to_owned()) {
                    return Err(ArchiveError::Invalid("a name is given twice"));
                }
                continue;
            }
            if !is_valid_name(name) {
                return Err(ArchiveError::Invalid("a name is not a relative path"));
            }

            let length = u64::from(length);
            let compressed_length = u64::from(compressed_length);
            if length > MAX_FILE_LENGTH {
                return Err(ArchiveError::TooLarge("a file is longer than the browser reads"));
            }
            total_length += length;
            if total_length > MAX_TOTAL_LENGTH {
                return Err(ArchiveError::TooLarge(
                    "the files are longer together than the browser reads",
                ));
            }
            if length > SMALL_FILE_LENGTH && length > compressed_length.saturating_mul(MAX_COMPRESSION_RATIO) {
                return Err(ArchiveError::TooLarge("a file is compressed too much"));
            }
            let entry = Entry {
                data_offset,
                compressed_length: compressed_length as usize,
                length,
                method,
                crc32,
            };
            if files.insert(name.to_owned(), entry).is_some() {
                return Err(ArchiveError::Invalid("a name is given twice"));
            }
        }
        if offset != end {
            return Err(ArchiveError::Invalid("the central directory has more than its entries"));
        }

        records.sort_unstable();
        if records.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(ArchiveError::Invalid("the records of two entries overlap"));
        }

        let mut sorted_names: Vec<String> = files
            .keys()
            .cloned()
            .chain(directories.into_iter().map(|directory| format!("{directory}/")))
            .collect();
        sorted_names.sort_unstable();
        let archive = Self {
            bytes,
            files,
            sorted_names,
        };
        if archive.files.keys().any(|name| archive.has_directory(name)) {
            return Err(ArchiveError::Invalid("a name is both a file and a directory"));
        }
        Ok(archive)
    }

    pub(super) fn file_names(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The length that the file with the name decompresses to, if there is one.
    pub fn file_length(&self, name: &str) -> Option<u64> {
        self.files.get(name).map(|entry| entry.length)
    }

    pub fn has_directory(&self, name: &str) -> bool {
        let prefix = format!("{name}/");
        self.names_starting_with(&prefix).next().is_some()
    }

    /// The names of the directories in the directory with the name, in no order.
    pub fn subdirectories(&self, name: &str) -> Vec<String> {
        let prefix = format!("{name}/");
        let mut subdirectories: Vec<String> = Vec::new();
        for rest in self.names_starting_with(&prefix) {
            if let Some((child, _)) = rest.split_once('/')
                && subdirectories.last().is_none_or(|last| last != child)
            {
                subdirectories.push(child.to_owned());
            }
        }
        subdirectories
    }

    // The rest of each name that starts with the prefix, in order.
    fn names_starting_with<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> {
        let start = self.sorted_names.partition_point(|name| name.as_str() < prefix);
        self.sorted_names[start..]
            .iter()
            .map_while(move |name| name.strip_prefix(prefix))
    }

    /// Decompresses the file with the name, if there is one, and checks that it has the length and CRC-32 that the
    /// archive gives.
    pub fn read(&self, name: &str) -> Option<Result<Vec<u8>, ArchiveError>> {
        let entry = self.files.get(name)?;
        Some(self.read_entry(entry))
    }

    fn read_entry(&self, entry: &Entry) -> Result<Vec<u8>, ArchiveError> {
        let corrupt = || ArchiveError::Invalid("the data of a file is corrupt");
        let data = self
            .bytes
            .get(entry.data_offset..entry.data_offset + entry.compressed_length)
            .ok_or(ArchiveError::Invalid("the data of an entry is cut off"))?;
        // NB: The length was checked against MAX_FILE_LENGTH when the archive was indexed.
        let length = usize::try_from(entry.length).map_err(|_| corrupt())?;
        let contents = match entry.method {
            Method::Stored => data.to_vec(),
            Method::Deflate => {
                // NB: One byte more than the length makes room to notice data that decompresses to more.
                let mut output = vec![0; length + 1];
                let mut decompressor = Decompressor::new(Format::Deflate);
                let (mut consumed, mut written) = (0, 0);
                while !decompressor.has_reached_end() {
                    let step = decompressor
                        .decompress_into(&data[consumed..], &mut output[written..])
                        .map_err(|_| corrupt())?;
                    if step.consumed_input == 0 && step.output_length == 0 {
                        break;
                    }
                    consumed += step.consumed_input;
                    written += step.output_length;
                }
                // NB: Data after the end of the deflate stream but inside the entry would be read by no one.
                if !decompressor.has_reached_end() || consumed != data.len() || written != length {
                    return Err(corrupt());
                }
                output.truncate(length);
                output
            }
        };
        if contents.len() != length || crc32(&contents) != entry.crc32 {
            return Err(corrupt());
        }
        Ok(contents)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use libcompress_rust::Compressor;

    /// A file of an archive that ArchiveBuilder writes.
    pub(crate) struct TestEntry {
        pub name: Vec<u8>,
        pub contents: Vec<u8>,
        pub deflate: bool,
        pub flags: u16,
        pub length: Option<u32>,
        pub crc32: Option<u32>,
        /// Bytes after the data, which the compressed length includes.
        pub trailing_data: Vec<u8>,
        /// Whether the data descriptor, if the flags ask for one, leaves out its signature.
        pub unsigned_data_descriptor: bool,
    }

    impl TestEntry {
        pub(crate) fn new(name: &str, contents: &[u8], deflate: bool) -> Self {
            Self {
                name: name.as_bytes().to_vec(),
                contents: contents.to_vec(),
                deflate,
                flags: 0,
                length: None,
                crc32: None,
                trailing_data: Vec::new(),
                unsigned_data_descriptor: false,
            }
        }
    }

    fn deflate(contents: &[u8]) -> Vec<u8> {
        let mut compressor = Compressor::new(Format::Deflate);
        let mut data = compressor.compress(contents).unwrap();
        data.extend(compressor.finish().unwrap());
        data
    }

    /// Writes a ZIP archive of the entries.
    pub(crate) fn archive_of(entries: &[TestEntry]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut central_directory = Vec::new();
        for entry in entries {
            let mut data = if entry.deflate {
                deflate(&entry.contents)
            } else {
                entry.contents.clone()
            };
            data.extend(&entry.trailing_data);
            let method = if entry.deflate { METHOD_DEFLATE } else { METHOD_STORED };
            let crc = entry.crc32.unwrap_or_else(|| crc32(&entry.contents));
            let length = entry.length.unwrap_or(entry.contents.len() as u32);
            let offset = bytes.len() as u32;
            let header = |crc: u32, compressed_length: u32, length: u32| {
                let mut header = Vec::new();
                header.extend(20u16.to_le_bytes());
                header.extend(entry.flags.to_le_bytes());
                header.extend(method.to_le_bytes());
                header.extend([0; 4]);
                header.extend(crc.to_le_bytes());
                header.extend(compressed_length.to_le_bytes());
                header.extend(length.to_le_bytes());
                header.extend((entry.name.len() as u16).to_le_bytes());
                header.extend(0u16.to_le_bytes());
                header
            };
            let common = header(crc, data.len() as u32, length);

            bytes.extend(LOCAL_FILE_HEADER_SIGNATURE.to_le_bytes());
            if entry.flags & FLAG_DATA_DESCRIPTOR != 0 {
                bytes.extend(header(0, 0, 0));
            } else {
                bytes.extend(&common);
            }
            bytes.extend(&entry.name);
            bytes.extend(&data);
            if entry.flags & FLAG_DATA_DESCRIPTOR != 0 {
                if !entry.unsigned_data_descriptor {
                    bytes.extend(DATA_DESCRIPTOR_SIGNATURE.to_le_bytes());
                }
                bytes.extend(crc.to_le_bytes());
                bytes.extend((data.len() as u32).to_le_bytes());
                bytes.extend(length.to_le_bytes());
            }

            central_directory.extend(CENTRAL_DIRECTORY_HEADER_SIGNATURE.to_le_bytes());
            central_directory.extend(20u16.to_le_bytes());
            central_directory.extend(&common);
            // The comment length, the disk, and the internal and external attributes.
            central_directory.extend([0; 10]);
            central_directory.extend(offset.to_le_bytes());
            central_directory.extend(&entry.name);
        }
        let central_directory_offset = bytes.len() as u32;
        bytes.extend(&central_directory);
        bytes.extend(END_OF_CENTRAL_DIRECTORY_SIGNATURE.to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend((entries.len() as u16).to_le_bytes());
        bytes.extend((entries.len() as u16).to_le_bytes());
        bytes.extend((central_directory.len() as u32).to_le_bytes());
        bytes.extend(central_directory_offset.to_le_bytes());
        bytes.extend(0u16.to_le_bytes());
        bytes
    }

    fn end_of_central_directory(bytes: &[u8]) -> usize {
        bytes.len() - END_OF_CENTRAL_DIRECTORY_LENGTH
    }

    fn central_directory(bytes: &[u8]) -> usize {
        u32_at(bytes, end_of_central_directory(bytes) + 16).unwrap() as usize
    }

    fn error_of(bytes: Vec<u8>) -> ArchiveError {
        ZipArchive::new(bytes).unwrap_err()
    }

    #[test]
    fn crc32_matches_the_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn reads_stored_and_deflated_files() {
        let text = "Hello, packed extension! ".repeat(100);
        let archive = ZipArchive::new(archive_of(&[
            TestEntry::new("manifest.json", b"{}", false),
            TestEntry::new("js/main.js", text.as_bytes(), true),
            TestEntry::new("empty.txt", b"", true),
            TestEntry::new("A.txt", b"upper", false),
            TestEntry::new("a.txt", b"lower", false),
        ]))
        .unwrap();
        assert_eq!(archive.read("manifest.json").unwrap().unwrap(), b"{}");
        assert_eq!(archive.read("js/main.js").unwrap().unwrap(), text.as_bytes());
        assert_eq!(archive.read("empty.txt").unwrap().unwrap(), b"");
        assert_eq!(archive.read("A.txt").unwrap().unwrap(), b"upper");
        assert_eq!(archive.read("a.txt").unwrap().unwrap(), b"lower");
        assert_eq!(archive.file_length("js/main.js"), Some(text.len() as u64));
        assert!(archive.read("MANIFEST.json").is_none());
        assert!(archive.read("js").is_none());
        assert!(archive.read("/manifest.json").is_none());
        assert!(archive.has_directory("js"));
        assert!(!archive.has_directory("manifest.json"));
    }

    #[test]
    fn directories_come_from_entries_and_from_names() {
        let archive = ZipArchive::new(archive_of(&[
            TestEntry::new("_locales/", b"", false),
            TestEntry::new("_locales/en/", b"", false),
            TestEntry::new("_locales/de/messages.json", b"{}", false),
            TestEntry::new("_locales/fr_FR/x/y.json", b"{}", false),
        ]))
        .unwrap();
        let mut subdirectories = archive.subdirectories("_locales");
        subdirectories.sort();
        assert_eq!(subdirectories, ["de", "en", "fr_FR"]);
        assert!(archive.has_directory("_locales/fr_FR/x"));
        assert!(archive.subdirectories("missing").is_empty());
    }

    #[test]
    fn names_that_are_not_relative_paths_are_refused() {
        for name in [
            "/abs.js",
            "../up.js",
            "a/../b.js",
            "a/./b.js",
            "a//b.js",
            "a\\b.js",
            "a\0b.js",
            "",
            "/",
            "a//",
            "../",
        ] {
            assert_eq!(
                error_of(archive_of(&[TestEntry::new(name, b"x", false)])),
                ArchiveError::Invalid("a name is not a relative path"),
                "{name:?}"
            );
        }
        let mut entry = TestEntry::new("x", b"x", false);
        entry.name = b"\xff.js".to_vec();
        assert_eq!(
            error_of(archive_of(&[entry])),
            ArchiveError::Invalid("a name is not UTF-8")
        );
    }

    #[test]
    fn names_given_twice_are_refused() {
        let twice = ArchiveError::Invalid("a name is given twice");
        assert_eq!(
            error_of(archive_of(&[
                TestEntry::new("a.js", b"1", false),
                TestEntry::new("a.js", b"2", false),
            ])),
            twice
        );
        assert_eq!(
            error_of(archive_of(&[
                TestEntry::new("d/", b"", false),
                TestEntry::new("d/", b"", false),
            ])),
            twice
        );
        assert_eq!(
            error_of(archive_of(&[
                TestEntry::new("a", b"1", false),
                TestEntry::new("a/b.js", b"2", false),
            ])),
            ArchiveError::Invalid("a name is both a file and a directory")
        );
        assert_eq!(
            error_of(archive_of(&[
                TestEntry::new("a", b"1", false),
                TestEntry::new("a/", b"", false),
            ])),
            ArchiveError::Invalid("a name is both a file and a directory")
        );
    }

    #[test]
    fn encryption_and_other_methods_are_refused() {
        for flags in [FLAG_ENCRYPTED, FLAG_STRONG_ENCRYPTION, FLAG_ENCRYPTED_CENTRAL_DIRECTORY] {
            let mut entry = TestEntry::new("a.js", b"x", false);
            entry.flags = flags;
            assert_eq!(error_of(archive_of(&[entry])), ArchiveError::Unsupported("encryption"));
        }
        let mut bytes = archive_of(&[TestEntry::new("a.js", b"x", false)]);
        let header = central_directory(&bytes);
        bytes[header + 10] = 12;
        assert_eq!(
            error_of(bytes),
            ArchiveError::Unsupported("a compression method other than stored and deflate")
        );
    }

    #[test]
    fn zip64_and_disks_are_refused() {
        let bytes = archive_of(&[TestEntry::new("a.js", b"x", false)]);
        let end = end_of_central_directory(&bytes);
        let header = central_directory(&bytes);

        let mut zip64 = bytes.clone();
        zip64[end + 10..end + 12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(error_of(zip64), ArchiveError::Unsupported("Zip64"));

        let mut zip64 = bytes.clone();
        zip64[header + 24..header + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(error_of(zip64), ArchiveError::Unsupported("Zip64"));

        // A Zip64 end of central directory locator just before the end of central directory record.
        let mut zip64 = bytes[..end].to_vec();
        zip64.extend(ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR_SIGNATURE.to_le_bytes());
        zip64.extend([0; 16]);
        zip64.extend(&bytes[end..]);
        assert_eq!(error_of(zip64), ArchiveError::Unsupported("Zip64"));

        let mut disks = bytes.clone();
        disks[end + 4] = 1;
        assert_eq!(error_of(disks), ArchiveError::Unsupported("more than one disk"));

        let mut disks = bytes;
        disks[header + 34] = 1;
        assert_eq!(error_of(disks), ArchiveError::Unsupported("more than one disk"));
    }

    #[test]
    fn lengths_and_offsets_are_checked() {
        let bytes = archive_of(&[TestEntry::new("a.js", b"contents", false)]);
        let end = end_of_central_directory(&bytes);
        let header = central_directory(&bytes);

        // Every archive cut short is refused, without a panic.
        for length in 0..bytes.len() {
            assert!(ZipArchive::new(bytes[..length].to_vec()).is_err(), "{length}");
        }

        let mut offset = bytes.clone();
        offset[header + 42..header + 46].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(
            error_of(offset),
            ArchiveError::Invalid("a local file header is missing")
        );

        let mut length = bytes.clone();
        length[header + 20..header + 24].copy_from_slice(&1000u32.to_le_bytes());
        length[18..22].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(
            error_of(length),
            ArchiveError::Invalid("the data of an entry is cut off")
        );

        let mut central_directory_offset = bytes.clone();
        central_directory_offset[end + 16] += 1;
        assert!(ZipArchive::new(central_directory_offset).is_err());

        let mut comment = bytes.clone();
        comment[end + 20] = 5;
        assert_eq!(
            error_of(comment),
            ArchiveError::Invalid("there is no end of central directory record")
        );

        let mut name = bytes;
        name[LOCAL_FILE_HEADER_LENGTH] = b'b';
        assert_eq!(
            error_of(name),
            ArchiveError::Invalid("a local file header differs from its central one")
        );
    }

    #[test]
    fn overlapping_records_are_refused() {
        // The data of a.js is a local record of b.js, which the central header of b.js then points into.
        let inner = archive_of(&[TestEntry::new("b.js", b"y", false)]);
        let inner_record = &inner[..central_directory(&inner)];
        let mut bytes = archive_of(&[
            TestEntry::new("a.js", inner_record, false),
            TestEntry::new("b.js", b"y", false),
        ]);
        let second = central_directory(&bytes) + CENTRAL_DIRECTORY_HEADER_LENGTH + "a.js".len();
        let inner_offset = (LOCAL_FILE_HEADER_LENGTH + "a.js".len()) as u32;
        bytes[second + 42..second + 46].copy_from_slice(&inner_offset.to_le_bytes());
        assert_eq!(
            error_of(bytes),
            ArchiveError::Invalid("the records of two entries overlap")
        );
    }

    #[test]
    fn directories_that_only_other_directories_imply_are_found() {
        let archive = ZipArchive::new(archive_of(&[
            TestEntry::new("manifest.json", b"{}", false),
            TestEntry::new("_locales/en/", b"", false),
            TestEntry::new("_locales/en/messages.json", b"{}", false),
            TestEntry::new("deep/a/b/", b"", false),
        ]))
        .unwrap();
        assert!(archive.has_directory("_locales"));
        assert_eq!(archive.subdirectories("_locales"), ["en"]);
        assert!(archive.has_directory("deep"));
        assert!(archive.has_directory("deep/a"));
        assert!(archive.has_directory("deep/a/b"));

        assert_eq!(
            error_of(archive_of(&[
                TestEntry::new("a", b"1", false),
                TestEntry::new("a/b/", b"", false),
                TestEntry::new("a/b/c.js", b"2", false),
            ])),
            ArchiveError::Invalid("a name is both a file and a directory")
        );
    }

    #[test]
    fn two_end_of_central_directory_records_are_refused() {
        // The comment of the record is a second record, which also ends where the archive does.
        let mut bytes = archive_of(&[TestEntry::new("a.js", b"x", false)]);
        let end = end_of_central_directory(&bytes);
        let record = bytes[end..].to_vec();
        bytes[end + 20..end + 22].copy_from_slice(&(END_OF_CENTRAL_DIRECTORY_LENGTH as u16).to_le_bytes());
        bytes.extend(record);
        assert_eq!(
            error_of(bytes),
            ArchiveError::Invalid("there are two end of central directory records")
        );
    }

    #[test]
    fn data_after_the_deflate_stream_is_corrupt() {
        let mut entry = TestEntry::new("a.js", b"contents", true);
        entry.trailing_data = b"hidden".to_vec();
        let archive = ZipArchive::new(archive_of(&[entry])).unwrap();
        assert_eq!(
            archive.read("a.js").unwrap().unwrap_err(),
            ArchiveError::Invalid("the data of a file is corrupt")
        );
    }

    #[test]
    fn local_headers_must_agree_with_central_ones() {
        let differs = ArchiveError::Invalid("a local file header differs from its central one");
        let bytes = archive_of(&[TestEntry::new("a.js", b"contents", true)]);
        // The flags, the CRC-32, the compressed length and the length.
        for field in [6, 14, 18, 22] {
            let mut changed = bytes.clone();
            changed[field] ^= 1;
            assert_eq!(error_of(changed), differs, "{field}");
        }

        // With a data descriptor, the local header has zeros for those, and nothing else.
        let mut entry = TestEntry::new("a.js", b"contents", true);
        entry.flags = FLAG_DATA_DESCRIPTOR;
        let bytes = archive_of(&[entry]);
        let archive = ZipArchive::new(bytes.clone()).unwrap();
        assert_eq!(archive.read("a.js").unwrap().unwrap(), b"contents");
        for field in [14, 18, 22] {
            let mut changed = bytes.clone();
            changed[field] = 1;
            assert_eq!(error_of(changed), differs, "{field}");
        }
    }

    #[test]
    fn data_descriptors_must_agree_with_central_headers() {
        for unsigned in [false, true] {
            let mut entry = TestEntry::new("a.js", b"contents", true);
            entry.flags = FLAG_DATA_DESCRIPTOR;
            entry.unsigned_data_descriptor = unsigned;
            let mut second = TestEntry::new("b.js", b"more", false);
            second.flags = FLAG_DATA_DESCRIPTOR;
            second.unsigned_data_descriptor = unsigned;
            let bytes = archive_of(&[entry, second]);
            let archive = ZipArchive::new(bytes.clone()).unwrap();
            assert_eq!(archive.read("a.js").unwrap().unwrap(), b"contents");
            assert_eq!(archive.read("b.js").unwrap().unwrap(), b"more");

            // The data descriptor of the last entry is just before the central directory.
            let descriptor = central_directory(&bytes) - DATA_DESCRIPTOR_LENGTH;
            let mut changed = bytes.clone();
            changed[descriptor] ^= 1;
            assert_eq!(
                error_of(changed),
                ArchiveError::Invalid("a data descriptor differs from its central header"),
                "{unsigned}"
            );
        }

        // A data descriptor that the central directory overlaps.
        let mut entry = TestEntry::new("a.js", b"contents", false);
        entry.flags = FLAG_DATA_DESCRIPTOR;
        let mut bytes = archive_of(&[entry]);
        let end = end_of_central_directory(&bytes);
        let descriptor_length = (4 + DATA_DESCRIPTOR_LENGTH) as u32;
        let header = central_directory(&bytes);
        bytes.drain(header - 4 - DATA_DESCRIPTOR_LENGTH..header);
        let end = end - 4 - DATA_DESCRIPTOR_LENGTH;
        let offset = u32_at(&bytes, end + 16).unwrap() - descriptor_length;
        bytes[end + 16..end + 20].copy_from_slice(&offset.to_le_bytes());
        assert!(ZipArchive::new(bytes).is_err());
    }

    #[test]
    fn stored_directories_have_no_data() {
        let mut entry = TestEntry::new("d/", b"x", false);
        entry.length = Some(0);
        assert_eq!(
            error_of(archive_of(&[entry])),
            ArchiveError::Invalid("a stored entry has two lengths")
        );
        let mut entry = TestEntry::new("d/", b"x", true);
        entry.length = Some(0);
        assert_eq!(
            error_of(archive_of(&[entry])),
            ArchiveError::Invalid("a directory has contents")
        );
    }

    #[test]
    fn a_name_that_ends_like_a_zip64_locator_is_a_name() {
        // The last 20 bytes of the central directory are a name that starts with the signature of the Zip64 locator.
        let name = format!("PK\u{6}\u{7}{}", "a".repeat(16));
        let archive = ZipArchive::new(archive_of(&[TestEntry::new(&name, b"x", false)])).unwrap();
        assert_eq!(archive.read(&name).unwrap().unwrap(), b"x");
    }

    #[test]
    fn the_index_of_deep_names_stays_small() {
        // Names as deep as they can be, which imply about 500 directories each.
        let deep = "/a".repeat((MAX_NAME_LENGTH - 8) / 2);
        let entries: Vec<TestEntry> = (0..MAX_ENTRY_COUNT)
            .map(|index| TestEntry::new(&format!("{index:05}{deep}"), b"", false))
            .collect();
        let archive = ZipArchive::new(archive_of(&entries)).unwrap();
        assert!(archive.has_directory(&format!("00042{}", &deep[..deep.len() - 2])));
        assert!(archive.has_directory("00042/a/a"));
        assert!(!archive.has_directory("00042/b"));
        assert_eq!(archive.subdirectories("00042"), ["a"]);
        assert_eq!(archive.sorted_names.len(), MAX_ENTRY_COUNT);
    }

    #[test]
    fn limits_are_checked() {
        let mut large = TestEntry::new("a.js", b"x", true);
        large.length = Some((MAX_FILE_LENGTH + 1) as u32);
        assert_eq!(
            error_of(archive_of(&[large])),
            ArchiveError::TooLarge("a file is longer than the browser reads")
        );

        let mut ratio = TestEntry::new("a.js", b"x", true);
        ratio.length = Some(1024 * 1024);
        assert_eq!(
            error_of(archive_of(&[ratio])),
            ArchiveError::TooLarge("a file is compressed too much")
        );

        let zeros = vec![0u8; 1024 * 1024];
        assert_eq!(
            error_of(archive_of(&[TestEntry::new("zeros.bin", &zeros, true)])),
            ArchiveError::TooLarge("a file is compressed too much")
        );

        let entries: Vec<TestEntry> = (0..=MAX_ENTRY_COUNT)
            .map(|index| TestEntry::new(&format!("{index}"), b"", false))
            .collect();
        assert_eq!(
            error_of(archive_of(&entries)),
            ArchiveError::TooLarge("the archive has too many entries")
        );

        let long_name = "a".repeat(MAX_NAME_LENGTH + 1);
        assert_eq!(
            error_of(archive_of(&[TestEntry::new(&long_name, b"", false)])),
            ArchiveError::TooLarge("the name of an entry is too long")
        );
    }

    #[test]
    fn total_length_is_limited() {
        // Files that each decompress within the limits, but not together. Their data is never read.
        let count = MAX_TOTAL_LENGTH / MAX_FILE_LENGTH + 1;
        // NB: Data that deflate does not shrink much, so that no file is compressed too much.
        let mut state = 1u32;
        let noise: Vec<u8> = (0..400 * 1024)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (state >> 16) as u8
            })
            .collect();
        let entries: Vec<TestEntry> = (0..count)
            .map(|index| {
                let mut entry = TestEntry::new(&format!("{index}.bin"), &noise, true);
                entry.length = Some(MAX_FILE_LENGTH as u32);
                entry
            })
            .collect();
        assert_eq!(
            error_of(archive_of(&entries)),
            ArchiveError::TooLarge("the files are longer together than the browser reads")
        );
    }

    #[test]
    fn corrupt_data_is_an_error_when_read() {
        let corrupt = ArchiveError::Invalid("the data of a file is corrupt");
        let mut wrong_crc = TestEntry::new("a.js", b"contents", true);
        wrong_crc.crc32 = Some(1);
        let archive = ZipArchive::new(archive_of(&[wrong_crc])).unwrap();
        assert_eq!(archive.read("a.js").unwrap().unwrap_err(), corrupt);

        // Data that decompresses to more or less than the length that the archive gives.
        for length in [7, 9] {
            let mut entry = TestEntry::new("a.js", b"contents", true);
            entry.length = Some(length);
            let archive = ZipArchive::new(archive_of(&[entry])).unwrap();
            assert_eq!(archive.read("a.js").unwrap().unwrap_err(), corrupt, "{length}");
        }

        let mut bytes = archive_of(&[TestEntry::new("a.js", &b"contents".repeat(10), true)]);
        let data = LOCAL_FILE_HEADER_LENGTH + 4;
        bytes[data] = 0xff;
        bytes[data + 1] = 0xff;
        let archive = ZipArchive::new(bytes).unwrap();
        assert_eq!(archive.read("a.js").unwrap().unwrap_err(), corrupt);
    }
}
