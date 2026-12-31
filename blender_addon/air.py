"""Sunlight and air of the live planet.

The app sends where its star stands and a picture of what the air does to a ray
of light, by the ray's lowest point (`src/atmosphere/shell.rs` describes it). A
shell around the planet looks each ray up in it: it adds the light that the air
scatters toward the viewer, and dims and reddens what lies behind. Shadow rays go
through it too, so the ground turns red at dusk, and ground without direct sun
still gets light from the sky.

The shell reads the sun from the lamp, so the light can be turned in Blender. It
is made for cameras and objects above the air.
"""

import json
import math

import bpy
from mathutils import Vector

from . import cloud_bridge
from .cloud_bridge import _math, _new_group, _socket, _vmath

SUN = "GlobeSmith Sun"
AIR = "GlobeSmith Air"
AIR_MATERIAL = "GlobeSmith Air"
AIR_GROUP = "GlobeSmith Air Shell"
AIR_NODE = "GlobeSmith Air Shell"
PICTURE_NODE = "GlobeSmith Air Picture"
STARS_WORLD = "GlobeSmith Stars"

# A white surface facing the sun comes out at 1.5, as in the app.
SUN_ENERGY = 1.5 * math.pi

# Layout of the picture, as in src/atmosphere/shell.rs.
PATHS = 64
ELEVATIONS = 64
TURNS = 8
LINE_ROWS = 4
WIDTH = 2 * PATHS * TURNS
HEIGHT = 2 * ELEVATIONS + 2 * LINE_ROWS
AEROSOL_ASYMMETRY = 0.76

# The shell stays this far outside the cloud shell, which stands at 1.004.
LOWEST_SHELL = 1.006
# How fast sunlight fades on clouds that see the sun below the horizon.
DUSK_FADE = 25.0
# The mesh is a little flatter than a sphere.
MESH_MARGIN = 1.0004


class _Number:
    """A number or vector in a node tree, to write formulas with."""

    def __init__(self, tree, socket):
        self.tree = tree
        self.socket = socket

    def _apply(self, operation, a=None, b=None, clamp=False):
        a, b = (value.socket if isinstance(value, _Number) else value for value in (a, b))
        return _Number(self.tree, _math(self.tree, operation, a, b, clamp=clamp))

    def __add__(self, other):
        return self._apply("ADD", self, other)

    def __sub__(self, other):
        return self._apply("SUBTRACT", self, other)

    def __rsub__(self, other):
        return self._apply("SUBTRACT", other, self)

    def __mul__(self, other):
        return self._apply("MULTIPLY", self, other)

    def __truediv__(self, other):
        return self._apply("DIVIDE", self, other)

    def __rtruediv__(self, other):
        return self._apply("DIVIDE", other, self)

    __radd__ = __add__
    __rmul__ = __mul__

    def power(self, exponent):
        return self._apply("POWER", self, exponent)

    def root(self):
        return self._apply("SQRT", self._apply("MAXIMUM", self, 0.0))

    def below(self, other):
        return self._apply("LESS_THAN", self, other)

    def at_least(self, other):
        return self._apply("MAXIMUM", self, other)

    def at_most(self, other):
        return self._apply("MINIMUM", self, other)

    def magnitude(self):
        return self._apply("ABSOLUTE", self)

    def sign(self):
        return self._apply("SIGN", self)

    def floor(self):
        return self._apply("FLOOR", self)

    def clamped(self):
        return self._apply("ADD", self, 0.0, clamp=True)

    def dot(self, other):
        return self._vector("DOT_PRODUCT", other, output="Value")

    def cross(self, other):
        return self._vector("CROSS_PRODUCT", other)

    def plus(self, other):
        return self._vector("ADD", other)

    def times(self, other):
        return self._vector("MULTIPLY", other)

    def raised(self, exponent):
        """Every channel of a color to the power of `exponent`."""
        apart = self.tree.nodes.new("ShaderNodeSeparateXYZ")
        together = self.tree.nodes.new("ShaderNodeCombineXYZ")
        self.tree.links.new(self.socket, apart.inputs[0])
        for channel, result in zip(apart.outputs, together.inputs):
            self.tree.links.new(_Number(self.tree, channel).power(exponent).socket, result)
        return _Number(self.tree, together.outputs[0])

    def length(self):
        return self._vector("LENGTH", output="Value")

    def normalized(self):
        return self._vector("NORMALIZE")

    def scaled(self, factor):
        return _Number(self.tree, _vmath(self.tree, "SCALE", self.socket, scale=factor.socket))

    def _vector(self, operation, other=None, output="Vector"):
        node = self.tree.nodes.new("ShaderNodeVectorMath")
        node.operation = operation
        self.tree.links.new(self.socket, node.inputs[0])
        if other is not None:
            self.tree.links.new(other.socket, node.inputs[1])
        return _Number(self.tree, node.outputs[output])


