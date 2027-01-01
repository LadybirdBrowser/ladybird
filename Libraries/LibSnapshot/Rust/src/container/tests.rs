/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashSet;
use std::io::BufWriter;

use super::*;

const KEY: [u8; KEY_SIZE] = [7; KEY_SIZE];
const SALT: [u8; SALT_SIZE] = [3; SALT_SIZE];
const PLACE_OF_SALT: usize = MAGIC.len() + 2;
const PLACE_OF_SAVED_AT: usize = PLACE_OF_SALT + SALT_SIZE;
const PLACE_OF_BODY_SIZE: usize = PLACE_OF_SAVED_AT + 8;
const PLACE_OF_RELEASE: usize = PLACE_OF_BODY_SIZE + 8 + 2;

fn header() -> Header {
    Header {
        release: "2026.52.1".into(),
        commit: "7336179b504".into(),
        saved_at: 1_800_000_000,
    }
}

fn size_of_header() -> usize {
    PLACE_OF_RELEASE + header().release.len() + header().commit.len()
}

/// Bytes that don't compress.
fn noise(size: usize) -> Vec<u8> {
    let mut state = 0x1234_5678_u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as u8
    };
    (0..size).map(|_| next()).collect()
}

fn file_of(body: &[u8]) -> Vec<u8> {
    let mut file = Vec::new();
    write(&mut file, &KEY, &header(), body).expect("the page is written");
    file
}

fn read_file(mut file: &[u8]) -> Result<(Header, Vec<u8>), Error> {
    read(&mut file, &KEY)
}

fn chunks_of_file(file: &[u8]) -> Vec<&[u8]> {
    let mut chunks = Vec::new();
    let mut rest = &file[size_of_header()..];
    while let Some(size) = rest.first_chunk::<4>() {
        let (chunk, after) = rest.split_at(4 + u32::from_le_bytes(*size) as usize);
        chunks.push(chunk);
        rest = after;
    }
    chunks
}

/// A file with a chunk that has this compressed data, sealed as it should be.
fn file_of_compressed(compressed: &[u8], body_size: usize) -> Vec<u8> {
    let mut file = encode_header(&header(), &SALT, body_size).expect("the header is valid");
    let seal = Seal::new(&KEY, &SALT, &file).expect("the key is derived");
    let sealed = seal.close(0, compressed).expect("the chunk is sealed");
    file.extend((sealed.len() as u32).to_le_bytes());
    file.extend(sealed);
    file
}

#[test]
fn bodies_of_all_sizes_come_back() {
    for size in [
        0,
        1,
        CHUNK_SIZE - 1,
        CHUNK_SIZE,
        CHUNK_SIZE + 1,
        2 * CHUNK_SIZE,
        3 * CHUNK_SIZE + 5,
    ] {
        let mut body = noise(size);
        body[size / 2..].fill(b'a');
        let (read_header, read_body) = read_file(&file_of(&body)).expect("the file is whole");
        assert_eq!(read_header, header());
        assert!(read_body == body, "size {size}");
    }
}

#[test]
fn bytes_that_grow_most_when_compressed_come_back() {
    let mut body = noise(CHUNK_SIZE);
    for byte in &mut body {
        *byte = 144 + *byte % 112;
    }
    let file = file_of(&body);
    assert!(file.len() > CHUNK_SIZE + CHUNK_SIZE / 10);
    assert!(read_file(&file).expect("the file is whole").1 == body);
}

#[test]
fn a_file_is_refused_with_any_bit_changed() {
    let mut file = file_of(&noise(500));
    for bit in 0..file.len() * 8 {
        file[bit / 8] ^= 1 << (bit % 8);
        assert!(read_file(&file).is_err(), "bit {bit}");
        file[bit / 8] ^= 1 << (bit % 8);
    }
    assert!(read_file(&file).is_ok());
}

#[test]
fn a_file_is_refused_with_any_part_of_its_end_missing() {
    let file = file_of(&noise(500));
    for size in 0..file.len() {
        assert_eq!(read_file(&file[..size]), Err(Error::CutOff), "size {size}");
    }
}

