//! A full turn of the planet as numbered PNG frames.
//!
//! The planet spins about its own tilted axis while the light and the camera
//! stay put, so day and night sweep over the ground as they do in space.
//!
//! A turn can also carry a target planet: the air and climate parameters ease
//! from the planet toward the target over the turn, and every frame derives
//! its climate from the eased parameters again — so one rotation can show a
//! world's air being rebuilt (terraforming). The ground itself, the baked
//! terrain and weather fields, belong to the starting planet.

use std::path::{Path, PathBuf};

use crate::gases::Composition;
use crate::planet_file::PlanetFile;
use crate::preview::PreviewUniforms;
use crate::storage;
use crate::task::Pending;

/// Playback speed the frame counts are described with.
pub const FRAMES_PER_SECOND: u32 = 24;

/// A running turntable. The view is fixed when it starts; the planet's maps
/// are not copied, so the app stops it when the planet changes.
pub struct Turntable {
    /// The planet being recorded.
    pub planet: PlanetFile,
    pub size: u32,
    pub frames: u32,
    /// Frames written so far, which is also the index of the next one.
    pub written: u32,
    /// Browser: only a path in the in-memory store.
    pub folder: PathBuf,
    pub started: web_time::Instant,
    /// The frame on its way back from the GPU, encoded as PNG.
    pub frame: Option<Pending<Result<Vec<u8>, String>>>,
    /// The planet the parameters ease toward (terraforming); `None` keeps the
    /// planet as it is for every frame.
    pub end: Option<PlanetFile>,
}

impl Turntable {
    /// How much of the target's sea has arrived by this frame: 0 while the
    /// starting planet's ice still holds it, 1 once the inventory has eased
    /// into place. The seas rise with the released water, not all at once
    /// when the pressure crosses the triple point.
    pub fn water_release(&self) -> f32 {
        match &self.end {
            None => 1.0,
            Some(_) => {
                let last = (self.frames - 1).max(1) as f32;
                let t = (self.written as f32 / last).clamp(0.0, 1.0);
                window(t * t * (3.0 - 2.0 * t), 0.45, 0.9)
            }
        }
    }
}

impl Turntable {
    /// Creates a new folder below `root` for the frames. `end`, when given,
    /// is the planet the parameters ease toward over the turn.
    pub fn start(
        root: &Path,
        planet: PlanetFile,
        end: Option<PlanetFile>,
        frames: u32,
        size: u32,
    ) -> std::io::Result<Self> {
        let folder = free_folder(root, &planet.planet_name, storage::exists);
        storage::create_dir_all(root)?;
        storage::create_dir(&folder)?;
        Ok(Self {
            planet,
            size,
            frames,
            written: 0,
            folder,
            started: web_time::Instant::now(),
            frame: None,
            end,
        })
    }

    /// The planet this frame renders: its parameters eased from the starting
    /// planet toward the target by a smoothstep of the frame's place in the
    /// turn. The first frame is the planet as it is, the last the target's.
    pub fn frame_file(&self) -> PlanetFile {
        match &self.end {
            None => self.planet.clone(),
            Some(end) => {
                let last = (self.frames - 1).max(1) as f32;
                let t = (self.written as f32 / last).clamp(0.0, 1.0);
                lerp_planets(&self.planet, end, t * t * (3.0 - 2.0 * t))
            }
        }
    }

    /// The angle the planet has turned by so far, in radians.
    pub fn angle(&self) -> f32 {
        std::f32::consts::TAU * self.written as f32 / self.frames as f32
    }

    pub fn write_frame(&mut self, png: &[u8]) -> std::io::Result<()> {
        storage::write(self.folder.join(frame_name(self.written + 1)), png)?;
        self.written += 1;
        Ok(())
    }

    pub fn is_finished(&self) -> bool {
        self.written == self.frames
    }

    pub fn fraction(&self) -> f32 {
        self.written as f32 / self.frames as f32
    }

    /// Removes the frames of an unfinished turn.
    pub fn discard(self) {
        if let Err(error) = storage::remove_dir_all(&self.folder) {
            log::warn!("could not remove {}: {error}", self.folder.display());
        }
    }
}

fn frame_name(number: u32) -> String {
    format!("frame_{number:04}.png")
}

/// Turns the view by the angle the planet has reached, about its own tilted
/// pole. Callers build the frame's uniforms from [`Turntable::frame_file`]'s
/// planet first; this only spins the rotation.
pub fn spin_view(uniforms: &mut PreviewUniforms, angle: f32) {
    uniforms.rotation = spun(&uniforms.rotation, uniforms.axial_tilt_rad, angle);
}