def _choose(condition, yes, no):
    """`yes` where `condition` is 1, `no` where it is 0."""
    return condition * yes + (1.0 - condition) * no


def _in_object_space(tree, socket):
    node = tree.nodes.new("ShaderNodeVectorTransform")
    node.vector_type = "VECTOR"
    node.convert_from = "WORLD"
    node.convert_to = "OBJECT"
    tree.links.new(socket, node.inputs[0])
    return _Number(tree, node.outputs[0])


def _picture(tree, image, x, y):
    """Color at pixel centre (x, y) of the picture, counted from the top left."""
    place = tree.nodes.new("ShaderNodeCombineXYZ")
    tree.links.new(((x + 0.5) / WIDTH).socket, place.inputs["X"])
    tree.links.new((1.0 - (y + 0.5) / HEIGHT).socket, place.inputs["Y"])
    node = tree.nodes.new("ShaderNodeTexImage")
    node.name = PICTURE_NODE
    node.image = image
    node.interpolation = "Linear"
    node.extension = "EXTEND"
    tree.links.new(place.outputs[0], node.inputs["Vector"])
    return _Number(tree, node.outputs["Color"])


def _build_group(image):
    group = _new_group(AIR_GROUP)
    _socket(group, "Sun Direction", "INPUT", "NodeSocketVector")
    _socket(group, "Sun Light", "INPUT", "NodeSocketVector")
    _socket(group, "Height", "INPUT", "NodeSocketFloat", 0.015)
    _socket(group, "Strength", "INPUT", "NodeSocketFloat", 1.0, 0.0, 10.0)
    _socket(group, "Shader", "OUTPUT", "NodeSocketShader")
    nodes, links = group.nodes, group.links
    inputs = nodes.new("NodeGroupInput")
    height = _Number(group, inputs.outputs["Height"])

    # The ray, in planet radii from the planet's middle.
    coords = nodes.new("ShaderNodeTexCoord")
    scale = (height + 1.0).at_least(LOWEST_SHELL) * MESH_MARGIN
    place = _Number(group, coords.outputs["Object"]).scaled(scale)
    incoming = _in_object_space(group, nodes.new("ShaderNodeNewGeometry").outputs["Incoming"])
    ray = incoming.normalized().scaled(_Number(group, _math(group, "ADD", -1.0, 0.0)))
    sun = _in_object_space(group, inputs.outputs["Sun Direction"]).normalized()
    traveled = _Number(group, nodes.new("ShaderNodeLightPath").outputs["Ray Length"])
    traveled = traveled * incoming.length() * scale

    along = place.dot(ray)
    entering = along.below(0.0)
    # Distance at which the ray passes the planet's middle.
    nearest = place.cross(ray).length()
    hits_ground = nearest.below(1.0)
    up = (1.0 - nearest * nearest).root()
    # The lowest point: on the ground, or where the ray turns up again. A ray
    # that leaves came up from the ground on its way out.
    to_lowest = (0.0 - along) - up * _choose(entering, 1.0, -1.0)
    lowest = place.plus(ray.scaled(to_lowest)).normalized()

    elevation = lowest.dot(sun)
    toward_sun = ray.dot(sun)
    # Where these lie in the picture.
    row_place = elevation.sign() * elevation.magnitude().root() * 0.5 + 0.5
    row = row_place * (ELEVATIONS - 1)
    # Sine of a leaving ray's angle over the horizon at its start.
    before_lowest = along - traveled
    start_up = before_lowest / (nearest * nearest + before_lowest * before_lowest).root()
    started_inside = (1.0 - entering) * traveled.below(along * 1.999)
    ground_up = _choose(started_inside, start_up, up)
    ground_path = (1.0 - ground_up.root()) * (PATHS - 1)
    edge_path = ((nearest - 1.0) / height).root().at_most(1.0) * (PATHS - 1) + PATHS
    path = _choose(hits_ground.at_least(started_inside), ground_path, edge_path)
    across = ((1.0 - up * up) * (1.0 - elevation * elevation)).root().at_least(1.0e-4)
    turn = (((toward_sun + up * elevation) / across) * 0.5 + 0.5).clamped() * (TURNS - 1)
    left = turn.floor().at_most(TURNS - 2)
    share = turn - left

    def scattered(first_row):
        def slice_(index):
            return _picture(group, image, index * (2 * PATHS) + path, row + first_row)

        return slice_(left).scaled(1.0 - share).plus(slice_(left + 1.0).scaled(share))

    g = AEROSOL_ASYMMETRY
    phase = (1.0 - g * g) / (4.0 * math.pi) / (1.0 + g * g - 2.0 * g * toward_sun).power(1.5)
    haze = scattered(0).plus(scattered(ELEVATIONS).scaled(phase))
    passed = _picture(group, image, path, path * 0.0 + (2 * ELEVATIONS + 1.5))
    sky = _picture(group, image, row_place * (2 * PATHS - 1), path * 0.0 + (2 * ELEVATIONS + LINE_ROWS + 1.5))

    # Entering rays get all of it. A ray that leaves gets something only if it
    # started inside, since any other has had its share. The cloud shell stands
    # higher than real clouds, so that light from it counts as light from the
    # ground, dimmed further when it comes from below the horizon.
    from_ground = (1.0 - entering) * _choose(hits_ground, 1.0, started_inside)
    passed = passed.raised(1.0 + DUSK_FADE * (0.0 - start_up).at_least(0.0) * from_ground)
    light = haze.scaled(entering).plus(sky.scaled(from_ground))
    sunlight = _Number(group, inputs.outputs["Sun Light"])
    emission = nodes.new("ShaderNodeEmission")
    links.new(light.times(sunlight).socket, emission.inputs["Color"])
    links.new(inputs.outputs["Strength"], emission.inputs["Strength"])
    clear = nodes.new("ShaderNodeBsdfTransparent")
    affected = (entering + from_ground).at_most(1.0)
    white = nodes.new("ShaderNodeCombineXYZ")
    for channel in white.inputs:
        links.new((1.0 - affected).socket, channel)
    links.new(passed.scaled(affected).plus(_Number(group, white.outputs[0])).socket, clear.inputs["Color"])
    both = nodes.new("ShaderNodeAddShader")
    links.new(emission.outputs[0], both.inputs[0])
    links.new(clear.outputs[0], both.inputs[1])
    links.new(both.outputs[0], nodes.new("NodeGroupOutput").inputs["Shader"])
    return group