#[test]
fn all_of_the_header_is_authenticated() {
    let file = file_of(b"body");
    let change = |place: usize, bytes: &[u8]| {
        let mut file = file.clone();
        file[place..place + bytes.len()].copy_from_slice(bytes);
        read_file(&file)
    };
    assert_eq!(change(0, b"X"), Err(Error::NotASavedPage));
    assert_eq!(change(MAGIC.len(), &[2]), Err(Error::UnknownVersion));
    assert_eq!(change(PLACE_OF_SALT, &[0; SALT_SIZE]), Err(Error::NotAuthentic));
    assert_eq!(change(PLACE_OF_SAVED_AT, &[1]), Err(Error::NotAuthentic));
    assert_eq!(change(PLACE_OF_BODY_SIZE, &[3]), Err(Error::NotAuthentic));
    assert_eq!(change(PLACE_OF_RELEASE, b"3"), Err(Error::NotAuthentic));
    assert_eq!(change(PLACE_OF_RELEASE, &[0xff]), Err(Error::InvalidHeader));

    // The end of the release becomes the start of the commit.
    let lengths = [header().release.len() as u8 - 1, header().commit.len() as u8 + 1];
    assert_eq!(change(PLACE_OF_RELEASE - 2, &lengths), Err(Error::NotAuthentic));
}

#[test]
fn another_key_opens_nothing() {
    let file = file_of(b"");
    assert_eq!(read(&mut file.as_slice(), &[8; KEY_SIZE]), Err(Error::NotAuthentic));
}

#[test]
fn chunks_are_only_accepted_in_their_order_and_in_their_file() {
    let body = noise(3 * CHUNK_SIZE);
    let file = file_of(&body);
    let of_another_file = file_of(&body);
    let header = &file[..size_of_header()];
    let [first, second, third] = chunks_of_file(&file)[..] else {
        panic!("three chunks");
    };
    let foreign = chunks_of_file(&of_another_file)[1];
    let read_chunks = |header: &[u8], chunks: &[&[u8]]| read_file(&[header, &chunks.concat()].concat()).map(drop);

    assert_eq!(read_chunks(header, &[first, second, third]), Ok(()));
    assert_eq!(read_chunks(header, &[second, first, third]), Err(Error::NotAuthentic));
    assert_eq!(read_chunks(header, &[first, first, third]), Err(Error::NotAuthentic));
    assert_eq!(read_chunks(header, &[first, third]), Err(Error::NotAuthentic));
    assert_eq!(read_chunks(header, &[first, foreign, third]), Err(Error::NotAuthentic));
    assert_eq!(read_chunks(header, &[first, second]), Err(Error::CutOff));
    assert_eq!(
        read_chunks(header, &[first, second, third, third]),
        Err(Error::TrailingData)
    );
    assert_eq!(
        read_chunks(header, &[first, second, third, &[0]]),
        Err(Error::TrailingData)
    );

    let mut header_of_two_chunks = header.to_vec();
    header_of_two_chunks[PLACE_OF_BODY_SIZE..PLACE_OF_BODY_SIZE + 8]
        .copy_from_slice(&(2 * CHUNK_SIZE as u64).to_le_bytes());
    assert_eq!(
        read_chunks(&header_of_two_chunks, &[first, second]),
        Err(Error::NotAuthentic)
    );
}

#[test]
fn no_two_chunks_are_sealed_in_the_same_way() {
    let body = vec![5; 2 * CHUNK_SIZE];
    let files = [file_of(&body), file_of(&body)];
    let salt_of = |file: &[u8]| file[PLACE_OF_SALT..PLACE_OF_SALT + SALT_SIZE].to_vec();
    assert_ne!(salt_of(&files[0]), salt_of(&files[1]));
    let without_tags = files
        .iter()
        .flat_map(|file| chunks_of_file(file))
        .map(|chunk| &chunk[4..chunk.len() - TAG_SIZE])
        .collect::<HashSet<_>>();
    assert_eq!(without_tags.len(), 4);

    let nonces = chunks_of_body(MAX_BODY_SIZE).map(|(number, _)| nonce_of_chunk(number));
    assert_eq!(nonces.collect::<HashSet<_>>().len(), 1024);
}

#[test]
fn the_file_shows_neither_the_body_nor_the_key() {
    let body = b"correct horse battery staple".repeat(1000);
    let file = file_of(&body);
    let shows = |bytes: &[u8]| file.windows(bytes.len()).any(|window| window == bytes);
    assert!(shows(header().commit.as_bytes()));
    assert!(!shows(&body[..8]));
    assert!(!shows(&compress(&body).expect("the body is compressed")[..8]));
    assert!(!shows(&KEY[..8]));
}

