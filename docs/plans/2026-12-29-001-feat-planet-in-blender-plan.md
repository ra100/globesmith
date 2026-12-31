---
title: The planet drawn by Blender itself
type: feat
status: active
date: 2026-12-29
origin: R's request of 2026-12-28, GlobeSmith inside Blender without maps sent there and back
---

# The planet drawn by Blender itself

R (2026-12-28): the view and its shaders should be rendered by Blender directly, for
Blender 5.3 and newer. One step at a time, one or two pull requests each. Steps after the
first wait for R.

1. **The planet live in the viewport.** The app still calculates it.
2. **The final render and the light on the scene**, without the files of the app's layers.
3. **The app's Rust code as a module inside the add-on**, so that the app need not run.
4. Optional: the calculations as compute shaders of Blender's.

## Step 1: the planet in the viewport

| Part | Choice | Why |
|---|---|---|
| Shader | The app translates its own WGSL to GLSL with naga when Blender connects (`blender_shader.rs`), and the add-on gets the result | One shader for both, no copy to keep up to date, and the add-on fits every version of the app that speaks its protocol |
| Declarations | Taken out of naga's GLSL and sent as a list | Blender's Python wants to declare buffers, textures and outputs itself |
| Version of the shader | Only the parts that this planet needs (`preview::elsewhere::Version`) | Blender stands still while it compiles |
| Fields | Heights, rivers, wind and clouds as the preview has them (`fields.rs`, shared with `planet_capture`), in files that the add-on reads at once | About as much data as a video frame per second; a socket is slow from Python |
| Order | Fields first, maps after them | The viewport follows a change long before Cycles has its maps |
| Camera | Blender asks for the uniforms of each view (`ViewRequest`), and waits for the answer | The camera's mathematics stay in one place, and a module in step 3 can answer the same question |
| Drawing | Into pictures first (`fs_layers`, as for the final render), then over the viewport with a depth per pixel | Cycles redraws its viewport for every sample; objects stand in front of the planet, behind it, and behind its air |
| Depth | That of a sphere just around the air | The spheres with clouds and air leave their depth in the viewport even where no camera sees them |
| Clouds and air of the maps | Copies that no camera sees take their place in viewports | They still light the scene, are not drawn twice, and a render uses the originals |
| Moving | At most 1280 pixels wide, full size after 0.2 s of rest | Smooth on slower GPUs |
| OpenGL | Not supported, with a note in the panel | The same shader draws wrong land there |

Close views, in the second pull request:

| Part | Choice | Why |
|---|---|---|
| Fine terrain | The app makes the tiles that a view needs (`Tiles`, with the preview's own `TileMaker`), one file each; Blender keeps the last 512 in an atlas | A view that moves on needs few new ones |
| When | On a thread of its own, for the view's full size, all tiles of a view at once | Maps take many times as long; a view sharpens as a whole, not in squares |
| Coarser clouds | Levels 1 to 4 side by side in one more texture (`cloud_column_levels_apart.wgsl`) | Blender's Python cannot write mip levels |
| Smooth edges | Four rays per pixel at rest, one more with every redraw | A slow GPU does not hold up Blender for long |
| Rim | The ground is drawn two pixels larger, which fades out into the air, and as deep there as a little further in | The engine spreads the edge of its own planet over a pixel more, which showed as a light line around JUPITER in Material Preview |

Not done: colors that follow the scene's view transform. The planet looks as in the app instead.
