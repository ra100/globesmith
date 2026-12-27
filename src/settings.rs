//! The planet's settings that shape its maps and light, in one list: the app's
//! panel draws its rows from them, and the live link offers the same ones in
//! Blender. A field of [`PlanetFile`] names each.

use std::ops::RangeInclusive;

use eframe::egui;
use serde::Serialize;
use serde_json::{Map, Number, Value};

use crate::cloud_synthesis::{DEFAULT_STORM_INTENSITY, MAX_TROPICAL_CYCLONES};
use crate::planet_file::{self, PlanetFile};
use crate::star::{self, Star};
use crate::ui::widgets::{self, Param};
use crate::{continents, planet, presets, scene, tectonic_history};

/// Nearest and farthest distance of the star in AU.
pub const NEAREST_AU: f32 = 0.005;
pub const FARTHEST_AU: f32 = 50.0;

/// What a setting holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Number,
    /// A number, or nothing to leave it to the physics.
    Automatic,
    Whole,
    /// Radians in the file, degrees for the user.
    Angle,
    Toggle,
}

/// One setting: where it is in the file and how a panel shows it.
#[derive(Clone, Copy)]
pub struct Setting {
    pub field: &'static str,
    pub kind: Kind,
    pub min: f32,
    pub max: f32,
    pub param: Param,
}

impl Setting {
    const fn new(field: &'static str, kind: Kind, min: f32, max: f32, param: Param) -> Self {
        Self {
            field,
            kind,
            min,
            max,
            param,
        }
    }

    const fn slider(field: &'static str, range: RangeInclusive<f32>, param: Param) -> Self {
        Self::new(field, Kind::Number, *range.start(), *range.end(), param)
    }

    const fn automatic(field: &'static str, range: RangeInclusive<f32>, param: Param) -> Self {
        Self::new(field, Kind::Automatic, *range.start(), *range.end(), param)
    }

    const fn angle(field: &'static str, degrees: RangeInclusive<f32>, param: Param) -> Self {
        Self::new(field, Kind::Angle, *degrees.start(), *degrees.end(), param)
    }

    const fn whole(field: &'static str, range: RangeInclusive<i32>, param: Param) -> Self {
        Self::new(
            field,
            Kind::Whole,
            *range.start() as f32,
            *range.end() as f32,
            param,
        )
    }

    const fn toggle(field: &'static str, param: Param) -> Self {
        Self::new(field, Kind::Toggle, 0.0, 1.0, param)
    }

    fn range(&self) -> RangeInclusive<f32> {
        self.min..=self.max
    }

    pub fn slider_row(&self, ui: &mut egui::Ui, value: &mut f32) -> bool {
        widgets::slider_row(ui, value, self.range(), self.param)
    }

    /// `auto` is what the physics gives.
    pub fn override_row(&self, ui: &mut egui::Ui, value: &mut Option<f32>, auto: f32) -> bool {
        let param = Param {
            default: auto,
            ..self.param
        };
        widgets::override_row(ui, value, auto, self.range(), param)
    }

    pub fn int_row(&self, ui: &mut egui::Ui, value: &mut i32) -> bool {
        widgets::int_row(ui, value, self.min as i32..=self.max as i32, self.param)
    }

    pub fn angle_row(&self, ui: &mut egui::Ui, radians: &mut f32) -> bool {
        widgets::angle_row(ui, radians, self.range(), self.param)
    }

    pub fn toggle_row(&self, ui: &mut egui::Ui, value: &mut bool) -> bool {
        let Param { label, tip, .. } = self.param;
        widgets::advanced_toggle_row(ui, value, self.param.default > 0.5, label, tip)
    }

