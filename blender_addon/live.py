"""Live link to the running GlobeSmith app.

The app listens on this computer and makes new maps whenever its planet changes.
This module connects to it, puts the planet and its clouds in the scene, and
swaps in every new set of maps. `src/bridge.rs` is the other end.

Blender's Python does not support background threads, so a timer looks for
messages. The maps are packed into the .blend file: the planet stays as it was
last seen when the app is closed.
"""

import contextlib
import json
import math
import os
import select
import socket
import sys
import time

import bpy
from bpy.app.handlers import persistent
from mathutils import Vector

from . import air, cloud_bridge, controls, layers, live_view

PROTOCOL = 7
SIZES = (
    ("1024", "1K", "Quick maps, 2048 x 1024"),
    ("2048", "2K", "4096 x 2048"),
    ("4096", "4K", "8192 x 4096. Takes much longer after every change"),
)
VIEWS = (
    ("SHOWN", "Planet", "The camera sees the planet"),
    ("LIGHT", "Light", "The camera does not see the planet, only its light, reflections and shadow on other objects"),
    ("CUTOUT", "Cut Out", "As Light, and the planet leaves a transparent hole where it hides other objects"),
)
APP_VIEWS = (
    ("OWN", "Own", "The app keeps its own view"),
    ("CAMERA", "Camera", "The app looks through the scene's camera"),
    ("VIEWPORT", "Viewport", "The app looks as the largest 3D viewport does"),
)
IMAGE_PREFIX = "GlobeSmith Live "
# Added to the name of a map that was replaced.
SPENT = " (old)"
COLLECTION = "GlobeSmith Live"
PLANET = "GlobeSmith Planet"
CLOUDS = "GlobeSmith Clouds"
CUTOUT = "GlobeSmith Cutout"
# Added to the name of an object's copy that only lights the viewports.
LIGHT_ONLY = " Light"
PREPARING = "Preparing the planet's shader"
MATERIAL = "GlobeSmith Live Surface"
BUMP_NODE = "GlobeSmith Relief"
SEA_NODE = "GlobeSmith Sea Level"
# Clouds stand this far out, in planet radii: high enough to clear the ground of
# a sphere mesh.
CLOUD_SHELL = 1.004
SURFACE_MAPS = (
    ("albedo.png", "sRGB"),
    ("roughness.png", "Non-Color"),
    ("height.exr", "Non-Color"),
    ("emission.exr", "Non-Color"),
)
KM_PER_HEIGHT_UNIT = 5.0
POLL_SECONDS = 0.1
# While the app follows a camera.
FOLLOWED_SECONDS = 1.0 / 30.0
GREETING_SECONDS = 5.0


def address_path():
    """Where the app leaves its port and key; `user_folder` in src/bridge.rs."""
    if sys.platform == "win32":
        base = os.environ.get("LOCALAPPDATA", "")
    else:
        base = os.path.join(os.path.expanduser("~"), ".cache")
    return os.path.join(base, "globesmith", "blender-link.json")


