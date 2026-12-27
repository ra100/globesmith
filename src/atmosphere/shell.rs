//! The air as a shell around a globe in another renderer.
//!
//! What a ray through the whole atmosphere picks up depends on four numbers
//! only, so one picture holds it all: `blender_addon/air.py` looks it up on a
//! sphere around the planet. Values are radiance per unit of the star's
//! irradiance above the air, for white starlight.
//!
//! Every ray is described at its lowest point, on the ground or, past the
//! planet's edge, in the air:
//! - the path: 0 to 1 from straight down to the edge, then on to the top of
//!   the shell,
//! - the sine of the star's elevation there,
//! - how far the star stands from the ray's own vertical plane.

use super::{
    AEROSOL_ASYMMETRY, Atmosphere, DUST_ASYMMETRY, Rgb, SKYLIGHT_LOWEST_SUN, Table, Tables,
    henyey_greenstein, steps,
};
use crate::air_layers::Haze;
use crate::preview::PreviewUniforms;

/// Paths that end on the ground, and as many that pass the planet's edge.
const PATHS: u32 = 64;
const ELEVATIONS: u32 = 64;
const TURNS: u32 = 8;
/// Rows of a block that holds one line of values; wide enough for the smooth
/// interpolation of other programs to stay inside.
const LINE_ROWS: u32 = 4;
const STEPS: u32 = 24;

pub const WIDTH: u32 = 2 * PATHS * TURNS;
pub const HEIGHT: u32 = 2 * ELEVATIONS + 2 * LINE_ROWS;

/// Everything that sets the look of the shell; equal values look the same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shell {
    pub air: Atmosphere,
    pub haze: Haze,
}

/// A ray by its lowest point.
#[derive(Clone, Copy)]
struct Ray {
    altitude: f32,
    /// Sine of its elevation there; 0 past the planet's edge.
    up: f32,
    hits_ground: bool,
}

impl Shell {
    pub fn from_uniforms(uniforms: &PreviewUniforms) -> Self {
        Self {
            air: Atmosphere::from_uniforms(uniforms),
            haze: Haze {
                opacity: uniforms.haze,
                tint: uniforms.haze_tint,
            },
        }
    }

    /// Whether there is anything to see.
    pub fn is_visible(&self) -> bool {
        self.air.height > 0.0 && (self.air.is_visible() || self.haze.opacity > 0.0)
    }

    /// Height of the shell in planet radii.
    pub fn height(&self) -> f32 {
        let haze = if self.haze.opacity > 0.0 {
            let (scale_height, top) = self.haze.shape(self.air.scale_height());
            top - 1.0 + 4.0 * scale_height
        } else {
            0.0
        };
        self.air.height.max(haze)
    }

    /// Rows of RGBA, [`WIDTH`] by [`HEIGHT`], from the top:
    /// 1. light scattered toward the viewer, except by aerosols,
    /// 2. the same by aerosols, to be multiplied by their phase function,
    /// 3. the light that the shell lets through, by path,
    /// 4. the sky's mean radiance seen from the ground, by star elevation.
    pub fn picture(&self) -> Table {
        let tables = Tables::new(&self.air);
        let mut texels = vec![[0.0, 0.0, 0.0, 1.0]; (WIDTH * HEIGHT) as usize];
        let mut put = |x: u32, y: u32, [r, g, b]: Rgb| {
            texels[(y * WIDTH + x) as usize] = [r, g, b, 1.0];
        };
        for path in 0..2 * PATHS {
            let ray = self.ray(path);
            for row in 0..ELEVATIONS {
                let sun = elevation(row, ELEVATIONS);
                for turn in 0..TURNS {
                    // Cosine of the angle between the ray and the star.
                    let across = ((1.0 - ray.up * ray.up) * (1.0 - sun * sun))
                        .max(0.0)
                        .sqrt();
                    let around = 2.0 * turn as f32 / (TURNS - 1) as f32 - 1.0;
                    let toward_sun = -ray.up * sun + around * across;
                    let (scattered, aerosol) = self.scattered(&tables, ray, sun, toward_sun);
                    let x = turn * 2 * PATHS + path;
                    put(x, row, scattered);
                    put(x, ELEVATIONS + row, aerosol);
                }
            }
            let left = self.transmittance(ray);
            for row in 0..LINE_ROWS {
                put(path, 2 * ELEVATIONS + row, left);
            }
            let sun = elevation(path, 2 * PATHS);
            let x = (sun - SKYLIGHT_LOWEST_SUN) / (1.0 - SKYLIGHT_LOWEST_SUN);
            let sky = if sun < SKYLIGHT_LOWEST_SUN {
                [0.0; 3]
            } else {
                tables
                    .skylight
                    .sample(x, 0.0)
                    .map(|irradiance| irradiance * std::f32::consts::FRAC_1_PI)
            };
            for row in 0..LINE_ROWS {
                put(path, 2 * ELEVATIONS + LINE_ROWS + row, sky);
            }
        }
        Table {
            size: [WIDTH, HEIGHT],
            texels,
        }
    }

