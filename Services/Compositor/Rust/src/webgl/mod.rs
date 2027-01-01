/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WebGL contexts of the clients: the GL contexts that C++ makes for them, and what replaying their commands needs
//! to know between messages.

pub mod custom;
pub mod gl;
pub mod gl_constants;
pub mod host;
pub mod object_map;
pub mod replay;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::webgl::vocabulary::{CommandType, MAX_COMMAND_STRUCT_SIZE};
use libcompositing_rust::webgl::wire::{HEADER_SIZE, read_header};
use libcompositing_rust::webgl::{ImageSource, SHARED_DATA_REGION_OFFSET};
use libgfx_rust::{IntRect, IntSize};

use self::custom::{clear_buffer_to_default_values, reading_the_resolved_drawing_buffer, supported_extensions};
use self::gl::GlFunctions;
use self::gl_constants::GL_MAP_READ_BIT;
use self::host::{ContextLoss, ContextOptions, DefaultBuffers, MappedMemory, PresentOutcome, WebGLHost};
use self::object_map::ObjectMap;
use self::replay::{PayloadInSharedMemory, ReplayError, Replayer, has_only_pixel_data};
use crate::crash_note::WorkForClient;
use crate::host::WebContentClientId;

const MAX_DRAWING_BUFFER_DIMENSION: i32 = 16384;

/// A copy of what is replayed that holds more than this is not kept for the next message.
const MAX_KEPT_SCRATCH_SIZE: usize = 1024 * 1024;

/// A record with a payload this big, which holds only the values of pixels, is replayed where WebContent wrote it
/// rather than copied.
const SMALLEST_PAYLOAD_REPLAYED_IN_PLACE: usize = 16 * 1024;

pub struct CreatedContext {
    pub canvas_id: CanvasId,
    pub supported_extensions: Vec<String>,
}

pub struct ReadPixelsResult {
    pub length: i32,
    pub columns: i32,
    pub rows: i32,
}

