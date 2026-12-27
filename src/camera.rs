//! The preview's camera, as `look` in preview_cubemap.wgsl aims it.
//!
//! From far away every ray runs along the view, and the planet shows half of
//! its ground. Close to the planet it shows a cap, and the sun can stand right
//! at its edge. The planet's edge keeps its place in the picture at every
//! distance: coming closer widens the angle of view.

/// Heights over the ground in planet radii to choose from; the highest stands
/// for a camera infinitely far away.
pub const LOWEST: f32 = 0.05;
pub const FAR: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// Distance from the planet's centre in its radii; 0 is far away.
    pub distance: f32,
    pub zoom: f32,
    pub pan: [f32; 2],
    /// Unit vector opposite to where a near camera points, in the view's frame,
    /// whose z axis comes from the planet's middle. Without it the camera points
    /// where `pan` moves the planet, which is never away from it.
    pub back: Option<[f32; 3]>,
}

/// Distance from the planet's centre for a height, 0 for a far camera. The
/// camera stays above the air.
pub fn distance(height: f32, air_height: f32) -> f32 {
    if height >= FAR {
        0.0
    } else {
        1.0 + height.max(LOWEST).max(air_height)
    }
}

/// Axes of the smallest turn that takes the z axis to `toward`.
fn turned_axes([x, y, z]: [f32; 3]) -> [[f32; 3]; 3] {
    let share = 1.0 / (1.0 + z).max(1.0e-6);
    [
        [1.0 - x * x * share, -x * y * share, -x],
        [-x * y * share, 1.0 - y * y * share, -y],
        [x, y, z],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let length = v.iter().map(|c| c * c).sum::<f32>().sqrt();
    v.map(|c| c / length)
}

impl Camera {
    /// Tangent of half the planet's apparent size. A far camera sees the sky from
    /// ten radii away.
    fn edge_tangent(&self) -> f32 {
        let distance = if self.distance <= 0.0 {
            10.0
        } else {
            self.distance
        };
        1.0 / (distance * distance - 1.0).max(1.0e-6).sqrt()
    }

    /// The point in the middle of the picture, in planet radii at its edge.
    fn aim(&self) -> [f32; 2] {
        self.pan.map(|pan| -pan / self.zoom)
    }

    /// Unit vector opposite to where the camera points.
    pub fn back(&self) -> [f32; 3] {
        let tangent = self.edge_tangent();
        let [x, y] = self.aim().map(|aim| -aim * tangent);
        self.back.unwrap_or_else(|| normalize([x, y, 1.0]))
    }

    /// Angle that one unit of the picture spans at its middle.
    pub fn scale(&self) -> f32 {
        let tangent = self.edge_tangent();
        if self.back.is_some() {
            return tangent;
        }
        let [x, y] = self.aim();
        tangent / (1.0 + tangent * tangent * (x * x + y * y)).sqrt()
    }

    /// The ground seen at a place in the picture, given from 0 to 1, and how
    /// far it is from the camera in units that make a picture's unit one
    /// planet radius from far away.
    pub fn ground_at(&self, place: [f32; 2]) -> Option<([f32; 3], f32)> {
        let on_plane: [f32; 2] =
            std::array::from_fn(|i| ((place[i] - 0.5) * 2.0 / 0.85 - self.pan[i]) / self.zoom);
        if self.distance <= 0.0 {
            let [x, y] = on_plane;
            let rest = 1.0 - x * x - y * y;
            return (rest > 0.0).then(|| ([x, y, rest.sqrt()], 1.0));
        }
        let [aim_x, aim_y] = self.aim();
        let back = self.back();
        let [right, up, _] = turned_axes(back);
        let scale = self.scale();
        let (u, v) = ((on_plane[0] - aim_x) * scale, (on_plane[1] - aim_y) * scale);
        let ray = normalize(std::array::from_fn(|i| right[i] * u + up[i] * v - back[i]));
        let along = -self.distance * ray[2];
        let closest_squared = self.distance * self.distance * (ray[0] * ray[0] + ray[1] * ray[1]);
        if along <= 0.0 || closest_squared >= 1.0 {
            return None;
        }
        let length = along - (1.0 - closest_squared).sqrt();
        let ground = [
            ray[0] * length,
            ray[1] * length,
            self.distance + ray[2] * length,
        ];
        Some((ground, length * scale))
    }
}

/// A camera anywhere around the planet, as another program places it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// From the planet's centre in planet radii, in the planet's frame.
    pub place: [f32; 3],
    /// Unit vectors in the planet's frame: right, down and back in the picture.
    pub axes: [[f32; 3]; 3],
    /// Tangent of half the angle that the picture's longer side spans, or half
    /// that side in planet radii if the rays are `parallel`.
    pub half_width: f32,
    pub parallel: bool,
}