def _drive(socket, index, expression, variables):
    """Keeps a number of a node at `expression`. Without calls other than sin and
    cos Blender works it out itself, also where Python scripts are not allowed."""
    socket.driver_remove("default_value", index)
    driver = socket.driver_add("default_value", index).driver
    driver.type = "SCRIPTED"
    for name, (kind, target) in variables.items():
        variable = driver.variables.new()
        variable.name = name
        variable.type = kind
        for attribute, value in target.items():
            setattr(variable.targets[0], attribute, value)
    driver.expression = expression


def _material(image, lamp):
    material = bpy.data.materials.get(AIR_MATERIAL)
    if material is not None:
        return material
    material = bpy.data.materials.new(AIR_MATERIAL)
    material.use_nodes = True
    material.use_fake_user = True
    tree = material.node_tree
    tree.nodes.clear()
    shell = tree.nodes.new("ShaderNodeGroup")
    shell.name = AIR_NODE
    shell.node_tree = _build_group(image)
    output = tree.nodes.new("ShaderNodeOutputMaterial")
    output.location = (250, 0)
    tree.links.new(shell.outputs[0], output.inputs["Surface"])
    # The shell glows evenly; looking for it as a lamp only adds noise.
    if hasattr(material, "cycles") and hasattr(material.cycles, "emission_sampling"):
        material.cycles.emission_sampling = "NONE"
    if hasattr(material, "surface_render_method"):
        material.surface_render_method = "BLENDED"
    else:
        material.blend_method = "BLEND"
        material.shadow_method = "NONE"
        material.show_transparent_back = False
    _follow_lamp(shell, lamp)
    return material


def _follow_direction(direction, lamp):
    """Keeps a vector socket pointing at the sun."""

    def turn(axis):
        return (
            "TRANSFORMS",
            {
                "id": lamp,
                "transform_type": "ROT_" + axis,
                "transform_space": "WORLD_SPACE",
                "rotation_mode": "XYZ",
            },
        )

    # The lamp shines along its -z axis; this is the other way.
    turns = {"x": turn("X"), "y": turn("Y"), "z": turn("Z")}
    for index, expression in enumerate(
        (
            "cos(z)*sin(y)*cos(x)+sin(z)*sin(x)",
            "sin(z)*sin(y)*cos(x)-cos(z)*sin(x)",
            "cos(y)*cos(x)",
        )
    ):
        _drive(direction, index, expression, turns)


def light_clouds():
    """Lets the clouds of the live planet turn to the sun, once both are there."""
    lamp = bpy.data.objects.get(SUN)
    material = bpy.data.materials.get(cloud_bridge.LIVE_MATERIAL)
    if lamp is None or material is None or material.get("globesmith_sun") == lamp:
        return
    for node in material.node_tree.nodes:
        if node.type == "GROUP" and "Sun Direction" in node.inputs:
            _follow_direction(node.inputs["Sun Direction"], lamp)
    material["globesmith_sun"] = lamp


