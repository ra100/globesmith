---
title: A live link between the app and Blender
type: feat
status: completed
date: 2026-12-26
origin: R's request of 2026-12-26, a "seamless" bridge without manual refresh
---

# A live link between the app and Blender

Five steps, one pull request each: live maps, light from the planet, settings in
Blender, linked camera, final render in layers. Renders are in Cycles. The rows of
Phase 29 in `Plans.md` say when each is done.

## Step 1: live maps

| Part | Choice | Why |
|---|---|---|
| Connection | The app listens on 127.0.0.1, any free port; port and key are in a file only the user can read | Nothing to set up, and no other user or web page can connect |
| Messages | Lines of JSON (`Request` and `Message` in `bridge.rs`) | Easy to extend with settings and camera |
| Maps | Files of a small export in a temporary folder | The same code as the export, and Blender loads files faster than Python can take pixels from a socket |
| Threads | The app makes maps on a thread and GPU device of its own; the add-on looks for messages from a timer | The preview goes on, a hidden window does not matter; Blender forbids threads |
| New maps in Blender | A new image takes the place of the old one everywhere (`user_remap`), and the old one is removed at the next swap | A Cycles viewport keeps the old pixels of a reloaded image, and mixes up images when a new one lands at the address of a removed one |
| When | Only when a setting changes that the maps show (`same_maps`). A newer change stops the maps being made; so does a render in Blender or an export in the app | |

Exports below 4K read their staged terrain in regions that were too large for a small
map, which cost 16 of 46 s at 1K on a software GPU. Region size now follows the map.

Side by side, the exported maps turned out to be the mirror image of the planet in the
app: the preview draws the y axis down the screen, the export put +y in the top row.
All exports now start at -y.

Planets whose air is too thin for weather clouds (`scene::has_clouds`) get no cloud
maps, as in the preview, and the cloud shell is hidden.

## Step 2: light from the planet

| Part | Choice | Why |
|---|---|---|
| Sun | The app sends direction, color and size of the star; the lamp's strength is set only when it is created | Turning the planet in the app needs no new maps; exposure belongs to the scene |
| Air | A sphere a little above the ground. Its light and transmittance come from a picture (`atmosphere/shell.rs`) by path through the air and height of the star | The app's own colors at any resolution and from any side, without a noisy volume |
| Where the star stands | The shell reads the lamp's turn, color and strength with drivers | The air follows a lamp turned by hand |
| Hidden globe | The planet itself, without camera visibility | In Cycles it still lights and reflects, with the right parallax for a ship near it; no second copy to keep up to date |
| Cut out | A holdout copy that only the camera sees | The planet can come from another render, and still covers what is behind it |
| Stars | A procedural world that only camera and reflections see | No picture to ship, sharp at any size, no noise from sampling it |

Clouds in the app stay bright until the sun sets for them, since their sides face it.
The flat cloud shell got dim and gray there, so its normals lean toward the sun.

The thin layers high in the air (airglow, night-shining clouds) and auroras are not in
the shell; they belong to the final render of step 5. Views from inside the air are not
covered either. EEVEE draws the shell roughly.

JUPITER's albedo came out up to 1.0004, which stopped its export; the map is now
clamped.

## Step 3: settings in Blender

| Part | Choice | Why |
|---|---|---|
| List | `settings.rs` holds label, range and tip of each setting. The app draws its rows from it and sends it to the add-on, which makes its properties from it | One place to add a setting; the add-on needs no new version for it |
| Which | Those that change a map or the light in Blender (`every_control_changes_maps_or_light`) | A slider without a visible effect looks broken. Rings and auroras come with step 5, the gas mix needs a control of its own |
| Loops | Changes are numbered, and the app sends the last number with its settings. Blender ignores settings older than its last change | An echo cannot pull a moving slider back |
| Who applies them | The link changes the planet itself and hands it to the app's window later | Maps and light come even while the window is hidden and does not run |
| Pauses | New maps start 0.4 s after the last change; after 1 s the change is one undo step | Blender does not say when a drag ends |
| Undo | The add-on has buttons for the app's history. The properties are not part of Blender's | Undoing something else in the scene would otherwise bring back an old planet |

## Step 4: linked camera

| Part | Choice | Why |
|---|---|---|
| Perspective | The camera from the [sun and camera plan](2026-12-26-005-feat-sun-and-camera-plan.md) already draws true perspective from any height. `camera::Placed` turns place, direction and lens into its distance, zoom, pan and turn | No change to the planet's shader, which is slow to compile and easy to slow down |
| Planet settings | The link's camera only replaces the uniforms of the picture (`scene::look_through`) | The sun's sliders are relative to the app's view; following a camera there would move them, make undo steps and send a new sun back to Blender |
| Star | Where the lamp stands in Blender | The lamp can be turned by hand, and stays behind when the planet object is turned |
| Frame | The square viewport spans the longer side of Blender's picture and dims the rest | Works for every format without a new layout |
| Which view | The scene's camera or the largest 3D viewport, 30 times a second while followed | The viewport is handy while setting up, the camera for the shot |

## Step 5: final render in layers

| Part | Choice | Why |
|---|---|---|
| Transport | Files per frame, drawn before the render | Cycles gets the whole GPU, a render can be repeated without the app, and any compositor can read them |
| Air | What it lets through per color, apart from what it adds | Only so does a moon or sun behind it turn red |
| Order | A depth per pixel, compared with Blender's | Objects can pass from behind the planet to its front in one shot |
| Edges | Four rays per pixel | Coasts and ridges would flicker in a moving picture |
| Fine terrain | A frame waits until all of its tiles are there | No jumps in detail from frame to frame |
| Direction | The camera's axes go to the shader, instead of a place on the planet that it aims at | A ship in low orbit is often looked at level, with the planet below or out of the picture |
| Scale | Real Size puts the planet below the origin, in meters | Blender's numbers are finest at the origin, where the ship is |
| Glare | Left to Blender | It has to come after the ship that covers the sun |