class Link:
    """One connection to the app."""

    def __init__(self, size):
        try:
            with open(address_path(), encoding="utf-8") as file:
                address = json.load(file)
            self.socket = socket.create_connection(("127.0.0.1", address["port"]), timeout=1.0)
        except (OSError, ValueError, KeyError) as error:
            raise ConnectionError("Start the GlobeSmith app first") from error
        self.socket.setblocking(False)
        self.received = b""
        self.outgoing = b""
        self.since = time.monotonic()
        self.welcome = False
        self.busy = False
        self.size = size
        self.maps = None
        self.light = None
        # Counts the changes of settings sent.
        self.edits = 0
        # The camera that the app has.
        self.camera = "own"
        # Whether the app sends what the viewports draw the planet from.
        self.live = False
        # Whether a viewport shows a picture that is to be drawn anew.
        self.is_draft = False
        self.status_before = ""
        self.view = live_view.View()
        # Counts the views asked for.
        self.views = 0
        # Messages that came while a redraw waited for an answer.
        self.early = []
        self.send({"key": address["key"], "size": size})

    def send(self, message):
        self.outgoing += json.dumps(message).encode() + b"\n"
        self.flush()

    def flush(self):
        try:
            while self.outgoing:
                sent = self.socket.send(self.outgoing)
                self.outgoing = self.outgoing[sent:]
        except BlockingIOError:
            pass

    def messages(self):
        """Every message that has arrived. Raises ConnectionError at the end."""
        early, self.early = self.early, []
        return early + self._arrived()

    def ask_view(self, camera, side, side_at_rest):
        """The app's uniforms for a square view, or None if it does not answer.
        The fine terrain for it follows later, in a message of its own."""
        self.views += 1
        try:
            view = {"number": self.views, "camera": camera, "size": side, "size_at_rest": side_at_rest}
            self.send({"view": view})
            until = time.monotonic() + live_view.ANSWER_SECONDS
            while (left := until - time.monotonic()) > 0.0:
                select.select([self.socket], [], [], left)
                answer = None
                for message in self._arrived():
                    if "view" not in message:
                        self.early.append(message)
                    elif message["view"]["number"] == self.views:
                        answer = message["view"]
                if answer is not None:
                    return answer if answer["planet"] else None
        except (OSError, ValueError):
            # The timer notices it too, and disconnects.
            pass
        return None

    def _arrived(self):
        self.flush()
        try:
            while True:
                data = self.socket.recv(65536)
                if not data:
                    raise ConnectionError("GlobeSmith was closed")
                self.received += data
        except BlockingIOError:
            pass
        *lines, self.received = self.received.split(b"\n")
        return [json.loads(line) for line in lines]

    def close(self):
        self.socket.close()


_link = None
# The handler that draws the planet in viewports.
_drawing = None
_status = "Not connected"


def status():
    return _status


def is_connected():
    return _link is not None


def _set_status(text):
    global _status
    if text == _status:
        return
    _status = text
    _redraw()


def _redraw():
    for manager in bpy.data.window_managers:
        for window in manager.windows:
            for area in window.screen.areas:
                if area.type == "VIEW_3D":
                    area.tag_redraw()


def connect(size):
    """Connects to the app. Raises ConnectionError with a reason to show."""
    global _link
    disconnect()
    _link = Link(size)
    _set_status("Connecting")
    if not bpy.app.timers.is_registered(poll):
        bpy.app.timers.register(poll, first_interval=POLL_SECONDS, persistent=True)


def disconnect(reason="Not connected"):
    global _link
    if _link is not None:
        _link.close()
        _link = None
        show_live_view(False)
        controls.withdraw()
        layers.stop()
    _set_status(reason)


def set_size(size):
    if _link is not None and _link.size != size:
        _link.size = size
        _link.send({"size": size})


def _rendering():
    return bpy.app.is_job_running("RENDER") or bpy.app.is_job_running("OBJECT_BAKE")


def _viewport():
    """The view of the largest 3D viewport."""
    areas = [
        area
        for manager in bpy.data.window_managers
        for window in manager.windows
        for area in window.screen.areas
        if area.type == "VIEW_3D"
    ]
    if not areas:
        return None
    area = max(areas, key=lambda area: area.width * area.height)
    return area.spaces.active.region_3d


def _scene():
    """The scene of the first window; a timer has no context to rely on."""
    for manager in bpy.data.window_managers:
        for window in manager.windows:
            return window.scene
    return bpy.context.scene


def _followed_camera(scene):
    """Turn and place of the camera that the app is to look through, its projection,
    and whether its rays are parallel. None if there is no such camera."""
    view = scene.globesmith_live_camera
    if view == "VIEWPORT":
        region = _viewport()
        if region is None:
            return None
        if region.view_perspective != "CAMERA":
            return region.view_matrix.inverted(), region.window_matrix, not region.is_perspective
    camera = scene.camera
    if view == "OWN" or camera is None or camera.type != "CAMERA":
        return None
    return _scene_camera(scene)


def _scene_camera(scene):
    camera, render = scene.camera, scene.render
    projection = camera.calc_matrix_camera(
        bpy.context.evaluated_depsgraph_get(),
        x=render.resolution_x,
        y=render.resolution_y,
        scale_x=render.pixel_aspect_x,
        scale_y=render.pixel_aspect_y,
    )
    return camera.matrix_world.copy(), projection, camera.data.type == "ORTHO"


