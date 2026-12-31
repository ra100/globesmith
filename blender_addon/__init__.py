bl_info = {
    "name": "GlobeSmith Importer",
    "author": "GlobeSmith",
    "version": (1, 8, 0),
    "blender": (4, 1, 0),
    "location": "View3D > Sidebar > GlobeSmith",
    "description": "Follow the planet in the running GlobeSmith app, or import its exported textures",
    "category": "Import-Export",
}

import bpy
import os

from . import air, cloud_bridge, controls, layers, live, live_view
from bpy.props import BoolProperty, EnumProperty, FloatProperty, StringProperty
from bpy_extras.io_utils import ImportHelper


# ============ Texture loading ============

TEXTURE_FILES = {
    "albedo": "albedo.png",
    "normal": "normal.exr",
    "roughness": "roughness.png",
    "height": "height.exr",
    "ao": "ao.png",
    "emission": "emission.exr",
    "water_mask": "water_mask.png",
}


def load_textures(directory):
    """Load all available planet texture files from a directory as Image datablocks."""
    loaded = {}
    for key, filename in TEXTURE_FILES.items():
        filepath = os.path.join(directory, filename)
        if os.path.exists(filepath):
            img = bpy.data.images.load(filepath, check_existing=True)
            img.colorspace_settings.name = "Non-Color" if key != "albedo" else "sRGB"
            loaded[key] = img
    return loaded


# ============ Material builder ============

def build_planet_material(name, textures, engine):
    """Create a Principled BSDF material wired with planet textures."""
    mat = bpy.data.materials.new(name=name)
    mat.use_nodes = True
    tree = mat.node_tree
    tree.nodes.clear()

    # Output
    output = tree.nodes.new("ShaderNodeOutputMaterial")
    output.location = (600, 0)

    # Principled BSDF
    bsdf = tree.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.location = (200, 0)
    tree.links.new(bsdf.outputs["BSDF"], output.inputs["Surface"])

    x_offset = -400
    y = 400

    # Albedo -> Base Color
    if "albedo" in textures:
        tex = tree.nodes.new("ShaderNodeTexImage")
        tex.image = textures["albedo"]
        tex.location = (x_offset, y)
        tree.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])

        # AO multiply on albedo
        if "ao" in textures:
            ao_tex = tree.nodes.new("ShaderNodeTexImage")
            ao_tex.image = textures["ao"]
            ao_tex.location = (x_offset - 300, y)

            mix = tree.nodes.new("ShaderNodeMix")
            mix.data_type = "RGBA"
            mix.blend_type = "MULTIPLY"
            mix.location = (x_offset + 200, y)
            mix.inputs[0].default_value = 1.0  # Factor = 1 = full multiply

            tree.links.new(tex.outputs["Color"], mix.inputs[6])  # A
            tree.links.new(ao_tex.outputs["Color"], mix.inputs[7])  # B
            tree.links.new(mix.outputs[2], bsdf.inputs["Base Color"])  # Result
        y -= 300

    # Normal map
    if "normal" in textures:
        tex = tree.nodes.new("ShaderNodeTexImage")
        tex.image = textures["normal"]
        tex.location = (x_offset, y)

        normal_map = tree.nodes.new("ShaderNodeNormalMap")
        normal_map.location = (x_offset + 300, y)
        tree.links.new(tex.outputs["Color"], normal_map.inputs["Color"])
        tree.links.new(normal_map.outputs["Normal"], bsdf.inputs["Normal"])
        y -= 300

    # Roughness
    if "roughness" in textures:
        tex = tree.nodes.new("ShaderNodeTexImage")
        tex.image = textures["roughness"]
        tex.location = (x_offset, y)
        tree.links.new(tex.outputs["Color"], bsdf.inputs["Roughness"])
        y -= 300

    # Height -> Displacement
    if "height" in textures:
        tex = tree.nodes.new("ShaderNodeTexImage")
        tex.image = textures["height"]
        tex.location = (x_offset, y)

        if engine == "CYCLES":
            disp = tree.nodes.new("ShaderNodeDisplacement")
            disp.location = (x_offset + 300, y)
            disp.inputs["Scale"].default_value = 0.1
            disp.inputs["Midlevel"].default_value = 0.5
            tree.links.new(tex.outputs["Color"], disp.inputs["Height"])
            tree.links.new(disp.outputs["Displacement"], output.inputs["Displacement"])
            mat.cycles.displacement_method = "BOTH"
        else:
            # EEVEE: use bump node instead
            bump = tree.nodes.new("ShaderNodeBump")
            bump.location = (x_offset + 300, y)
            bump.inputs["Strength"].default_value = 0.3
            tree.links.new(tex.outputs["Color"], bump.inputs["Height"])
            # Chain with normal map if present
            for link in tree.links:
                if link.to_socket == bsdf.inputs["Normal"]:
                    tree.links.new(link.from_socket, bump.inputs["Normal"])
                    break
            tree.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
        y -= 300

    # Emission (city lights)
    if "emission" in textures:
        tex = tree.nodes.new("ShaderNodeTexImage")
        tex.image = textures["emission"]
        tex.location = (x_offset, y)
        tree.links.new(tex.outputs["Color"], bsdf.inputs["Emission Color"])
        bsdf.inputs["Emission Strength"].default_value = 2.0

    return mat