    fn ray(&self, path: u32) -> Ray {
        let place = (path % PATHS) as f32 / (PATHS - 1) as f32;
        if path < PATHS {
            Ray {
                altitude: 0.0,
                up: (1.0 - place).powi(2),
                hits_ground: true,
            }
        } else {
            Ray {
                altitude: self.height() * place * place,
                up: 0.0,
                hits_ground: false,
            }
        }
    }

    /// Length of the ray's upper part inside the air.
    fn length(&self, ray: Ray) -> f32 {
        if ray.altitude >= self.air.height {
            0.0
        } else {
            self.air.distance_to_top(ray.altitude, ray.up)
        }
    }

    /// Share of what lies behind the haze that it hides, on a slanted path.
    fn haze_cover(&self, ray: Ray) -> f32 {
        let depth = self.haze.optical_depth();
        let (h, _) = self.haze.shape(self.air.scale_height());
        if depth <= 0.0 {
            return 0.0;
        }
        let chord = (std::f32::consts::TAU / h).sqrt();
        let slant = if ray.hits_ground {
            depth / ray.up.max(2.0 / chord)
        } else {
            depth * chord * (-ray.altitude / h).exp()
        };
        1.0 - (-slant).exp()
    }

    fn transmittance(&self, ray: Ray) -> Rgb {
        let mut depth = [0.0f32; 3];
        for (start, end) in steps(STEPS, self.length(ray)) {
            let height = Atmosphere::altitude_along(ray.altitude, ray.up, 0.5 * (start + end));
            let extinction = self.air.medium(height).extinction;
            for i in 0..3 {
                depth[i] += extinction[i] * (end - start);
            }
        }
        // Past the edge the ray leaves through as much air as it came through.
        let halves = if ray.hits_ground { 1.0 } else { 2.0 };
        let clear = 1.0 - self.haze_cover(ray);
        depth.map(|depth| (-depth * halves).exp() * clear)
    }

    /// Light that the shell sends along `ray` to its viewer, and the part of it
    /// from aerosols before their phase function.
    fn scattered(&self, tables: &Tables, ray: Ray, sun: f32, toward_sun: f32) -> (Rgb, Rgb) {
        let rayleigh = 3.0 / (16.0 * std::f32::consts::PI) * (1.0 + toward_sun * toward_sun);
        let dust = henyey_greenstein(toward_sun, DUST_ASYMMETRY);
        let mut light = [0.0f32; 3];
        let mut aerosol = [0.0f32; 3];
        let mut pass = |distance: f32, length: f32| {
            let height = Atmosphere::altitude_along(ray.altitude, ray.up, distance.abs());
            // `distance` counts toward the viewer, against the ray.
            let sun_there = ((1.0 + ray.altitude) * sun - distance * toward_sun) / (1.0 + height);
            let medium = self.air.medium(height);
            let sunlight = self.air.sunlight(&tables.transmittance, height, sun_there);
            let ambient = tables.multiple_scattering.sample(
                0.5 * sun_there + 0.5,
                (height / self.air.height).max(0.0).sqrt(),
            );
            for i in 0..3 {
                let left = (-medium.extinction[i] * length).exp();
                let share = (1.0 - left) / medium.extinction[i].max(1.0e-9);
                let source = sunlight[i] * (medium.rayleigh[i] * rayleigh + medium.dust[i] * dust)
                    + ambient[i] * medium.scattering(i);
                light[i] = light[i] * left + source * share;
                aerosol[i] = aerosol[i] * left + sunlight[i] * medium.aerosol * share;
            }
        };
        let upper: Vec<_> = steps(STEPS, self.length(ray)).collect();
        if !ray.hits_ground {
            for &(start, end) in upper.iter().rev() {
                pass(-0.5 * (start + end), end - start);
            }
        }
        for &(start, end) in &upper {
            pass(0.5 * (start + end), end - start);
        }
        let cover = self.haze_cover(ray);
        if cover > 0.0 {
            let deck = self.haze_light(ray, sun, toward_sun);
            for i in 0..3 {
                light[i] = light[i] * (1.0 - cover) + deck[i] * cover;
                aerosol[i] *= 1.0 - cover;
            }
        }
        (light, aerosol)
    }

