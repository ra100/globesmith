"""The planet as pictures for the compositor, drawn by the app.

The app draws them for the scene's camera, one frame after the other, and writes
one set of files per frame: `planet_0001.exr` and the others in `NAMES` for frame
1. Blender goes to a frame, tells the app where the camera, the planet and the sun
lamp are, and moves on once the files are written. `src/layers.rs` is the other
end and says how the pictures fit together.
"""

import os
import time

import bpy

GROUP = "GlobeSmith Layers"
NAMES = ("stars", "sun", "air", "depth", "planet")
CHANNEL_GROUP = "GlobeSmith Layer Channel"
SKIES = (
    ("WORLD", "World", "The sky of this scene's world, such as Star Sky or a nebula"),
    ("APP", "App", "The stars that the app drew"),
)
IMAGE_PREFIX = "GlobeSmith Layer "
# The app only draws while its window is shown.
PATIENCE_SECONDS = 5.0

_run = None


class _Run:
    """The frames that the app still has to draw."""

    def __init__(self, scene, frames, folder):
        self.scene = scene
        self.frames = frames
        self.folder = folder
        self.done = 0
        self.asked = None
        self.former = scene.frame_current


def is_running():
    return _run is not None


def status():
    if _run is None:
        return ""
    text = "Frame {} of {}".format(min(_run.done + 1, len(_run.frames)), len(_run.frames))
    if _run.asked is not None and time.monotonic() - _run.asked > PATIENCE_SECONDS:
        text += ". Is the app's window open?"
    return text


def folder_of(scene):
    """Where the pictures go. Raises ValueError with a reason to show."""
    path = scene.globesmith_layers_dir
    if path.startswith("//") and not bpy.data.filepath:
        raise ValueError("Save this file first, or choose another folder")
    if not path:
        raise ValueError("Choose a folder first")
    return os.path.abspath(bpy.path.abspath(path))


def start(scene, animation):
    """Begins with the present frame or the whole range. Raises ValueError with a
    reason to show."""
    global _run
    folder = folder_of(scene)
    camera = scene.camera
    if camera is None or camera.type != "CAMERA" or camera.data.type == "PANO":
        raise ValueError("The scene needs a perspective or orthographic camera")
    if scene.render.pixel_aspect_x != scene.render.pixel_aspect_y:
        raise ValueError("The app only draws square pixels")
    frames = [scene.frame_current]
    if animation:
        frames = list(range(scene.frame_start, scene.frame_end + 1, scene.frame_step))
    if not frames or frames[0] < 0:
        raise ValueError("There are no frames to draw from 0 on")
    _run = _Run(scene, frames, folder)


def stop():
    """Ends the run, finished or not, and goes back to the frame of before."""
    global _run
    run, _run = _run, None
    if run is None:
        return
    try:
        run.scene.frame_set(run.former)
    except ReferenceError:
        # Another file was opened, or the scene deleted.
        return
    _refresh()


def take_message(describe):
    """The next frame for the app, or None. `describe(scene, size)` looks through
    the scene's camera."""
    run = _run
    if run is None or run.asked is not None:
        return None
    frame = run.frames[run.done]
    run.scene.frame_set(frame)
    render = run.scene.render
    share = render.resolution_percentage / 100
    size = [max(int(side * share), 1) for side in (render.resolution_x, render.resolution_y)]
    picture = describe(run.scene, size)
    run.asked = time.monotonic()
    return {"picture": dict(picture, frame=frame, folder=run.folder, size=size)}


def receive(drawn):
    """The app has written a frame, or could not. Returns what to tell the user at
    the end of the run."""
    run = _run
    if run is None or drawn["frame"] != run.frames[run.done]:
        return None
    if drawn["error"]:
        stop()
        return "Layers stopped: {}".format(drawn["error"])
    run.done += 1
    run.asked = None
    if run.done < len(run.frames):
        return None
    stop()
    return "Layers written: {} frames".format(run.done)


# ============ Compositor ============

def _files(folder, name):
    """Numbers of the frames of a layer in `folder`."""
    start, end = name + "_", ".exr"
    try:
        files = os.listdir(folder)
    except OSError:
        return []
    numbers = (file[len(start) : -len(end)] for file in files if file.startswith(start) and file.endswith(end))
    return sorted(int(number) for number in numbers if number.isdigit())


