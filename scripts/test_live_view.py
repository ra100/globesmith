"""Checks how the add-on lays the live planet over a viewport.

    blender --background --factory-startup --python scripts/test_live_view.py

with Blender 5.3 or newer, or with Python and the `bpy` module. CI has no Blender,
so run it by hand after changing `blender_addon/live_view.py`.
"""

import math
import os
import sys
import tempfile
import types
import unittest

import bpy
import gpu
import numpy as np
from gpu_extras.batch import batch_for_shader
from mathutils import Matrix, Vector

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from blender_addon import live, live_view  # noqa: E402

SIZE = (64, 32)
MIDDLE = (SIZE[1] // 2, SIZE[0] // 2)


def lens(distance, is_parallel=False, shift=0.0, size=SIZE):
    """Looks down on the origin from `distance`."""
    camera = bpy.data.cameras.new("Camera")
    camera.clip_end = max(100.0, 100.0 * distance)
    camera.shift_x = shift
    if is_parallel:
        camera.type = "ORTHO"
        camera.ortho_scale = 8.0
    looking = bpy.data.objects.new("Camera", camera)
    projection = looking.calc_matrix_camera(
        bpy.context.evaluated_depsgraph_get(), x=size[0], y=size[1], scale_x=1.0, scale_y=1.0
    )
    turn = Matrix.Translation((0.0, 0.0, distance)).inverted()
    return live_view.Lens(projection, turn, is_parallel, size)


def filled(color):
    picture = live_view._picture(SIZE)
    picture.clear(format="FLOAT", value=color)
    return picture


def composite(view, planet, height, sun=(0.0, 0.0, 0.0, 0.0), body=(1.0, 1.0, 1.0, 1.0)):
    """Lays a white planet over a black picture of something level at `height`."""
    # In this order, or the numbers of a real planet lose their last digits.
    clip = view.projection @ (view.turn @ Vector((0.0, 0.0, height, 1.0)))
    target = gpu.types.GPUOffScreen(*SIZE, format="RGBA32F")
    with target.bind():
        frame = gpu.state.active_framebuffer_get()
        frame.clear(color=(0.0, 0.0, 0.0, 1.0), depth=0.5 + 0.5 * clip.z / clip.w)
        pictures = [filled(body), filled((1.0, 1.0, 1.0, 0.0)), filled(sun)]
        live_view.Composite().draw(pictures, view, planet, 1.1)
        return np.array(frame.read_color(0, 0, *SIZE, 4, 0, "FLOAT").to_list())


class LiveView(unittest.TestCase):
    def test_the_planet_hides_what_is_behind_it_only(self):
        for is_parallel in (False, True):
            with self.subTest(is_parallel=is_parallel):
                view = lens(4.0, is_parallel)
                self.assertEqual(composite(view, Matrix(), 1.2)[MIDDLE][0], 0.0)
                self.assertGreater(composite(view, Matrix(), 1.0)[MIDDLE][0], 0.4)

    def test_a_planet_of_real_size_hides_its_own_spheres(self):
        view, planet = lens(8.0e6), Matrix.Scale(6.4e6, 4)
        # The air of the maps ends just below the shell of the composite.
        self.assertGreater(composite(view, planet, 1.0999 * 6.4e6)[MIDDLE][0], 0.4)
        self.assertEqual(composite(view, planet, 8.0e6 - 100.0)[MIDDLE][0], 0.0)

    def test_a_planet_beyond_the_far_end_of_the_view_is_drawn(self):
        planet = Matrix.Translation((0.0, 0.0, -1.0e7)) @ Matrix.Scale(6.4e6, 4)
        view = lens(4.0)
        self.assertEqual(composite(view, planet, 0.0)[MIDDLE][0], 0.0)
        clear = composite(view, planet, -1.0e9)[MIDDLE][0]
        self.assertGreater(clear, 0.4)

    def test_the_sun_is_behind_everything(self):
        planet, sun, nothing = Matrix(), (50.0, 50.0, 50.0, 0.0), (0.0, 0.0, 0.0, 0.0)
        view = lens(4.0)
        self.assertEqual(composite(view, planet, -50.0, sun, nothing)[MIDDLE][0], 0.0)
        self.assertGreater(composite(view, planet, -1.0e9, sun, nothing)[MIDDLE][0], 0.9)

    def test_the_square_reaches_around_a_shifted_picture(self):
        view = lens(4.0)
        self.assertEqual(view.side, SIZE[0])
        for start, length in ((view.square()[0], view.square()[2]), (view.square()[1], view.square()[3])):
            self.assertAlmostEqual(start + length / 2.0, 0.5)
        shifted = lens(4.0, shift=0.5)
        left, _, width, _ = shifted.square()
        self.assertAlmostEqual(left, 0.5, places=5)
        self.assertAlmostEqual(left + width, 1.0, places=5)
        self.assertEqual(shifted.side, 2 * SIZE[0])

    def test_a_shader_reads_what_it_is_given(self):
        program = live_view.Program(
            {
                "typedefs": "struct Tint { vec4 color; };\nstruct Shares { uint count; float share[4]; };\n",
                "source": "void main() { color = tint.color * shares.share[shares.count];"
                " color.rg = place; }",
                "resources": [
                    {"binding": 0, "name": "tint", "kind": "uniform", "of": "Tint"},
                    {"binding": 6, "name": "shares", "kind": "storage", "of": "Shares"},
                ],
                "outputs": ["color"],
                "input": "place",
            }
        )
        tint = np.array([0.0, 0.0, 0.5, 1.0], np.float32)
        shares = np.array([2, 0, 0, 0, 0], np.int32)
        shares[1:] = np.array([0.0, 0.0, 0.5, 0.0], np.float32).view(np.int32)
        resources = {
            0: gpu.types.GPUUniformBuf(gpu.types.Buffer("FLOAT", 4, tint)),
            6: live_view._storage(shares.view(np.uint8)),
        }
        target = gpu.types.GPUTexture(SIZE, format="RGBA32F")
        frame = gpu.types.GPUFrameBuffer(color_slots=[target])
        with frame.bind():
            program.draw(resources, (0.25, 0.5, 0.5, 0.5))
            picture = np.array(frame.read_color(0, 0, *SIZE, 4, 0, "FLOAT").to_list())
        # The top row comes first, as in the app.
        np.testing.assert_allclose(picture[0, 0], (0.25 + 0.25 / 64, 0.5 + 0.25 / 32, 0.25, 0.5), atol=1e-5)


class Rim(unittest.TestCase):
    @staticmethod
    def drawn(haze, engine):
        """A dark planet over one of brightness `engine`, whose edge is spread a little.
        `haze` is the brightness of the air just outside, which fades over 40 pixels.
        Also returns how many pixels outside of the edge each place is."""
        side = 256
        view = lens(4.0, size=(side, side))
        rows, columns = np.mgrid[0:side, 0:side]
        rays = [(2.0 * (axis + 0.5) / side - 1.0) * view.half[0] for axis in (columns, rows)]
        # How far a ray stays from the middle of the planet, and what a pixel is there.
        flat = np.hypot(*rays)
        height = 4.0 * flat / np.sqrt(1.0 + flat**2)
        pixel = np.abs(np.diff(height[side // 2])).max()
        covered = np.clip((1.0 - height) / pixel + 0.5, 0.0, 1.0).astype(np.float32)
        glow = haze * np.clip(1.0 - (height - 1.0) / (40.0 * pixel), 0.0, 1.0) * (1.0 - covered)
        body = np.stack([covered * 0.05 + glow] * 3 + [covered], axis=-1).astype(np.float32)
        body = gpu.types.GPUTexture(
            (side, side), format="RGBA32F", data=gpu.types.Buffer("FLOAT", body.size, body.ravel())
        )
        pictures = [body, filled((1.0, 1.0, 1.0, 0.0)), filled((0.0, 0.0, 0.0, 0.0))]
        points, faces = [], []
        for ring in range(181):
            for segment in range(361):
                tilt, turn = math.radians(ring), math.radians(segment)
                spread = 1.0 + 0.75 * pixel
                points.append([spread * v for v in (math.sin(tilt) * math.cos(turn), math.sin(tilt) * math.sin(turn), math.cos(tilt))])
                if ring < 180 and segment < 360:
                    first = ring * 361 + segment
                    faces += [(first, first + 1, first + 361), (first + 1, first + 362, first + 361)]
        shader = gpu.shader.from_builtin("UNIFORM_COLOR")
        sphere = batch_for_shader(shader, "TRIS", {"pos": points}, indices=faces)
        target = gpu.types.GPUOffScreen(side, side, format="RGBA32F")
        with target.bind():
            frame = gpu.state.active_framebuffer_get()
            frame.clear(color=(0.0, 0.0, 0.0, 1.0), depth=1.0)
            gpu.state.depth_test_set("LESS")
            gpu.state.depth_mask_set(True)
            with gpu.matrix.push_pop(), gpu.matrix.push_pop_projection():
                gpu.matrix.load_projection_matrix(view.projection)
                gpu.matrix.load_matrix(view.turn)
                shader.bind()
                shader.uniform_float("color", (engine, engine, engine, 1.0))
                sphere.draw(shader)
            live_view.Composite().draw(pictures, view, Matrix(), 1.02)
            drawn = np.array(frame.read_color(0, 0, side, side, 4, 0, "FLOAT").to_list())[..., 0]
        return drawn, (height - 1.0) / pixel

    def test_the_engines_planet_does_not_show_around_the_edge(self):
        drawn, outside = self.drawn(haze=0.0, engine=1.0)
        # White shows nowhere, and the edge has no steps: pixels as far out are alike.
        self.assertLess(drawn.max(), 0.3)
        for start in np.arange(-3.0, 3.0, 0.1):
            ring = drawn[np.abs(outside - start) < 0.05]
            if len(ring) > 8:
                self.assertLess(ring.std(), 0.04, start)

    def test_the_air_outside_the_edge_has_no_step(self):
        drawn, outside = self.drawn(haze=0.3, engine=0.0)
        row = len(drawn) // 2
        steps = np.abs(np.diff(drawn[row]))[outside[row, 1:] > 3.0]
        # Towards the edge, over the pixels just outside of it.
        steps = steps[: len(steps) // 2][-12:]
        self.assertGreater(steps.min(), 0.001)
        self.assertLess((steps[1:] / steps[:-1]).max(), 1.5)


class Detail(unittest.TestCase):
    """Tiles of 4 points, each filled with its own height."""

    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.detail = live_view.Detail()

    def tile(self, number):
        path = os.path.join(self.folder.name, str(number))
        np.full(16, number, np.float16).tofile(path)
        return path

    def show(self, numbers, ground="ground"):
        pages = [(number, self.tile(number)) for number in numbers]
        self.detail.offer({"ground": ground, "tiles": 32, "points": 4, "pages": pages})
        return self.detail.prepare(ground)

    def heights(self, numbers):
        """Of the tiles, found as the shader does."""
        atlas = np.array(self.detail.atlas.read().to_list()).reshape(4 * live_view.ATLAS[1], -1)
        pages = np.array(self.detail.page_table)
        found = []
        for number in numbers:
            row, column = divmod(pages[1 + number] - 1, live_view.ATLAS[0])
            tile = atlas[4 * row:4 * row + 4, 4 * column:4 * column + 4]
            self.assertEqual(tile.min(), tile.max())
            found.append(tile.max())
        return found

    def test_tiles_are_where_the_shader_looks(self):
        numbers = range(1, 41)
        self.assertTrue(self.show(numbers))
        self.assertEqual(self.heights(numbers), list(numbers))

    def test_a_full_atlas_drops_what_was_not_shown_last(self):
        self.show(range(1, 501))
        numbers = range(490, 701)
        self.show(numbers)
        self.assertEqual(self.heights(numbers), list(numbers))

    def test_tiles_of_another_ground_wait_for_it(self):
        self.show([1])
        self.detail.offer({"ground": "next", "tiles": 0, "points": 4, "pages": []})
        self.assertFalse(self.detail.prepare("ground"))
        self.assertIn(live_view.DETAIL, self.detail.resources("ground"))
        self.assertTrue(self.detail.prepare("next"))
        self.assertEqual(self.detail.resources("next"), {})


class Status(unittest.TestCase):
    def test_returns_when_the_maps_came_before_the_shader(self):
        class View:
            waits, planet = True, None

            def compiles(self):
                return self.waits

            def prepare(self):
                return not self.waits

            def forget(self, keys):
                pass

        live._link = types.SimpleNamespace(
            live=True, welcome=True, view=View(), is_draft=False, status_before=""
        )
        live._wants_live_view = lambda scene: True
        live._status = "Up to date"
        for _ in range(2):
            live._follow_live_view()
            self.assertEqual(live.status(), live.PREPARING)
        live._link.view.waits = False
        live._follow_live_view()
        self.assertEqual(live.status(), "Up to date")
        live._link = None


if __name__ == "__main__":
    if bpy.app.background:
        gpu.init()
    result = unittest.main(argv=[sys.argv[0]], exit=False).result
    sys.exit(not result.wasSuccessful())