    /// `composite_haze` in preview_cubemap.wgsl, without the cloud pattern.
    fn haze_light(&self, ray: Ray, sun: f32, toward_sun: f32) -> Rgb {
        const VENUS: Rgb = [0.88, 0.77, 0.53];
        const TITAN: Rgb = [0.50, 0.25, 0.055];
        let mix = |a: f32, b: f32| a + (b - a) * self.haze.tint;
        let (_, top) = self.haze.shape(self.air.scale_height());
        // The preview draws ground and air brighter than the haze by this much.
        const AIR_EXPOSURE: f32 = 1.5;
        // The visible globe is the sphere where the haze turns opaque. The ray
        // enters it this far from the point nearest to the planet's middle.
        let nearest = if ray.hits_ground {
            (1.0 - ray.up * ray.up).sqrt()
        } else {
            1.0 + ray.altitude
        };
        let depth = (top * top - nearest * nearest).max(0.0).sqrt();
        let from_lowest = depth - ray.up;
        let radius = top.max(nearest);
        let sun = ((1.0 + ray.altitude) * sun - from_lowest * toward_sun) / radius;
        let facing = depth / radius;
        let twilight = (2.0 * (top - 1.0)).sqrt() * 0.6;
        let above = ((sun + twilight) / (1.5 * twilight).max(1.0e-6)).clamp(0.0, 1.0);
        let lit = 0.5
            * (sun + (sun * sun + twilight * twilight * 0.25).sqrt())
            * above
            * above
            * (3.0 - 2.0 * above);
        let darkening = mix(0.92, 0.80);
        let forward = 1.0 + 0.8 * toward_sun.max(0.0).powi(2);
        let brightness = lit.max(0.0).powf(darkening) * facing.max(0.12).powf(darkening - 1.0)
            / (AIR_EXPOSURE * std::f32::consts::PI);
        std::array::from_fn(|i| mix(VENUS[i], TITAN[i]) * brightness * forward)
    }
}

/// Sine of the star's elevation in place `index` of `count`, crowded around
/// the day-night line.
fn elevation(index: u32, count: u32) -> f32 {
    let place = 2.0 * index as f32 / (count - 1) as f32 - 1.0;
    place * place.abs()
}

/// Asymmetry of the aerosols' phase function, for whoever reads the picture.
pub const PHASE_ASYMMETRY: f32 = AEROSOL_ASYMMETRY;

#[cfg(test)]
mod tests {
    use super::*;

    fn earth() -> Shell {
        Shell {
            air: Atmosphere {
                density: 1.0,
                height: 96.0 / 6371.0,
                radius_km: 6371.0,
                dust: 0.0,
                ozone: 1.0,
                rayleigh: 1.0,
                methane: 0.0,
            },
            haze: Haze::default(),
        }
    }

    fn at(picture: &Table, x: u32, y: u32) -> [f32; 4] {
        picture.texels[(y * WIDTH + x) as usize]
    }

    #[test]
    fn the_shell_is_blue_by_day_red_at_dusk_and_dark_at_night() {
        let started = std::time::Instant::now();
        let picture = earth().picture();
        println!("{:?}", started.elapsed());
        assert!(
            picture
                .texels
                .iter()
                .flatten()
                .all(|value| value.is_finite() && *value >= 0.0)
        );
        // Straight down at noon: a thin blue veil, and most light comes through.
        let [red, _, blue, _] = at(&picture, 0, ELEVATIONS - 1);
        assert!(blue > 3.0 * red && blue < 0.05, "{red} {blue}");
        let [red, _, blue, _] = at(&picture, 0, 2 * ELEVATIONS);
        assert!(red > 0.9 && (0.7..0.85).contains(&blue), "{red} {blue}");
        // Along the ground almost nothing blue is left.
        let [red, _, blue, _] = at(&picture, PATHS - 1, 2 * ELEVATIONS);
        assert!(red > 10.0 * blue, "{red} {blue}");
        // Nothing at midnight, and all of the light at the top of the shell.
        assert_eq!(at(&picture, 0, 0)[..3], [0.0; 3]);
        let [red, green, blue, _] = at(&picture, 2 * PATHS - 1, 2 * ELEVATIONS);
        assert!(red.min(green).min(blue) > 0.999);
    }

    #[test]
    fn haze_hides_the_ground_of_venus() {
        let shell = Shell {
            haze: Haze {
                opacity: 1.0,
                tint: 0.0,
            },
            ..earth()
        };
        let picture = shell.picture();
        assert!(at(&picture, 0, 2 * ELEVATIONS)[0] < 0.01);
        // As bright as its color under the star overhead.
        let [red, _, blue, _] =
            at(&picture, 0, ELEVATIONS - 1).map(|v| v * 1.5 * std::f32::consts::PI);
        assert!(
            (0.8..1.0).contains(&red) && (0.45..0.65).contains(&blue),
            "{red} {blue}"
        );
        assert!(shell.height() >= earth().height());
    }
}
