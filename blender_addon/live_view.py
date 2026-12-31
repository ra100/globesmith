"""The live planet drawn by Blender itself, in its 3D viewports.

The app sends the planet's fields (heights, rivers, wind, clouds) and the shader
that it draws the planet with, translated for Blender's `gpu` module. For every
view the app works out the shader's uniforms, so this module has no copy of the
app's mathematics. `src/bridge/live_view.rs` is the other end.

A view is drawn into pictures of the viewport's size first: the planet, what its
air lets through, and the sun. They stay until something changes, because Cycles
redraws its viewport for every sample. Then they are laid over what the engine
has drawn, behind the objects that stand in front of the planet.
"""

import base64
import json
import math
import time

import bpy
import gpu
import numpy as np
from gpu_extras.batch import batch_for_shader

FIRST_VERSION = (5, 3, 0)
# Longest side of the picture while the view moves, and how long it has to rest
# for one at full size.
MOVING_PIXELS = 1280
REST_SECONDS = 0.2
# The clouds of a view are drawn on a square this large at most. It is larger
# than the viewport only where the lens shift is strong, as in a camera view that
# is zoomed in.
MOST_CLOUD_PIXELS = 4096
# How long a redraw waits for the app.
ANSWER_SECONDS = 0.25
# Lets the panel say what is going on before Blender stands still.
NOTICE_SECONDS = 0.3
UNIFORMS = 0
CLOUD_DEPTH = 14
CLOUD_HEIGHTS = 15
COARSER_DEPTH = 16
COARSER_HEIGHTS = 17
HEIGHT = 1
DETAIL = 12
DETAIL_PAGES = 13
# The atlas of the fine terrain, in tiles. It takes 64 MB.
ATLAS = (16, 32)
# Tiles that are loaded at once.
STRIP_TILES = 32
# Where the rays of a view at rest pass the middle of a pixel, one drawing after the
# other, as in the app's final pictures (`LAYER_SAMPLES` in preview.rs).
SAMPLES = ((-0.125, -0.375), (0.375, -0.125), (-0.375, 0.125), (0.125, 0.375))

COMPOSITE = """
// A few steps of a depth buffer far away. A planet of real size is so far off that
// the depth of its own spheres is not told from this one's.
const float NUDGE = 2.5e-7;

void main() {
    // Along the view, in planet radii, to a shell over the planet.
    vec3 start = is_parallel ? vec3(ray, 0.0) : vec3(0.0);
    vec3 toward = is_parallel ? vec3(0.0, 0.0, -1.0) : vec3(ray, -1.0);
    float across = dot(toward, toward);
    float nearest = dot(toward, middle - start) / across;
    vec3 off = start + toward * nearest - middle;
    // The engine spreads the edge of its own planet over a pixel more than the ground
    // covers, so the ground is drawn a little larger. With less, its own soft edge lets
    // that of the engine through. Further out this fades, or the air would show a step.
    float height = length(off);
    vec2 outward = vec2(dFdx(height), dFdy(height));
    float pixel = length(outward);
    vec2 at = place;
    if (pixel > 0.0 && height - 1.0 > -2.5 * pixel && height - 1.0 < 8.0 * pixel) {
        float shift = 2.0 - 2.0 * smoothstep(1.5, 8.0, (height - 1.0) / pixel);
        vec2 inward = -shift * outward / pixel;
        at += inward.x * dFdx(place) + inward.y * dFdy(place);
    }
    vec4 color = texture(body, at) * share;
    vec3 passed = texture(air, at).rgb * share;
    float depth = 1.0 - NUDGE;
    if (is_sun) {
        // As the app keeps the hue of a disk that is far too bright.
        color.rgb = texture(sun, at).rgb * share * passed;
        float brightest = max(max(color.r, color.g), color.b);
        color.rgb *= min(24.0 / max(brightest, 1.0e-6), 1.0);
        color.a = brightest / (1.0 + brightest);
    } else {
        // Around the edge as deep as a little further in, or the engine's own planet
        // lies in front of the pixels just outside of it.
        float within = max(height - 5.0 * pixel, 0.0);
        float inside = max(shell * shell - within * within, 0.0) / across;
        float z = -(nearest - sqrt(inside)) * radius;
        float w = is_parallel ? 1.0 : -z;
        if (is_parallel || z < 0.0) {
            depth = min(0.5 + 0.5 * (projection.x * z + projection.y) / w - NUDGE, depth);
        }
        depth = max(depth, 0.0);
    }
    if (color.a <= 0.0 && color.rgb == vec3(0.0)) { discard; }
    // The app's tone curve. What is drawn here is not changed by the scene's view
    // transform any more.
    vec3 toned = max(color.rgb, 0.0) / (1.0 + max(color.rgb, 0.0));
    // Blender says so where the framebuffer encodes the colors itself.
    if (!srgbTarget) {
        toned = mix(toned * 12.92, 1.055 * pow(toned, vec3(1.0 / 2.4)) - 0.055,
            greaterThan(toned, vec3(0.0031308)));
    }
    result = vec4(toned, clamp(color.a, 0.0, 1.0));
    gl_FragDepth = depth;
}
"""