def _camera_message():
    """The followed camera as the app wants it, in the frame of the planet's maps."""
    planet = bpy.data.objects.get(PLANET)
    found = _followed_camera(_scene()) if planet is not None else None
    if found is None:
        return "own"
    try:
        return {"linked": _seen_from(planet, *found)}
    except ValueError:
        # A planet scaled to nothing.
        return "own"


def _seen_from(planet, turn, projection, parallel):
    """A camera in the frame of the planet's maps."""
    to_planet = planet.matrix_world.inverted()
    # In planet radii per unit of the scene.
    scale = to_planet.to_scale().x if parallel else 1.0
    turn = to_planet @ turn
    axes = [turn.col[axis].to_3d() for axis in range(3)]
    vectors = dict(zip(("right", "up", "back"), (axis.normalized() for axis in axes)))
    vectors["place"] = turn.translation
    lamp = bpy.data.objects.get(air.SUN)
    if lamp is not None:
        vectors["sun"] = (to_planet @ lamp.matrix_world).col[2].to_3d().normalized()
    # Blender's z is up, the maps' y.
    message = {name: [vector.x, vector.z, -vector.y] for name, vector in vectors.items()}
    message["half"] = [scale / projection[0][0], scale / projection[1][1]]
    message["parallel"] = parallel
    return message


def _picture_message(scene, size):
    """The scene's camera for the layers of the present frame."""
    turn, projection, parallel = _scene_camera(scene)
    # Where the lens shift puts the picture's middle, seen from the camera's axis.
    column, sign = (3, -1.0) if parallel else (2, 1.0)
    return {
        "camera": _seen_from(bpy.data.objects[PLANET], turn, projection, parallel),
        "shift": [
            sign * projection[0][column] * size[0] / 2,
            -sign * projection[1][column] * size[1] / 2,
        ],
        "radius": bpy.data.objects[PLANET].matrix_world.to_scale().x,
        # The stars stay where they are in the scene.
        "sky": [list(turn.col[axis].to_3d().normalized()) for axis in range(3)],
    }


def draw_layers(scene, animation):
    """Lets the app draw the planet, the stars and the sun for the scene's camera.
    Raises ValueError with a reason to show."""
    if _link is None or PLANET not in bpy.data.objects:
        raise ValueError("Connect to the GlobeSmith app first")
    layers.start(scene, animation)


def poll():
    """Handles what the app sent. Runs on Blender's timer until disconnected."""
    if _link is None:
        return None
    try:
        rendering = _rendering()
        busy = rendering or layers.is_running()
        if busy != _link.busy:
            _link.busy = busy
            _link.send({"busy": busy})
        while controls.waiting():
            message = controls.take_message(_link.edits + 1)
            _link.edits += "edit" in message
            _link.send(message)
        # The scene moves on its own while an animation is rendered.
        camera = _link.camera if busy else _camera_message()
        if camera != _link.camera and _link.welcome:
            _link.camera = camera
            _link.send({"camera": camera})
        _follow_live_view()
        if not rendering:
            picture = layers.take_message(_picture_message)
            if picture is not None:
                _link.send(picture)
                _redraw()
        for message in _link.messages():
            _handle(message)
        if not _link.welcome and time.monotonic() - _link.since > GREETING_SECONDS:
            raise ConnectionError("GlobeSmith does not answer. Is another Blender connected to it?")
        # A render reads the images, so they have to wait for its end.
        if _link.maps is not None and not busy:
            maps, _link.maps = _link.maps, None
            show(maps)
            _set_status("Up to date (took {:.1f} s)".format(maps["seconds"]))
        # Sun and air go around the planet, so they wait for the first maps.
        if _link.light is not None and not busy and PLANET in bpy.data.objects:
            light, _link.light = _link.light, None
            show_light(light)
    except (OSError, ValueError) as error:
        disconnect(str(error))
        return None
    except RuntimeError as error:
        # Blender could not read a map; the next change brings new ones.
        _set_status("Could not load the maps: {}".format(error))
    is_calm = _link.camera == "own" and not layers.is_running()
    return POLL_SECONDS if is_calm else FOLLOWED_SECONDS


