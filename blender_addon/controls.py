"""The planet's settings in Blender's sidebar.

The app sends a list of its controls when Blender connects, and where they stand
whenever that changes. The properties here are made from that list, so a setting
added to the app shows up by itself. `src/settings.rs` is the list.

A changed property is noted and goes to the app with the next message, so a fast
drag does not send more than the app can use. Changes carry a number that comes
back with the app's settings: older ones, still on their way while a slider moves
on, must not pull it back.
"""

import random

import bpy
from bpy.props import BoolProperty, FloatProperty, IntProperty, PointerProperty, StringProperty

AUTO = "_auto"
OPEN = "open_"
# Above this ratio a slider's lower end would be out of reach.
LARGEST_SLIDER_RATIO = 1000.0
HIGHEST_INT = 2**31 - 1
# Seeds that the app's own button picks from.
SEEDS = 1_000_000_000

_offered = None
_group = None
_state = None
# Changes that the app has not got yet, and presets asked for.
_changes = {}
_requests = []
_receiving = False


def _values():
    return getattr(bpy.context.window_manager, "globesmith_settings", None)


def _note(field):
    """An update callback that notes the new value of `field`."""

    def update(values, _context):
        if _receiving:
            return
        automatic = getattr(values, field + AUTO, False)
        _changes[field] = None if automatic else getattr(values, field)

    return update


def _property(control):
    kind = control["kind"]
    name = control["label"]
    if control["unit"] and kind != "angle":
        name = "{} ({})".format(name, control["unit"])
    common = {
        "name": name,
        "description": control["tip"],
        "options": {"SKIP_SAVE"},
        "update": _note(control["field"]),
    }
    if kind == "toggle":
        return BoolProperty(**common)
    if kind == "whole":
        return IntProperty(min=int(control["min"]), max=int(control["max"]), **common)
    if kind == "angle":
        turn = 3.14159265 / 180.0
        return FloatProperty(
            min=control["min"] * turn, max=control["max"] * turn, subtype="ANGLE", precision=1, **common
        )
    return FloatProperty(min=control["min"], max=control["max"], precision=control["digits"], **common)


def offer(offered):
    """Makes the properties for the controls that the app offers."""
    global _offered, _group
    if offered == _offered:
        return
    withdraw()
    properties = {
        field: IntProperty(name=name, min=0, max=HIGHEST_INT, options={"SKIP_SAVE"}, update=_note(field))
        for field, name in (("seed", "Seed"), ("cloud_seed", "Cloud seed"))
    }
    for index, section in enumerate(offered["sections"]):
        properties[OPEN + str(index)] = BoolProperty(name=section["title"], default=index == 0)
        for control in section["controls"]:
            properties[control["field"]] = _property(control)
            if control["kind"] == "automatic":
                properties[control["field"] + AUTO] = BoolProperty(
                    name="Auto",
                    description="Leave {} to the physics".format(control["label"]),
                    options={"SKIP_SAVE"},
                    update=_note(control["field"]),
                )
    _group = type("GLOBESMITH_PG_settings", (bpy.types.PropertyGroup,), {"__annotations__": properties})
    bpy.utils.register_class(_group)
    bpy.types.WindowManager.globesmith_settings = PointerProperty(type=_group)
    _offered = offered


def withdraw():
    global _offered, _group, _state
    _changes.clear()
    _requests.clear()
    if _group is not None:
        del bpy.types.WindowManager.globesmith_settings
        bpy.utils.unregister_class(_group)
    _offered = _group = _state = None


def receive(state):
    """Moves the controls to where they stand in the app."""
    global _state, _receiving
    values = _values()
    if values is None:
        return
    _state = state
    _receiving = True
    try:
        for field, value in state["values"].items():
            if field + AUTO in _group.__annotations__:
                setattr(values, field + AUTO, value is None)
            if value is None:
                value = state["automatic"][field]
            if isinstance(value, int) and not isinstance(value, bool):
                value = min(value, HIGHEST_INT)
            if getattr(values, field) != value:
                setattr(values, field, value)
    finally:
        _receiving = False


def waiting():
    """Whether there are changes that the app has not got yet."""
    return bool(_changes or _requests)


def take_message(number):
    """The next message to the app; `number` counts them."""
    if _requests:
        message = _requests.pop(0)
        if "edit" in message:
            message["edit"]["number"] = number
        return message
    message = {"edit": {"number": number, "set": dict(_changes)}}
    _changes.clear()
    return message


# ============ Panel ============