def problem():
    """Why this Blender cannot draw the planet, or None."""
    if bpy.app.version < FIRST_VERSION:
        return "Needs Blender 5.3 or newer"
    # The same shader draws wrong land with OpenGL.
    try:
        backend = gpu.platform.backend_type_get()
    except SystemError:
        return "Needs a window"
    return None if backend == "VULKAN" else "Needs Vulkan (Preferences > System)"


class Program:
    """A shader of the app."""

    def __init__(self, program):
        info = gpu.types.GPUShaderCreateInfo()
        info.typedef_source(program["typedefs"])
        self.resources = program["resources"]
        slots = {"sampler": 0, "uniform": 0, "storage": 0}
        for resource in self.resources:
            kind, name = resource["kind"], resource["name"]
            if kind == "uniform":
                info.uniform_buf(slots["uniform"], resource["of"], name)
                slots["uniform"] += 1
            elif kind == "storage":
                info.storage_buf(slots["storage"], resource["of"], name, qualifiers={"READ"})
                slots["storage"] += 1
            else:
                info.sampler(slots["sampler"], "FLOAT_CUBE" if kind == "cube" else "FLOAT_2D", name)
                slots["sampler"] += 1
        self.outputs = len(program["outputs"])
        for slot, name in enumerate(program["outputs"]):
            info.fragment_out(slot, "VEC4", name)
        interface = gpu.types.GPUStageInterfaceInfo("globesmith_place")
        interface.smooth("VEC2", program["input"])
        info.vertex_out(interface)
        info.vertex_in(0, "VEC2", "corner")
        # From the viewport's place, 0 to 1 from its top left, to the square's.
        info.push_constant("VEC4", "square")
        info.vertex_source(
            "void main() {{ gl_Position = vec4(corner * 2.0 - 1.0, 0.0, 1.0);"
            " {} = square.xy + corner * square.zw; }}".format(program["input"])
        )
        info.fragment_source(program["source"])
        self.shader = gpu.shader.create_from_info(info)
        self.triangle = _triangle(self.shader)

    def draw(self, resources, square):
        shader = self.shader
        shader.bind()
        shader.uniform_float("square", square)
        for resource in self.resources:
            name, content = resource["name"], resources[resource["binding"]]
            if resource["kind"] == "uniform":
                shader.uniform_block(name, content)
            elif resource["kind"] == "storage":
                shader.storage_block(name, content)
            else:
                shader.uniform_sampler(name, content)
        self.triangle.draw(shader)


def _triangle(shader):
    return batch_for_shader(shader, "TRIS", {"corner": [(0, 0), (2, 0), (0, 2)]})


def _texture(texture, texels):
    if texture["format"] == "RGBA8":
        numbers = texels.view(np.uint8).astype(np.float32) / 255.0
    else:
        numbers = texels.view(np.float16).astype(np.float32)
    is_cube = texture["faces"] == 6
    made = gpu.types.GPUTexture(
        texture["size"][0] if is_cube else tuple(texture["size"]),
        is_cubemap=is_cube,
        format=texture["format"],
        data=gpu.types.Buffer("FLOAT", numbers.size, numbers),
    )
    made.filter_mode(True)
    made.extend_mode("EXTEND")
    return made


def _uniforms(encoded):
    numbers = np.frombuffer(base64.b64decode(encoded), np.float32)
    return gpu.types.GPUUniformBuf(gpu.types.Buffer("FLOAT", numbers.size, numbers))