    /// `value` as the file holds it, kept within the setting's range.
    fn checked(&self, value: &Value) -> Result<Value, String> {
        let wrong = || format!("{} cannot be {value}", self.field);
        if self.kind == Kind::Toggle {
            return value.as_bool().map(Value::from).ok_or_else(wrong);
        }
        if self.kind == Kind::Automatic && value.is_null() {
            return Ok(Value::Null);
        }
        let (min, max) = match self.kind {
            Kind::Angle => (self.min.to_radians(), self.max.to_radians()),
            _ => (self.min, self.max),
        };
        let number = value.as_f64().ok_or_else(wrong)? as f32;
        let number = f64::from(number.clamp(min, max));
        if self.kind == Kind::Whole {
            return Ok(Value::from(number.round() as u32));
        }
        Number::from_f64(number)
            .map(Value::Number)
            .ok_or_else(wrong)
    }
}

pub const STAR_DISTANCE_AU: Setting = Setting::slider(
    "star_distance_au",
    NEAREST_AU..=FARTHEST_AU,
    Param::new(
        "Distance",
        "Distance from star. Closer = hotter/smoother, farther = colder/rougher",
        1.0,
    )
    .with(2, " AU")
    .log_scale(),
);
pub const MASS_EARTH: Setting = Setting::slider("mass_earth", 0.01..=planet::MAX_MASS_EARTH, Param::new(
                "Mass",
                "Planet mass. Affects gravity, terrain relief, plate count. Above ~3 M⊕ a gas envelope takes over: ice giants (Uranus 14.5, Neptune 17), gas giants (Saturn 95, Jupiter 318)",
                1.0,
            )
            .with(2, " M⊕")
            .log_scale());
pub const ENVELOPE: Setting = Setting::automatic("envelope_override", 0.0..=1.0, Param::advanced("Envelope", "Hydrogen-helium envelope. 0 = rocky surface, 1 = giant: banded cloud decks instead of terrain. AUTO follows the mass (most planets above ~1.6 R⊕ are not rocky)", 0.0)
            .with(2, ""));
pub const METALLICITY: Setting = Setting::slider(
    "metallicity",
    -1.0..=1.0,
    Param::advanced(
        "[Fe/H]",
        "Stellar metallicity. Higher = rougher terrain",
        0.0,
    )
    .with(2, ""),
);
pub const AXIAL_TILT_DEG: Setting = Setting::slider(
    "axial_tilt_deg",
    0.0..=90.0,
    Param::new(
        "Axial tilt",
        "Axial tilt. Shifts climate zones, affects terrain detail",
        23.4,
    )
    .with(1, "°"),
);
pub const ROTATION_PERIOD_H: Setting = Setting::slider(
    "rotation_period_h",
    1.0..=1000.0,
    Param::new("Day length", "Rotation period", 24.0)
        .with(1, " h")
        .log_scale(),
);
pub const STAR_TEMPERATURE_K: Setting = Setting::slider("star_temperature_k", star::COOLEST_K..=star::HOTTEST_K, Param::new(
                "Star",
                "Surface temperature of the star: red dwarfs 3000 K, the Sun 5772 K, blue stars above 10 000 K. The planet's distance follows, so that it keeps its light",
                star::SUN_TEMPERATURE_K,
            )
            .with(0, " K")
            .log_scale());
pub const STAR_RADIUS: Setting = Setting::automatic("star_radius", 0.1..=100.0, Param::advanced("Star size", "Radius of the star in Suns. A larger star is brighter and warms the planet. AUTO: a normal star of this temperature", 0.0)
            .with(2, " R☉")
            .log_scale());
pub const WATER_LOSS: Setting = Setting::slider(
    "water_loss",
    0.0..=1.0,
    Param::new(
        "Water loss",
        "Sea level control. 0 = ocean world, 1 = no surface water",
        0.5,
    )
    .with(2, ""),
);
pub const RIVER_VALLEYS: Setting = Setting::slider("river_valleys", 0.0..=2.0, Param::new(
                "River valleys",
                "How deep rivers and the gullies between them cut. 0 = none, 1 = Earth-like. Needs liquid water and rain",
                1.0,
            )
            .with(2, ""));
pub const GLACIERS: Setting = Setting::slider("glaciers", 0.0..=2.0, Param::new(
                "Glaciers",
                "How deep the ice of past ice ages cut. It leaves troughs, lakes and fjords. 0 = none, 1 = Earth-like. Needs a sea and cold land",
                1.0,
            )
            .with(2, ""));
