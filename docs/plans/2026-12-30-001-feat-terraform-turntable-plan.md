---
title: Terraforming turntable
type: feat
status: completed
date: 2026-12-30
origin: R's request of 2026-12-30 — a 15 s "Mars terraforming" animation: one rotation while the atmosphere gains moisture, pressure and composition
---

# Terraforming turntable

The turntable does one full rotation at a fixed view. R asked for the air to
change *during* the turn, per frame, with each frame rendered from its own
values — not a lerp between two finished pictures. So the turn carries a
target planet: the parameters that shape the air and climate ease from the
starting planet toward the target over the turn, and **every frame derives its
climate from the physics again** (`scene::derived` + `scene::preview_uniforms`
on the eased planet). The ground, the baked terrain and the weather maps
belong to the starting planet; a terraforming turn changes the air, not the
rock.

## Tasks

- [x] `turntable.rs`: `Turntable` holds `end: Option<PlanetFile>`;
      `frame_file()` eases the planet's parameters by a smoothstep of the
      frame's place in the turn, `angle()`/`spin_view()` keep the rotation.
      Eased: pressure override, gas mix (component-wise, renormalised), water
      loss, climate moisture, cloud coverage and opacity, haze and tint, high
      layers, dust override. An override set in only one planet snaps at the
      halfway point. The ground, seed, orbit, star and view stay.
- [x] `app.rs`: `turntable_target: Option<PlanetFile>` with a file picker;
      `advance_turntable` builds each frame's uniforms with
      `uniforms_for_planet` (the frame planet's own physics, the current
      weather, Blender's framing) and spins the view.
- [x] `turntable_controls`: a MORPH row (choose/clear the target planet file)
      and a 360-frame chip (15 s at 24 fps).
- [x] `planet_capture`: `--save-planet FILE`, `--sequence FRAMES --morph
      PLANET.json` (the headless turn), and a line of derived climate stats
      per planet for calibrating values.
- [x] `cargo test --lib`, native and wasm32 builds.

## The two planets

Values from the physics of the model, checked against the terraforming
literature (`planet_capture` prints the derived climate of each):

- **Mars** (`mars.json`): the MARS preset with measured air — 0.0064 bar
  (6.4 mbar, MSL/ROVER measurements), CO₂ 95.5 %, N₂ 2.7 %, Ar 1.6 %,
  O₂ 0.13 %; water loss 0.85 (the lost hydrosphere). The model answers
  T = −58.8 °C against the measured mean of −63 °C.
- **Terraformed** (`terraformed.json`): 1.5 bar, N₂ 75 % / O₂ 18 % / Ar 1.2 %
  / CO₂ 5 % / CH₄ 500 ppm, water loss 0.35, climate moisture 0.9, cloud
  coverage 0.55. The model answers T = +13.2 °C, liquid water, ocean 0.22.

Why those numbers:

- Jakosky & Edwards (2018) put ~1 bar of pressure at the threshold of
  meaningful terraforming, while only ~20 mbar of CO₂ is mobilisable from
  Mars itself — the rest has to be imported volatiles at industrial scale
  (the scenario of Zuber et al. 2016). 1.5 bar of N₂/O₂ with water vapour
  feedback is the optimistic end of that literature; at 1.52 AU Mars needs a
  stronger greenhouse than Earth's to stay above freezing.
- The 22 % ocean is what Mars's limited water inventory gives: shallow seas
  in the lowlands, not Earth's 71 %.
- The 18 % O₂ is the most speculative piece: free oxygen at that share needs
  engineered oxygen production or a biosphere working over centuries.

## Workflow for the render

1. `planet_capture --preset MARS --save-planet mars.json --set …` writes the
   two planet files (done above; they live in `output/terraform/`).
2. `planet_capture output/terraform --file mars.json --morph
   terraformed.json --sequence 360 --size 1024` renders the turn.
3. `ffmpeg -framerate 24 -i frame_%04d.png -c:v libx264 -pix_fmt yuv420p
   terraform.mp4` encodes the 15 s film.