/*
 * Copyright 2013 The Chromium Authors
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-3-Clause
 */
// Source: chromium/media/filters/wsola_internals.{h,cc}.

use crate::audio::audio_buffer::AudioBuffer;
use ak::math::clamp_to;

#[derive(Clone, Copy)]
pub struct Interval {
    pub low: i64,
    pub high: i64,
}

fn in_interval(n: usize, interval: Interval) -> bool {
    let n = n as i64;
    n >= interval.low && n <= interval.high
}

fn multi_channel_similarity_measure(dot_prod_a_b: &[f32], energy_a: &[f32], energy_b: &[f32]) -> f32 {
    assert!(dot_prod_a_b.len() == energy_a.len());
    assert!(energy_a.len() == energy_b.len());
    const EPSILON: f32 = 1e-12f32;
    let mut similarity_measure = 0.0f32;
    for ((dot_product, energy_a), energy_b) in dot_prod_a_b.iter().zip(energy_a).zip(energy_b) {
        similarity_measure += dot_product / ((energy_a * energy_b) + EPSILON).sqrt();
    }
    similarity_measure
}

pub fn multi_channel_dot_product(
    a: &AudioBuffer,
    frame_offset_a: usize,
    b: &AudioBuffer,
    frame_offset_b: usize,
    num_frames: usize,
    dot_product: &mut [f32],
) {
    assert!(a.channel_count() == b.channel_count());
    assert!(dot_product.len() == usize::from(a.channel_count()));
    assert!(frame_offset_a <= a.frame_count());
    assert!(num_frames <= a.frame_count().wrapping_sub(frame_offset_a));
    assert!(frame_offset_b <= b.frame_count());
    assert!(num_frames <= b.frame_count().wrapping_sub(frame_offset_b));

    for (channel_index, channel_dot_product) in dot_product.iter_mut().enumerate() {
        let channel_a = &a.channel_data(channel_index)[frame_offset_a..frame_offset_a.wrapping_add(num_frames)];
        let channel_b = &b.channel_data(channel_index)[frame_offset_b..frame_offset_b.wrapping_add(num_frames)];
        let mut sum = 0.0f32;
        for (sample_a, sample_b) in channel_a.iter().zip(channel_b) {
            sum += sample_a * sample_b;
        }
        *channel_dot_product = sum;
    }
}

pub fn multi_channel_moving_block_energies(input: &AudioBuffer, frames_per_window: usize, energy: &mut [f32]) {
    let num_blocks = input.frame_count().wrapping_sub(frames_per_window.wrapping_sub(1));
    let channel_count = usize::from(input.channel_count());
    assert!(energy.len() == num_blocks.wrapping_mul(channel_count));

    for channel_index in 0..usize::from(input.channel_count()) {
        let input_channel = input.channel_data(channel_index);

        let mut first_block_energy = 0.0f32;
        for sample in &input_channel[..frames_per_window] {
            first_block_energy += sample * sample;
        }
        energy[channel_index] = first_block_energy;

        for block_index in 1..num_blocks {
            let leaving_sample = input_channel[block_index.wrapping_sub(1)];
            let entering_sample = input_channel[block_index.wrapping_add(frames_per_window).wrapping_sub(1)];
            energy[channel_index.wrapping_add(block_index.wrapping_mul(channel_count))] = energy
                [channel_index.wrapping_add(block_index.wrapping_sub(1).wrapping_mul(channel_count))]
                - (leaving_sample * leaving_sample)
                + (entering_sample * entering_sample);
        }
    }
}

pub fn quadratic_interpolation(y_values: &[f32]) -> (f32, f32) {
    assert!(y_values.len() == 3);
    let a = (0.5f32 * (y_values[2] + y_values[0])) - y_values[1];
    let b = 0.5f32 * (y_values[2] - y_values[0]);
    let c = y_values[1];

    if a == 0.0f32 {
        (0.0f32, y_values[1])
    } else {
        let ext = -b / (2.0f32 * a);
        (ext, (a * ext * ext) + (b * ext) + c)
    }
}

pub fn decimated_search(
    decimation: usize,
    exclude_interval: Interval,
    target_block: &AudioBuffer,
    search_segment: &AudioBuffer,
    energy_target_block: &[f32],
    energy_candidate_blocks: &[f32],
) -> usize {
    let channel_count = usize::from(search_segment.channel_count());
    let block_size = target_block.frame_count();
    let num_candidate_blocks = search_segment.frame_count().wrapping_sub(block_size.wrapping_sub(1));
    let mut dot_product = vec![0.0f32; channel_count];
    let mut similarity = [0.0f32; 3];
    let candidate_energies = |n: usize| {
        let start = n.wrapping_mul(channel_count);
        &energy_candidate_blocks[start..start.wrapping_add(channel_count)]
    };

    let mut n = 0usize;
    multi_channel_dot_product(target_block, 0, search_segment, n, block_size, &mut dot_product);
    similarity[0] = multi_channel_similarity_measure(&dot_product, energy_target_block, candidate_energies(n));

    let mut best_similarity = similarity[0];
    let mut optimal_block_index = 0usize;

    n = n.wrapping_add(decimation);
    if n >= num_candidate_blocks {
        return 0;
    }

    multi_channel_dot_product(target_block, 0, search_segment, n, block_size, &mut dot_product);
    similarity[1] = multi_channel_similarity_measure(&dot_product, energy_target_block, candidate_energies(n));

    n = n.wrapping_add(decimation);
    if n >= num_candidate_blocks {
        return if similarity[1] > similarity[0] { decimation } else { 0 };
    }

    while n < num_candidate_blocks {
        multi_channel_dot_product(target_block, 0, search_segment, n, block_size, &mut dot_product);
        similarity[2] = multi_channel_similarity_measure(&dot_product, energy_target_block, candidate_energies(n));

        let is_local_max = (similarity[1] > similarity[0] && similarity[1] >= similarity[2])
            || (similarity[1] >= similarity[0] && similarity[1] > similarity[2]);

        if is_local_max {
            let (normalized_candidate_index, candidate_similarity) = quadratic_interpolation(&similarity);

            let candidate_index = (n.wrapping_sub(decimation) as i64)
                .wrapping_add(clamp_to::<i64, _>(normalized_candidate_index * decimation as f32));
            if candidate_similarity > best_similarity
                && candidate_index >= 0
                && !in_interval(candidate_index as usize, exclude_interval)
            {
                optimal_block_index = candidate_index as usize;
                best_similarity = candidate_similarity;
            }
        } else if n.wrapping_add(decimation) >= num_candidate_blocks
            && similarity[2] > best_similarity
            && !in_interval(n, exclude_interval)
        {
            optimal_block_index = n;
            best_similarity = similarity[2];
        }

        similarity[0] = similarity[1];
        similarity[1] = similarity[2];
        n = n.wrapping_add(decimation);
    }
    optimal_block_index
}

