/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sends the frames of the page to the terminal as images of the Kitty graphics protocol.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use ak::{Base64Alphabet, Utf16StringUnits, encode_base64};

use super::input::{Point, Size};
use super::write_to_terminal;

pub const DELETE_ALL_IMAGES: &str = "\x1b_Ga=d,d=A,q=2\x1b\\";

const MAX_RECENT_FILES: usize = 4;
/// Raw bytes per chunk of an image sent inline, which base64 makes the protocol's largest chunk of 4096 bytes.
const INLINE_RAW_CHUNK_SIZE: usize = 3072;
const INLINE_FLUSH_SIZE: usize = 256 * 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Rect {
    pub position: Point,
    pub size: Size,
}

impl Rect {
    fn right_and_bottom(self) -> Point {
        Point {
            x: self.position.x.saturating_add(self.size.width),
            y: self.position.y.saturating_add(self.size.height),
        }
    }

    fn between(position: Point, right_and_bottom: Point) -> Self {
        Self {
            position,
            size: Size {
                width: right_and_bottom.x.saturating_sub(position.x),
                height: right_and_bottom.y.saturating_sub(position.y),
            },
        }
    }

    fn united(self, other: Self) -> Self {
        if self.size.is_empty() {
            return other;
        }
        if other.size.is_empty() {
            return self;
        }
        let (end, other_end) = (self.right_and_bottom(), other.right_and_bottom());
        Self::between(
            Point {
                x: self.position.x.min(other.position.x),
                y: self.position.y.min(other.position.y),
            },
            Point {
                x: end.x.max(other_end.x),
                y: end.y.max(other_end.y),
            },
        )
    }

    fn intersected(self, other: Self) -> Self {
        let (end, other_end) = (self.right_and_bottom(), other.right_and_bottom());
        let intersection = Self::between(
            Point {
                x: self.position.x.max(other.position.x),
                y: self.position.y.max(other.position.y),
            },
            Point {
                x: end.x.min(other_end.x),
                y: end.y.min(other_end.y),
            },
        );
        if intersection.size.is_empty() {
            Self::default()
        } else {
            intersection
        }
    }
}

/// A bitmap with four bytes a pixel, the last of which is not a color.
pub struct Bitmap<'a> {
    pub pixels: &'a [u8],
    pub bytes_per_row: usize,
    pub size: Size,
    pub red_comes_first: bool,
}