/// A context is checked this often after its last use, since the GPU can take seconds to report the errors of that use.
const CHECKS_AFTER_LAST_USE: u8 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Loss {
    None,
    Noticed(ContextLoss),
    Told,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LostContext {
    pub client: WebContentClientId,
    pub canvas_id: CanvasId,
}

struct WebGLContext {
    webgl2: bool,
    /// Whether the drawing buffer has an alpha channel (WebGLContextAttributes.alpha).
    alpha: bool,
    /// The color mask that the page set, which GL does not have while an opaque drawing buffer is bound for drawing.
    page_color_mask: [u8; 4],
    objects: ObjectMap,
    command_buffer: Option<Box<dyn MappedMemory>>,
    /// A drawing buffer that is not preserved is cleared before the next command that draws or reads after the frame
    /// was presented, which goes on being the content of the canvas until then.
    needs_clear_before_next_frame: bool,
    drawing_count: u64,
    stashed_errors: Vec<u32>,
    loss: Loss,
    checks_left: u8,
    /// Where what is replayed is copied to, so that WebContent cannot change it while it is checked and replayed. Its
    /// elements keep the data of the records aligned as WebContent wrote it.
    scratch: Vec<u64>,
}

impl WebGLContext {
    fn is_lost(&self) -> bool {
        self.loss != Loss::None
    }

    fn notice_loss<H: WebGLHost>(&mut self, host: &H, client: WebContentClientId, canvas_id: CanvasId) {
        self.checks_left = CHECKS_AFTER_LAST_USE;
        if !self.is_lost() {
            self.note(host.webgl_context_loss(client, canvas_id));
        }
    }

    fn note(&mut self, loss: ContextLoss) {
        if loss.is_lost {
            self.loss = Loss::Noticed(loss);
        }
    }

    fn new(webgl2: bool, alpha: bool) -> Self {
        Self {
            webgl2,
            alpha,
            page_color_mask: [1, 1, 1, 1],
            objects: ObjectMap::default(),
            command_buffer: None,
            needs_clear_before_next_frame: false,
            drawing_count: 0,
            stashed_errors: Vec::new(),
            loss: Loss::None,
            checks_left: CHECKS_AFTER_LAST_USE,
            scratch: Vec::new(),
        }
    }

    fn give_back_scratch(&mut self, scratch: Vec<u64>) {
        if scratch.capacity() * size_of::<u64>() <= MAX_KEPT_SCRATCH_SIZE {
            self.scratch = scratch;
        }
    }
}

/// Copies bytes that WebContent can write while they are replayed into the scratch, which keeps the data of the records
/// as aligned as WebContent wrote it, and returns the copy, or nothing when the scratch cannot grow.
///
/// # Safety
///
/// `bytes` is valid for reads of `size` bytes.
unsafe fn copy_to_scratch(scratch: &mut Vec<u64>, bytes: *const u8, size: usize) -> Option<&[u8]> {
    #[cfg(test)]
    if testing::scratch_cannot_grow() {
        return None;
    }
    let words = size.div_ceil(size_of::<u64>());
    scratch.clear();
    scratch.try_reserve_exact(words).ok()?;
    // SAFETY: The caller passes as many readable bytes, and the scratch has room for them. The last word is zeroed
    //         before the copy, so every word up to the new length is initialized.
    unsafe {
        if let Some(last_word) = words.checked_sub(1) {
            scratch.as_mut_ptr().add(last_word).write(0);
        }
        core::ptr::copy_nonoverlapping(bytes, scratch.as_mut_ptr().cast::<u8>(), size);
        scratch.set_len(words);
        Some(ak::slice_from_raw_parts(scratch.as_ptr().cast::<u8>(), size))
    }
}

/// Returns false when the records could not be copied.
///
/// # Safety
///
/// `commands` is valid for reads of the bytes of `records`.
unsafe fn replay_copied_records<H: WebGLHost>(
    replayer: &mut Replayer<'_, H>,
    scratch: &mut Vec<u64>,
    commands: *const u8,
    records: Range<usize>,
) -> Result<bool, ReplayError> {
    if records.is_empty() {
        return Ok(true);
    }
    // SAFETY: Guaranteed by the caller.
    let Some(copy) = (unsafe { copy_to_scratch(scratch, commands.add(records.start), records.len()) }) else {
        return Ok(false);
    };
    replayer.replay_commands(copy)?;
    Ok(true)
}

/// Replays records that WebContent can write while they are replayed. Runs of records are copied before they are
/// replayed, and a record with a large payload of only pixel values is replayed where it is, with only its struct
/// copied. Records that cannot be copied end the replay, and false is returned.
///
/// # Safety
///
/// `commands` is valid for reads of `size` bytes, which stay mapped while they are replayed.
unsafe fn replay_records_in_shared_memory<H: WebGLHost>(
    replayer: &mut Replayer<'_, H>,
    scratch: &mut Vec<u64>,
    commands: *const u8,
    size: usize,
) -> Result<bool, ReplayError> {
    let mut copied_records_start = 0;
    let mut offset = 0;
    while size - offset >= HEADER_SIZE {
        let mut header = [0_u8; HEADER_SIZE];
        // SAFETY: The header lies inside the records.
        unsafe { core::ptr::copy_nonoverlapping(commands.add(offset), header.as_mut_ptr(), HEADER_SIZE) };
        let Some((type_number, payload_size)) = read_header(&header) else {
            break;
        };
        let payload_start = offset + HEADER_SIZE;
        if payload_size > size - payload_start {
            break;
        }
        let command_type = CommandType::from_number(type_number).filter(|&command_type| {
            payload_size >= SMALLEST_PAYLOAD_REPLAYED_IN_PLACE && has_only_pixel_data(command_type)
        });
        if let Some(command_type) = command_type {
            // SAFETY: Guaranteed by the caller.
            if !unsafe { replay_copied_records(replayer, scratch, commands, copied_records_start..offset)? } {
                return Ok(false);
            }
            // SAFETY: The payload lies inside the records.
            let payload = unsafe { commands.add(payload_start) };
            // SAFETY: As above.
            let struct_size = payload_size.min(MAX_COMMAND_STRUCT_SIZE);
            let Some(struct_bytes) = (unsafe { copy_to_scratch(scratch, payload, struct_size) }) else {
                return Ok(false);
            };
            replayer.payload_in_shared_memory = Some(PayloadInSharedMemory {
                start: payload,
                size: payload_size,
            });
            let result = replayer.replay_record(command_type, struct_bytes);
            replayer.payload_in_shared_memory = None;
            result?;
            copied_records_start = payload_start + payload_size;
        }
        offset = payload_start + payload_size;
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { replay_copied_records(replayer, scratch, commands, copied_records_start..size) }
}

#[derive(Default)]
pub struct WebGLContexts {
    gl: Option<Box<GlFunctions>>,
    clients: HashMap<WebContentClientId, HashMap<CanvasId, WebGLContext>>,
    lost_contexts_to_tell: Vec<LostContext>,
}

impl WebGLContexts {
    #[cfg(test)]
    fn with_gl_functions(gl: GlFunctions) -> Self {
        Self {
            gl: Some(Box::new(gl)),
            clients: HashMap::new(),
            lost_contexts_to_tell: Vec::new(),
        }
    }

    fn context_and_gl(
        &mut self,
        client: WebContentClientId,
        canvas_id: CanvasId,
    ) -> Result<(&mut WebGLContext, &GlFunctions), ReplayError> {
        let context = self
            .clients
            .get_mut(&client)
            .and_then(|contexts| contexts.get_mut(&canvas_id))
            .ok_or(ReplayError("WebContent named a WebGL context that it has not created"))?;
        let gl = self
            .gl
            .as_deref()
            .expect("the GL functions are loaded before the first context is created");
        Ok((context, gl))
    }

    /// None where the context could not be created, which is no misbehavior: the canvas has no context then.
    pub fn create<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        options: ContextOptions,
    ) -> Option<CreatedContext> {
        let dimensions = 1..=MAX_DRAWING_BUFFER_DIMENSION;
        if !dimensions.contains(&options.size.width) || !dimensions.contains(&options.size.height) {
            return None;
        }
        let mut created = self.try_to_create(host, client, options);
        if created.is_none() {
            // NB: GL makes no context for a GPU that went away until every context it lost with that GPU is gone.
            if self.let_go_of_lost_contexts(host) {
                created = self.try_to_create(host, client, options);
            }
        }
        if created.is_none() && options.antialias {
            // NB: A context is lost if GL has no memory for its antialiased drawing buffer.
            let options = ContextOptions {
                antialias: false,
                ..options
            };
            created = self.try_to_create(host, client, options);
        }
        created
    }

    fn try_to_create<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        options: ContextOptions,
    ) -> Option<CreatedContext> {
        let canvas_id = host.allocate_canvas_id();
        if !host.create_webgl_context(client, canvas_id, options) {
            return None;
        }
        if self.gl.is_none() {
            // SAFETY: The host answers the address of a GL function or null.
            match unsafe { GlFunctions::load(|name| host.gl_proc_address(name)) } {
                Ok(gl) => self.gl = Some(Box::new(gl)),
                Err(missing_function) => {
                    ak::warnln!("Compositor: Cannot replay WebGL without {missing_function:?}");
                    host.destroy_webgl_context(client, canvas_id);
                    return None;
                }
            }
        }
        let gl = self.gl.as_deref().expect("the GL functions are loaded");
        let defaults = host.make_webgl_context_current(client, canvas_id);
        if host.webgl_context_loss(client, canvas_id).is_lost {
            host.destroy_webgl_context(client, canvas_id);
            return None;
        }
        // NB: GL zeroes a new drawing buffer, which one without an alpha channel would show as transparent.
        if !options.alpha {
            clear_buffer_to_default_values(gl, options.webgl2, options.alpha, defaults);
        }
        let supported_extensions = supported_extensions(gl);
        self.clients
            .entry(client)
            .or_default()
            .insert(canvas_id, WebGLContext::new(options.webgl2, options.alpha));
        Some(CreatedContext {
            canvas_id,
            supported_extensions,
        })
    }

    /// A context that is gone already is no misbehavior, as it is not for a 2D canvas.
    pub fn destroy<H: WebGLHost>(&mut self, host: &H, client: WebContentClientId, canvas_id: CanvasId) {
        if self
            .clients
            .get_mut(&client)
            .and_then(|contexts| contexts.remove(&canvas_id))
            .is_some_and(|context| context.loss != Loss::Told)
        {
            host.destroy_webgl_context(client, canvas_id);
        }
    }

    /// The C++ side destroys the GL contexts of a client that went away with the rest of what it holds for it.
    pub fn forget_client(&mut self, client: WebContentClientId) {
        self.clients.remove(&client);
    }

    pub fn set_command_buffer(
        &mut self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        command_buffer: Option<Box<dyn MappedMemory>>,
    ) -> Result<(), ReplayError> {
        let (context, _) = self.context_and_gl(client, canvas_id)?;
        let command_buffer = command_buffer
            .filter(|command_buffer| command_buffer.len() > SHARED_DATA_REGION_OFFSET)
            .ok_or(ReplayError("WebContent sent an invalid WebGL shared command buffer"))?;
        context.command_buffer = Some(command_buffer);
        Ok(())
    }

    /// Loses the context when `commands` answers false, which means that it did not replay all of them: what WebContent
    /// sends next relies on every command before it.
    fn replay<H: WebGLHost>(
        context: &mut WebGLContext,
        gl: &GlFunctions,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        image_sources: &[ImageSource],
        commands: impl FnOnce(&mut Replayer<'_, H>) -> Result<bool, ReplayError>,
    ) -> Result<(), ReplayError> {
        if context.is_lost() {
            return Ok(());
        }
        let defaults = host.make_webgl_context_current(client, canvas_id);
        clear_drawing_buffer_if_needed(context, gl, defaults);
        let mut replayer = Replayer {
            gl,
            host,
            client,
            canvas_id,
            webgl2: context.webgl2,
            objects: &mut context.objects,
            stashed_errors: &mut context.stashed_errors,
            defaults,
            alpha: context.alpha,
            page_color_mask: &mut context.page_color_mask,
            image_sources,
            payload_in_shared_memory: None,
            drew: false,
        };
        // NB: This also masks the alpha of a new context's drawing buffer before the page first draws to it.
        replayer.keep_drawing_buffer_opaque();
        let result = commands(&mut replayer);
        context.drawing_count += u64::from(replayer.drew);
        context.notice_loss(host, client, canvas_id);
        if !result? && !context.is_lost() {
            context.note(ContextLoss {
                is_lost: true,
                is_gpu_reset: false,
            });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_commands_from_shared_buffer<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        offset: u64,
        size_in_bytes: u64,
        flush_sequence_number: u64,
        image_sources: &[ImageSource],
    ) -> Result<(), ReplayError> {
        let (context, gl) = self.context_and_gl(client, canvas_id)?;
        let Some(command_buffer) = context.command_buffer.as_deref() else {
            return Err(ReplayError(
                "WebContent published WebGL commands without a shared command buffer",
            ));
        };
        let base = command_buffer.as_mut_ptr();
        let region_size = command_buffer.len() - SHARED_DATA_REGION_OFFSET;
        let range = usize::try_from(offset)
            .ok()
            .zip(usize::try_from(size_in_bytes).ok())
            .filter(|&(offset, size)| {
                offset.is_multiple_of(libcompositing_rust::webgl::wire::RECORD_ALIGNMENT)
                    && offset <= region_size
                    && size <= region_size - offset
            });
        let Some((offset, size)) = range else {
            return Err(ReplayError(
                "WebContent published an invalid WebGL shared command buffer range",
            ));
        };
        let mut scratch = core::mem::take(&mut context.scratch);
        // SAFETY: The range lies inside the region of records of the mapping, which is readable.
        let commands = unsafe { base.add(SHARED_DATA_REGION_OFFSET + offset) };
        let result = Self::replay(context, gl, host, client, canvas_id, image_sources, |replayer| {
            // SAFETY: The context holds the mapping while the records are replayed.
            unsafe { replay_records_in_shared_memory(replayer, &mut scratch, commands, size) }
        });
        // NB: The records were replayed, so WebContent may write over them once it learns that they were taken.
        // SAFETY: The mapping starts at a page, where the u64 that the sequence number is stored in is, and WebContent
        //         only reads it.
        unsafe { AtomicU64::from_ptr(base.cast::<u64>()) }.store(flush_sequence_number, Ordering::Release);
        context.give_back_scratch(scratch);
        result
    }

    pub fn execute_commands<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        commands: Option<&dyn MappedMemory>,
        size_in_bytes: u64,
        image_sources: &[ImageSource],
    ) -> Result<(), ReplayError> {
        let (context, gl) = self.context_and_gl(client, canvas_id)?;
        let commands = commands.ok_or(ReplayError("WebContent sent an invalid WebGL command buffer"))?;
        let size = usize::try_from(size_in_bytes)
            .ok()
            .filter(|&size| size <= commands.len())
            .ok_or(ReplayError(
                "WebContent sent more WebGL commands than their buffer holds",
            ))?;
        let mut scratch = core::mem::take(&mut context.scratch);
        let result = Self::replay(context, gl, host, client, canvas_id, image_sources, |replayer| {
            // SAFETY: The mapping holds as many readable bytes, and the caller holds it while the records are replayed.
            unsafe { replay_records_in_shared_memory(replayer, &mut scratch, commands.as_mut_ptr(), size) }
        });
        context.give_back_scratch(scratch);
        result
    }

    pub fn take_lost_contexts_to_tell<H: WebGLHost>(&mut self, host: &H) -> Vec<LostContext> {
        if self.untold_losses().next().is_some() {
            self.let_go_of_lost_contexts(host);
        }
        core::mem::take(&mut self.lost_contexts_to_tell)
    }

    /// Checks the contexts that were used lately, and answers whether they have to be checked again later.
    pub fn check_contexts_used_lately<H: WebGLHost>(&mut self, host: &H) -> bool {
        self.check_idle_contexts(host, |context| {
            let is_due = context.checks_left > 0;
            context.checks_left = context.checks_left.saturating_sub(1);
            is_due
        });
        self.clients
            .values()
            .flat_map(HashMap::values)
            .any(|context| !context.is_lost() && context.checks_left > 0)
    }

    fn check_idle_contexts<H: WebGLHost>(&mut self, host: &H, is_due: impl Fn(&mut WebGLContext) -> bool) {
        for (&client, contexts) in &mut self.clients {
            let _work = WorkForClient::begin(client);
            for (&canvas_id, context) in contexts {
                if !context.is_lost() && is_due(context) {
                    context.note(host.idle_webgl_context_loss(client, canvas_id));
                }
            }
        }
    }

    fn untold_losses(&self) -> impl Iterator<Item = ContextLoss> {
        self.clients
            .values()
            .flat_map(HashMap::values)
            .filter_map(|context| match context.loss {
                Loss::Noticed(loss) => Some(loss),
                Loss::None | Loss::Told => None,
            })
    }

    /// Finds every context that GL lost, and destroys the GL contexts of them all: GL makes no new one for a GPU that went
    /// away as long as one of them is left. Answers whether there were any.
    fn let_go_of_lost_contexts<H: WebGLHost>(&mut self, host: &H) -> bool {
        self.check_idle_contexts(host, |_| true);
        if self.untold_losses().next().is_none() {
            return false;
        }
        let gpu_was_reset = self.untold_losses().any(|loss| loss.is_gpu_reset);
        for (&client, contexts) in &mut self.clients {
            let _work = WorkForClient::begin(client);
            for (&canvas_id, context) in contexts {
                let is_lost = match context.loss {
                    Loss::None => gpu_was_reset,
                    Loss::Noticed(_) => true,
                    Loss::Told => false,
                };
                if is_lost {
                    context.loss = Loss::Told;
                    host.destroy_webgl_context(client, canvas_id);
                    self.lost_contexts_to_tell.push(LostContext { client, canvas_id });
                }
            }
        }
        true
    }

    pub fn execute_sync_call<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        request: &[u8],
    ) -> Result<Vec<u8>, ReplayError> {
        let (context, gl) = self.context_and_gl(client, canvas_id)?;
        let mut scratch = core::mem::take(&mut context.scratch);
        // SAFETY: The request is readable.
        let Some(request) = (unsafe { copy_to_scratch(&mut scratch, request.as_ptr(), request.len()) }) else {
            return Err(ReplayError(
                "WebContent sent a WebGL synchronous call too large to copy",
            ));
        };
        let mut reply = Vec::new();
        let result = Self::replay(context, gl, host, client, canvas_id, &[], |replayer| {
            reply = replayer.handle_sync_request(request)?;
            Ok(true)
        });
        context.give_back_scratch(scratch);
        if context.is_lost() {
            reply.clear();
        }
        result.map(|()| reply)
    }

    pub fn present<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        preserve_drawing_buffer: bool,
    ) -> Result<bool, ReplayError> {
        let (context, _) = self.context_and_gl(client, canvas_id)?;
        if context.is_lost() {
            return Ok(false);
        }
        let outcome = host.present_webgl_context(
            client,
            canvas_id,
            preserve_drawing_buffer,
            context.needs_clear_before_next_frame,
        );
        if outcome != PresentOutcome::ShowedPresentedFrame {
            context.notice_loss(host, client, canvas_id);
            if context.is_lost() {
                return Ok(false);
            }
        }
        match outcome {
            PresentOutcome::Presented => {
                if !preserve_drawing_buffer {
                    context.needs_clear_before_next_frame = true;
                }
            }
            PresentOutcome::ShowedPresentedFrame => {}
            PresentOutcome::NoDrawingBuffer => {
                ak::warnln!("Compositor: Cannot present a WebGL context without a drawing buffer");
            }
        }
        Ok(outcome == PresentOutcome::Presented)
    }

    /// A context that is gone already is left alone.
    pub fn clear_drawing_buffer<H: WebGLHost>(&mut self, host: &H, client: WebContentClientId, canvas_id: CanvasId) {
        let Ok((context, gl)) = self.context_and_gl(client, canvas_id) else {
            return;
        };
        if context.is_lost() {
            return;
        }
        let defaults = host.make_webgl_context_current(client, canvas_id);
        clear_drawing_buffer(context, gl, defaults);
        context.notice_loss(host, client, canvas_id);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn read_pixels<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        rect: IntRect,
        format: u32,
        r#type: u32,
        buffer_size: i32,
        pixels: Option<&dyn MappedMemory>,
    ) -> Result<ReadPixelsResult, ReplayError> {
        let (context, gl) = self.context_and_gl(client, canvas_id)?;
        let pixels_size = pixels.map_or(0, |pixels| pixels.len());
        if usize::try_from(buffer_size).map_or(true, |buffer_size| buffer_size > pixels_size) {
            return Err(ReplayError("WebContent sent an invalid WebGL readPixels buffer"));
        }
        let mut result = ReadPixelsResult {
            length: 0,
            columns: 0,
            rows: 0,
        };
        if context.is_lost() {
            return Ok(result);
        }
        let defaults = host.make_webgl_context_current(client, canvas_id);
        clear_drawing_buffer_if_needed(context, gl, defaults);
        let destination = pixels.map_or(core::ptr::null_mut(), |pixels| pixels.as_mut_ptr());
        // SAFETY: The context is current, and GL writes at most `buffer_size` bytes, which the mapping holds.
        reading_the_resolved_drawing_buffer(host, client, canvas_id, gl, defaults, || unsafe {
            (gl.read_pixels_robust_angle)(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                format,
                r#type,
                buffer_size,
                &raw mut result.length,
                &raw mut result.columns,
                &raw mut result.rows,
                destination.cast(),
            );
        });
        context.notice_loss(host, client, canvas_id);
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn read_buffer_sub_data<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        target: u32,
        offset: i64,
        size: i64,
        data: Option<&dyn MappedMemory>,
    ) -> Result<bool, ReplayError> {
        let (context, gl) = self.context_and_gl(client, canvas_id)?;
        let data_size = data.map_or(0, |data| data.len());
        let Some(size) = usize::try_from(size).ok().filter(|&size| size <= data_size) else {
            return Err(ReplayError("WebContent sent an invalid WebGL buffer readback target"));
        };
        if context.is_lost() {
            return Ok(false);
        }
        host.make_webgl_context_current(client, canvas_id);
        // SAFETY: The context is current.
        let mapped = unsafe { (gl.map_buffer_range)(target, offset as isize, size as isize, GL_MAP_READ_BIT) };
        if mapped.is_null() {
            context.notice_loss(host, client, canvas_id);
            return Ok(false);
        }
        if let Some(data) = data {
            // SAFETY: GL mapped `size` bytes of the buffer, and the shared memory holds at least as many.
            unsafe { core::ptr::copy_nonoverlapping(mapped.cast::<u8>(), data.as_mut_ptr(), size) };
        }
        // SAFETY: The context is current, and the buffer of the target is mapped.
        unsafe { (gl.unmap_buffer)(target) };
        context.notice_loss(host, client, canvas_id);
        Ok(true)
    }

    /// The canvas shows the same pixels for as long as this answers the same. Drawing into a framebuffer of the page
    /// counts as well.
    pub(crate) fn drawing_count(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<u64> {
        Some(self.clients.get(&client)?.get(&canvas_id)?.drawing_count)
    }

    pub fn read_back_drawing_buffer<H: WebGLHost>(
        &mut self,
        host: &H,
        client: WebContentClientId,
        canvas_id: CanvasId,
        rect: IntRect,
        pixels: Option<&dyn MappedMemory>,
    ) -> Result<IntSize, ReplayError> {
        let (context, _) = self.context_and_gl(client, canvas_id)?;
        let Some(pixels) = pixels else {
            return Ok(IntSize::default());
        };
        if context.is_lost() {
            return Ok(IntSize::default());
        }
        // SAFETY: The mapping holds as many writable bytes.
        let size = unsafe {
            host.read_back_webgl_drawing_buffer(
                client,
                canvas_id,
                context.needs_clear_before_next_frame,
                rect,
                pixels.as_mut_ptr(),
                pixels.len(),
            )
        };
        context.notice_loss(host, client, canvas_id);
        Ok(size.unwrap_or_default())
    }
}

fn clear_drawing_buffer_if_needed(context: &mut WebGLContext, gl: &GlFunctions, defaults: DefaultBuffers) {
    if context.needs_clear_before_next_frame {
        clear_drawing_buffer(context, gl, defaults);
    }
}

fn clear_drawing_buffer(context: &mut WebGLContext, gl: &GlFunctions, defaults: DefaultBuffers) {
    clear_buffer_to_default_values(gl, context.webgl2, context.alpha, defaults);
    context.needs_clear_before_next_frame = false;
    context.drawing_count += 1;
}
