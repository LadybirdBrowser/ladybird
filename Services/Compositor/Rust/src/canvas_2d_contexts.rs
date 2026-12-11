/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::color_spaces::canvas_color_space;
use crate::host::WebContentClientId;
use crate::raster_host::RasterHost;
use crate::surfaces::canvas_player::{CanvasChoice, CanvasCounters, CanvasPlayer};
use crate::surfaces::gpu_composition::{CanvasPixels, Fallback, GpuComposition};
use crate::surfaces::painting_surface::PaintingSurface;
use libcompositing_rust::display_list::canvas_2d::for_each_canvas_2d_command;
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::display_list::path_shape::payload_with_path_of_shape;
use libcompositing_rust::display_list::validate::validate_canvas_2d_tape;
use libcompositing_rust::ipc_types::{
    Compositing_Canvas2DCommandStreamSegment, Gfx_AlphaType, Web_Bindings_PredefinedColorSpace,
};
use libgfx_rust::{IntRect, IntSize};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

const RESERVED_CANVAS_ID_COUNT: u64 = 1 << 20;

#[derive(Default)]
pub struct Canvas2DContexts {
    clients: HashMap<WebContentClientId, ClientContexts>,
}

#[derive(Default)]
struct ClientContexts {
    reserved_ids: Range<u64>,
    contexts: HashMap<CanvasId, Context>,
}

struct Context {
    drew_since_presenting: bool,
    /// A canvas that is not double buffered shows the surface its context draws into, and holds no other.
    is_double_buffered: bool,
    alpha: bool,
    will_read_frequently: bool,
    color_space: Web_Bindings_PredefinedColorSpace,
    player: Option<Box<CanvasPlayer>>,
}

pub struct ContextCreation {
    pub canvas_id: CanvasId,
    pub size: IntSize,
    pub alpha: bool,
    pub will_read_frequently: bool,
    pub color_space: Web_Bindings_PredefinedColorSpace,
}