def _storage(content):
    numbers = content.view(np.int32)
    return gpu.types.GPUStorageBuf(gpu.types.Buffer("INT", numbers.size, numbers))


def _picture(size):
    picture = gpu.types.GPUTexture(size, format="RGBA16F")
    picture.filter_mode(True)
    picture.extend_mode("EXTEND")
    return picture


class Planet:
    """What the app sent about one planet, on the GPU. `former` lends what is the
    same in it."""

    def __init__(self, message, files, former):
        self.message = message
        self.made = {}
        kept = former.made if former is not None else {}

        def make(path, function):
            self.made[path] = kept[path] if path in kept else function(files[path])
            return self.made[path]

        def program(path):
            return make(path, lambda data: Program(json.loads(data.tobytes())))

        self.planet = program(message["planet"])
        self.columns = program(message["columns"]) if message["columns"] else None
        self.column_levels = program(message["column_levels"]) if message["column_levels"] else None
        # Tells whose fine terrain fits.
        self.ground = message["textures"][str(HEIGHT)]["file"]
        self.resources = {}
        for binding, texture in message["textures"].items():
            self.resources[int(binding)] = make(
                texture["file"], lambda data, texture=texture: _texture(texture, data)
            )
        for binding, path in message["buffers"].items():
            # The weather systems are a uniform buffer.
            is_uniform = any(
                resource["binding"] == int(binding) and resource["kind"] == "uniform"
                for resource in self.planet.resources + (self.columns.resources if self.columns else [])
            )
            self.resources[int(binding)] = make(
                path,
                lambda data, is_uniform=is_uniform: gpu.types.GPUUniformBuf(
                    gpu.types.Buffer("FLOAT", data.size // 4, data.view(np.float32))
                )
                if is_uniform
                else _storage(data),
            )
        self.empty = _picture((1, 1))
        self.empty.clear(format="FLOAT", value=(0.0, 0.0, 0.0, 0.0))

    def draw_columns(self, view, side, square, detail):
        """The clouds over every pixel of a square view, and their coarser levels.
        `square` is the part that the viewport shows, `side` the length of the square
        in pixels."""
        columns, coarser = [self.empty] * 2, [self.empty] * 2
        if view["columns"]:
            margin = view["margin"]
            length = side + 2 * margin
            columns = [_picture((length, length)) for _ in range(2)]
            uniforms = _uniforms(view["columns"])
            resources = {**self.resources, **detail, UNIFORMS: uniforms}
            frame = gpu.types.GPUFrameBuffer(color_slots=columns)
            with frame.bind():
                frame.clear(color=(0.0, 0.0, 0.0, 0.0))
                # Only what the viewport shows, and what may shade its border.
                left, top = (int(side * start) for start in square[:2])
                width, height = (int(side * part) + 1 + 2 * margin for part in square[2:])
                gpu.state.scissor_test_set(True)
                gpu.state.scissor_set(left, top, width, height)
                self.columns.draw(resources, (0.0, 0.0, 1.0, 1.0))
                gpu.state.scissor_test_set(False)
            coarser = [_picture((length, length // 2)) for _ in range(2)]
            frame = gpu.types.GPUFrameBuffer(color_slots=coarser)
            with frame.bind():
                self.column_levels.draw(dict(enumerate(columns)), (0.0, 0.0, 1.0, 1.0))
        return dict(zip((CLOUD_DEPTH, CLOUD_HEIGHTS, COARSER_DEPTH, COARSER_HEIGHTS), columns + coarser))

    def draw(self, view, columns, square, size, detail):
        """Pictures of the planet, its air and the sun, `size` pixels large."""
        pictures = [_picture(size) for _ in range(self.planet.outputs)]
        frame = gpu.types.GPUFrameBuffer(color_slots=pictures)
        with frame.bind():
            frame.clear(color=(0.0, 0.0, 0.0, 0.0))
        self.add(pictures, view, columns, square, detail)
        return pictures

    def add(self, pictures, view, columns, square, detail):
        """Draws once more and adds that to `pictures`."""
        uniforms = _uniforms(view["planet"])
        resources = {**self.resources, **detail, **columns, UNIFORMS: uniforms}
        frame = gpu.types.GPUFrameBuffer(color_slots=pictures)
        gpu.state.blend_set("ADDITIVE_PREMULT")
        with frame.bind():
            self.planet.draw(resources, square)
        gpu.state.blend_set("NONE")


class Detail:
    """The fine terrain of the views, in tiles. The app sends which ones to show, and
    their heights in files."""

    def __init__(self):
        self.offered = None
        # Changes with what there is to draw.
        self.count = 0
        self.atlas = None
        self.shader = None
        self.page_table = None
        self.pages = None
        self.ground = None
        # Slot by file, the longest unused first.
        self.slots = {}

    def offer(self, message):
        self.offered = message

    def prepare(self, ground):
        """Loads what was offered for the planet with `ground`. True if there is
        something new to draw."""
        message = self.offered
        if message is None or message["ground"] != ground:
            return False
        self.offered = None
        if self.ground != ground:
            self.ground, self.slots = ground, {}
        paths = [path for _, path in message["pages"]]
        points = message["points"]
        try:
            loaded = {path: np.fromfile(path, np.float16) for path in paths if path not in self.slots}
        except FileNotFoundError:
            # A newer message is on its way.
            return False
        if paths and self.atlas is None:
            size = tuple(points * count for count in ATLAS)
            self.atlas = gpu.types.GPUTexture(size, format="R16F")
            self.atlas.filter_mode(True)
            self.atlas.extend_mode("EXTEND")
            self.shader = _tile_shader()
        for path in paths:
            if path in self.slots:
                self.slots[path] = self.slots.pop(path)
        most = ATLAS[0] * ATLAS[1]
        free = sorted(set(range(most)) - set(self.slots.values()), reverse=True)
        for path in loaded:
            self.slots[path] = free.pop() if free else self.slots.pop(next(iter(self.slots)))
        new = list(loaded)
        for first in range(0, len(new), STRIP_TILES):
            self._load(new[first:first + STRIP_TILES], loaded, points)
        tiles = message["tiles"]
        # The level, then a slot plus one for every tile, as in terrain_detail.rs.
        pages = np.zeros(1 + 6 * 64 * 64, np.int32)
        pages[0] = tiles
        for page, path in message["pages"]:
            pages[1 + page] = self.slots[path] + 1
        self.page_table = pages
        self.pages = _storage(pages) if tiles else None
        self.count += 1
        return True

    def _load(self, paths, loaded, points):
        """Copies tiles into the atlas. Blender's Python writes whole textures only,
        so they are drawn there."""
        numbers = np.concatenate([loaded[path] for path in paths]).astype(np.float32)
        strip = gpu.types.GPUTexture(
            (points, points * len(paths)), format="R16F", data=gpu.types.Buffer("FLOAT", numbers.size, numbers)
        )
        corners, texels = [], []
        for index, path in enumerate(paths):
            slot = self.slots[path]
            column, row = slot % ATLAS[0], slot // ATLAS[0]
            for x, y in ((0, 0), (1, 0), (1, 1), (0, 0), (1, 1), (0, 1)):
                corners.append(((column + x) / ATLAS[0] * 2.0 - 1.0, (row + y) / ATLAS[1] * 2.0 - 1.0))
                texels.append((x * points, (index + y) * points))
        batch = batch_for_shader(self.shader, "TRIS", {"corner": corners, "texel": texels})
        frame = gpu.types.GPUFrameBuffer(color_slots=[self.atlas])
        gpu.state.blend_set("NONE")
        with frame.bind():
            self.shader.bind()
            self.shader.uniform_sampler("strip", strip)
            batch.draw(self.shader)

    def resources(self, ground):
        """What the shader reads for the planet with `ground`, if there is any."""
        if self.pages is None or self.ground != ground:
            return {}
        return {DETAIL: self.atlas, DETAIL_PAGES: self.pages}


def _tile_shader():
    info = gpu.types.GPUShaderCreateInfo()
    info.sampler(0, "FLOAT_2D", "strip")
    interface = gpu.types.GPUStageInterfaceInfo("globesmith_tile")
    interface.smooth("VEC2", "at")
    info.vertex_out(interface)
    info.vertex_in(0, "VEC2", "corner")
    info.vertex_in(1, "VEC2", "texel")
    info.fragment_out(0, "VEC4", "height")
    info.vertex_source("void main() { gl_Position = vec4(corner, 0.0, 1.0); at = texel; }")
    info.fragment_source("void main() { height = texelFetch(strip, ivec2(at), 0); }")
    return gpu.shader.create_from_info(info)


class Lens:
    """How a view maps the planet: `projection` and `turn` are the matrices from the
    view to the picture and from the scene to the view."""

    def __init__(self, projection, turn, is_parallel, size):
        self.projection = projection
        self.turn = turn
        self.is_parallel = is_parallel
        # Middle of the picture on the axes of the view, and half its sides:
        # tangents of angles, or lengths if the rays are parallel.
        self.half = [1.0 / projection[axis][axis] for axis in range(2)]
        column, sign = (3, -1.0) if is_parallel else (2, 1.0)
        self.middle = [sign * projection[axis][column] * self.half[axis] for axis in range(2)]
        # The app draws squares around the camera's axis.
        self.reach = max(abs(middle) + half for middle, half in zip(self.middle, self.half))
        self.side = size[0] * self.reach / self.half[0]

    def cloud_side(self, share=1.0):
        """Pixels along the square, in steps that the coarser levels of the clouds
        divide evenly."""
        return min(max(math.ceil(self.side * share / 16.0), 1) * 16, MOST_CLOUD_PIXELS)

    def square(self, sample=(0.0, 0.0), size=(1, 1)):
        """The picture's part of the square: left, top, width and height from 0 to 1.
        `sample` moves the picture by parts of a pixel, if it has `size` pixels."""
        (x, y), (width, height) = self.middle, self.half
        return (
            0.5 + (0.5 * (x - width) - sample[0] * width / size[0]) / self.reach,
            0.5 - (0.5 * (y + height) + sample[1] * height / size[1]) / self.reach,
            width / self.reach,
            height / self.reach,
        )


class Composite:
    """Lays a view over what Blender has drawn."""

    def __init__(self):
        info = gpu.types.GPUShaderCreateInfo()
        for slot, name in enumerate(("body", "air", "sun")):
            info.sampler(slot, "FLOAT_2D", name)
        info.push_constant("VEC4", "rays")
        info.push_constant("VEC3", "middle")
        info.push_constant("FLOAT", "shell")
        info.push_constant("FLOAT", "share")
        info.push_constant("FLOAT", "radius")
        info.push_constant("VEC2", "projection")
        info.push_constant("BOOL", "is_parallel")
        info.push_constant("BOOL", "is_sun")
        # Set by Blender, which knows it by this name.
        info.push_constant("BOOL", "srgbTarget")
        interface = gpu.types.GPUStageInterfaceInfo("globesmith_composite")
        interface.smooth("VEC2", "place")
        interface.smooth("VEC2", "ray")
        info.vertex_out(interface)
        info.vertex_in(0, "VEC2", "corner")
        info.fragment_out(0, "VEC4", "result")
        info.depth_write("ANY")
        # The pictures have their top row first.
        info.vertex_source(
            "void main() { vec2 at = corner * 2.0 - 1.0; gl_Position = vec4(at, 0.0, 1.0);"
            " place = vec2(corner.x, 1.0 - corner.y); ray = rays.xy + at * rays.zw; }"
        )
        info.fragment_source(COMPOSITE)
        self.shader = gpu.shader.create_from_info(info)
        self.triangle = _triangle(self.shader)

    def draw(self, pictures, lens, planet, shell, samples=1):
        """`pictures` hold the sum of `samples` drawings. `planet` is the matrix of the planet object, `shell` the radius of what
        else is drawn around it, in planet radii."""
        radius = planet.to_scale().x
        middle = (lens.turn @ planet.translation) / radius
        # Under the air only the ground can hide things.
        if not lens.is_parallel and middle.length <= shell * 1.001:
            shell = 1.0
        unit = radius if lens.is_parallel else 1.0
        shader = self.shader
        shader.bind()
        shader.uniform_float("rays", [length / unit for length in (*lens.middle, *lens.half)])
        shader.uniform_float("middle", middle)
        shader.uniform_float("shell", shell)
        shader.uniform_float("share", 1.0 / samples)
        shader.uniform_float("radius", radius)
        shader.uniform_float("projection", (lens.projection[2][2], lens.projection[2][3]))
        shader.uniform_bool("is_parallel", lens.is_parallel)
        for name, picture in zip(("body", "air", "sun"), pictures):
            shader.uniform_sampler(name, picture)
        gpu.state.blend_set("ALPHA_PREMULT")
        gpu.state.depth_test_set("LESS_EQUAL")
        gpu.state.depth_mask_set(False)
        for is_sun in (True, False):
            shader.uniform_bool("is_sun", is_sun)
            self.triangle.draw(shader)
        gpu.state.depth_test_set("NONE")
        gpu.state.blend_set("NONE")


class Drawn:
    """The last pictures of a viewport."""

    def __init__(self):
        self.pictures = None
        # What they show, and at what size.
        self.content = None
        self.size = None
        # How often it is drawn, and what for drawing it once more.
        self.samples = 0
        self.view = None
        self.columns = None
        # Where it was seen from last, and when that changed.
        self.place = None
        self.moved = 0.0


class View:
    """The planet of one link, and its pictures in every viewport."""

    def __init__(self):
        self.planet = None
        self.composite = None
        # A message and its files that are not on the GPU yet.
        self.waiting = None
        self.since = 0.0
        self.drawn = {}
        self.detail = Detail()

    def receive(self, message):
        """Takes over a planet from the app. Its files are read at once, because
        the app deletes them after the next one."""
        known = self.planet.made if self.planet is not None else {}
        files = dict(self.waiting[1]) if self.waiting is not None else {}
        paths = [message["planet"], message["columns"], message["column_levels"], *message["buffers"].values()]
        paths += [texture["file"] for texture in message["textures"].values()]
        read = {}
        for path in paths:
            if path and path not in known:
                read[path] = files[path] if path in files else np.fromfile(path, np.uint8)
        self.waiting = (message, read)
        if not self.compiles():
            return
        self.since = time.monotonic()

    def compiles(self):
        """Whether the planet that waits needs a shader that is not there yet."""
        if self.waiting is None:
            return False
        message, files = self.waiting
        return any(message[name] in files for name in ("planet", "columns", "column_levels"))

    def prepare(self):
        """Puts the planet that waits on the GPU. True if there is a new one to draw."""
        has_changed = False
        if self.waiting is not None and not (self.compiles() and time.monotonic() - self.since < NOTICE_SECONDS):
            (message, files), self.waiting = self.waiting, None
            self.planet = Planet(message, files, self.planet)
            if self.composite is None:
                self.composite = Composite()
            has_changed = True
        if self.planet is not None:
            has_changed |= self.detail.prepare(self.planet.ground)
        return has_changed

    def draw(self, key, lens, planet, shell, size, camera, ask):
        """Draws a viewport of `size` pixels. `ask` gets the app's uniforms for
        `camera`, or None. Returns whether it has to be drawn again soon."""
        if self.planet is None:
            return False
        drawn = self.drawn.setdefault(key, Drawn())
        now = time.monotonic()
        place = (json.dumps(camera), id(self.planet), size)
        if place != drawn.place:
            if drawn.place is not None:
                drawn.moved = now
            drawn.place = place
        is_moving = now - drawn.moved < REST_SECONDS
        share = min(MOVING_PIXELS / max(size), 1.0) if is_moving else 1.0
        pixels = tuple(max(round(length * share), 1) for length in size)
        # Fine terrain that arrives does not count as a move.
        content = (place, self.detail.count)
        detail = self.detail.resources(self.planet.ground)
        if content != drawn.content or (pixels != drawn.size and not is_moving):
            side = lens.cloud_side(share)
            view = ask(camera, side, lens.cloud_side())
            if view is not None:
                columns = self.planet.draw_columns(view, side, lens.square(), detail)
                drawn.pictures = self.planet.draw(view, columns, lens.square(SAMPLES[0], pixels), pixels, detail)
                drawn.content, drawn.size = content, pixels
                drawn.view, drawn.columns, drawn.samples = view, columns, 1
        elif not is_moving and drawn.samples < len(SAMPLES):
            # One at a time, so that a slow GPU does not hold up Blender for long.
            square = lens.square(SAMPLES[drawn.samples], drawn.size)
            self.planet.add(drawn.pictures, drawn.view, drawn.columns, square, detail)
            drawn.samples += 1
        if drawn.pictures is None:
            return True
        self.composite.draw(drawn.pictures, lens, planet, shell, drawn.samples)
        is_whole = drawn.size == size and drawn.samples == len(SAMPLES)
        if is_whole:
            drawn.view = drawn.columns = None
        return not is_whole

    def forget(self, keys):
        """Drops the pictures of viewports that are gone."""
        for key in set(self.drawn) - set(keys):
            del self.drawn[key]
