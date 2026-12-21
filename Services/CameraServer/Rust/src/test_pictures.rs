/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::i420_planes::{I420Planes, tight_i420_layout};

// A tight I420 picture whose samples the tests read and write by plane, row and column.
pub(crate) struct Picture {
    pub(crate) size: Size<u32>,
    pub(crate) bytes: Vec<u8>,
}

impl Picture {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        let size = Size::new(width, height);
        Self {
            size,
            bytes: vec![0; tight_i420_layout(size).unwrap().byte_count],
        }
    }

    pub(crate) fn planes(&mut self) -> I420Planes<'_> {
        I420Planes::new(&mut self.bytes, self.size).unwrap()
    }

    pub(crate) fn width(&self) -> usize {
        self.size.width() as usize
    }

    pub(crate) fn height(&self) -> usize {
        self.size.height() as usize
    }

    pub(crate) fn chroma_width(&self) -> usize {
        self.width().div_ceil(2)
    }

    pub(crate) fn chroma_height(&self) -> usize {
        self.height().div_ceil(2)
    }

    fn y_index(&self, row: usize, column: usize) -> usize {
        row * self.width() + column
    }

    fn u_index(&self, row: usize, column: usize) -> usize {
        self.width() * self.height() + row * self.chroma_width() + column
    }

    fn v_index(&self, row: usize, column: usize) -> usize {
        self.u_index(row, column) + self.chroma_width() * self.chroma_height()
    }

    pub(crate) fn y(&self, row: usize, column: usize) -> u8 {
        self.bytes[self.y_index(row, column)]
    }

    pub(crate) fn u(&self, row: usize, column: usize) -> u8 {
        self.bytes[self.u_index(row, column)]
    }

    pub(crate) fn v(&self, row: usize, column: usize) -> u8 {
        self.bytes[self.v_index(row, column)]
    }

    pub(crate) fn set_y(&mut self, row: usize, column: usize, sample: u8) {
        let index = self.y_index(row, column);
        self.bytes[index] = sample;
    }

    pub(crate) fn set_u(&mut self, row: usize, column: usize, sample: u8) {
        let index = self.u_index(row, column);
        self.bytes[index] = sample;
    }

    pub(crate) fn fill(&mut self, luma: u8, blue: u8, red: u8) {
        let mut planes = self.planes();
        let (y, u, v) = planes.planes_mut();
        y.fill(luma);
        u.fill(blue);
        v.fill(red);
    }
}