impl Canvas2DContexts {
    pub fn reserve_ids(&mut self, client: WebContentClientId, raster: &RasterHost) -> Result<Range<u64>, &'static str> {
        let contexts = self.clients.entry(client).or_default();
        if !contexts.reserved_ids.is_empty() {
            return Err("WebContent reserved canvas IDs before using up its range");
        }
        let first_id = raster.reserve_canvas_ids(RESERVED_CANVAS_ID_COUNT);
        contexts.reserved_ids = first_id..first_id + RESERVED_CANVAS_ID_COUNT;
        Ok(contexts.reserved_ids.clone())
    }

    pub fn create(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        creation: ContextCreation,
    ) -> Result<(), &'static str> {
        let contexts = self.clients.entry(client).or_default();
        // NB: WebContent names its contexts with the IDs of its range in order, so each ID names one context only.
        if contexts.reserved_ids.is_empty() || creation.canvas_id.0 != contexts.reserved_ids.start {
            return Err("WebContent named a 2D canvas context with an ID other than the next one it reserved");
        }
        contexts.reserved_ids.start += 1;
        // A 2D canvas is one texture of the device. An adapter can take smaller textures than WebContent's size check allows.
        if let Some(largest_side) = raster.largest_surface_side()
            && (creation.size.width > largest_side || creation.size.height > largest_side)
        {
            ak::warnln!(
                "Compositor: Refusing to create a {}x{} 2D canvas, larger than a texture of the device",
                creation.size.width,
                creation.size.height
            );
            return Ok(());
        }
        // NB: A context that cannot be created is not a protocol violation: commands recorded for it are dropped.
        if raster.create_canvas_2d_context(
            client.0,
            creation.canvas_id,
            creation.size,
            creation.alpha,
            creation.will_read_frequently,
            creation.color_space,
        ) {
            contexts.contexts.insert(
                creation.canvas_id,
                Context {
                    drew_since_presenting: false,
                    // A canvas that draws in memory presents onto the GPU.
                    is_double_buffered: creation.will_read_frequently,
                    alpha: creation.alpha,
                    will_read_frequently: creation.will_read_frequently,
                    color_space: creation.color_space,
                    player: None,
                },
            );
        }
        Ok(())
    }

    pub fn destroy(&mut self, client: WebContentClientId, raster: &RasterHost, canvas_id: CanvasId) {
        let Some(contexts) = self.clients.get_mut(&client) else {
            return;
        };
        if contexts.contexts.remove(&canvas_id).is_some() {
            raster.destroy_canvas_2d_context(client.0, canvas_id);
        }
    }

    /// A canvas with drawing it has not presented stays double buffered where a context can show it.
    pub fn stop_double_buffering(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
        some_context_draws_it: impl FnOnce() -> bool,
    ) {
        let Some(context) = self.context_mut(client, canvas_id) else {
            return;
        };
        if !context.is_double_buffered || (context.drew_since_presenting && some_context_draws_it()) {
            return;
        }
        context.is_double_buffered = !raster.try_stop_double_buffering_canvas_2d_context(client.0, canvas_id);
        // The drawing it has not presented shows now.
        if !context.is_double_buffered && context.drew_since_presenting {
            raster.try_present_canvas_2d_context(client.0, canvas_id);
        }
    }

    pub fn double_buffer_again_if_presented(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
    ) {
        let Some(context) = self.context_mut(client, canvas_id) else {
            return;
        };
        if !context.is_double_buffered && !context.drew_since_presenting {
            context.is_double_buffered = raster.try_resume_double_buffering_canvas_2d_context(client.0, canvas_id);
        }
    }

    fn context_mut(&mut self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&mut Context> {
        self.clients.get_mut(&client)?.contexts.get_mut(&canvas_id)
    }

    /// Answers the canvases that presented new content.
    pub fn play_stream(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        segments: &[Compositing_Canvas2DCommandStreamSegment],
        some_context_draws: &dyn Fn(CanvasId) -> bool,
    ) -> Result<Vec<CanvasId>, &'static str> {
        if segments
            .iter()
            .any(|segment| validate_canvas_2d_tape(&segment.tape).is_err())
        {
            return Err("WebContent sent a canvas 2D stream that does not validate");
        }
        let Some(contexts) = self.clients.get_mut(&client) else {
            return Ok(Vec::new());
        };
        // What is drawn into a canvas that is not double buffered shows at once, so a canvas that the stream leaves
        // with drawing it has not presented is double buffered again first.
        let mut draws_without_presenting: HashMap<CanvasId, bool> = HashMap::new();
        for segment in segments {
            let Some(context) = contexts.contexts.get(&segment.canvas_id) else {
                continue;
            };
            if context.is_double_buffered {
                continue;
            }
            let drew = draws_without_presenting
                .entry(segment.canvas_id)
                .or_insert(context.drew_since_presenting);
            *drew = (*drew || !segment.tape.is_empty()) && !segment.present;
        }
        for (canvas_id, drew) in draws_without_presenting {
            if drew
                && some_context_draws(canvas_id)
                && let Some(context) = contexts.contexts.get_mut(&canvas_id)
            {
                context.is_double_buffered = raster.try_resume_double_buffering_canvas_2d_context(client.0, canvas_id);
            }
        }

        let mut canvases_that_presented = Vec::new();
        let mut contexts_that_sampled_video_frames = Vec::new();
        let mut payload_with_path = Vec::new();
        for segment in segments {
            // The canvas may have been destroyed while this segment was pending in
            // WebContent, so a missing context is not a protocol violation.
            let Some(context) = contexts.contexts.get_mut(&segment.canvas_id) else {
                continue;
            };
            if !segment.tape.is_empty() {
                let painting = raster.begin_canvas_2d_painting(client.0, segment.canvas_id);
                if let Some(composition) = raster.composition() {
                    if context.player.is_none() {
                        let (choice, pixels, surface) = match native_canvas(context, &painting, composition) {
                            Ok(chosen) => chosen,
                            Err(reason) => {
                                let mut counters = CanvasCounters::default();
                                counters.count_unusable_canvas(reason);
                                composition.count_canvas(&counters);
                                ak::warnln!("Compositor: Dropping a 2D canvas that cannot have a texture: {reason:?}");
                                painting.end_reporting_whether_video_frames_were_sampled_on_the_gpu();
                                contexts.contexts.remove(&segment.canvas_id);
                                raster.destroy_canvas_2d_context(client.0, segment.canvas_id);
                                continue;
                            }
                        };
                        let mut counters = CanvasCounters::default();
                        counters.count_canvas(choice);
                        composition.count_canvas(&counters);
                        context.player = Some(Box::new(CanvasPlayer::new(
                            composition,
                            surface,
                            client.0,
                            segment.canvas_id.0,
                            pixels,
                            choice == CanvasChoice::NativeReadFrequently,
                        )));
                    }
                    context.player.as_mut().expect("the canvas has a native player").play(
                        composition,
                        &painting,
                        &segment.tape,
                    );
                } else {
                    for_each_canvas_2d_command(&segment.tape, |command_type, payload| {
                        let payload = payload_with_path_of_shape(command_type, payload, &mut payload_with_path);
                        painting.play_command(command_type, payload);
                    });
                }
                if painting.end_reporting_whether_video_frames_were_sampled_on_the_gpu()
                    && !contexts_that_sampled_video_frames.contains(&segment.canvas_id)
                {
                    contexts_that_sampled_video_frames.push(segment.canvas_id);
                }
                context.drew_since_presenting = true;
            }
            if segment.present
                && context.drew_since_presenting
                && raster.try_present_canvas_2d_context(client.0, segment.canvas_id)
            {
                context.drew_since_presenting = false;
                canvases_that_presented.push(segment.canvas_id);
                if let Some(player) = &mut context.player {
                    player.presented();
                }
            }
        }
        canvases_that_presented.sort_unstable();
        canvases_that_presented.dedup();
        // The frames stay held only until WebContent releases them, which follows this stream, so the GPU has to have
        // finished sampling them by then.
        if !contexts_that_sampled_video_frames.is_empty() {
            raster.flush_canvas_2d_contexts(client.0, &contexts_that_sampled_video_frames);
        }
        Ok(canvases_that_presented)
    }

    /// A native canvas supplies a result even when a read fails.
    #[allow(clippy::too_many_arguments)]
    pub fn read_back(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
        rect: IntRect,
        alpha_type: Gfx_AlphaType,
        color_space: Web_Bindings_PredefinedColorSpace,
        pixels: &mut [u8],
    ) -> Option<Option<IntSize>> {
        let composition = raster.composition()?;
        let context = self.clients.get_mut(&client)?.contexts.get_mut(&canvas_id)?;
        let player = context.player.as_mut()?;
        Some(player.read_back(
            composition,
            rect,
            alpha_type == Gfx_AlphaType::Unpremultiplied,
            &canvas_color_space(color_space),
            pixels,
        ))
    }

    pub fn forget_client(&mut self, client: WebContentClientId, raster: &RasterHost) {
        self.clients.remove(&client);
        if let Some(composition) = raster.composition() {
            composition.forget_canvas_images(client.0);
        }
    }
}

/// Fails where the native player would draw the canvas but its surface cannot have a texture.
fn native_canvas(
    context: &Context,
    painting: &crate::raster_host::Canvas2DPainting<'_>,
    composition: &Rc<GpuComposition>,
) -> Result<(CanvasChoice, CanvasPixels, Rc<PaintingSurface>), Option<Fallback>> {
    let surface = painting.surface().ok_or(None)?;
    let pixels = composition
        .canvas_pixels_of(&surface)
        .ok_or(Some(Fallback::PixelFormat))?;
    if pixels.opaque == context.alpha
        || (pixels.to_xyz_d50.is_none() != (context.color_space == Web_Bindings_PredefinedColorSpace::Srgb))
    {
        return Err(Some(Fallback::PixelFormat));
    }
    composition.canvas_texture_for(&surface, pixels).map_err(Some)?;
    let choice = if context.will_read_frequently {
        CanvasChoice::NativeReadFrequently
    } else if pixels.opaque {
        CanvasChoice::NativeOpaque
    } else if pixels.to_xyz_d50.is_some() {
        CanvasChoice::NativeColorSpace
    } else {
        CanvasChoice::Native
    };
    Ok((choice, pixels, surface))
}