def _point_to(node, folder, name, numbers):
    """Lets an image node play the frames `numbers` of a layer."""
    image = node.image
    if image is None:
        path = os.path.join(folder, "{}_{:04}.exr".format(name, numbers[0]))
        image = bpy.data.images.load(path)
        image.name = IMAGE_PREFIX + name
        image.source = "SEQUENCE"
        node.image = image
    node.frame_start = numbers[0]
    node.frame_offset = numbers[0] - 1
    node.frame_duration = numbers[-1] - numbers[0] + 1
    node.use_auto_refresh = True


def _refresh():
    """Shows new pictures in a compositor that has the former ones."""
    group = bpy.data.node_groups.get(GROUP)
    if group is None:
        return
    for name in NAMES:
        node = group.nodes.get(name)
        if node is None or node.image is None:
            continue
        folder = os.path.dirname(bpy.path.abspath(node.image.filepath))
        numbers = _files(folder, name)
        if numbers:
            node.image.reload()
            _point_to(node, folder, name, numbers)


class _Sockets:
    """Writes formulas as math nodes, which every version of Blender has."""

    def __init__(self, tree):
        self.tree = tree

    def new(self, *kinds):
        """A node of the first kind that this Blender knows."""
        for kind in kinds:
            try:
                return self.tree.nodes.new(kind)
            except RuntimeError:
                continue
        raise ValueError("This version of Blender lacks the node {}".format(kinds[0]))

    def math(self, operation, a, b):
        node = self.new("CompositorNodeMath", "ShaderNodeMath")
        node.operation = operation
        for value, socket in zip((a, b), node.inputs):
            if isinstance(value, (int, float)):
                socket.default_value = value
            else:
                self.tree.links.new(value, socket)
        return node.outputs[0]

    def channels(self, color):
        node = self.new("CompositorNodeSeparateColor")
        self.tree.links.new(color, node.inputs[0])
        return node.outputs


def _new_group(name, inputs):
    group = bpy.data.node_groups.get(name)
    if group is not None:
        bpy.data.node_groups.remove(group)
    group = bpy.data.node_groups.new(name, "CompositorNodeTree")
    for label, kind in inputs:
        group.interface.new_socket(label, in_out="INPUT", socket_type="NodeSocket" + kind)
    return group


def _channel_group():
    """The stack for one color channel."""
    names = ("Render", "Alpha", "Front", "Sky", "Sun", "Air", "Planet")
    group = _new_group(CHANNEL_GROUP, [(name, "Float") for name in names])
    group.interface.new_socket("Result", in_out="OUTPUT", socket_type="NodeSocketFloat")
    render, alpha, front, sky, sun, air, planet = list(group.nodes.new("NodeGroupInput").outputs)[: len(names)]
    math = _Sockets(group).math

    def over(share, below):
        """The `share` of the render that belongs here over what is `below`."""
        uncovered = math("SUBTRACT", 1.0, math("MULTIPLY", alpha, share))
        return math("ADD", math("MULTIPLY", render, share), math("MULTIPLY", below, uncovered))

    far = over(math("SUBTRACT", 1.0, front), math("ADD", sky, sun))
    seen = math("ADD", math("MULTIPLY", far, air), planet)
    result = group.nodes.new("NodeGroupOutput")
    group.links.new(over(front, seen), result.inputs[0])
    _spread(group)
    return group