def _handle(message):
    if "welcome" in message:
        if message["welcome"]["protocol"] != PROTOCOL:
            raise ConnectionError("This add-on and the GlobeSmith app are of different versions")
        _link.welcome = True
        _set_status("Waiting for the planet")
    elif "working" in message:
        _set_status("Updating: {}".format(message["working"]["step"]))
    elif "maps" in message:
        _link.maps = message["maps"]
    elif "controls" in message:
        controls.offer(message["controls"])
    elif "settings" in message:
        # Older ones are from before the last change made here.
        if message["settings"]["edit"] >= _link.edits and not controls.waiting():
            controls.receive(message["settings"])
            _redraw()
    elif "drawn" in message:
        result = layers.receive(message["drawn"])
        if result is not None:
            _set_status(result)
    elif "live" in message:
        # Its files may be gone if a newer one is on its way.
        with contextlib.suppress(FileNotFoundError):
            _link.view.receive(message["live"])
    elif "detail" in message:
        _link.view.detail.offer(message["detail"])
    elif "up_to_date" in message:
        _set_status("Up to date")
    elif "light" in message:
        _link.light = message["light"]
    elif "failed" in message:
        _set_status("No new maps: {}".format(message["failed"]["reason"]))


# ============ Live view ============

def _wants_live_view(scene):
    planet = bpy.data.objects.get(PLANET)
    return (
        scene.globesmith_live_draw
        and live_view.problem() is None
        # Else the user wants no planet in the picture.
        and (planet is None or planet.get("globesmith_view", VIEWS[0][0]) == VIEWS[0][0])
    )


def _follow_live_view():
    """Brings the drawing in the viewports in step with the settings and the app."""
    wanted = _wants_live_view(_scene())
    if wanted != _link.live and _link.welcome:
        _link.live = wanted
        _link.send({"live": wanted})
        if not wanted:
            _link.view = live_view.View()
            _redraw()
    if not _link.view.compiles():
        _end_preparing()
    if not wanted:
        show_live_view(False)
        return
    if _link.view.compiles() and _status != PREPARING:
        _link.status_before = _status
        _set_status(PREPARING)
    try:
        has_changed = _link.view.prepare()
    except Exception as error:  # Blender's gpu module raises nothing narrower.
        print("GlobeSmith:", error)
        _set_status("This GPU cannot draw the live planet")
        _scene().globesmith_live_draw = False
        return
    if has_changed:
        _end_preparing()
    if has_changed or _link.is_draft:
        _link.is_draft = False
        _redraw()
    _link.view.forget(_viewport_regions())
    show_live_view(_link.view.planet is not None)


def _end_preparing():
    """The maps may have come first, and then nothing else changes the status."""
    if _status == PREPARING:
        _set_status(_link.status_before)


def _viewport_regions():
    return [
        region.as_pointer()
        for manager in bpy.data.window_managers
        for window in manager.windows
        for area in window.screen.areas
        if area.type == "VIEW_3D"
        for region in area.regions
        if region.type == "WINDOW"
    ]


def show_live_view(is_shown):
    """While the viewports draw the planet, its clouds and air there only light the
    scene: copies that no camera sees take their place. Renders keep the originals."""
    for name, mark in ((CLOUDS, "globesmith_clouds"), (air.AIR, "globesmith_air")):
        original, copy = bpy.data.objects.get(name), bpy.data.objects.get(name + LIGHT_ONLY)
        # Not every planet has clouds and air.
        exists = original is not None and original.get(mark, True)
        if copy is not None and not (is_shown and exists):
            bpy.data.objects.remove(copy)
            if exists:
                original.hide_viewport = False
        elif copy is not None:
            if copy.scale != original.scale:
                copy.scale = original.scale
        elif is_shown and exists and not original.hide_viewport:
            copy = original.copy()
            copy.name = name + LIGHT_ONLY
            _collection().objects.link(copy)
            copy.hide_render = copy.hide_select = True
            copy.visible_camera = False
            original.hide_viewport = True


def _shell_radius():
    """Of the outermost of the planet's spheres, in planet radii. Engines leave
    their depth in the viewport even where the camera does not see them."""
    radius = CLOUD_SHELL
    shell = bpy.data.objects.get(air.AIR)
    if shell is not None and shell.get("globesmith_air", True):
        radius = max(radius, shell.scale.x)
    return radius * 1.0002