# ============ Operators ============

class GLOBESMITH_OT_import(bpy.types.Operator, ImportHelper):
    """Import planet textures from an output directory"""
    bl_idname = "globesmith.import_textures"
    bl_label = "Import Planet"
    bl_options = {"REGISTER", "UNDO"}

    directory: StringProperty(subtype="DIR_PATH")
    filter_folder: bpy.props.BoolProperty(default=True, options={"HIDDEN"})

    def execute(self, context):
        textures = load_textures(self.directory)
        if not textures:
            self.report({"ERROR"}, f"No planet textures found in {self.directory}")
            return {"CANCELLED"}

        context.scene.globesmith_dir = self.directory
        self.report({"INFO"}, f"Loaded {len(textures)} texture(s) from {self.directory}")
        return {"FINISHED"}

    def invoke(self, context, event):
        context.window_manager.fileselect_add(self)
        return {"RUNNING_MODAL"}


class GLOBESMITH_OT_create_planet(bpy.types.Operator):
    """Create a new UV sphere with planet material applied"""
    bl_idname = "globesmith.create_planet"
    bl_label = "Create Planet"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        directory = context.scene.globesmith_dir
        if not directory or not os.path.isdir(directory):
            self.report({"ERROR"}, "Import planet textures first")
            return {"CANCELLED"}

        textures = load_textures(directory)
        if not textures:
            self.report({"ERROR"}, "No textures found")
            return {"CANCELLED"}

        # Create icosphere
        bpy.ops.mesh.primitive_ico_sphere_add(
            subdivisions=6,
            radius=1.0,
            location=(0, 0, 0),
        )
        obj = context.active_object
        obj.name = "Planet"

        # Add subdivision modifier for smooth surface
        subsurf = obj.modifiers.new(name="Subdivision", type="SUBSURF")
        subsurf.levels = 2
        subsurf.render_levels = 3

        # Set up UVs: use cube projection for equirectangular textures
        bpy.ops.object.mode_set(mode="EDIT")
        bpy.ops.mesh.select_all(action="SELECT")
        bpy.ops.uv.sphere_project()
        bpy.ops.object.mode_set(mode="OBJECT")

        # Build and apply material
        engine = context.scene.render.engine
        mat = build_planet_material("Planet Material", textures, engine)
        obj.data.materials.append(mat)

        # Smooth shading
        bpy.ops.object.shade_smooth()

        self.report({"INFO"}, f"Created planet with {len(textures)} texture layers")
        return {"FINISHED"}