pub fn full_search(
    low_limit: usize,
    high_limit: usize,
    exclude_interval: Interval,
    target_block: &AudioBuffer,
    search_block: &AudioBuffer,
    energy_target_block: &[f32],
    energy_candidate_blocks: &[f32],
) -> usize {
    let channel_count = usize::from(search_block.channel_count());
    let block_size = target_block.frame_count();
    let mut dot_product = vec![0.0f32; channel_count];

    let mut best_similarity = -f32::INFINITY;
    let mut optimal_block_index = 0usize;

    for n in low_limit..=high_limit {
        if in_interval(n, exclude_interval) {
            continue;
        }
        multi_channel_dot_product(target_block, 0, search_block, n, block_size, &mut dot_product);
        let candidate_energies_start = n.wrapping_mul(channel_count);
        let similarity = multi_channel_similarity_measure(
            &dot_product,
            energy_target_block,
            &energy_candidate_blocks[candidate_energies_start..candidate_energies_start.wrapping_add(channel_count)],
        );
        if similarity > best_similarity {
            best_similarity = similarity;
            optimal_block_index = n;
        }
    }
    optimal_block_index
}

pub fn optimal_index(search_block: &AudioBuffer, target_block: &AudioBuffer, exclude_interval: Interval) -> usize {
    assert!(search_block.channel_count() == target_block.channel_count());
    let channel_count = usize::from(search_block.channel_count());
    let target_size = target_block.frame_count();
    let num_candidate_blocks = search_block.frame_count().wrapping_sub(target_size.wrapping_sub(1));

    const SEARCH_DECIMATION: usize = 5;

    let mut energy_target_block = vec![0.0f32; channel_count];
    let mut energy_candidate_blocks = vec![0.0f32; channel_count.wrapping_mul(num_candidate_blocks)];

    multi_channel_moving_block_energies(search_block, target_size, &mut energy_candidate_blocks);
    multi_channel_dot_product(target_block, 0, target_block, 0, target_size, &mut energy_target_block);

    let coarse_index = decimated_search(
        SEARCH_DECIMATION,
        exclude_interval,
        target_block,
        search_block,
        &energy_target_block,
        &energy_candidate_blocks,
    );

    let low_limit = coarse_index.saturating_sub(SEARCH_DECIMATION);
    let high_limit = num_candidate_blocks
        .wrapping_sub(1)
        .min(coarse_index.wrapping_add(SEARCH_DECIMATION));
    full_search(
        low_limit,
        high_limit,
        exclude_interval,
        target_block,
        search_block,
        &energy_target_block,
        &energy_candidate_blocks,
    )
}

pub fn get_periodic_hanning_window(window: &mut [f32]) {
    let scale = 2.0f32 * std::f32::consts::PI / window.len() as f32;
    for (n, value) in window.iter_mut().enumerate() {
        *value = 0.5f32 * (1.0f32 - ak::math::cos(n as f32 * scale));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libaudio_rust::channel_map::ChannelMap;
    use libaudio_rust::sample_specification::SampleSpecification;

    // The search block starts with the target block, so the first candidate is the most similar one.
    #[test]
    fn an_exclusion_interval_below_the_first_candidate_excludes_no_candidate() {
        let specification = SampleSpecification::new(48_000, ChannelMap::stereo());
        let mut target_block = AudioBuffer::new(specification, 32);
        let mut search_block = AudioBuffer::new(specification, 48);
        let mut noise: u32 = 1;
        for channel in 0..2 {
            for sample in search_block.channel_data_mut(channel) {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *sample = (noise >> 8) as f32 / (1 << 23) as f32 - 1.0;
            }
            target_block
                .channel_data_mut(channel)
                .copy_from_slice(&search_block.channel_data(channel)[..32]);
        }

        let interval_ending_at_first_candidate = Interval { low: -160, high: 0 };
        assert_ne!(
            optimal_index(&search_block, &target_block, interval_ending_at_first_candidate),
            0
        );
        let interval_below_first_candidate = Interval { low: -200, high: -40 };
        assert_eq!(
            optimal_index(&search_block, &target_block, interval_below_first_candidate),
            0
        );
    }
}