def _draw_live_view():
    """Draws the planet in a viewport. Runs whenever Blender redraws one."""
    context = bpy.context
    region, space, view = context.region, context.space_data, context.region_data
    planet = bpy.data.objects.get(PLANET)
    if (
        _link is None
        or not _link.live
        or planet is None
        or None in (region, space, view)
        or space.shading.type not in {"MATERIAL", "RENDERED"}
        or not planet.visible_in_viewport_get(space)
    ):
        return
    size = (region.width, region.height)
    lens = live_view.Lens(view.window_matrix, view.view_matrix, not view.is_perspective, size)
    camera = _seen_from(planet, view.view_matrix.inverted(), view.window_matrix, lens.is_parallel)
    scale = 1.0 / planet.matrix_world.to_scale().x if lens.is_parallel else 1.0
    camera["half"] = [lens.reach * scale] * 2
    is_draft = _link.view.draw(
        region.as_pointer(), lens, planet.matrix_world, _shell_radius(), size, camera, _link.ask_view
    )
    _link.is_draft |= is_draft


# ============ Scene ============

def _swap(path, name, colorspace):
    """Puts the file at `path` in place of the image `name`, in every material
    that uses it, and packs it, since the app deletes the file later.

    The image is a new one each time: a Cycles viewport goes on showing the old
    pixels of an image that is loaded again. It knows images by their address in
    memory, so the old one stays, unused, until the next swap: a new image at the
    address of one just removed would be taken for it. Blender does not save it."""
    spent = [image for image in bpy.data.images if image.name.startswith(name + SPENT)]
    image = bpy.data.images.load(path)
    image.colorspace_settings.name = colorspace
    image.pack()
    old = bpy.data.images.get(name)
    if old is not None:
        old.user_remap(image)
        old.use_fake_user = False
        old.buffers_free()
        old.name = name + SPENT
    image.name = name
    for unused in spent:
        bpy.data.images.remove(unused)
    return image


def _sphere(name, radius, segments=256, rings=128):
    """A smooth sphere mesh, about 20 times faster than bmesh makes one."""
    points = [(0.0, 0.0, radius)]
    for ring in range(1, rings):
        z = radius * math.cos(math.pi * ring / rings)
        flat = radius * math.sin(math.pi * ring / rings)
        points += [
            (flat * math.cos(turn), flat * math.sin(turn), z)
            for turn in (math.tau * segment / segments for segment in range(segments))
        ]
    points.append((0.0, 0.0, -radius))
    last = len(points) - 1
    faces = []
    for segment in range(segments):
        after = (segment + 1) % segments
        faces.append((0, 1 + segment, 1 + after))
        for row in range(1, last - segments, segments):
            faces.append((row + segment, row + segments + segment, row + segments + after, row + after))
        faces.append((last - segments + segment, last, last - segments + after))
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(points, [], faces)
    mesh.polygons.foreach_set("use_smooth", [True] * len(faces))
    mesh.update()
    return mesh


def _object(name, radius, material, collection):
    """The object `name`, made at first and only given back later, so that it
    stays where the user moved it and keeps a material they chose."""
    obj = bpy.data.objects.get(name)
    if obj is None:
        mesh = _sphere(name, radius)
        mesh.materials.append(material)
        obj = bpy.data.objects.new(name, mesh)
        collection.objects.link(obj)
    return obj