class GLOBESMITH_OT_preset(bpy.types.Operator):
    """Turn the planet into this one, in the app too"""
    bl_idname = "globesmith.preset"
    bl_label = "Preset"
    bl_options = {"INTERNAL"}

    preset: StringProperty()

    def execute(self, _context):
        # It replaces what was changed before.
        _changes.clear()
        _requests.append({"edit": {"preset": self.preset}})
        return {"FINISHED"}


class GLOBESMITH_OT_history(bpy.types.Operator):
    """Go one step back or forward in the planet's history, as in the app. Blender's own Undo does not change the planet"""
    bl_idname = "globesmith.history"
    bl_label = "Planet Undo / Redo"
    bl_options = {"INTERNAL"}

    steps: IntProperty()

    def execute(self, _context):
        _requests.append({"history": self.steps})
        return {"FINISHED"}


class GLOBESMITH_OT_random_seed(bpy.types.Operator):
    """New random planet"""
    bl_idname = "globesmith.random_seed"
    bl_label = "Random Seed"
    bl_options = {"INTERNAL"}

    field: StringProperty(default="seed")

    def execute(self, _context):
        values = _values()
        if values is None or self.field not in ("seed", "cloud_seed"):
            return {"CANCELLED"}
        setattr(values, self.field, random.randrange(SEEDS))
        return {"FINISHED"}


class GLOBESMITH_MT_presets(bpy.types.Menu):
    bl_idname = "GLOBESMITH_MT_presets"
    bl_label = "Presets"

    def draw(self, _context):
        for name in _offered["presets"] if _offered else ():
            self.layout.operator("globesmith.preset", text=name, translate=False).preset = name


def _draw_control(layout, values, control):
    field = control["field"]
    row = layout.row(align=True)
    if field in _state["without_effect"]:
        row.enabled = False
    slider = control["min"] <= 0.0 or control["max"] / control["min"] < LARGEST_SLIDER_RATIO
    if control["kind"] != "automatic":
        row.prop(values, field, slider=slider)
        return
    row = row.split(factor=0.75, align=True)
    number = row.row(align=True)
    number.enabled = not getattr(values, field + AUTO)
    number.prop(values, field, slider=slider)
    row.prop(values, field + AUTO, toggle=True)


class GLOBESMITH_PT_settings(bpy.types.Panel):
    bl_label = "Planet Settings"
    bl_idname = "GLOBESMITH_PT_settings"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "GlobeSmith"
    bl_order = 1

    @classmethod
    def poll(cls, _context):
        return _state is not None and _values() is not None

    def draw(self, context):
        layout = self.layout
        values = _values()
        advanced = context.window_manager.globesmith_advanced
        row = layout.row(align=True)
        row.menu("GLOBESMITH_MT_presets")
        row.operator("globesmith.history", text="", icon="LOOP_BACK").steps = -1
        row.operator("globesmith.history", text="", icon="LOOP_FORWARDS").steps = 1
        row = layout.row(align=True)
        row.prop(values, "seed")
        row.operator("globesmith.random_seed", text="", icon="FILE_REFRESH").field = "seed"
        layout.prop(context.window_manager, "globesmith_advanced")
        for index, section in enumerate(_offered["sections"]):
            shown = [control for control in section["controls"] if advanced or not control["advanced"]]
            if not shown:
                continue
            is_open = getattr(values, OPEN + str(index))
            box = layout.box()
            heading = box.row()
            heading.alignment = "LEFT"
            heading.prop(
                values,
                OPEN + str(index),
                icon="DOWNARROW_HLT" if is_open else "RIGHTARROW",
                emboss=False,
            )
            if not is_open:
                continue
            column = box.column(align=True)
            for control in shown:
                _draw_control(column, values, control)
            if section["title"] == "Clouds":
                row = column.row(align=True)
                row.prop(values, "cloud_seed")
                row.operator("globesmith.random_seed", text="", icon="FILE_REFRESH").field = "cloud_seed"


classes = (
    GLOBESMITH_OT_preset,
    GLOBESMITH_OT_history,
    GLOBESMITH_OT_random_seed,
    GLOBESMITH_MT_presets,
    GLOBESMITH_PT_settings,
)


def register():
    for cls in classes:
        bpy.utils.register_class(cls)
    bpy.types.WindowManager.globesmith_advanced = BoolProperty(
        name="Advanced", description="Show all settings of the planet"
    )


def unregister():
    withdraw()
    del bpy.types.WindowManager.globesmith_advanced
    for cls in reversed(classes):
        bpy.utils.unregister_class(cls)
