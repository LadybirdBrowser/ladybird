/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::bindings::structured_data::{
    Serializable, SerializationReader, SerializationWriter, TransferDataReader, TransferDataWriter, Transferable,
};
use crate::html::structured_serialize::cpp::realm_agent_cluster;
use libipc_rust::wire::{Decode, Decoder, Encode, Encoder};

#[derive(Encode, Decode)]
struct Description {
    cluster: u64,
    timestamp: i64,
    duration: Option<u64>,
    coded: Rect,
    visible: Rect,
    width: u32,
    height: u32,
    turns: u8,
    flip: bool,
    format: VideoPixelFormat,
    media_color: Option<libmedia_rust::color::color_metadata::ColorMetadata>,
    color: VideoColorSpaceInit,
}

impl Description {
    fn new(cx: &BrandedCallContext<'_>, frame: &VideoFrame, picture: &Picture) -> WebIdlResult<Self> {
        Ok(Self {
            cluster: realm_agent_cluster(cx.realm()).ok_or_else(clone_error)?,
            timestamp: frame.timestamp,
            duration: frame.duration,
            coded: picture.coded,
            visible: picture.visible,
            width: picture.display.0,
            height: picture.display.1,
            turns: picture.turns,
            flip: picture.flip,
            format: picture.format,
            media_color: picture.planar.as_ref().map(|planes| planes.color),
            color: picture.color,
        })
    }

    fn validate(&self, cx: &BrandedCallContext<'_>, size: u64) -> WebIdlResult<()> {
        if realm_agent_cluster(cx.realm()) != Some(self.cluster)
            || self.media_color.is_some() == self.format.rgb()
            || self
                .media_color
                .is_some_and(|color| !color.cicp.is_valid_or_unspecified())
            || self.turns > 3
            || self.coded.x != 0
            || self.coded.y != 0
        {
            return Err(clone_error());
        }
        let coded = Rect::full(self.coded.w, self.coded.h).map_err(|_| clone_error())?;
        Rect::full(self.width, self.height).map_err(|_| clone_error())?;
        coded.check(self.visible, self.format).map_err(|_| clone_error())?;
        let layout = Layout::new(coded, self.format, None).map_err(|_| clone_error())?;
        if u64::from(layout.size) != size {
            return Err(clone_error());
        }
        Ok(())
    }

    fn frame(self, buffer: SharedBytes) -> VideoFrame {
        VideoFrame::new(
            Picture {
                buffer: Rc::new(pixels::FrameBytes::Shared(buffer)),
                coded: self.coded,
                visible: self.visible,
                display: (self.width, self.height),
                turns: self.turns,
                flip: self.flip,
                format: self.format,
                planar: self.media_color.map(planes::Planar::new),
                color: self.color,
                metadata: VideoFrameMetadata::default(),
            },
            self.timestamp,
            self.duration,
        )
    }
}

// https://w3c.github.io/webcodecs/#videoframe-transfer-serialization
impl Serializable for VideoFrame {
    fn serialization_steps(
        &self,
        cx: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        for_storage: bool,
    ) -> WebIdlResult<()> {
        // 1. If value's [[Detached]] is true, throw a DataCloneError DOMException.
        let picture = self.picture().map_err(|_| clone_error())?;
        // 2. If forStorage is true, throw a DataCloneError.
        if for_storage {
            return Err(clone_error());
        }
        // 3. Let resource be the media resource referenced by value's [[resource reference]].
        // 4. Let newReference be a new reference to resource.
        // 5. Assign newReference to serialized.resource reference.
        // 6. For all remaining VideoFrame internal slots (excluding [[resource reference]]) in value, assign the value
        //    of each internal slot to a field in serialized with the same name as the internal slot.
        let mut encoder = Encoder::new();
        encoder
            .encode(&Description::new(cx, self, &picture)?)
            .map_err(|_| clone_error())?;
        serialized.write_bytes(&encoder.finish().0);
        serialized.write_bool(serialized.shares_bytes());
        if serialized.shares_bytes() {
            serialized.write_shared_bytes(picture.buffer.share().ok_or_else(clone_error)?);
        } else {
            serialized.write_bytes(picture.buffer.as_slice());
        }
        Ok(())
    }

    fn deserialization_steps(cx: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // 1. For all named fields in serialized, assign the value of each named field to the VideoFrame internal slot
        //    in value with the same name as the named field.
        if serialized.is_for_storage() {
            return Err(clone_error());
        }
        let header = serialized.read_borrowed_bytes()?;
        let description = Decoder::new(header, [])
            .decode::<Description>()
            .map_err(|_| clone_error())?;
        let buffer = if serialized.read_bool()? {
            let buffer = serialized.read_shared_bytes()?;
            description.validate(cx, buffer.as_slice().len() as u64)?;
            buffer
        } else {
            let bytes = serialized.read_borrowed_bytes()?;
            description.validate(cx, bytes.len() as u64)?;
            SharedBytes::copy_of(bytes).ok_or_else(clone_error)?
        };
        Ok(description.frame(buffer))
    }
}

// https://w3c.github.io/webcodecs/#videoframe-transfer-serialization
impl Transferable for VideoFrame {
    fn detached(&self) -> &Cell<bool> {
        &self.detached
    }

    fn transfer_steps(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        holder: &mut TransferDataWriter,
    ) -> WebIdlResult<()> {
        // 1. If value's [[Detached]] is true, throw a DataCloneError DOMException.
        let picture = this.picture().map_err(|_| clone_error())?;
        // 2. For all VideoFrame internal slots in value, assign the value of each internal slot to a field in
        //    dataHolder with the same name as the internal slot.
        holder.write(&Description::new(cx, this, &picture)?);
        holder.write_shared_bytes(picture.buffer.share().ok_or_else(clone_error)?)?;
        // 3. Run the Close VideoFrame algorithm with value.
        this.close(cx)
    }

    fn transfer_receiving_steps(
        cx: &BrandedCallContext<'_>,
        holder: &mut TransferDataReader,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. For all named fields in dataHolder, assign the value of each named field to the VideoFrame internal slot
        //    in value with the same name as the named field.
        let description: Description = holder.read()?;
        let buffer = holder.read_shared_bytes()?;
        description.validate(cx, buffer.as_slice().len() as u64)?;
        Ok(allocate(cx.vm(), |_| description.frame(buffer)))
    }
}