class GLOBESMITH_OT_apply_to_selected(bpy.types.Operator):
    """Apply planet material to the selected mesh object"""
    bl_idname = "globesmith.apply_to_selected"
    bl_label = "Apply to Selected"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        directory = context.scene.globesmith_dir
        if not directory or not os.path.isdir(directory):
            self.report({"ERROR"}, "Import planet textures first")
            return {"CANCELLED"}

        obj = context.active_object
        if not obj or obj.type != "MESH":
            self.report({"ERROR"}, "Select a mesh object first")
            return {"CANCELLED"}

        textures = load_textures(directory)
        if not textures:
            self.report({"ERROR"}, "No textures found")
            return {"CANCELLED"}

        engine = context.scene.render.engine
        mat = build_planet_material(f"{obj.name} Planet", textures, engine)

        # Replace or append material
        if obj.data.materials:
            obj.data.materials[0] = mat
        else:
            obj.data.materials.append(mat)

        self.report({"INFO"}, f"Applied planet material to {obj.name}")
        return {"FINISHED"}


class GLOBESMITH_OT_drive_clouds(bpy.types.Operator):
    """Build billow clouds on the selected shell from GlobeSmith's cloud density and wind maps"""
    bl_idname = "globesmith.drive_clouds"
    bl_label = "Drive Clouds"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        directory = context.scene.globesmith_dir
        obj = context.active_object
        if not directory or not os.path.isdir(directory):
            self.report({"ERROR"}, "Import planet textures first")
            return {"CANCELLED"}
        if not obj or obj.type != "MESH":
            self.report({"ERROR"}, "Select the cloud shell mesh first")
            return {"CANCELLED"}
        try:
            cloud_bridge.apply(directory, obj)
        except FileNotFoundError as error:
            self.report({"ERROR"}, str(error))
            return {"CANCELLED"}
        self.report({"INFO"}, f"Driving {obj.name} with GlobeSmith cloud maps")
        return {"FINISHED"}


class GLOBESMITH_OT_aligned_surface(bpy.types.Operator):
    """Put the exported albedo on the selected planet in the cloud drivers' frame"""
    bl_idname = "globesmith.aligned_surface"
    bl_label = "Aligned Surface"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        directory = context.scene.globesmith_dir
        obj = context.active_object
        if not directory or not os.path.isdir(directory):
            self.report({"ERROR"}, "Import planet textures first")
            return {"CANCELLED"}
        if not obj or obj.type != "MESH":
            self.report({"ERROR"}, "Select the planet mesh first")
            return {"CANCELLED"}
        try:
            cloud_bridge.apply_surface(directory, obj)
        except FileNotFoundError as error:
            self.report({"ERROR"}, str(error))
            return {"CANCELLED"}
        return {"FINISHED"}


class GLOBESMITH_OT_connect(bpy.types.Operator):
    """Follow the planet in the running GlobeSmith app"""
    bl_idname = "globesmith.connect"
    bl_label = "Connect"

    def execute(self, context):
        try:
            live.connect(int(context.scene.globesmith_live_size))
        except ConnectionError as error:
            self.report({"ERROR"}, str(error))
            return {"CANCELLED"}
        return {"FINISHED"}


class GLOBESMITH_OT_disconnect(bpy.types.Operator):
    """Stop following the app. The planet stays as it is"""
    bl_idname = "globesmith.disconnect"
    bl_label = "Disconnect"

    def execute(self, context):
        live.disconnect()
        return {"FINISHED"}


class GLOBESMITH_OT_star_sky(bpy.types.Operator):
    """Use a sky of stars as this scene's world. The former world stays in the file"""
    bl_idname = "globesmith.star_sky"
    bl_label = "Star Sky"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        if context.scene.world is not None:
            context.scene.world.use_fake_user = True
        context.scene.world = air.star_world()
        return {"FINISHED"}


class GLOBESMITH_OT_real_size(bpy.types.Operator):
    """Give the live planet its real size below the middle of the scene, where the ship belongs"""
    bl_idname = "globesmith.real_size"
    bl_label = "Real Size"
    bl_options = {"REGISTER", "UNDO"}

    altitude: FloatProperty(
        name="Altitude (km)",
        description="Height of the middle of the scene over the ground",
        default=400.0,
        min=1.0,
        soft_max=100000.0,
    )

    @classmethod
    def poll(cls, _context):
        return "globesmith_radius_km" in bpy.data.objects.get(live.PLANET, ())

    def execute(self, context):
        live.set_real_size(context.scene, self.altitude)
        return {"FINISHED"}