pub const TECTONICS: Setting = Setting::automatic("tectonics_override", 0.0..=1.0, Param::advanced("Plate activity", "0 = stagnant lid: one-plate crust that keeps its craters, maria and volcanoes (Moon, Mars, Mercury). 1 = vigorous plate tectonics (Earth). AUTO derives it from mass", 0.0)
            .with(2, ""));
pub const CRATER_AGE: Setting = Setting::automatic("crater_age_override", 0.0..=planet::MAX_CRATER_AGE_GYR, Param::advanced("Crater age", "Age of the surface as recorded by impact craters. 4.4 Gyr = saturated highlands (Moon), 3.5 = Martian plains, 0 = no craters. AUTO follows the lid and mass", 0.0)
            .with(1, " Gyr"));
pub const MARE: Setting = Setting::automatic("mare_override", 0.0..=1.0, Param::advanced("Maria", "Dark volcanic plains flooding impact basins, concentrated on one hemisphere like the lunar nearside", 0.0)
            .with(2, ""));
pub const VOLCANISM: Setting = Setting::automatic("volcanism_override", 0.0..=1.0, Param::advanced("Volcanoes", "Volcanic rise with giant shield volcanoes and a rift canyon (Tharsis, Olympus Mons, Valles Marineris)", 0.0)
            .with(2, ""));
pub const ICE: Setting = Setting::automatic("ice_override", 0.0..=1.0, Param::advanced("Ice crust", "Water-ice crust on dry, airless worlds beyond the frost line: bright young ice with reddish lineae and chaos (Europa), grooved bright terrain between dark cratered plains (Ganymede), dark lag on old ice (Callisto). Crater age sets which. AUTO follows the distance from the frost line", 0.0)
            .with(2, ""));
pub const DICHOTOMY: Setting = Setting::slider("dichotomy", 0.0..=1.0, Param::advanced(
                "Dichotomy",
                "Hemispheric crustal dichotomy: smooth northern lowlands kilometres below cratered southern highlands (Mars = 1)",
                0.0,
            )
            .with(2, ""));
pub const CONTINENTAL_SCALE: Setting = Setting::slider(
    "continental_scale",
    continents::SCALES,
    Param::advanced(
        "Continent scale",
        "How much of the planet the continents cover together. 1 = like Earth, about a third",
        1.0,
    )
    .with(2, ""),
);
pub const NUM_CONTINENTS: Setting = Setting::whole(
    "num_continents",
    1..=10,
    Param::new(
        "Continents",
        "Number of separate continents. They cover the same area together, so more of them are smaller ones. With Geologic time they drift, collide and break up from there",
        4.0,
    ),
);
pub const CONTINENT_SIZE_VARIETY: Setting = Setting::slider(
    "continent_size_variety",
    0.0..=1.0,
    Param::advanced(
        "Size variety",
        "How much the continents differ in size. 0 = all equal, 1 = one large and the others small",
        0.35,
    )
    .with(2, ""),
);
pub const NUM_PLATES: Setting = Setting::whole(
    "num_plates_override",
    0..=30,
    Param::advanced(
        "Plates",
        "Number of tectonic plates. 0 = auto from planet mass",
        0.0,
    ),
);
pub const MANTLE_FLOW: Setting = Setting::toggle(
    "mantle_flow",
    Param::advanced(
        "Mantle flow",
        "Convection in the mantle shapes the plates: they part over rising hot rock and sink over cold rock, continents gather over the cold, and plumes leave chains of volcanoes. Shown in the PLATES view",
        0.0,
    ),
);
pub const GEOLOGIC_TIME_MYR: Setting = Setting::slider("geologic_time_myr", 0.0..=tectonic_history::MAX_GEOLOGIC_TIME_MYR, Param::advanced(
                "Geologic time",
                "Simulate plate motion for this long: continents drift, collide into supercontinents and rift apart, leaving eroded mountain belts, volcanic arcs and rifts. 0 = present-day plates only",
                0.0,
            )
            .with(0, " Myr"));