impl Bitmap<'_> {
    /// The red, green and blue of each pixel in the rectangle, which must be within the bitmap.
    fn copy_as_rgb(&self, rect: Rect, output: &mut Vec<u8>) {
        output.clear();
        output.reserve(rect.size.width as usize * rect.size.height as usize * 3);
        let start = rect.position.x as usize * 4;
        let length = rect.size.width as usize * 4;
        for y in rect.position.y..rect.position.y + rect.size.height {
            let row = &self.pixels[y as usize * self.bytes_per_row + start..][..length];
            let pixels = row.as_chunks::<4>().0;
            if self.red_comes_first {
                output.extend(pixels.iter().flat_map(|&[red, green, blue, _]| [red, green, blue]));
            } else {
                output.extend(pixels.iter().flat_map(|&[blue, green, red, _]| [red, green, blue]));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ImageId(u32);

impl ImageId {
    const FIRST: Self = Self(1);
    const SECOND: Self = Self(2);
}

#[derive(Default)]
pub struct FrameTransmitter {
    sends_inline: bool,
    sends_damage: bool,
    needs_whole_frame: bool,
    damage: Rect,
    displayed_image: Option<(ImageId, Size)>,
    pub(super) recent_files: VecDeque<PathBuf>,
    /// Kept for its allocation.
    rgb: Vec<u8>,
}

impl FrameTransmitter {
    /// Has frames go through the terminal rather than files. Returns whether they did not before.
    pub fn send_inline(&mut self) -> bool {
        self.needs_whole_frame = true;
        !std::mem::replace(&mut self.sends_inline, true)
    }

    pub fn set_sends_damage(&mut self, sends_damage: bool) {
        self.sends_damage = sends_damage;
        self.needs_whole_frame = true;
    }

    pub fn forget_displayed_image(&mut self) {
        self.displayed_image = None;
    }

    pub fn add_damage(&mut self, rect: Rect) {
        self.damage = self.damage.united(rect);
    }

    /// After a frame was drawn, or could not be.
    pub fn did_draw(&mut self) {
        self.damage = Rect::default();
        self.needs_whole_frame = false;
    }

    /// The terminal deletes each frame's file once it reads it. This removes any that it had not read yet.
    pub fn remove_files(&mut self) {
        for path in self.recent_files.drain(..) {
            std::fs::remove_file(path).ok();
        }
    }

    /// Draws what of the bitmap fits in the size, or all of it if that is empty.
    pub fn transmit(&mut self, output: &mut dyn Write, bitmap: &Bitmap<'_>, page_pixel_size: Size) -> Result<()> {
        let size = if page_pixel_size.is_empty() {
            bitmap.size
        } else {
            Size {
                width: bitmap.size.width.min(page_pixel_size.width),
                height: bitmap.size.height.min(page_pixel_size.height),
            }
        };
        if size.is_empty() {
            return Ok(());
        }
        let frame = Rect {
            position: Point::default(),
            size,
        };
        let mut rgb = std::mem::take(&mut self.rgb);
        let result = self.transmit_changes(output, bitmap, frame, &mut rgb);
        self.rgb = rgb;
        result
    }

    fn transmit_changes(
        &mut self,
        output: &mut dyn Write,
        bitmap: &Bitmap<'_>,
        frame: Rect,
        rgb: &mut Vec<u8>,
    ) -> Result<()> {
        let Size { width, height } = frame.size;
        let edited_image = self
            .displayed_image
            .filter(|&(_, displayed_size)| !self.needs_whole_frame && displayed_size == frame.size);
        if let Some((ImageId(image_id), _)) = edited_image {
            let damage = self.damage.intersected(frame);
            if damage.size.is_empty() {
                return Ok(());
            }
            // Only the damaged part of a frame is sent, as an edit of the image on display.
            if self.sends_damage && damage != frame {
                let (Point { x, y }, Size { width, height }) = (damage.position, damage.size);
                bitmap.copy_as_rgb(damage, rgb);
                let keys = format!("a=f,r=1,i={image_id},x={x},y={y},s={width},v={height},f=24,q=1");
                return self.send_image_data(output, &keys, rgb);
            }
        }

        bitmap.copy_as_rgb(frame, rgb);
        let previous_image = self.displayed_image.map(|(image_id, _)| image_id);
        let image_id = if previous_image == Some(ImageId::FIRST) {
            ImageId::SECOND
        } else {
            ImageId::FIRST
        };
        write_to_terminal(output, "\x1b[1;1H");
        let keys = format!("a=T,f=24,s={width},v={height},i={},p=1,C=1,q=1", image_id.0);
        self.send_image_data(output, &keys, rgb)?;
        // The new frame is placed before the old one goes, so the pane never shows neither.
        if let Some(ImageId(previous_id)) = previous_image {
            write_to_terminal(output, &format!("\x1b_Ga=d,d=I,i={previous_id},q=2\x1b\\"));
        }
        self.displayed_image = Some((image_id, frame.size));
        Ok(())
    }

    fn send_image_data(&mut self, output: &mut dyn Write, keys: &str, pixels: &[u8]) -> Result<()> {
        let mut command = String::new();
        if !self.sends_inline {
            let path = self.write_file(pixels)?;
            append_graphics_command(
                &mut command,
                &format!("{keys},t=t"),
                path.as_os_str().as_encoded_bytes(),
            );
            write_to_terminal(output, &command);
            return Ok(());
        }

        let mut chunks = pixels.chunks(INLINE_RAW_CHUNK_SIZE).peekable();
        let mut keys = format!("{keys},");
        while let Some(chunk) = chunks.next() {
            let has_more_chunks = chunks.peek().is_some();
            keys.push_str(if has_more_chunks { "m=1" } else { "m=0" });
            append_graphics_command(&mut command, &keys, chunk);
            keys.clear();
            if command.len() >= INLINE_FLUSH_SIZE || !has_more_chunks {
                write_to_terminal(output, &command);
                command.clear();
            }
        }
        Ok(())
    }

    fn write_file(&mut self, contents: &[u8]) -> Result<PathBuf> {
        loop {
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(Error::other)?;
            // The terminal only reads image files whose path names them as such, in a temporary directory.
            let path = PathBuf::from(format!(
                "/tmp/tty-graphics-protocol-ladybird-{}-{:016x}.rgb",
                std::process::id(),
                u64::from_ne_bytes(random)
            ));
            let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                result => result?,
            };
            if self.recent_files.len() == MAX_RECENT_FILES {
                self.recent_files.pop_front();
            }
            self.recent_files.push_back(path.clone());
            file.write_all(contents)?;
            return Ok(path);
        }
    }
}

fn append_graphics_command(command: &mut String, keys: &str, payload: &[u8]) {
    let payload = encode_base64(payload, Base64Alphabet::Base64, false);
    let Utf16StringUnits::Ascii(payload) = payload.as_units() else {
        unreachable!("base64 is ASCII");
    };
    command.push_str("\x1b_G");
    command.push_str(keys);
    command.push(';');
    command.extend(payload.iter().map(|&byte| char::from(byte)));
    command.push_str("\x1b\\");
}
