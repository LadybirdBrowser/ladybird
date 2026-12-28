/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(any(feature = "core-text", feature = "fontconfig"))]

use libgfx_font_tests::{bundled_font_path, font_of_family, font_path, install_font_file, typeface_of_file};
use libgfx_rust::typeface::Typeface;
use libgfx_rust::typeface_source::TypefaceSource;
use libipc_rust::wire::{ByteString, Decoder, Encoder};
use std::path::PathBuf;

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn create(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ladybird-typeface-source-{name}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What another process gets of the typeface.
fn sent(typeface: &Typeface) -> TypefaceSource {
    let mut encoder = Encoder::new();
    encoder.encode(&TypefaceSource::of(typeface)).unwrap();
    let (bytes, attachments) = encoder.finish();
    Decoder::new(&bytes, attachments).decode().unwrap()
}

#[test]
fn a_received_typeface_keeps_its_font_data_when_the_sender_overwrites_the_shared_memory() {
    let path = font_path("colrv1-noname.ttf");
    let source = sent(&typeface_of_file(&path));
    let TypefaceSource::FontData { font_data, .. } = &source else {
        panic!("a font without a file is sent as its data");
    };
    let memory_of_the_sender = font_data.map_read_write().unwrap();
    let typeface = source.load().unwrap();
    memory_of_the_sender
        .copy_from(0, &vec![0; memory_of_the_sender.len()])
        .unwrap();
    assert!(typeface.facts().font_data.as_slice() == std::fs::read(path).unwrap());
}

#[test]
fn a_received_typeface_keeps_its_font_data_when_the_sender_overwrites_the_named_file() {
    let directory = TemporaryDirectory::create("overwritten");
    let path = directory.0.join("font.ttf");
    let font_file = std::fs::read(font_path("colrv1-noname.ttf")).unwrap();
    std::fs::write(&path, &font_file).unwrap();

    let source = TypefaceSource::FontFile {
        path: ByteString(path.as_os_str().as_encoded_bytes().to_vec()),
        ttc_index: 0,
    };
    let typeface = source.load().unwrap();
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    std::io::Write::write_all(&mut file, &vec![0; font_file.len()]).unwrap();
    assert!(typeface.facts().font_data.as_slice() == font_file);
}

// The process has one installed font, whose file has a name that is not UTF-8 and was found through a symlink.
#[cfg(unix)]
#[test]
fn an_installed_font_is_sent_by_the_name_of_its_file_which_need_not_be_utf8() {
    use std::os::unix::ffi::OsStrExt;

    let installed_font = bundled_font_path();
    let directory = TemporaryDirectory::create("installed");
    let target = directory.0.join(std::ffi::OsStr::from_bytes(b"caf\xe9.ttf"));
    let copied = std::fs::copy(&installed_font, &target);
    // NB: The file systems of macOS refuse names that are not UTF-8.
    if cfg!(target_os = "macos") && copied.is_err() {
        return;
    }
    copied.unwrap();
    let link = directory.0.join("link.ttf");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    install_font_file(&link);
    std::fs::remove_file(link).unwrap();

    let source = sent(font_of_family("SerenitySans", 12.0, 400).unwrap().typeface());
    assert!(matches!(source, TypefaceSource::FontFile { .. }));
    let typeface = source.load().unwrap();
    assert!(typeface.facts().font_data.as_slice() == std::fs::read(installed_font).unwrap());
}
