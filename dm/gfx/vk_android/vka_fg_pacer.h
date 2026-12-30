// SPDX-FileCopyrightText: Copyright 2026 Eden Emulator Project
// SPDX-License-Identifier: GPL-3.0-or-later

// Frame-generation pacer: how many generated frames to emit for the next game frame.
// Ported to C for Polar from Eden (src/video_core/renderer_vulkan/present/frame_gen_pacer.cpp)
// and kept independent of the interpolation engine so pacing stays identical across backends.
#pragma once
#include <stddef.h>
#include <stdint.h>

typedef struct {
    double last_frame, stable_until, probe_until, next_probe, deficit_since;   // seconds (CLOCK_MONOTONIC); 0 = unset
    float smoothed_interval, output_credit, probe_base_rate, unloaded_base_rate;
    size_t issued, probe_previous_limit, limit; uint32_t probe_failures;
    double below_since;   // decoupled: since when the base has been under min_base while generating (0 = not)
    float min_base;   // set by the caller with decoupled: the floor (DM_FG_MIN_FPS, default 30; 0 = none)
    int decoupled;   // set by the caller: the game's speed follows its measured rate (the host's frame limiter), so a slower base does not slow the game down
} vka_fg_pacer;

typedef struct { size_t generations; int warm; } vka_fg_plan;

// multiplier 2..4 (images per game frame with target_rate 0), target_rate 0 or the output rate to hold (the multiplier then follows it)
vka_fg_plan vka_fg_pacer_plan(vka_fg_pacer *p, size_t capacity, int multiplier, int target_rate, double now);
void vka_fg_pacer_reset(vka_fg_pacer *p);
