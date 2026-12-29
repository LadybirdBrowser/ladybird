/*
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::Arc;

use libjs_rust::api::Trace;
use libweb_webaudio::rendering::render_nodes::create_constant_source_render_node;

use super::audio_node::{AnyAudioNode, inherits_audio_node};
use super::audio_param::{AudioParam, AutomationRate, FixedAutomationRate};
use super::audio_scheduled_source_node::AudioScheduledSourceNode;
use super::base_audio_context::{AnyBaseAudioContext, BaseAudioContext};
use crate::bindings::WebIdlResult;
use crate::bindings::event_target::GetTheParent;
use crate::bindings::interface::{Inherits, Ref, allocate};
use crate::bindings::world::BrandedCallContext;

// https://webaudio.github.io/web-audio-api/#ConstantSourceNode
#[derive(Trace)]
#[repr(C)]
pub(crate) struct ConstantSourceNode {
    node: AudioScheduledSourceNode,

    // https://webaudio.github.io/web-audio-api/#dom-constantsourcenode-offset
    offset: Ref<AudioParam>,
}

inherits_audio_node!(ConstantSourceNode, AudioScheduledSourceNode);

impl GetTheParent for ConstantSourceNode {}

pub(crate) struct ConstantSourceOptions {
    pub offset: f32,
}

impl ConstantSourceNode {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        context: AnyBaseAudioContext,
        options: ConstantSourceOptions,
    ) -> WebIdlResult<Ref<Self>> {
        Self::create(cx, context, &options)
    }

    pub(crate) fn create(
        cx: &BrandedCallContext<'_>,
        context: AnyBaseAudioContext,
        options: &ConstantSourceOptions,
    ) -> WebIdlResult<Ref<Self>> {
        let node = allocate(cx.vm(), |defer_gc| Self {
            node: AudioScheduledSourceNode::new(defer_gc, context),
            offset: AudioParam::create(
                cx.vm(),
                context,
                None,
                options.offset,
                f32::MIN,
                f32::MAX,
                AutomationRate::ARate,
                FixedAutomationRate::No,
            ),
        });
        node.node.parent().set_this(AnyAudioNode::ConstantSourceNode(node));
        node.node.parent().event_target().set_owner(node);
        node.offset.set_owner(AnyAudioNode::ConstantSourceNode(node));
        node.node
            .parent()
            .queue_render_node_creation(create_constant_source_render_node(
                node.node.parent().node_id(),
                BaseAudioContext::RENDER_QUANTUM_SIZE as usize,
                Arc::clone(node.offset.render_param()),
            ));
        Ok(node)
    }

    pub(crate) fn offset(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioParam>> {
        Ok(self.offset)
    }
}
