---
title: Terraforming turntable
type: feat
status: completed
date: 2026-12-30
origin: R's request of 2026-12-30 — a 15 s "Mars terraforming" animation: one rotation while the atmosphere gains moisture, pressure and composition
---

# Terraforming turntable

The turntable already does one full rotation at a fixed view. It cannot change
the air mid-turn: `next_uniforms` copies stored uniforms and only spins the
rotation. This plan adds an optional *morph target* — a second planet file —
so the turn interpolates the atmosphere's scalar uniforms from the current
planet toward the target while it rotates. The terrain, seed, star, camera and
weather fields stay those of the current planet; only the air changes.

## Tasks

- [x] `turntable.rs`: `Turntable::start` takes `end: Option<PreviewUniforms>`;
      `next_uniforms` eases (smoothstep) the listed atmosphere fields from the
      start uniforms toward the end ones by `written / (frames - 1)`:
      pressure, ocean level and fraction, base temperature, atmosphere
      density/height, haze and tint, ozone, Rayleigh, methane, cloud coverage
      and opacity, air refraction, and the high-air layers (every field of
      `AirLayer`). Rotation, light, star, seeds, view: untouched.
- [x] `app.rs`: `turntable_target: Option<PlanetFile>` plus a file picker like
      `load_planet_file` (`PickedFile`, parsed with `PlanetFile::checked_load`,
      polled next to `poll_planet_file_pick`). `start_turntable` builds the end
      uniforms with `scene::derived` + `scene::preview_uniforms(target, …, None)`
      when a target is set.
- [x] `turntable_controls`: a MORPH row (choose/clear the target planet file,
      its name shown) and a 360-frame chip (15 s at 24 fps).
- [x] `cargo check`, `cargo test --lib`.

## Workflow for the render

1. Set up the Mars planet, save it (`mars.json`); set up the terraformed
   planet, save it (`terraformed.json`).
2. Load `mars.json`, pick `terraformed.json` as the morph target, 360 frames,
   save the turntable → `frame_0001.png … frame_0360.png`.
3. Encode: `ffmpeg -framerate 24 -i frame_%04d.png terraform.mp4`.