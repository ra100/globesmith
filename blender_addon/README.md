# GlobeSmith Blender add-on

Download `globesmith-blender-*.zip` from the
[Releases page](https://github.com/ra100/globesmith/releases/latest) and install
it in Blender 4.2+ with Edit > Preferences > Get Extensions > Install from Disk
(Blender 4.1: the `-legacy.zip` under Add-ons > Install). From a checkout, zip
this folder's contents, or symlink it into Blender's `scripts/addons/` as
`globesmith_addon`. The panel is under **View3D > Sidebar > GlobeSmith**.

## Live planet

1. Start GlobeSmith on the same computer.
2. In the GlobeSmith panel, press **Connect**.

The planet and a cloud shell appear in the collection `GlobeSmith Live`, and follow
every change made in the app. The app's window can be hidden meanwhile. On planets
without weather clouds, like MARS, MOON and JUPITER, the cloud shell is hidden.
Material Preview and Rendered viewports show the maps; Solid does not.

- **1K / 2K / 4K** is the height of the maps. Larger maps take longer after every
  change.
- Move, turn and scale `GlobeSmith Planet` as you like, or give it another material:
  new maps change only the images. The clouds go with it. Deleted objects come back
  with the next maps.
- During a render nothing changes, and the app leaves the GPU alone. New maps follow
  after it.
- The maps are packed into the .blend file, so the planet stays when the app is closed
  or the file is opened elsewhere. An opened file does not connect by itself.
- The settings of the planet are in the custom property `globesmith_planet` of
  `GlobeSmith Planet`: the content of a planet file, which the app can load.

### The app's look in the viewport

With Blender 5.3 or newer and Vulkan, its default, Rendered and Material Preview viewports
draw the planet with the app's own shader instead of its maps. It looks as in the app from
any side, with clouds that have depth, air, sun, rings and auroras. Your objects stand in
front of it, behind it, and behind its air. **App's Look in Viewport** in the panel turns it
off.

- The first time, and for another kind of planet, Blender stands still for some seconds
  while it compiles the shader. It keeps the result for the next start.
- Only the viewport changes. The maps still light the scene, and renders use them, so a
  render looks as before. For the app's look there, see Final Render below.
- While the view moves, a large viewport is drawn at a lower resolution. Once it rests,
  edges become smooth, and close up the app adds finer terrain.
- Colors are the app's: the scene's view transform and exposure do not change them.
- While the view turns in Cycles, its picture trails by a moment, so dark patches can show
  around objects in front of the planet. They go when the view rests.
- Shadows of your objects do not fall on this planet.
- The app has to run. When it is closed, the viewport shows the maps again.

### Planet settings

**Planet Settings** in the sidebar has the app's presets, its seed and the settings that
change the planet's maps or light. A change shows in the app at once, and a change in the
app moves the sliders here.

- **Advanced** shows all of them. **Auto** leaves a setting to the physics, as in the app.
- Grey settings do nothing on this planet, such as continents on MARS.
- The two arrows next to Presets undo and redo in the app, where a whole drag is one
  step. Blender's own Undo does not change the planet.
- Gas mix, rings and auroras are only in the app. Its final frames show them.

### Camera

**App View** sets whose view the app shows: its **Own**, the scene's **Camera**, or the
largest 3D **Viewport**. The app follows while the camera moves, also during playback, and
dims what the camera leaves out of its square picture.

- Use it to see the app's sharp close-ups for a shot that is set up in Blender. Moving,
  turning or scaling the planet in Blender counts too.
- The camera stays above the air: a lower one is lifted. Lens shift and depth of field are
  left out, and panoramic cameras are drawn with their ordinary lens.
- The app lights the planet from where `GlobeSmith Sun` stands, also if you turned it.

### Final render

The planet in the scene has maps of a fixed size. For the final picture, the app draws the
planet itself, as sharp as on its own screen, and Blender puts your render together with it.

1. Set up the shot, with the scene's camera and, if you like, its animation. For a ship in
   meters, press **Real Size**: the planet gets its true size, and the scene's origin is
   then in orbit over its day side. Build the ship there.
2. Under **Final Render**, choose a folder and press **Draw Frame** or **Animation**. Keep
   the app's window open meanwhile. It stops drawing its own view.
3. Press **Combine with Render** once. It sets up the compositor and Camera Sees > Cut Out.
   Press it again after changing Sky or the folder.
4. Render as always. Only the files are needed now, so close the app to leave all of the
   GPU to Cycles.

Draw the frames again after changing the planet, the camera, the sun or the picture's size.
Other objects, lights and materials can change freely.

From the back, the compositor stacks: the sky; the sun; your objects behind the planet; the
air, which dims and colors all of these; the planet; and your objects in front. So a moon
can rise from behind the planet through its red air. Add glare after the group
`GlobeSmith Layers`, not before it.

| File | Content |
|------|---------|
| `planet_0001.exr` | The planet's and the air's own light. Alpha is what they cover, for programs without the other files |
| `air_0001.exr` | How much light the air and clouds let through, per color |
| `depth_0001.exr` | Distance to the planet along the camera's axis, in Blender units |
| `sun_0001.exr` | The bare sun, to add. Up to 65,000 times as bright as white |
| `stars_0001.exr` | The app's stars, used with Sky > App. **World** takes the sky of your scene, such as a nebula |

- A picture can be up to 4608 pixels wide, lens shift included. Panoramic cameras do not work.
- Your objects get the planet's light and reflections from the planet in the scene. The
  other way round nothing arrives: a nebula or a lamp does not light the app's planet, and
  objects cast no shadow on it.
- The air bends the light of the app's sun, not that of your sky or objects.
- The app draws no motion blur or depth of field for the planet.
- Colors are linear, without the app's softening of bright areas. AgX suits them best.

### Light

The planet lights your scene in Cycles, with light that bounces off its ground and
clouds, reflections, city lights and lava.

- `GlobeSmith Sun` has the direction, color and size of the app's star. It follows
  when you turn the planet in the app, and the air follows the lamp, so you can also
  turn the lamp by hand until the app's light changes again. Its strength stays yours.
- `GlobeSmith Air` adds the atmosphere's color: the blue edge by day, the red one at
  dusk, the haze of TITAN. It is made for cameras and objects above the air. EEVEE
  shows it only roughly.
- **Camera Sees** sets what the camera gets: **Planet**; **Light**, where the planet
  is invisible but still lights and reflects; or **Cut Out**, which also leaves a hole
  in its shape, to put a planet from another render there (turn on Render Properties >
  Film > Transparent).
- **Star Sky** gives the scene a world of stars. The camera and reflections see them,
  but they cast no light. An orthographic camera shows none.

The app softens bright areas, Blender's Standard view does not: JUPITER and VENUS look
closer to the app with Render Properties > Color Management > View Transform > AgX.
The haze of VENUS has no streaks in Blender.

The planet has a radius of 1, so a camera close to it needs a small Clip Start, such
as 0.001.

The app listens on this computer only, and the add-on proves itself with a key from a
file that only your user can read (`~/.cache/globesmith/blender-link.json`, on Windows
`%LOCALAPPDATA%\globesmith`). One Blender can be connected at a time.

## Cloud bridge

GlobeSmith decides *where* clouds are from its weather solver (land, sea,
temperature, pressure, wind, terrain lift). `cloud_density.exr` carries that
placement, but at any export size it is too soft at close range. The bridge keeps
the solver's clouds and adds detail at render time by *edge erosion*: inverted
Worley billows (Schneider / Horizon Zero Dawn style) eat into thin areas and
edges, while thick cores stay smooth. No pattern is laid over the cloud, so the
detail always follows the solver's shapes.

Every export with the **clouds** layer writes:

| File | Content | Used by the bridge |
|------|---------|--------------------|
| `cloud_density.exr` | Y optical depth, export size (includes the app's Clouds > Thin lift) | yes, the cloud |
| `cloud_height.exr` | Y cloud top / 20 km; `height_km` midpoint, `base_km`, `top_km`. Heights follow each cloud system's low and deep layers, or its cirrus where cirrus dominates, and clear texels carry the heights of the cloud around them, so the map interpolates cleanly across cloud edges | no (volumetric setups with a base; for PCO, drive the layer height from `cloud_density.exr` Y) |
| `wind_drivers.exr` | RGB tangent wind (Y-up planet space), A speed, weather resolution | yes, streaks the detail |

Opt-in under the clouds layer (off by default):

| File | Content |
|------|---------|
| `clouds.exr` | Six-channel reconstruction (optical depth + geometry), large |
| `cloud_drivers.exr` | R low, G deep (convective), B high (cirrus) mass, A coverage |
| `climate_drivers.exr` | R land, G thermal (0 at -25 C, 1 at 30 C), B cloud top / 20 km, A continentality |

Driver maps are equirectangular at weather resolution (1536 x 768 for faces of
384 px or more), sampled at pixel centres, with longitude 0 in the centre column.

### Use

1. **Import Planet** and pick the export folder.
2. Select the cloud shell (a sphere slightly larger than the planet) and press
   **Drive Clouds**. It builds the `GlobeSmith Billow Clouds` material.
3. Optionally select the planet and press **Aligned Surface** to put the
   exported albedo on it in the same frame, so clouds sit over the right land.

Headless, against any `.blend`:

```
blender scene.blend --background --python blender_addon/cloud_bridge.py -- \
    --drivers /path/to/export/planet --object Clouds --surface Planet --save out.blend
```

Re-running either path with a new export re-points the existing images and
rebuilds the node groups, so every material using them picks up the change.

### Controls on the cloud group

| Input | Effect |
|-------|--------|
| Density Low / High | Contrast on the solver's optical depth: below Low is clear, above High a full column that billows no longer erode |
| Scale | Base billow cell frequency; six octaves down to 1/32. Drive Clouds sets it to four `cloud_density.exr` texels per cell (~1300, 10 km cells, for an 8K export; ~650 for 4K), so billows only add detail finer than the map holds |
| Erosion | How far billows eat into thin areas and edges; cores are kept. Default 0.5: the billows sit below the map's own structure, so they break visible margins into puffs instead of laying a second pattern over it |
| Variety Scale | Planet-scale noise that varies Erosion 0.5-1.5x, so some systems are puffier |
| Wisps | Fine FBM added to the billows |
| Zonal Stretch | Compresses the detail along the pole axis; elongates billows east-west |
| Wind Streak | Displaces the detail along the solver wind |
| Depth Gain | Physical optical depth per unit of solver depth above Low (36: a 0.35 column is tau ~11), as in the app preview |
| Contrast | Depth scales by thickness^Contrast, so haze between the solver's ripples stays faint and their cores turn bright |
| Diffusion | Two-stream reflectance `opacity = a tau / (1 + a tau)`: brightness keeps rising with thickness instead of clipping to flat white, so structure inside decks stays visible |
| Relief | Bump from the visible cloud: sunlit and shaded sides on the solver's ripples and cells. Exaggerated for globe views and eased toward a cumulus' height (~2 km) as the camera closes in, so close-ups do not get dark-rimmed lumps |
| Sun Facing | Live planet only: how far clouds turn to the sun, so that they stay bright and warm where it is low. 0 lights them like flat ground |
| Longitude Offset | Turns the maps around the pole (in turns) if the surface is rotated |

Billow octaves fade to their mean as their cells shrink below a few pixels
(judged from the camera distance, for a ~45 degree view about 1000 px wide), so
far views get a smooth thinning instead of sub-pixel grain. The density map is
sampled with cubic interpolation: magnified in a close-up, linear
interpolation drew the texel grid into every cloud edge.

The group also outputs the eroded `Density`. The sampler group
(`GlobeSmith Driver Sampler`) exposes density, wind and, when the opt-in maps
were exported, the cloud families and climate fields for custom node work.

### Frame

Blender is Z-up and the exported maps are Y-up (the top row is what the app shows on
top): map `(x, y, z)` is Blender
`(x, z, -y)`. Longitude 0 faces Blender `-Y`. The mapping uses object
coordinates, so it works on any sphere mesh regardless of its UVs.