class GLOBESMITH_OT_draw_layers(bpy.types.Operator):
    """Let the app draw the planet, the stars and the sun as separate pictures for this scene's camera"""
    bl_idname = "globesmith.draw_layers"
    bl_label = "Draw Layers"

    animation: BoolProperty(name="Animation", description="Every frame of the scene", options={"SKIP_SAVE"})

    @classmethod
    def poll(cls, _context):
        return live.is_connected() and not layers.is_running()

    def execute(self, context):
        try:
            live.draw_layers(context.scene, self.animation)
        except ValueError as error:
            self.report({"ERROR"}, str(error))
            return {"CANCELLED"}
        return {"FINISHED"}


class GLOBESMITH_OT_stop_layers(bpy.types.Operator):
    """Stop after the present frame. The frames drawn so far stay"""
    bl_idname = "globesmith.stop_layers"
    bl_label = "Stop"

    def execute(self, _context):
        layers.stop()
        return {"FINISHED"}


class GLOBESMITH_OT_compose_layers(bpy.types.Operator):
    """Stack the layers with this scene's render in the compositor, by depth, and cut the live planet out of the render"""
    bl_idname = "globesmith.compose_layers"
    bl_label = "Combine with Render"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        try:
            layers.compose(context.scene)
        except ValueError as error:
            self.report({"ERROR"}, str(error))
            return {"CANCELLED"}
        context.scene.globesmith_live_view = "CUTOUT"
        return {"FINISHED"}


# ============ Panel ============

class GLOBESMITH_PT_panel(bpy.types.Panel):
    bl_label = "Live Planet"
    bl_idname = "GLOBESMITH_PT_panel"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "GlobeSmith"

    def draw(self, context):
        layout = self.layout
        scene = context.scene

        column = layout.column(align=True)
        column.row(align=True).prop(scene, "globesmith_live_size", expand=True)
        if live.is_connected():
            column.operator("globesmith.disconnect", icon="UNLINKED")
        else:
            column.operator("globesmith.connect", icon="LINKED")
        layout.label(text=live.status())
        if live.PLANET in bpy.data.objects:
            column = layout.column(align=True)
            column.label(text="Camera Sees")
            column.row(align=True).prop(scene, "globesmith_live_view", expand=True)
            problem = live_view.problem()
            row = column.row()
            row.enabled = problem is None
            row.prop(scene, "globesmith_live_draw")
            if problem is not None:
                column.label(text=problem, icon="INFO")
            column = layout.column(align=True)
            column.label(text="App View")
            column.row(align=True).prop(scene, "globesmith_live_camera", expand=True)
            layout.operator("globesmith.real_size", icon="DRIVER_DISTANCE")
        layout.operator("globesmith.star_sky", icon="WORLD")


class GLOBESMITH_PT_layers(bpy.types.Panel):
    bl_label = "Final Render"
    bl_idname = "GLOBESMITH_PT_layers"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "GlobeSmith"
    bl_order = 2

    def draw(self, context):
        layout = self.layout
        layout.prop(context.scene, "globesmith_layers_dir")
        if layers.is_running():
            layout.label(text=layers.status())
            layout.operator("globesmith.stop_layers", icon="CANCEL")
        else:
            row = layout.row(align=True)
            row.operator("globesmith.draw_layers", text="Draw Frame", icon="RENDER_STILL")
            row.operator("globesmith.draw_layers", text="Animation", icon="RENDER_ANIMATION").animation = True
        column = layout.column(align=True)
        column.label(text="Sky")
        column.row(align=True).prop(context.scene, "globesmith_layers_sky", expand=True)
        column.operator("globesmith.compose_layers", icon="NODE_COMPOSITING")


