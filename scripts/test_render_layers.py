"""Checks how the add-on stacks the app's layers in Blender's compositor.

    blender --background --factory-startup --python scripts/test_render_layers.py

or with Python and the `bpy` module. CI has no Blender, so run it by hand after
changing `blender_addon/layers.py`.
"""

import os
import sys
import tempfile
import types
import unittest

import bpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "blender_addon"))
import layers  # noqa: E402

SIDE = 16
# What each layer shows all over: a planet that lets half of the light pass.
COLORS = {
    "stars": (0.2, 0.2, 0.2, 1.0),
    "sun": (0.0, 0.0, 0.0, 0.0),
    "air": (0.5, 0.5, 0.5, 1.0),
    "depth": (100.0, 100.0, 100.0, 1.0),
    "planet": (0.3, 0.1, 0.0, 1.0),
}


def write_layers(folder):
    for name, color in COLORS.items():
        image = bpy.data.images.new(name, SIDE, SIDE, alpha=True, float_buffer=True)
        # Blender 4 saves sRGB values otherwise.
        image.colorspace_settings.name = "Non-Color"
        image.pixels[:] = color * (SIDE * SIDE)
        image.file_format = "OPEN_EXR"
        image.filepath_raw = os.path.join(folder, name + "_0001.exr")
        image.save()
        bpy.data.images.remove(image)


class Compose(unittest.TestCase):
    def setUp(self):
        bpy.ops.wm.read_factory_settings(use_empty=True)
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        write_layers(self.folder.name)
        self.scene = bpy.context.scene
        camera = bpy.data.objects.new("Camera", bpy.data.cameras.new("Camera"))
        self.scene.collection.objects.link(camera)
        self.scene.camera = camera
        self.scene.world = bpy.data.worlds.new("World")
        render = self.scene.render
        render.engine = "CYCLES"
        self.scene.cycles.samples = 1
        self.scene.cycles.use_denoising = False
        render.resolution_x = render.resolution_y = SIDE
        render.image_settings.file_format = "OPEN_EXR"
        self.scene.view_settings.view_transform = "Standard"

    def compose(self, sky="APP"):
        """`layers.compose`, which reads two settings that the add-on registers."""
        render = self.scene.render
        settings = types.SimpleNamespace(
            globesmith_layers_dir=self.folder.name, globesmith_layers_sky=sky, render=render
        )
        scene = self.scene

        class Scene:
            def __getattr__(self, name):
                return getattr(settings if hasattr(settings, name) else scene, name)

            def __setattr__(self, name, value):
                setattr(scene, name, value)

        # `hasattr` tells Blender 5 from 4, so only what the scene has may answer.
        layers.compose(Scene())

    def middle(self):
        """The color in the middle of the rendered picture."""
        path = os.path.join(self.folder.name, "result.exr")
        self.scene.render.filepath = path
        bpy.ops.render.render(write_still=True)
        image = bpy.data.images.load(path, check_existing=False)
        start = (SIDE * SIDE // 2 + SIDE // 2) * 4
        color = list(image.pixels[start : start + 3])
        bpy.data.images.remove(image)
        return color

    def assert_shows_planet(self):
        # Half of the stars, and the planet.
        for shown, expected in zip(self.middle(), (0.4, 0.2, 0.1)):
            self.assertAlmostEqual(shown, expected, places=2)

    def test_combining_again_keeps_the_picture(self):
        for _ in range(3):
            self.compose()
            self.assert_shows_planet()

    def test_combining_again_keeps_the_nodes_after_it(self):
        self.compose()
        tree, end = layers._tree_and_end(self.scene)
        blur = tree.nodes.new("CompositorNodeBlur")
        tree.links.new(tree.nodes[layers.GROUP].outputs[0], blur.inputs[0])
        tree.links.new(blur.outputs[0], end)
        self.compose()
        self.assertEqual(end.links[0].from_node.name, blur.name)
        self.assertEqual(blur.inputs[0].links[0].from_node.name, layers.GROUP)

    def test_a_lost_link_comes_back(self):
        self.compose()
        tree, end = layers._tree_and_end(self.scene)
        tree.links.remove(end.links[0])
        self.compose()
        self.assert_shows_planet()

    def test_a_folder_without_layers_changes_nothing(self):
        self.compose()
        with tempfile.TemporaryDirectory() as empty:
            full, self.folder.name = self.folder.name, empty
            with self.assertRaises(ValueError):
                self.compose()
            self.folder.name = full
        self.assert_shows_planet()


if __name__ == "__main__":
    result = unittest.main(argv=["test"], exit=False).result
    # Blender would end with success otherwise.
    sys.stdout.flush()
    os._exit(0 if result.wasSuccessful() else 1)