def _surface_material(images):
    material = bpy.data.materials.new(MATERIAL)
    material.use_nodes = True
    # Kept in the file even while no object uses it.
    material.use_fake_user = True
    tree = material.node_tree
    tree.nodes.clear()
    coords = tree.nodes.new("ShaderNodeTexCoord")
    coords.location = (-1300, 0)
    uv = tree.nodes.new("ShaderNodeGroup")
    uv.node_tree = cloud_bridge.equirect_group()
    uv.location = (-1100, 0)
    tree.links.new(coords.outputs["Object"], uv.inputs["Vector"])
    textures = {}
    for row, (filename, _) in enumerate(SURFACE_MAPS):
        texture = tree.nodes.new("ShaderNodeTexImage")
        texture.image = images[filename]
        texture.interpolation = "Cubic"
        texture.location = (-850, 450 - row * 300)
        tree.links.new(uv.outputs["UV"], texture.inputs["Vector"])
        textures[filename] = texture.outputs["Color"]
    # The height map holds the sea floor; light falls on the water above it.
    sea = tree.nodes.new("ShaderNodeMath")
    sea.name = SEA_NODE
    sea.operation = "MAXIMUM"
    sea.location = (-500, -150)
    tree.links.new(textures["height.exr"], sea.inputs[0])
    bump = tree.nodes.new("ShaderNodeBump")
    bump.name = BUMP_NODE
    bump.location = (-300, -150)
    tree.links.new(sea.outputs[0], bump.inputs["Height"])
    bsdf = tree.nodes.new("ShaderNodeBsdfPrincipled")
    tree.links.new(textures["albedo.png"], bsdf.inputs["Base Color"])
    tree.links.new(textures["roughness.png"], bsdf.inputs["Roughness"])
    tree.links.new(textures["emission.exr"], bsdf.inputs["Emission Color"])
    bsdf.inputs["Emission Strength"].default_value = 1.0
    tree.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
    output = tree.nodes.new("ShaderNodeOutputMaterial")
    output.location = (300, 0)
    tree.links.new(bsdf.outputs[0], output.inputs["Surface"])
    return material


def _show_clouds(folder, planet, collection, has_clouds):
    """Puts the cloud maps on the shell, or hides it on a planet without clouds."""
    shell = bpy.data.objects.get(CLOUDS)
    if has_clouds:
        images = {
            filename: _swap(os.path.join(folder, filename), IMAGE_PREFIX + filename, "Non-Color")
            for filename in (cloud_bridge.DENSITY_FILE, cloud_bridge.DRIVER_FILES["wind"])
        }
        material = cloud_bridge.live_material(
            images[cloud_bridge.DENSITY_FILE], {"wind": images[cloud_bridge.DRIVER_FILES["wind"]]}
        )
        air.light_clouds()
        if shell is None:
            shell = _object(CLOUDS, CLOUD_SHELL, material, collection)
            # Moving or turning the planet takes its clouds along.
            shell.parent = planet
    # Only on a change, so that a shell the user has hidden stays hidden.
    if shell is not None and shell.get("globesmith_clouds", True) != has_clouds:
        shell.hide_viewport = shell.hide_render = not has_clouds
    if shell is not None:
        shell["globesmith_clouds"] = has_clouds


def _collection():
    collection = bpy.data.collections.get(COLLECTION)
    if collection is None:
        collection = bpy.data.collections.new(COLLECTION)
        bpy.context.scene.collection.children.link(collection)
    return collection


def show_light(light):
    """Puts the app's sun and air around the live planet."""

    def swap(path):
        name = IMAGE_PREFIX + "air.exr"
        image = bpy.data.images.get(name)
        # Turning the sun changes nothing here.
        if image is not None and image.filepath == path:
            return image
        return _swap(path, name, "Non-Color")

    planet = bpy.data.objects[PLANET]
    air.show(light, planet, _collection(), swap, _sphere)
    set_view(planet.get("globesmith_view", VIEWS[0][0]))


def set_view(view):
    """Shows the planet to the camera, or only its light, reflections and shadow."""
    planet = bpy.data.objects.get(PLANET)
    if planet is None:
        return
    planet["globesmith_view"] = view
    for name in (PLANET, CLOUDS, air.AIR):
        obj = bpy.data.objects.get(name)
        if obj is not None:
            obj.visible_camera = view == "SHOWN"
    cutout = bpy.data.objects.get(CUTOUT)
    if cutout is None and view == "CUTOUT":
        # Only the camera sees this copy, as a hole in the picture.
        cutout = bpy.data.objects.new(CUTOUT, planet.data)
        _collection().objects.link(cutout)
        cutout.parent = planet
        cutout.is_holdout = True
        for ray in ("diffuse", "glossy", "transmission", "volume_scatter", "shadow"):
            setattr(cutout, "visible_" + ray, False)
    if cutout is not None:
        cutout.hide_viewport = cutout.hide_render = view != "CUTOUT"