#[test]
fn a_file_with_impossible_sizes_is_refused() {
    let mut file = file_of(b"body");
    for size in [MAX_SEALED_CHUNK_SIZE as u32 + 1, u32::MAX] {
        file.truncate(size_of_header());
        file.extend(size.to_le_bytes());
        assert_eq!(read_file(&file), Err(Error::InvalidChunkSize));
    }
    for size in 0..=TAG_SIZE {
        file.truncate(size_of_header());
        file.extend((size as u32).to_le_bytes());
        file.extend(vec![0; size]);
        assert_eq!(read_file(&file), Err(Error::NotAuthentic));
    }
    for size in [MAX_BODY_SIZE as u64 + 1, u64::MAX] {
        file[PLACE_OF_BODY_SIZE..PLACE_OF_BODY_SIZE + 8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(read_file(&file), Err(Error::BodyTooLarge));
    }
}

#[test]
fn a_chunk_has_to_be_as_large_as_the_header_says() {
    let compressed = compress(b"body").expect("the body is compressed");
    assert_eq!(
        read_file(&file_of_compressed(&compressed, 4)),
        Ok((header(), b"body".to_vec()))
    );
    assert_eq!(
        read_file(&file_of_compressed(&compressed, 3)),
        Err(Error::DecompressionFailed)
    );
    assert_eq!(
        read_file(&file_of_compressed(&compressed, 5)),
        Err(Error::DecompressionFailed)
    );
    let cut_off = &compressed[..compressed.len() - 1];
    assert_eq!(
        read_file(&file_of_compressed(cut_off, 4)),
        Err(Error::DecompressionFailed)
    );
    let with_more = [&compressed[..], &[0]].concat();
    assert_eq!(
        read_file(&file_of_compressed(&with_more, 4)),
        Err(Error::DecompressionFailed)
    );
}

#[test]
fn what_does_not_fit_is_refused_before_anything_is_written() {
    let encoded = encode_header(&header(), &SALT, MAX_BODY_SIZE + 1);
    assert_eq!(encoded, Err(Error::BodyTooLarge));

    let mut file = Vec::new();
    let header = Header {
        commit: "a".repeat(256),
        ..header()
    };
    assert_eq!(write(&mut file, &KEY, &header, b"body"), Err(Error::InvalidHeader));
    assert_eq!(file, b"");
}

#[test]
fn a_full_disk_is_an_error() {
    let mut disk = [0; CHUNK_SIZE / 2];
    assert_eq!(
        write(&mut disk.as_mut_slice(), &KEY, &header(), &noise(CHUNK_SIZE)),
        Err(Error::Io(io::ErrorKind::WriteZero))
    );
    assert_eq!(read_file(&disk), Err(Error::CutOff));

    // This one only notices when it is flushed.
    let mut buffered = BufWriter::with_capacity(2 * CHUNK_SIZE, disk.as_mut_slice());
    assert_eq!(
        write(&mut buffered, &KEY, &header(), &noise(CHUNK_SIZE)),
        Err(Error::Io(io::ErrorKind::WriteZero))
    );
}

/// Made with zlib and OpenSSL alone, without the code of this module.
#[test]
fn a_file_that_other_code_made_is_read() {
    let key = [42; KEY_SIZE];
    let header = from_hex(concat!(
        "4c42504147450100000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
        "140000000000000008000000000000000307312e3061626364656630",
    ));
    let chunk = from_hex("1a00000017a7006ea35ae41e6c1c543e3a449e6ada4288790b771d4af33b");
    let file = [&header[..], &chunk].concat();
    let expected_header = Header {
        release: "1.0".into(),
        commit: "abcdef0".into(),
        saved_at: 20,
    };
    assert_eq!(
        read(&mut file.as_slice(), &key),
        Ok((expected_header, b"snapshot".to_vec()))
    );

    let salt = std::array::from_fn(|index| index as u8);
    let seal = Seal::new(&key, &salt, &header).expect("the key is derived");
    let as_second_chunk = from_hex("096cfaddd32bbb5d6efc4b12e83ccfc68c868343910fb8dd66f0");
    let compressed = seal.open(1, &as_second_chunk).expect("the chunk is authentic");
    let mut body = [0; 8];
    assert_eq!(decompress(&compressed, &mut body), Ok(()));
    assert_eq!(&body, b"snapshot");
}

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|place| u8::from_str_radix(&text[place..place + 2], 16).expect("two digits"))
        .collect()
}