def _spread(group):
    """Puts the nodes side by side, so that they can be told apart."""
    for index, node in enumerate(group.nodes):
        node.location = (index // 6 * 220, index % 6 * -200)


def _group(folder, sky_from):
    """The node group that stacks its input and the layers."""
    channel = _channel_group()
    group = _new_group(GROUP, (("Image", "Color"), ("Depth", "Float"), ("Sky", "Color")))
    for name in NAMES:
        image = bpy.data.images.get(IMAGE_PREFIX + name)
        if image is not None:
            bpy.data.images.remove(image)
    group.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
    sockets = _Sockets(group)
    pictures = {}
    for name in NAMES:
        numbers = _files(folder, name)
        node = group.nodes.new("CompositorNodeImage")
        node.name = node.label = name
        _point_to(node, folder, name, numbers)
        pictures[name] = sockets.channels(node.outputs["Image"])
    entry = group.nodes.new("NodeGroupInput")
    render = sockets.channels(entry.outputs["Image"])
    # A little deeper than the ground: the edge of an object in front of it can
    # have the depth of the ground. What is behind the ground is cut out already.
    deeper = sockets.math("MULTIPLY", pictures["depth"][0], 1.01)
    front = sockets.math("LESS_THAN", entry.outputs["Depth"], deeper)
    sky = pictures["stars"] if sky_from == "APP" else sockets.channels(entry.outputs["Sky"])
    end = sockets.new("CompositorNodeCombineColor")
    for index in range(3):
        node = group.nodes.new("CompositorNodeGroup")
        node.node_tree = channel
        for name, socket in (
            ("Render", render[index]),
            ("Alpha", render[3]),
            ("Front", front),
            ("Sky", sky[index]),
            ("Sun", pictures["sun"][index]),
            ("Air", pictures["air"][index]),
            ("Planet", pictures["planet"][index]),
        ):
            group.links.new(socket, node.inputs[name])
        group.links.new(node.outputs[0], end.inputs[index])
    result = group.nodes.new("NodeGroupOutput")
    group.links.new(end.outputs[0], result.inputs[0])
    _spread(group)
    return group


def _tree_and_end(scene):
    """The scene's compositor and the input of its result, made if missing."""
    if hasattr(scene, "compositing_node_group"):
        tree = scene.compositing_node_group
        if tree is None:
            tree = scene.compositing_node_group = bpy.data.node_groups.new("Compositor", "CompositorNodeTree")
        if not any(item.item_type == "SOCKET" and item.in_out == "OUTPUT" for item in tree.interface.items_tree):
            tree.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
        kind = "NodeGroupOutput"
    else:
        scene.use_nodes = True
        tree = scene.node_tree
        kind = "CompositorNodeComposite"
    end = next((node for node in tree.nodes if node.bl_idname == kind), None)
    if end is None:
        end = tree.nodes.new(kind)
        end.location = (600, 0)
    return tree, end.inputs[0]


def compose(scene):
    """Stacks the layers with the scene's render in its compositor, in front of
    whatever that does already. Raises ValueError with a reason to show."""
    folder = folder_of(scene)
    if not all(_files(folder, name) for name in NAMES):
        # Before anything of an earlier setup is taken apart.
        raise ValueError("There are no layers in {}".format(folder))
    tree, end = _tree_and_end(scene)
    node = next((n for n in tree.nodes if n.bl_idname == "CompositorNodeGroup" and n.name == GROUP), None)
    # A node loses its links together with the former group.
    following = [link.to_socket for link in node.outputs[0].links] if node and node.outputs else []
    group = _group(folder, scene.globesmith_layers_sky)
    scene.render.film_transparent = True
    for layer in scene.view_layers:
        layer.use_pass_z = layer.use_pass_environment = True
    if node is None:
        node = _insert(tree, end)
    render = next(n for n in tree.nodes if n.bl_idname == "CompositorNodeRLayers")
    node.node_tree = group
    for socket in following:
        tree.links.new(node.outputs[0], socket)
    if not end.is_linked:
        tree.links.new(node.outputs[0], end)
    tree.links.new(render.outputs["Image"], node.inputs["Image"])
    tree.links.new(render.outputs["Depth"], node.inputs["Depth"])
    if scene.globesmith_layers_sky == "WORLD":
        # "Env" before Blender 5.
        sky = render.outputs.get("Environment") or render.outputs["Env"]
        tree.links.new(sky, node.inputs["Sky"])


def _insert(tree, end):
    """A group node right after the render, before all that uses its picture."""
    render = next((n for n in tree.nodes if n.bl_idname == "CompositorNodeRLayers"), None)
    if render is None:
        render = tree.nodes.new("CompositorNodeRLayers")
        render.location = (end.node.location.x - 700, end.node.location.y)
    if not end.is_linked:
        tree.links.new(render.outputs["Image"], end)
    node = tree.nodes.new("CompositorNodeGroup")
    node.name = GROUP
    node.location = (render.location.x + 350, render.location.y)
    node.node_tree = bpy.data.node_groups[GROUP]
    for link in list(render.outputs["Image"].links):
        tree.links.new(node.outputs[0], link.to_socket)
    return node