class GLOBESMITH_PT_export(bpy.types.Panel):
    bl_label = "Exported Planet"
    bl_idname = "GLOBESMITH_PT_export"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "GlobeSmith"
    bl_order = 3

    def draw(self, context):
        layout = self.layout
        scene = context.scene

        # Import section
        layout.label(text="Import", icon="IMPORT")
        layout.operator("globesmith.import_textures", icon="FILE_FOLDER")
        if scene.globesmith_dir:
            box = layout.box()
            box.label(text=os.path.basename(scene.globesmith_dir.rstrip("/\\")), icon="CHECKMARK")
            # Show which textures are available
            textures = load_textures(scene.globesmith_dir)
            for key in sorted(textures.keys()):
                box.label(text=f"  {key}", icon="IMAGE_DATA")

        layout.separator()

        # Create / Apply section
        layout.label(text="Setup", icon="WORLD")
        row = layout.row(align=True)
        row.operator("globesmith.create_planet", icon="MESH_UVSPHERE")
        row = layout.row(align=True)
        row.operator("globesmith.apply_to_selected", icon="MATERIAL")
        row.enabled = context.active_object is not None and context.active_object.type == "MESH"

        layout.separator()

        # Cloud bridge: solver placement, procedural detail
        layout.label(text="Clouds", icon="OUTLINER_DATA_VOLUME")
        col = layout.column(align=True)
        col.operator("globesmith.drive_clouds", icon="MOD_FLUIDSIM")
        col.operator("globesmith.aligned_surface", icon="WORLD_DATA")
        col.enabled = context.active_object is not None and context.active_object.type == "MESH"


# ============ Registration ============

classes = (
    GLOBESMITH_OT_import,
    GLOBESMITH_OT_create_planet,
    GLOBESMITH_OT_apply_to_selected,
    GLOBESMITH_OT_drive_clouds,
    GLOBESMITH_OT_aligned_surface,
    GLOBESMITH_OT_connect,
    GLOBESMITH_OT_disconnect,
    GLOBESMITH_OT_star_sky,
    GLOBESMITH_OT_real_size,
    GLOBESMITH_OT_draw_layers,
    GLOBESMITH_OT_stop_layers,
    GLOBESMITH_OT_compose_layers,
    GLOBESMITH_PT_panel,
    GLOBESMITH_PT_layers,
    GLOBESMITH_PT_export,
)


def register():
    for cls in classes:
        bpy.utils.register_class(cls)
    bpy.types.Scene.globesmith_dir = StringProperty(
        name="Planet Directory",
        description="Path to the imported planet texture directory",
        default="",
        subtype="DIR_PATH",
    )
    bpy.types.Scene.globesmith_live_size = EnumProperty(
        name="Map Size",
        description="Height of the maps that follow the app",
        items=live.SIZES,
        update=lambda scene, _context: live.set_size(int(scene.globesmith_live_size)),
    )
    bpy.types.Scene.globesmith_live_view = EnumProperty(
        name="Camera Sees",
        description="What the camera sees of the live planet",
        items=live.VIEWS,
        update=lambda scene, _context: live.set_view(scene.globesmith_live_view),
    )
    bpy.types.Scene.globesmith_live_draw = BoolProperty(
        name="App's Look in Viewport",
        description="Rendered and material preview viewports draw the planet with the app's own shader "
        "instead of its maps. The maps still light the scene, and renders use them",
        default=True,
    )
    bpy.types.Scene.globesmith_live_camera = EnumProperty(
        name="App View",
        description="Whose view the GlobeSmith app shows",
        items=live.APP_VIEWS,
    )
    bpy.types.Scene.globesmith_layers_dir = StringProperty(
        name="Folder",
        description="Where the app writes the planet, the stars and the sun for the compositor",
        default="//planet_layers/",
        subtype="DIR_PATH",
    )
    bpy.types.Scene.globesmith_layers_sky = EnumProperty(
        name="Sky",
        description="What stands behind everything",
        items=layers.SKIES,
    )
    controls.register()
    live.register()


def unregister():
    live.unregister()
    controls.unregister()
    del bpy.types.Scene.globesmith_live_size
    del bpy.types.Scene.globesmith_live_view
    del bpy.types.Scene.globesmith_live_draw
    del bpy.types.Scene.globesmith_live_camera
    del bpy.types.Scene.globesmith_layers_dir
    del bpy.types.Scene.globesmith_layers_sky
    for cls in reversed(classes):
        bpy.utils.unregister_class(cls)
    del bpy.types.Scene.globesmith_dir


if __name__ == "__main__":
    register()