/// The preview's turn of the planet and its camera, for a [`Placed`] one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aimed {
    /// The view's axes in the planet's frame.
    pub rotation: [[f32; 3]; 3],
    pub camera: Camera,
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

impl Placed {
    /// Closest that a camera may come to the ground, in planet radii.
    const LOWEST: f32 = 0.02;

    /// The camera, lifted over the air if it stands lower.
    pub fn aimed(&self, air_height: f32) -> Aimed {
        // The preview keeps the planet's edge at 0.85 of the way to the border.
        let zoom_of = |unit: f32| unit / (0.85 * self.half_width.max(1.0e-5));
        let on_axes = |v| self.axes.map(|axis| dot(axis, v));
        if self.parallel {
            let zoom = zoom_of(1.0);
            let [x, y, _] = on_axes(self.place);
            return Aimed {
                rotation: self.axes,
                camera: Camera {
                    distance: 0.0,
                    zoom,
                    pan: [-x * zoom, -y * zoom],
                    back: None,
                },
            };
        }
        let length = dot(self.place, self.place).sqrt();
        let above = if length > 1.0e-6 {
            self.place.map(|c| c / length)
        } else {
            self.axes[2]
        };
        let mut camera = Camera {
            distance: length.max(1.0 + air_height.max(Self::LOWEST)),
            zoom: 1.0,
            pan: [0.0; 2],
            back: None,
        };
        // The way out from the planet, as the camera sees it. The preview's view
        // has it for its z axis, turned the least way from the camera's own.
        let out = normalize(on_axes(above));
        let turn = turned_axes(out);
        let rotation = turn.map(|column| {
            std::array::from_fn(|i| (0..3).map(|axis| self.axes[axis][i] * column[axis]).sum())
        });
        camera.zoom = zoom_of(camera.edge_tangent());
        // The least turn the other way.
        camera.back = Some([-out[0], -out[1], out[2]]);
        Aimed { rotation, camera }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(distance: f32, zoom: f32, pan: [f32; 2]) -> Camera {
        Camera {
            distance,
            zoom,
            pan,
            back: None,
        }
    }

    #[test]
    fn the_planets_edge_keeps_its_place() {
        for distance in [0.0, 1.1, 2.0, 9.0] {
            let camera = camera(distance, 1.0, [0.0; 2]);
            assert!(camera.ground_at([0.5 + 0.424, 0.5]).is_some());
            assert!(camera.ground_at([0.5 + 0.426, 0.5]).is_none());
        }
    }

    #[test]
    fn a_distant_camera_sees_what_a_far_one_does() {
        let (far, near) = (
            camera(0.0, 3.0, [0.4, -0.8]),
            camera(3000.0, 3.0, [0.4, -0.8]),
        );
        for place in [[0.2, 0.3], [0.5, 0.5], [0.9, 0.4]] {
            let (a, _) = far.ground_at(place).expect("ground");
            let (b, scale) = near.ground_at(place).expect("ground");
            for i in 0..3 {
                assert!((a[i] - b[i]).abs() < 2.0e-3, "{a:?} {b:?}");
            }
            assert!((scale - 1.0).abs() < 2.0e-3, "{scale}");
        }
    }

    /// Where the ray of `placed` through a place in the picture meets the ground.
    fn hit(placed: &Placed, place: [f32; 2]) -> Option<[f32; 3]> {
        let [u, v] = place.map(|p| (p - 0.5) * 2.0 * placed.half_width);
        let [right, down, back] = placed.axes;
        let side = |i: usize| right[i] * u + down[i] * v;
        let (start, ray): ([f32; 3], [f32; 3]) = if placed.parallel {
            (
                std::array::from_fn(|i| placed.place[i] + side(i)),
                back.map(|c| -c),
            )
        } else {
            (
                placed.place,
                normalize(std::array::from_fn(|i| side(i) - back[i])),
            )
        };
        let along = -dot(start, ray);
        let rest = 1.0 - (dot(start, start) - along * along);
        (rest > 0.0 && along > 0.0)
            .then(|| std::array::from_fn(|i| start[i] + ray[i] * (along - rest.sqrt())))
    }

    #[test]
    fn a_placed_camera_sees_the_same_ground() {
        let back = normalize([0.35, -0.5, 0.8]);
        let right = normalize([0.8, 0.3, -0.1625]);
        let [a, b, c] = back;
        let [x, y, z] = right;
        let down = [b * z - c * y, c * x - a * z, a * y - b * x];
        let far = back.map(|c| c * 4.0);
        let aside: [f32; 3] = std::array::from_fn(|i| back[i] * 1.2 + right[i] * 0.35);
        for (place, half_width, parallel) in [
            (far, 0.4, false),
            (aside, 0.7, false),
            (aside, 0.05, false),
            (aside, 1.3, true),
            // Along the horizon, and away from the planet but for the lower corner.
            (right.map(|c| c * 1.05), 1.5, false),
            (
                std::array::from_fn(|i| right[i] * 1.05 - back[i] * 0.2),
                1.5,
                false,
            ),
        ] {
            let placed = Placed {
                place,
                axes: [right, down, back],
                half_width,
                parallel,
            };
            let Aimed { rotation, camera } = placed.aimed(0.01);
            let mut seen = 0;
            for spot in [[0.5, 0.5], [0.3, 0.45], [0.62, 0.8], [0.05, 0.1]] {
                let ground = camera.ground_at(spot).map(|(ground, _)| ground);
                let expected = hit(&placed, spot);
                assert_eq!(ground.is_some(), expected.is_some(), "{placed:?} {spot:?}");
                let (Some(ground), Some(expected)) = (ground, expected) else {
                    continue;
                };
                seen += 1;
                for i in 0..3 {
                    let turned: f32 = (0..3).map(|axis| rotation[axis][i] * ground[axis]).sum();
                    assert!((turned - expected[i]).abs() < 2.0e-3, "{placed:?} {spot:?}");
                }
            }
            assert!(seen > 0, "{placed:?}");
        }
    }

    #[test]
    fn a_camera_in_the_air_is_lifted_over_it() {
        let placed = Placed {
            place: [0.0, 0.0, 1.001],
            axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            half_width: 0.5,
            parallel: false,
        };
        assert_eq!(placed.aimed(0.03).camera.distance, 1.03);
    }

    #[test]
    fn a_low_camera_sees_a_small_cap() {
        let camera = camera(1.1, 1.0, [0.0; 2]);
        let (ground, _) = camera.ground_at([0.5 + 0.4245, 0.5]).expect("ground");
        // The horizon lies where the ground's height along the view is 1/D.
        assert!((ground[2] - 1.0 / 1.1).abs() < 0.02, "{ground:?}");
        let length = ground.iter().map(|c| c * c).sum::<f32>();
        assert!((length - 1.0).abs() < 1.0e-4);
    }
}
