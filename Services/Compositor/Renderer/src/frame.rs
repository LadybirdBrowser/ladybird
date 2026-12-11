/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pending frame records work in the order of the calls. An upload goes through a staging copy because a queue
//! write would land before all commands of the next submission. Each list has its own ranges of data, so no list
//! changes the data of another.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

const LIST_LABEL: &str = "compositor_renderer draw list";

const CHUNK_SIZE: u64 = 256 << 10;

/// A caller can flush many times in a frame, so the limit is a time.
const STAGING_KEEP_TIME: Duration = Duration::from_secs(2);
const STAGING_FREE_BUDGET: u64 = 8 << 20;

const MAX_STAGING_WRITE: u64 = 16 << 20;

/// A copy into a texture needs the size of a texel block, at most 16 bytes, and a view of a mapped buffer needs `wgpu::MAP_ALIGNMENT`.
const STAGING_ALIGNMENT: u64 = 16;

const _: () = {
    assert!(STAGING_ALIGNMENT.is_multiple_of(wgpu::MAP_ALIGNMENT));
    assert!(STAGING_ALIGNMENT.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
    assert!(CHUNK_SIZE.is_multiple_of(STAGING_ALIGNMENT));
    assert!(MAX_STAGING_WRITE.is_power_of_two() && MAX_STAGING_WRITE >= CHUNK_SIZE);
};

/// The differences between two readings tell what a frame did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameCounters {
    pub submissions: u64,
    pub render_passes: u64,
    pub filter_memory_waits: u64,
    pub filters_over_memory_limit: u64,
    pub origin_flushes: u64,
    pub shadow_pressure_retries: u64,
    pub shadow_growth_retries: u64,
    pub shadow_list_breaks: u64,
    pub shadow_page_growths: u64,
    pub copies: u64,
    pub early_encoders: u64,
    pub staging_bytes: u64,
    pub in_place_bytes: u64,
    pub buffers_made: u64,
    pub data_textures_made: u64,
    /// Render passes among `render_passes` that made new regions of the cache of shadows, see shadow_cache.rs.
    pub shadow_region_passes: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChunkState {
    Mapped,
    /// Read by a submission. It is mapped again once the GPU is done with that submission and the device is polled.
    InFlight,
}

struct Chunk {
    buffer: wgpu::Buffer,
    state: ChunkState,
    used: u64,
    last_used: Instant,
    mapped_again: Arc<AtomicBool>,
}

/// Staging buffers that stay mapped while the CPU writes them, and that the copies of a submission read. A buffer
/// goes back to the ring once the GPU is done with the submission. So uploads make no buffer of their own, unlike
/// `wgpu::Queue::write_texture()`.
pub(crate) struct StagingRing {
    chunks: Vec<Chunk>,
    max_write: u64,
}

impl StagingRing {
    fn new(device: &wgpu::Device) -> Self {
        let max_write = MAX_STAGING_WRITE.min(device.limits().max_buffer_size);
        Self {
            chunks: Vec::new(),
            max_write: max_write - max_write % STAGING_ALIGNMENT,
        }
    }

    pub(crate) fn max_write(&self) -> usize {
        self.max_write as usize
    }

    /// Writes `size` bytes with `fill` into a staging buffer. Returns the buffer and the offset of the bytes, or None
    /// if the bytes are more than `max_write()` or the buffer could not be written, as after the device was lost.
    pub(crate) fn write(
        &mut self,
        device: &wgpu::Device,
        counters: &mut FrameCounters,
        size: u64,
        fill: impl FnOnce(wgpu::WriteOnly<'_, [u8]>),
    ) -> Option<(wgpu::Buffer, u64)> {
        let size = size.next_multiple_of(STAGING_ALIGNMENT);
        if size > self.max_write {
            return None;
        }
        let index = self.chunk_with_room(device, counters, size);
        let chunk = &mut self.chunks[index];
        let offset = chunk.used;
        chunk.used += size;
        chunk.last_used = Instant::now();
        let mut view = chunk.buffer.get_mapped_range_mut(offset..offset + size).ok()?;
        fill(view.slice(..));
        counters.staging_bytes += size;
        Some((chunk.buffer.clone(), offset))
    }

    fn chunk_with_room(&mut self, device: &wgpu::Device, counters: &mut FrameCounters, size: u64) -> usize {
        self.take_back_mapped();
        let fits = |chunk: &Chunk| chunk.state == ChunkState::Mapped && chunk.buffer.size() - chunk.used >= size;
        if let Some(index) = self.chunks.iter().position(fits) {
            return index;
        }
        counters.buffers_made += 1;
        self.chunks.push(Chunk {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compositor_renderer staging"),
                size: CHUNK_SIZE.max(size.next_power_of_two()).min(self.max_write),
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            }),
            state: ChunkState::Mapped,
            used: 0,
            last_used: Instant::now(),
            mapped_again: Arc::new(AtomicBool::new(false)),
        });
        self.chunks.len() - 1
    }

    fn take_back_mapped(&mut self) {
        for chunk in &mut self.chunks {
            if chunk.state == ChunkState::InFlight && chunk.mapped_again.load(Ordering::Acquire) {
                chunk.state = ChunkState::Mapped;
                chunk.used = 0;
            }
        }
    }

    /// Unmaps the buffers that the pending frame wrote, before the submission that reads them.
    pub(crate) fn unmap_written(&mut self) {
        for chunk in &mut self.chunks {
            if chunk.state == ChunkState::Mapped && chunk.used > 0 {
                chunk.buffer.unmap();
                chunk.state = ChunkState::InFlight;
                chunk.mapped_again.store(false, Ordering::Release);
            }
        }
    }

    /// After the submission: maps the buffers that it reads again, for later frames, and drops the free buffers that
    /// are too old or over the budget.
    pub(crate) fn map_again(&mut self) {
        // Frames that write no staging buffer must also free the ones from earlier frames.
        self.take_back_mapped();
        for chunk in &mut self.chunks {
            if chunk.state == ChunkState::InFlight && chunk.used > 0 {
                chunk.used = 0;
                let mapped_again = chunk.mapped_again.clone();
                chunk.buffer.map_async(wgpu::MapMode::Write, .., move |result| {
                    mapped_again.store(result.is_ok(), Ordering::Release);
                });
            }
        }
        let now = Instant::now();
        self.chunks.retain(|chunk| {
            chunk.state == ChunkState::InFlight || now.duration_since(chunk.last_used) < STAGING_KEEP_TIME
        });
        self.chunks.sort_by_key(|chunk| std::cmp::Reverse(chunk.last_used));
        let mut free_bytes = 0;
        self.chunks.retain(|chunk| {
            if chunk.state == ChunkState::InFlight {
                return true;
            }
            free_bytes += chunk.buffer.size();
            free_bytes <= STAGING_FREE_BUDGET
        });
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.chunks.iter().map(|chunk| chunk.buffer.size()).sum()
    }

    /// wgpu keeps the buffers in flight until the GPU is done with them.
    pub(crate) fn trim(&mut self) {
        self.chunks
            .retain(|chunk| chunk.state == ChunkState::Mapped && chunk.used > 0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InstanceBufferState {
    Free,
    Taken,
    InFlight,
}

enum MapResult {
    Pending,
    Ready,
    Failed,
}

struct InstanceBuffer {
    buffer: wgpu::Buffer,
    state: InstanceBufferState,
    last_used: Instant,
    map_result: Arc<AtomicU8>,
}

/// Vertex buffers that the CPU fills while mapped and the GPU reads after the flush unmaps them.
#[derive(Default)]
pub(crate) struct InstanceBufferPool {
    buffers: Vec<InstanceBuffer>,
}

impl InstanceBufferPool {
    pub(crate) fn take(
        &mut self,
        device: &wgpu::Device,
        counters: &mut FrameCounters,
        size: u64,
        label: &str,
    ) -> wgpu::Buffer {
        self.reclaim();
        let now = Instant::now();
        if let Some(entry) = self
            .buffers
            .iter_mut()
            .find(|entry| entry.state == InstanceBufferState::Free && entry.buffer.size() == size)
        {
            entry.state = InstanceBufferState::Taken;
            entry.last_used = now;
            return entry.buffer.clone();
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        counters.buffers_made = counters.buffers_made.saturating_add(1);
        self.buffers.push(InstanceBuffer {
            buffer: buffer.clone(),
            state: InstanceBufferState::Taken,
            last_used: now,
            map_result: Arc::new(AtomicU8::new(MapResult::Pending as u8)),
        });
        buffer
    }

    pub(crate) fn unmap_taken(&mut self) {
        for entry in &self.buffers {
            if entry.state == InstanceBufferState::Taken {
                entry.buffer.unmap();
            }
        }
    }

    pub(crate) fn map_again(&mut self) {
        for entry in &mut self.buffers {
            if entry.state == InstanceBufferState::Taken {
                entry.state = InstanceBufferState::InFlight;
                let map_result = entry.map_result.clone();
                map_result.store(MapResult::Pending as u8, Ordering::Release);
                entry.buffer.map_async(wgpu::MapMode::Write, .., move |result| {
                    let result = if result.is_ok() {
                        MapResult::Ready
                    } else {
                        MapResult::Failed
                    };
                    map_result.store(result as u8, Ordering::Release);
                });
            }
        }
        self.trim_free();
    }

    /// Gives back the buffers of a frame that was not submitted. They remain mapped.
    pub(crate) fn return_taken(&mut self) {
        for entry in &mut self.buffers {
            if entry.state == InstanceBufferState::Taken {
                entry.state = InstanceBufferState::Free;
            }
        }
        self.trim_free();
    }

    fn reclaim(&mut self) {
        self.buffers.retain_mut(|entry| {
            if entry.state == InstanceBufferState::InFlight {
                let result = entry.map_result.load(Ordering::Acquire);
                if result == MapResult::Failed as u8 {
                    return false;
                }
                if result == MapResult::Ready as u8 {
                    entry.state = InstanceBufferState::Free;
                }
            }
            true
        });
    }

    fn trim_free(&mut self) {
        self.reclaim();
        let now = Instant::now();
        self.buffers.retain(|entry| {
            entry.state != InstanceBufferState::Free || now.duration_since(entry.last_used) < STAGING_KEEP_TIME
        });
        self.buffers.sort_by_key(|entry| std::cmp::Reverse(entry.last_used));
        let mut free_bytes = 0u64;
        self.buffers.retain(|entry| {
            if entry.state != InstanceBufferState::Free {
                return true;
            }
            free_bytes = free_bytes.saturating_add(entry.buffer.size());
            free_bytes <= STAGING_FREE_BUDGET
        });
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.buffers
            .iter()
            .map(|entry| entry.buffer.size())
            .fold(0, u64::saturating_add)
    }

    pub(crate) fn clear(&mut self) {
        self.buffers.clear();
    }
}

/// The render pass that the frame recorded last, or the clear that waits for one.
enum Pass {
    None,
    /// A clear of the whole target that no pass recorded yet.
    Clear {
        target: wgpu::Texture,
        view: wgpu::TextureView,
        color: wgpu::Color,
    },
    Open {
        target: wgpu::Texture,
        pass: Box<wgpu::RenderPass<'static>>,
    },
}

pub(crate) struct PendingFrame {
    /// Before the encoder, so that an open pass ends before the encoder goes.
    pass: Pass,
    encoder: Option<wgpu::CommandEncoder>,
    first: Vec<wgpu::CommandBuffer>,
    pub(crate) staging: StagingRing,
    pub(crate) instance_buffers: InstanceBufferPool,
    pub(crate) counters: FrameCounters,
    pub(crate) clear_alone: bool,
}

impl PendingFrame {
    pub(crate) fn new(device: &wgpu::Device, clear_alone: bool) -> Self {
        Self {
            pass: Pass::None,
            encoder: None,
            first: Vec::new(),
            staging: StagingRing::new(device),
            instance_buffers: InstanceBufferPool::default(),
            counters: FrameCounters::default(),
            clear_alone,
        }
    }

    /// A clear waits until the caller records it before work that reads or writes its target, see `record_clear_of()`.
    pub(crate) fn encoder(&mut self, device: &wgpu::Device) -> &mut wgpu::CommandEncoder {
        if matches!(self.pass, Pass::Open { .. }) {
            self.pass = Pass::None;
        }
        self.encoder.get_or_insert_with(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor_renderer frame"),
            })
        })
    }

    /// Records the clear that waits, if its target is `texture`, before work that reads or writes the texture.
    pub(crate) fn record_clear_of(&mut self, device: &wgpu::Device, texture: &wgpu::Texture) {
        if matches!(&self.pass, Pass::Clear { target, .. } if target == texture) {
            self.record_clear(device);
        }
    }

    /// Takes the clear that waits for `texture`, which a draw list into it then draws, see `Renderer::render_part()`.
    pub(crate) fn take_clear_of(&mut self, texture: &wgpu::Texture) -> Option<wgpu::Color> {
        let Pass::Clear { target, color, .. } = &self.pass else {
            return None;
        };
        if target != texture {
            return None;
        }
        let color = *color;
        self.pass = Pass::None;
        Some(color)
    }

    pub(crate) fn clear_waiting_for(&self, texture: &wgpu::Texture) -> Option<wgpu::Color> {
        match &self.pass {
            Pass::Clear { target, color, .. } if target == texture => Some(*color),
            _ => None,
        }
    }

    fn record_other_clear(&mut self, device: &wgpu::Device, texture: &wgpu::Texture) {
        if matches!(&self.pass, Pass::Clear { target, .. } if target != texture) {
            self.record_clear(device);
        }
    }

    fn record_clear(&mut self, device: &wgpu::Device) {
        let Pass::Clear { view, color, .. } = std::mem::replace(&mut self.pass, Pass::None) else {
            return;
        };
        self.counters.render_passes += 1;
        let clear = wgpu::LoadOp::Clear(color);
        drop(begin_render_pass(self.encoder(device), LIST_LABEL, &view, clear, false));
    }

    pub(crate) fn settle(&mut self, device: &wgpu::Device) {
        self.record_clear(device);
        if matches!(self.pass, Pass::Open { .. }) {
            self.pass = Pass::None;
        }
    }

    /// A draw list can read other targets in its opening passes, so the frame records any clear of another target first.
    pub(crate) fn begin_list(&mut self, device: &wgpu::Device, target: &wgpu::Texture, keeps_open_pass: bool) {
        self.record_other_clear(device, target);
        if !keeps_open_pass {
            self.encoder(device);
        }
    }

    /// The caller gives it back with `put_encoder()` before any other call to the frame.
    pub(crate) fn take_encoder(&mut self, device: &wgpu::Device) -> wgpu::CommandEncoder {
        self.encoder(device);
        self.encoder.take().unwrap_or_else(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor_renderer frame"),
            })
        })
    }

    pub(crate) fn put_encoder(&mut self, encoder: wgpu::CommandEncoder) {
        self.encoder = Some(encoder);
    }

    pub(crate) fn keep_open(&mut self, target: &wgpu::Texture, pass: wgpu::RenderPass<'static>) {
        self.pass = Pass::Open {
            target: target.clone(),
            pass: Box::new(pass),
        };
    }

    /// Makes the next draw list into `target` begin its pass with a clear to `color`, see rule 5 above.
    pub(crate) fn clear_later(
        &mut self,
        device: &wgpu::Device,
        target: &wgpu::Texture,
        view: &wgpu::TextureView,
        color: wgpu::Color,
    ) {
        // A clear of the same target that waits is replaced. Other work is recorded first.
        if matches!(&self.pass, Pass::Clear { target: cleared, .. } if cleared == target) {
            self.pass = Pass::None;
        }
        self.settle(device);
        self.pass = Pass::Clear {
            target: target.clone(),
            view: view.clone(),
            color,
        };
    }

    /// A continued pass keeps its viewport and scissor. The caller gives the pass back with `keep_open()` before using the frame.
    pub(crate) fn pass_for_list(
        &mut self,
        device: &wgpu::Device,
        target: &wgpu::Texture,
        view: &wgpu::TextureView,
        load: wgpu::LoadOp<wgpu::Color>,
        continues: bool,
    ) -> (wgpu::RenderPass<'static>, bool) {
        let open_on_target = match &self.pass {
            Pass::Open { target: open, .. } => open == target,
            _ => false,
        };
        if continues && open_on_target && matches!(load, wgpu::LoadOp::Load) {
            let Pass::Open { pass, .. } = std::mem::replace(&mut self.pass, Pass::None) else {
                unreachable!("the pass is open");
            };
            return (*pass, true);
        }
        let waiting_clear = match &self.pass {
            Pass::Clear {
                target: cleared, color, ..
            } if cleared == target => Some(*color),
            _ => None,
        };
        if waiting_clear.is_some() {
            self.pass = Pass::None;
        }
        let load = match (load, waiting_clear) {
            (wgpu::LoadOp::Load, Some(color)) => wgpu::LoadOp::Clear(color),
            (load, _) => load,
        };
        (self.begin_pass(device, view, load), false)
    }

    pub(crate) fn begin_pass(
        &mut self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> wgpu::RenderPass<'static> {
        self.settle(device);
        self.counters.render_passes += 1;
        begin(self.encoder(device), LIST_LABEL, view, load).forget_lifetime()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.encoder.is_none() && matches!(self.pass, Pass::None) && self.first.is_empty()
    }

    pub(crate) fn put_first(&mut self, command_buffer: wgpu::CommandBuffer) {
        self.first.push(command_buffer);
    }

    pub(crate) fn finish(&mut self, device: &wgpu::Device) -> (Vec<wgpu::CommandBuffer>, Option<wgpu::CommandBuffer>) {
        self.settle(device);
        let encoder = self.encoder.take().map(wgpu::CommandEncoder::finish);
        (std::mem::take(&mut self.first), encoder)
    }
}

/// The renderer uses the workarounds for stale color and alpha only on radv because they can add a pass or a read of
/// the destination.
pub(crate) fn is_radv(device: &wgpu::Device) -> bool {
    let info = device.adapter_info();
    info.backend == wgpu::Backend::Vulkan && info.driver == "radv"
}

/// On radv, a draw that blends with the destination right after the clear can read texels from before the clear. A pass
/// that only clears flushes the color cache before the draws of the next pass.
pub(crate) fn begin_render_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    clear_alone: bool,
) -> wgpu::RenderPass<'e> {
    if clear_alone && matches!(load, wgpu::LoadOp::Clear(_)) {
        drop(begin(encoder, label, view, load));
        return begin(encoder, label, view, wgpu::LoadOp::Load);
    }
    begin(encoder, label, view, load)
}

fn begin<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}