/// `<planet>-turntable`, numbered when it exists: a shorter turn written over
/// a longer one would leave the old frames at its end.
fn free_folder(root: &Path, planet_name: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let file = crate::planet_file::default_filename(planet_name);
    let stem = file.trim_end_matches(".json");
    let first = root.join(format!("{stem}-turntable"));
    if !exists(&first) {
        return first;
    }
    (2u32..)
        .map(|number| root.join(format!("{stem}-turntable-{number}")))
        .find(|folder| !exists(folder))
        .expect("one of four billion names is free")
}

/// The view `rotation` after the planet turned eastward by `angle` radians
/// about its pole, which lies at (0, cos tilt, sin tilt) in the planet's own
/// frame (`climate_latitude` in climate.wgsl).
fn spun(rotation: &[[f32; 4]; 4], tilt: f32, angle: f32) -> [[f32; 4]; 4] {
    let axis = [0.0, tilt.cos(), tilt.sin()];
    let (sin, cos) = angle.sin_cos();
    let mut result = *rotation;
    // Row · R(axis, angle) is the row turned the other way (Rodrigues).
    for (out, row) in result.iter_mut().zip(rotation).take(3) {
        let along = row[0] * axis[0] + row[1] * axis[1] + row[2] * axis[2];
        let cross = [
            row[1] * axis[2] - row[2] * axis[1],
            row[2] * axis[0] - row[0] * axis[2],
            row[0] * axis[1] - row[1] * axis[0],
        ];
        for i in 0..3 {
            out[i] = row[i] * cos + cross[i] * sin + axis[i] * along * (1.0 - cos);
        }
    }
    result
}