pub const MOUNTAIN_SCALE: Setting = Setting::slider(
    "mountain_scale",
    0.0..=3.0,
    Param::new(
        "Mountain height",
        "Multiplier for tectonic mountain height. 0 = flat, 1 = default, 3 = extreme",
        1.0,
    )
    .with(2, ""),
);
pub const BOUNDARY_WIDTH: Setting = Setting::slider("boundary_width", 0.03..=0.30, Param::advanced(
                "Range width",
                "How wide mountain ranges spread from plate boundaries. Low = narrow ridges, high = broad highlands",
                0.10,
            )
            .with(2, ""));
pub const WARP_STRENGTH: Setting = Setting::slider(
    "warp_strength",
    0.0..=3.0,
    Param::advanced(
        "Shape warp",
        "How organic plate boundaries look. 0 = geometric, 1 = default, 3 = very irregular",
        1.0,
    )
    .with(2, ""),
);
pub const DETAIL_SCALE: Setting = Setting::slider(
    "detail_scale",
    0.0..=3.0,
    Param::new(
        "Detail",
        "Fine terrain noise intensity. 0 = smooth, 1 = default, 3 = very rough",
        1.0,
    )
    .with(2, ""),
);
pub const AGE: Setting = Setting::automatic("age_override", 0.0..=1.0, Param::advanced("Surface age", "0 = young (sharp ridges, active volcanism), 1 = old (smooth peneplains). AUTO follows plate activity and mass", 0.0)
            .with(2, ""));
pub const PRESSURE: Setting = Setting::automatic("pressure_override", 0.00001..=planet::MAX_PRESSURE_BAR, Param::new("Pressure", "Surface pressure. AUTO keeps what escape velocity and stellar flux allow (cosmic shoreline): Earth 1 bar, Mars 0.006, Moon none. Below 6 mbar water cannot stay liquid", 0.0)
            .with(4, " bar")
            .log_scale());
pub const DUST: Setting = Setting::automatic("dust_override", 0.0..=1.0, Param::advanced("Dust", "Oxidized dust on the surface and in the air: bright ochre deposits and a butterscotch haze (Mars). AUTO lifts it in thin, dry air", 0.0)
            .with(2, ""));
pub const HAZE: Setting = Setting::slider("haze", 0.0..=1.0, Param::new(
                "Haze",
                "Global haze or cloud deck. 0 = clear, 0.3 = a veil over the ground, 1 = hides it (Venus, Titan). Exported textures show the ground without it",
                0.0,
            )
            .with(2, ""));
pub const HAZE_TINT: Setting = Setting::slider(
    "haze_tint",
    0.0..=1.0,
    Param::new(
        "Haze color",
        "0 = cream sulphuric acid clouds (Venus), 1 = orange organic smog (Titan, early Earth)",
        0.0,
    )
    .with(2, ""),
);
pub const CLIMATE_MOISTURE: Setting = Setting::slider("climate_moisture", 0.0..=1.0, Param::new(
                "Atm. moisture",
                "Atmospheric moisture. 0 = bone dry (desert world), 1 = full moisture. Independent of water loss.",
                1.0,
            )
            .with(2, ""));
pub const SEASON: Setting = Setting::slider(
    "season",
    0.0..=1.0,
    Param::new(
        "Season",
        "0 = deep winter, 0.5 = equinox, 1 = deep summer. Affects vegetation color and ice extent",
        0.5,
    )
    .with(2, ""),
);
pub const CLOUD_COVERAGE: Setting = Setting::slider(
    "cloud_coverage",
    0.0..=1.0,
    Param::new(
        "Coverage",
        "Cloud coverage fraction. 0 = clear sky, 1 = heavy overcast",
        0.5,
    )
    .with(2, ""),
);
pub const CLOUD_SYNTHESIS: Setting = Setting::slider("cloud_synthesis", 0.0..=1.0, Param::advanced(
                "Structure",
                "Weather systems and cloud regimes: 0 = raw weather field, 1 = cyclones with fronts, ITCZ clusters, stratocumulus decks, cumulus fields and cirrus. Applies to the preview and exported clouds",
                1.0,
            )
            .with(2, ""));