def _follow_lamp(shell, lamp):
    _follow_direction(shell.inputs["Sun Direction"], lamp)

    def value(path):
        return "SINGLE_PROP", {"id_type": "LIGHT", "id": lamp.data, "data_path": path}

    for index in range(3):
        _drive(
            shell.inputs["Sun Light"],
            index,
            "e*c",
            {"e": value("energy"), "c": value("color[{}]".format(index))},
        )


def _lamp(planet, collection, light):
    """The sun, put where the app has it whenever that changes. In between it can
    be turned by hand."""
    lamp = bpy.data.objects.get(SUN)
    if lamp is None:
        data = bpy.data.lights.new(SUN, "SUN")
        data.energy = SUN_ENERGY
        lamp = bpy.data.objects.new(SUN, data)
        lamp.location = (0.0, 0.0, 3.0)
        collection.objects.link(lamp)
        # The user may have deleted the former one.
        material = bpy.data.materials.get(AIR_MATERIAL)
        if material is not None and AIR_NODE in material.node_tree.nodes:
            _follow_lamp(material.node_tree.nodes[AIR_NODE], lamp)
    seen = json.dumps([light["direction"], light["color"], light["angle"]])
    if lamp.get("globesmith_sun") != seen:
        lamp["globesmith_sun"] = seen
        x, y, z = light["direction"]
        direction = planet.matrix_world.to_3x3() @ Vector((x, -z, y))
        lamp.rotation_mode = "XYZ"
        lamp.rotation_euler = direction.to_track_quat("Z", "Y").to_euler("XYZ")
        lamp.data.color = light["color"]
        lamp.data.angle = light["angle"]
    return lamp


def show(light, planet, collection, swap, sphere):
    """Puts the app's sun and air around `planet`. `swap` loads a picture in place
    of the former one, `sphere` makes a mesh."""
    lamp = _lamp(planet, collection, light)
    light_clouds()
    shell = bpy.data.objects.get(AIR)
    air = light["air"]
    if air is not None:
        image = swap(air["file"])
        material = _material(image, lamp)
        if shell is None:
            mesh = sphere(AIR, 1.0)
            mesh.materials.append(material)
            shell = bpy.data.objects.new(AIR, mesh)
            collection.objects.link(shell)
            shell.parent = planet
        # The shader counts with the same size.
        shell.scale = [max(1.0 + air["height"], LOWEST_SHELL) * MESH_MARGIN] * 3
        if AIR_NODE in material.node_tree.nodes:
            material.node_tree.nodes[AIR_NODE].inputs["Height"].default_value = air["height"]
    if shell is not None and shell.get("globesmith_air", True) != (air is not None):
        shell.hide_viewport = shell.hide_render = air is None
    if shell is not None:
        shell["globesmith_air"] = air is not None


def star_world():
    """A sky of stars that stay sharp at any resolution. They are only seen, by
    the camera and in reflections, and light nothing."""
    world = bpy.data.worlds.get(STARS_WORLD)
    if world is not None:
        return world
    world = bpy.data.worlds.new(STARS_WORLD)
    world.use_nodes = True
    tree = world.node_tree
    tree.nodes.clear()
    direction = _Number(tree, tree.nodes.new("ShaderNodeTexCoord").outputs["Generated"]).normalized()
    cells = tree.nodes.new("ShaderNodeTexVoronoi")
    cells.inputs["Scale"].default_value = 90.0
    tree.links.new(direction.socket, cells.inputs["Vector"])
    split = tree.nodes.new("ShaderNodeSeparateColor")
    tree.links.new(cells.outputs["Color"], split.inputs[0])
    chance, tint = (_Number(tree, split.outputs[name]) for name in ("Red", "Green"))
    # Few bright stars and many faint ones.
    brightness = chance.power(12.0) * 6.0 + 0.05
    dot = (1.0 - _Number(tree, cells.outputs["Distance"]) / 0.05).clamped()
    colors = tree.nodes.new("ShaderNodeValToRGB")
    colors.color_ramp.elements[0].color = (1.0, 0.75, 0.5, 1.0)
    colors.color_ramp.elements[1].color = (0.6, 0.78, 1.0, 1.0)
    colors.color_ramp.elements.new(0.5).color = (1.0, 1.0, 1.0, 1.0)
    tree.links.new(tint.socket, colors.inputs[0])
    path = tree.nodes.new("ShaderNodeLightPath")
    seen = _Number(tree, path.outputs["Is Camera Ray"]).at_least(
        _Number(tree, path.outputs["Is Glossy Ray"])
    ).at_least(_Number(tree, path.outputs["Is Transmission Ray"]))
    background = tree.nodes.new("ShaderNodeBackground")
    tree.links.new(colors.outputs[0], background.inputs["Color"])
    tree.links.new((dot * brightness * seen).socket, background.inputs["Strength"])
    output = tree.nodes.new("ShaderNodeOutputWorld")
    tree.links.new(background.outputs[0], output.inputs["Surface"])
    return world