/// A phase of the turn: 0 before `from`, 1 after `to`, eased between.
fn window(t: f32, from: f32, to: f32) -> f32 {
    let x = ((t - from) / (to - from)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Where clouds stand in the turn: Mars keeps a little, the middle keeps a
/// little more as the world warms, and the last phase fills the air with the
/// target's weather — clouds never fully leave the sky.
fn cloud_t(t: f32, start: f32, end: f32) -> f32 {
    let middle = 0.08 * window(t, 0.1, 0.45) * (1.0 - window(t, 0.55, 1.0));
    start + (end - start) * window(t, 0.6, 1.0) + middle
}

/// Pressure over the turn in three phases: polar ice creeps into the air,
/// then outgassing thickens it, and only the last part brings the imported
/// volatiles that finish the thickening. The creep keeps the air thin while
/// the world is still frozen, so no sea can appear before the ice lets go.
fn pressure_at(t: f32, p0: f32, p1: f32) -> f32 {
    let ease = |x: f32| x * x * (3.0 - 2.0 * x);
    if p1 <= 0.06 {
        return p0 + (p1 - p0) * ease(t);
    }
    let sublimation = (p0 + 0.002).min(0.008);
    let outgassing = 0.06;
    if t < 0.25 {
        p0 + (sublimation - p0) * ease(t / 0.25)
    } else if t < 0.6 {
        sublimation + (outgassing - sublimation) * ease((t - 0.25) / 0.35)
    } else {
        outgassing + (p1 - outgassing) * ease((t - 0.6) / 0.4)
    }
}

/// The dust a planet carries: its override, or the physics value its air
/// gives — [`crate::planet::air_borne_dust`], the same ramp the derived
/// properties compute, so an eased frame answers the way the physics would.
/// Resolving an override to a number lets the turn ease dust instead of
/// snapping between a value and "follow the physics", which would flash the
/// sky in a single frame.
fn effective_dust(file: &PlanetFile) -> f32 {
    if let Some(dust) = file.dust_override {
        return dust.clamp(0.0, 1.0);
    }
    let pressure = file.pressure_override.unwrap_or(0.0);
    crate::planet::air_borne_dust(pressure)
}

/// `a` eased toward `b` by `t`: the parameters that shape a world's air and
/// climate, so that each frame's physics derives its own temperature, sea
/// level, gases, sky and ice from them. The ground — mass, orbit, seed, the
/// terrain scales — and the star stay, because the planet's baked fields
/// belong to the starting planet.
///
/// The phases follow terraforming itself: the air thickens first, the water
/// lets go of its ice once the world warms (from 45 % of the turn), and the
/// wet air and clouds follow last (from 55 %).
fn lerp_planets(a: &PlanetFile, b: &PlanetFile, t: f32) -> PlanetFile {
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    let at = |x: f32, y: f32, k: f32| x + (y - x) * k;
    let water_t = window(t, 0.45, 0.9);
    let wet_t = window(t, 0.55, 1.0);
    let pressure = match (a.pressure_override, b.pressure_override) {
        (Some(start), Some(end)) => Some(pressure_at(t, start, end)),
        (x, y) => {
            if t < 0.5 {
                x
            } else {
                y
            }
        }
    };
    let gases = match (&a.gases, &b.gases) {
        (Some(start), Some(end)) => {
            let mix = Composition {
                n2: lerp(start.n2, end.n2),
                o2: lerp(start.o2, end.o2),
                ar: lerp(start.ar, end.ar),
                co2: lerp(start.co2, end.co2),
                ch4: lerp(start.ch4, end.ch4),
                h2: lerp(start.h2, end.h2),
                he: lerp(start.he, end.he),
                so2: lerp(start.so2, end.so2),
            };
            mix.normalized().or(a.gases)
        }
        _ => {
            if t < 0.5 {
                a.gases
            } else {
                b.gases
            }
        }
    };
    // Dust washes out as the rain begins, not in one frame. When both sides
    // follow the physics, the eased pressure eases it on its own; when an
    // override is involved, resolve it to a number and ease between them,
    // instead of snapping a value against "follow the physics" at halfway.
    let dust = match (a.dust_override, b.dust_override) {
        (None, None) => None,
        (Some(x), Some(y)) => Some(lerp(x, y)),
        (x, y) => {
            let from = x.unwrap_or_else(|| effective_dust(a));
            let to = y.unwrap_or_else(|| effective_dust(b));
            Some(at(from, to, water_t))
        }
    };
    PlanetFile {
        water_loss: at(a.water_loss, b.water_loss, water_t),
        climate_moisture: at(a.climate_moisture, b.climate_moisture, wet_t),
        cloud_coverage: cloud_t(t, a.cloud_coverage, b.cloud_coverage),
        cloud_opacity: at(a.cloud_opacity, b.cloud_opacity, wet_t),
        haze: lerp(a.haze, b.haze),
        haze_tint: lerp(a.haze_tint, b.haze_tint),
        high_layers: at(a.high_layers, b.high_layers, wet_t),
        dust_override: dust,
        pressure_override: pressure,
        gases,
        ..a.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRONT: [[f32; 4]; 4] = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];

    /// Where the planet's point `p` appears in the view.
    fn seen(rotation: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| (0..3).map(|j| rotation[i][j] * p[j]).sum())
    }

    fn assert_close(a: [f32; 3], b: [f32; 3]) {
        for (a, b) in a.iter().zip(b) {
            assert!((a - b).abs() < 1e-5, "{a} is not {b}");
        }
    }

    #[test]
    fn planet_turns_eastward_about_its_tilted_pole() {
        // Upright: the point facing the viewer moves right, which is east.
        let quarter = spun(&FRONT, 0.0, std::f32::consts::FRAC_PI_2);
        assert_close(seen(&quarter, [0.0, 0.0, 1.0]), [1.0, 0.0, 0.0]);

        // Tilted and already turned by the user: the pole stays in place.
        let tilt = 0.41f32;
        let pole = [0.0, tilt.cos(), tilt.sin()];
        let turned = spun(&FRONT, 1.1, 0.7);
        for angle in [0.5, 2.0, 5.0] {
            let next = spun(&turned, tilt, angle);
            assert_close(seen(&next, pole), seen(&turned, pole));
        }
    }

    #[test]
    fn last_frame_leads_back_to_the_first() {
        let step = std::f32::consts::TAU / 72.0;
        let last = spun(&FRONT, 0.41, 71.0 * step);
        let after_last = spun(&last, 0.41, step);
        for point in [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]] {
            assert_close(seen(&after_last, point), point);
            assert!((seen(&last, point)[0] - point[0]).abs() > 1e-4);
        }
    }

    #[test]
    fn a_new_turn_never_reuses_a_folder() {
        let root = Path::new("out");
        let taken = ["out/My_World-turntable", "out/My_World-turntable-2"].map(PathBuf::from);
        let folder = |taken: &[PathBuf]| {
            free_folder(root, "My World", |path| taken.iter().any(|t| t == path))
        };
        assert_eq!(folder(&[]), taken[0]);
        assert_eq!(folder(&taken), root.join("My_World-turntable-3"));
    }

    #[test]
    fn clouds_stay_in_the_sky_the_whole_turn() {
        let mars = PlanetFile::default();
        let mut target = mars.clone();
        target.cloud_coverage = 0.5;
        for frame in [0, 30, 90, 180, 270, 360] {
            let t = frame as f32 / 360.0;
            let coverage = cloud_t(t, mars.cloud_coverage, target.cloud_coverage);
            assert!(coverage >= mars.cloud_coverage.min(target.cloud_coverage));
            assert!(coverage <= mars.cloud_coverage.max(target.cloud_coverage) + 0.09);
        }
        // The turn starts at Mars's clouds and ends at the target's.
        assert!((cloud_t(0.0, 0.15, 0.5) - 0.15).abs() < 1e-6);
        assert!((cloud_t(1.0, 0.15, 0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn the_planet_eases_toward_the_target() {
        let start = PlanetFile {
            planet_name: "Mars".to_owned(),
            pressure_override: Some(0.0064),
            water_loss: 0.85,
            ..Default::default()
        };
        let mut end = start.clone();
        end.pressure_override = Some(0.5);
        end.water_loss = 0.2;
        end.gases = Some(Composition::EARTH);
        let turntable = Turntable {
            planet: start.clone(),
            size: 64,
            frames: 11,
            written: 5, // halfway: t = 5/10, smoothstep keeps 0.5
            folder: PathBuf::new(),
            started: web_time::Instant::now(),
            frame: None,
            end: Some(end),
        };
        let mid = turntable.frame_file();
        // The pressure creeps first: at halfway it is still in the sublimation
        // band (0.008 → 0.06 bar), nowhere near the halfway of 0.0064 → 0.5.
        let eased = mid.pressure_override.expect("the pressure eases");
        assert!((0.008..0.06).contains(&eased));
        // The water lets go late: barely moved at halfway.
        assert!(mid.water_loss > 0.8);
        // The gas mix is only in the target: it snaps at the halfway point.
        assert_eq!(mid.gases, Some(Composition::EARTH));
        // The ground and the star do not move.
        assert_eq!(mid.seed, start.seed);
        assert_eq!(mid.star_distance_au, start.star_distance_au);
        assert_eq!(mid.mass_earth, start.mass_earth);
        // Without a target the planet stays as it is.
        let mut plain = turntable;
        plain.end = None;
        assert_eq!(plain.frame_file(), start);
        assert!((plain.angle() - std::f32::consts::TAU * 5.0 / 11.0).abs() < 1e-6);
    }

    #[test]
    fn the_seas_rise_with_the_released_water() {
        // The water lets go of its ice late in the turn, so the sea level
        // stays at the dry floor until then and only grows afterwards: no
        // ocean appears the moment the pressure crosses the triple point.
        let start = PlanetFile {
            planet_name: "Mars".to_owned(),
            ..Default::default()
        };
        let mut end = start.clone();
        end.water_loss = 0.2;
        let mut turntable = Turntable {
            planet: start,
            size: 64,
            frames: 101,
            written: 0,
            folder: PathBuf::new(),
            started: web_time::Instant::now(),
            frame: None,
            end: Some(end),
        };
        assert!((turntable.water_release() - 0.0).abs() < 1e-6);
        turntable.written = 40; // t = 0.4: still before the water window
        assert!((turntable.water_release() - 0.0).abs() < 1e-6);
        turntable.written = 70; // t = 0.7: mid-release
        let mid = turntable.water_release();
        assert!(mid > 0.3 && mid < 1.0, "mid-release is {mid}");
        turntable.written = 100; // the last frame: the full inventory
        assert!((turntable.water_release() - 1.0).abs() < 1e-6);
        // Without a target there is nothing to release.
        turntable.end = None;
        assert!((turntable.water_release() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_dust_washes_out_without_a_flash() {
        // A dusty world turning toward a clear one used to snap its dust at
        // the halfway point, flashing the sky in a single frame. The dust now
        // eases: consecutive frames across the old snap point barely differ.
        let dusty = PlanetFile {
            // No override: follow the physics, and thin air lifts the dust.
            pressure_override: Some(0.0064),
            ..Default::default()
        };
        let mut clear = dusty.clone();
        clear.dust_override = Some(0.0);
        clear.pressure_override = Some(1.2);
        let dust = |t: f32| {
            lerp_planets(&dusty, &clear, t)
                .dust_override
                .expect("dust eases")
        };
        // Across the old halfway snap the dust changes by a sliver, not all.
        let before = dust(0.49);
        let after = dust(0.51);
        assert!((before - after).abs() < 0.05, "{before} then {after}");
        // It still starts dusty and ends clear.
        assert!(dust(0.0) > 0.9, "starts dusty, got {}", dust(0.0));
        assert!(dust(1.0) < 0.01, "ends clear, got {}", dust(1.0));
    }
}