def show(maps):
    """Puts a set of maps on the live planet, which is made at first."""
    folder = maps["folder"]
    images = {
        filename: _swap(os.path.join(folder, filename), IMAGE_PREFIX + filename, colorspace)
        for filename, colorspace in SURFACE_MAPS
    }
    collection = _collection()
    material = bpy.data.materials.get(MATERIAL) or _surface_material(images)
    nodes = material.node_tree.nodes
    # The user may have taken these out of the material.
    if SEA_NODE in nodes:
        nodes[SEA_NODE].inputs[1].default_value = maps["sea_level"]
    planet = _object(PLANET, 1.0, material, collection)

    if BUMP_NODE in nodes and not (material.node_tree.animation_data and material.node_tree.animation_data.drivers):
        _scale_relief(nodes[BUMP_NODE].inputs["Distance"], planet)
    planet["globesmith_relief"] = KM_PER_HEIGHT_UNIT / maps["radius_km"]
    planet["globesmith_radius_km"] = maps["radius_km"]

    _show_clouds(folder, planet, collection, maps["clouds"])
    set_view(planet.get("globesmith_view", VIEWS[0][0]))
    # The settings travel in the file, so that this planet can be opened again.
    planet["globesmith_planet"] = json.dumps(maps["planet"])


def _scale_relief(distance, planet):
    """Keeps the height of the relief, a length in the scene, in step with the size
    of the planet object."""
    driver = distance.driver_add("default_value").driver
    driver.type = "SCRIPTED"
    for name, kind, target in (
        ("relief", "SINGLE_PROP", {"id": planet, "data_path": '["globesmith_relief"]'}),
        ("size", "TRANSFORMS", {"id": planet, "transform_type": "SCALE_X", "transform_space": "WORLD_SPACE"}),
    ):
        variable = driver.variables.new()
        variable.name = name
        variable.type = kind
        for attribute, value in target.items():
            setattr(variable.targets[0], attribute, value)
    driver.expression = "relief*size"


def set_real_size(scene, altitude_km):
    """Gives the planet its real size, with the scene's origin `altitude_km` over
    its ground. Blender's numbers are finest at the origin, so a ship belongs there.
    Planet and sun turn together until the sun stands high over the origin."""
    planet = bpy.data.objects[PLANET]
    lamp = bpy.data.objects.get(air.SUN)
    if lamp is not None:
        sun = lamp.matrix_world.col[2].to_3d().normalized()
        across = Vector((sun.x, sun.y, 0.0))
        across = across.normalized() if across.length > 1.0e-3 else Vector((1.0, 0.0, 0.0))
        turn = sun.rotation_difference(across + Vector((0.0, 0.0, 1.0)))
        for obj in (planet, lamp):
            obj.rotation_mode = "XYZ"
            obj.rotation_euler = (turn @ obj.matrix_world.to_quaternion()).to_euler("XYZ")
    units = 1000.0 / scene.unit_settings.scale_length
    radius = planet["globesmith_radius_km"] * units
    planet.scale = (radius, radius, radius)
    planet.location = (0.0, 0.0, -radius - altitude_km * units)
    if scene.camera is not None and scene.camera.type == "CAMERA":
        scene.camera.data.clip_end = max(scene.camera.data.clip_end, 1000.0 * radius)


@persistent
def _file_opened(*_):
    # The new file may hold another planet, which must not change by itself.
    disconnect()


def register():
    global _drawing
    bpy.app.handlers.load_post.append(_file_opened)
    if live_view.problem() is None or bpy.app.version >= live_view.FIRST_VERSION:
        _drawing = bpy.types.SpaceView3D.draw_handler_add(_draw_live_view, (), "WINDOW", "POST_VIEW")


def unregister():
    global _drawing
    disconnect()
    if _drawing is not None:
        bpy.types.SpaceView3D.draw_handler_remove(_drawing, "WINDOW")
        _drawing = None
    if bpy.app.timers.is_registered(poll):
        bpy.app.timers.unregister(poll)
    if _file_opened in bpy.app.handlers.load_post:
        bpy.app.handlers.load_post.remove(_file_opened)