pub const CLOUD_THIN_LIFT: Setting = Setting::slider("cloud_thin_lift", 0.0..=1.0, Param::advanced(
                        "Thin lift",
                        "Raises faint, thin cloud (up to 3x) while thick decks stay as they are. Applies to the preview and exported cloud density; 0 = weather field as solved",
                        0.0,
                    )
                    .with(2, ""));
pub const WIND_SCALE: Setting = Setting::slider("wind_scale", 0.0..=4.0, Param::advanced(
                "Wind strength",
                "0 = calm, 1 = physical baseline, 2 = strong transport, 4 = extreme. Regenerates weather transport; with Structure on, also sets jet-stream streaking and how far cumulus are drawn into streets along the wind.",
                1.0,
            )
            .with(2, ""));
pub const SHOW_WIND_EFFECTS: Setting = Setting::toggle(
    "show_wind_effects",
    Param::advanced(
        "Wind transport",
        "Enable weather transport and wind-organized uplift; continentality and surface moisture remain active when off",
        1.0,
    ),
);
pub const STORM_COUNT: Setting = Setting::whole(
    "storm_count",
    0..=MAX_TROPICAL_CYCLONES as i32,
    Param::new(
        "Storm count",
        "Tropical cyclones (hurricanes, typhoons) over warm tropical ocean. They need a sea of 22 C or more in the tropics, some moisture and air below about 6 bar. On giants: how many ovals and spots, 2 = natural",
        2.0,
    ),
);
pub const STORM_SIZE: Setting = Setting::slider("storm_size", 0.3..=3.0, Param::advanced(
                    "Storm size",
                    "Size of the storms: 0.3 = compact, 1 = a large typhoon (~800 km radius on Earth), 3 = storms as wide as a continent. On giants: size of the ovals and spots",
                    1.0,
                )
                .with(2, ""));
pub const STORM_INTENSITY: Setting = Setting::slider("storm_intensity", 0.0..=1.0, Param::advanced(
                    "Intensity",
                    "Storm strength, shown with Structure on: 0 = tropical storms (curved bands round an exposed centre), 0.5 = dense overcast without an eye, 1 = major hurricanes with a clear eye. Storms vary around this value. On giants: how strongly the ovals and spots swirl and stand out",
                    DEFAULT_STORM_INTENSITY,
                )
                .with(2, ""));
pub const LIGHT_AZIMUTH: Setting = Setting::angle(
    "light_azimuth",
    -180.0..=180.0,
    Param::new(
        "Sun azimuth",
        "Horizontal angle of the sun",
        planet_file::DEFAULT_LIGHT_AZIMUTH,
    ),
);
pub const LIGHT_ELEVATION: Setting = Setting::angle(
    "light_elevation",
    -90.0..=180.0,
    Param::new(
        "Sun elevation",
        "Height of the sun: 0° = horizon, 90° = overhead, 180° = below",
        planet_file::DEFAULT_LIGHT_ELEVATION,
    ),
);
pub const NIGHT_LIGHTS: Setting = Setting::slider("night_lights", 0.0..=1.0, Param::new(
                "Development",
                "Urbanization level: 0 = pristine wilderness, 1 = heavily developed. Grey cities by day, lights at night",
                0.0,
            )
            .with(2, ""));
pub const LAVA_GLOW: Setting = Setting::slider(
    "lava_glow",
    0.0..=1.0,
    Param::new(
        "Lava glow",
        "Tectonic emission intensity along boundaries and young terrain",
        0.0,
    )
    .with(2, ""),
);

/// Seeds are whole numbers without a slider.
const SEEDS: [&str; 2] = ["seed", "cloud_seed"];

/// Settings under one heading of a panel.
pub struct Section {
    pub title: &'static str,
    pub settings: &'static [Setting],
}

pub const SECTIONS: [Section; 9] = [
    Section {
        title: "Orbit & Mass",
        settings: &[
            STAR_DISTANCE_AU,
            STAR_TEMPERATURE_K,
            STAR_RADIUS,
            MASS_EARTH,
            ENVELOPE,
            METALLICITY,
            AXIAL_TILT_DEG,
            ROTATION_PERIOD_H,
        ],
    },
    Section {
        title: "Sun & Night",
        settings: &[LIGHT_AZIMUTH, LIGHT_ELEVATION, NIGHT_LIGHTS, LAVA_GLOW],
    },
    Section {
        title: "Continents",
        settings: &[CONTINENTAL_SCALE, NUM_CONTINENTS, CONTINENT_SIZE_VARIETY],
    },
    Section {
        title: "Water & Ice",
        settings: &[WATER_LOSS, RIVER_VALLEYS, GLACIERS],
    },
    Section {
        title: "Mountains & Plates",
        settings: &[
            NUM_PLATES,
            MANTLE_FLOW,
            GEOLOGIC_TIME_MYR,
            MOUNTAIN_SCALE,
            BOUNDARY_WIDTH,
            WARP_STRENGTH,
            DETAIL_SCALE,
            AGE,
        ],
    },
    Section {
        title: "Surface History",
        settings: &[TECTONICS, CRATER_AGE, MARE, VOLCANISM, ICE, DICHOTOMY],
    },
    Section {
        title: "Atmosphere",
        settings: &[PRESSURE, DUST, HAZE, HAZE_TINT, CLIMATE_MOISTURE, SEASON],
    },
    Section {
        title: "Clouds",
        settings: &[
            CLOUD_COVERAGE,
            CLOUD_SYNTHESIS,
            CLOUD_THIN_LIFT,
            WIND_SCALE,
            SHOW_WIND_EFFECTS,
        ],
    },
    Section {
        title: "Storms",
        settings: &[STORM_COUNT, STORM_SIZE, STORM_INTENSITY],
    },
];

fn all() -> impl Iterator<Item = &'static Setting> {
    SECTIONS.iter().flat_map(|section| section.settings)
}

fn fields(file: &PlanetFile) -> Map<String, Value> {
    match serde_json::to_value(file) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    }
}

/// The settings of `file` with their values.
pub fn values(file: &PlanetFile) -> Map<String, Value> {
    let mut fields = fields(file);
    fields.retain(|name, _| {
        SEEDS.contains(&name.as_str()) || all().any(|setting| setting.field == name)
    });
    fields
}

/// What the physics gives where a setting is left to it.
pub fn automatic(file: &PlanetFile) -> [(&'static str, f32); 10] {
    let derived = scene::derived(file);
    let star = Star {
        radius: None,
        ..scene::planet_params(file).star
    };
    [
        (STAR_RADIUS.field, star.radius()),
        (ENVELOPE.field, derived.envelope),
        (AGE.field, derived.surface_age),
        (TECTONICS.field, derived.tectonics_factor),
        (CRATER_AGE.field, derived.crater_age_gyr),
        (MARE.field, derived.mare_flooding),
        (VOLCANISM.field, derived.shield_volcanism),
        (ICE.field, derived.ice_crust),
        (PRESSURE.field, derived.surface_pressure_bar),
        (DUST.field, derived.dust),
    ]
}

/// Settings that do nothing on this planet; see [`scene::plate_controls`].
pub fn without_effect(file: &PlanetFile) -> Vec<&'static str> {
    const PLATES: [Setting; 7] = [
        CONTINENTAL_SCALE,
        NUM_CONTINENTS,
        CONTINENT_SIZE_VARIETY,
        NUM_PLATES,
        MANTLE_FLOW,
        GEOLOGIC_TIME_MYR,
        WARP_STRENGTH,
    ];
    const RELIEF: [Setting; 4] = [MOUNTAIN_SCALE, BOUNDARY_WIDTH, DETAIL_SCALE, AGE];
    let works = scene::plate_controls(&scene::derived(file), file.lava_glow);
    let mut idle = Vec::new();
    if !works.plates {
        idle.extend(PLATES.map(|setting| setting.field));
    }
    if !works.relief {
        idle.extend(RELIEF.map(|setting| setting.field));
    }
    if file.haze <= 0.0 {
        idle.push(HAZE_TINT.field);
    }
    if file.storm_count == 0 {
        idle.extend([STORM_SIZE.field, STORM_INTENSITY.field]);
    }
    idle
}

/// `file` with some settings changed, the way the app's own controls do it: a
/// star of another temperature keeps its light on the planet, and a new seed
/// names the planet.
pub fn changed(file: &PlanetFile, changes: &Map<String, Value>) -> Result<PlanetFile, String> {
    let mut fields = fields(file);
    for (name, value) in changes {
        let value = if SEEDS.contains(&name.as_str()) {
            let seed = value.as_u64().and_then(|seed| u32::try_from(seed).ok());
            Value::from(seed.ok_or_else(|| format!("{name} cannot be {value}"))?)
        } else {
            all()
                .find(|setting| setting.field == name)
                .ok_or_else(|| format!("no setting {name}"))?
                .checked(value)?
        };
        fields.insert(name.clone(), value);
    }
    let mut new: PlanetFile =
        serde_json::from_value(Value::Object(fields)).map_err(|e| e.to_string())?;
    if changes.contains_key(STAR_TEMPERATURE_K.field)
        && !changes.contains_key(STAR_DISTANCE_AU.field)
    {
        let [before, after] = [file, &new].map(|file| scene::planet_params(file).star);
        new.star_distance_au = after
            .distance_with_light_of(before, new.star_distance_au)
            .clamp(NEAREST_AU, FARTHEST_AU);
    }
    if new.seed != file.seed {
        new.planet_name = format!("planet_{}", new.seed);
    }
    Ok(new)
}

/// `file` turned into a preset, or an error if there is none of that name.
pub fn preset(file: &PlanetFile, name: &str) -> Result<PlanetFile, String> {
    if !presets::PRESETS.contains(&name) {
        return Err(format!("no preset {name}"));
    }
    let mut new = file.clone();
    presets::apply(&mut new, name);
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn change(file: &PlanetFile, changes: Value) -> Result<PlanetFile, String> {
        changed(file, changes.as_object().expect("an object"))
    }

    #[test]
    fn every_setting_is_a_field_with_its_default() {
        let earth = PlanetFile::default();
        let values = values(&earth);
        assert_eq!(values.len(), all().count() + SEEDS.len());
        let automatic = automatic(&earth).map(|(field, _)| field);
        for setting in all() {
            let value = &values[setting.field];
            match setting.kind {
                Kind::Automatic => {
                    assert!(value.is_null() && automatic.contains(&setting.field));
                }
                Kind::Toggle => assert_eq!(value.as_bool(), Some(setting.param.default > 0.5)),
                _ => {
                    let value = value.as_f64().expect("a number") as f32;
                    assert_eq!(value, setting.param.default, "{}", setting.field);
                }
            }
        }
    }

    #[test]
    fn changes_stay_in_range_and_leave_the_rest_alone() {
        let earth = PlanetFile::default();
        let new = change(
            &earth,
            json!({"water_loss": 7, "num_continents": 2.6, "pressure_override": 3, "mantle_flow": true}),
        )
        .expect("valid");
        let expected = PlanetFile {
            water_loss: 1.0,
            num_continents: 3,
            pressure_override: Some(3.0),
            mantle_flow: true,
            ..earth.clone()
        };
        assert_eq!(new, expected);
        let auto = change(&new, json!({"pressure_override": null})).expect("valid");
        assert_eq!(auto.pressure_override, None);
        for wrong in [
            json!({"water_loss": null}),
            json!({"mantle_flow": 1}),
            json!({"seed": -1}),
            json!({"zoom": 2}),
        ] {
            assert!(change(&earth, wrong).is_err());
        }
    }

    #[test]
    fn a_cooler_star_comes_closer_to_keep_its_light() {
        let earth = PlanetFile::default();
        let dwarf = change(&earth, json!({"star_temperature_k": 3000})).expect("valid");
        let light = |file| scene::planet_params(file).sunlike_distance_au();
        assert!(dwarf.star_distance_au < 0.3 * earth.star_distance_au);
        assert!((light(&dwarf) / light(&earth) - 1.0).abs() < 1.0e-3);
    }
}
