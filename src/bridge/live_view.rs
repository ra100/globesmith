//! The planet drawn by Blender itself, in its viewport and with its GPU: the app
//! sends the planet's fields and its own shader, translated, as files, and the
//! uniforms for every view that Blender asks for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use base64::Engine;
use half::f16;
use serde::{Deserialize, Serialize, Serializer};

use crate::atmosphere::{Atmosphere, Table, Tables};
use crate::blender_shader::{self, OPEN_ARRAY_LENGTH};
use crate::fields::{self, Ground, Weather};
use crate::gpu::GpuContext;
use crate::history::{Rebuild, rebuild_between};
use crate::planet_file::PlanetFile;
use crate::plates::PlateGpu;
use crate::preview::elsewhere::{Version, ViewUniforms};
use crate::preview::{DEFAULT_PREVIEW_SIZE, PreviewUniforms, plate_motion_bytes};
use crate::rivers::{MeshCache, RiverMap};
use crate::scene;

use super::LinkedCamera;

/// The widest view that Blender may ask for, in pixels.
const LARGEST_VIEW: u32 = 16384;

/// Bindings of `preview_cubemap.wgsl`.
mod binding {
    pub const HEIGHT: u32 = 1;
    pub const WIND: u32 = 3;
    pub const CLOUD_MASS: u32 = 4;
    pub const CLOUD_GEOMETRY: u32 = 5;
    pub const PLATES: u32 = 6;
    pub const WEATHER_SYSTEMS: u32 = 7;
    pub const AIR_TABLES: [u32; 3] = [8, 9, 10];
    pub const RIVERS: u32 = 11;
    pub const DETAIL: u32 = 12;
    pub const DETAIL_PAGES: u32 = 13;
}

/// A file for Blender that is deleted once nobody needs it. No two have the same
/// path, so that Blender knows what it has loaded.
#[derive(Debug)]
struct SentFile(PathBuf);

impl SentFile {
    fn new(folder: &Path, bytes: &[u8]) -> Result<Arc<Self>, String> {
        static WRITTEN: AtomicU64 = AtomicU64::new(0);
        let number = WRITTEN.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!("live-{number}.bin"));
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Arc::new(Self(path)))
    }
}

impl Drop for SentFile {
    fn drop(&mut self) {
        // At the latest it goes with its folder.
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Serialize for SentFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

/// Texels of a picture or of a cube's faces, row after row.
#[derive(Debug, Clone, Serialize)]
struct Texture {
    file: Arc<SentFile>,
    size: [u32; 2],
    faces: u32,
    /// Blender's name for it.
    format: &'static str,
}

fn half_floats<'a>(values: impl IntoIterator<Item = &'a f32>) -> Vec<u8> {
    let halves = values.into_iter().map(|&value| f16::from_f32(value));
    halves.flat_map(f16::to_le_bytes).collect()
}

impl Texture {
    fn cube(folder: &Path, side: u32, format: &'static str, texels: &[u8]) -> Result<Self, String> {
        Ok(Self {
            file: SentFile::new(folder, texels)?,
            size: [side; 2],
            faces: 6,
            format,
        })
    }

    fn table(folder: &Path, table: &Table) -> Result<Self, String> {
        Ok(Self {
            file: SentFile::new(folder, &half_floats(table.texels.as_flattened()))?,
            size: table.size,
            faces: 1,
            format: "RGBA16F",
        })
    }
}

/// The ground as Blender gets it.
struct SentGround {
    ground: Ground,
    height: Texture,
    rivers: Texture,
    plates: Arc<SentFile>,
}

impl SentGround {
    fn new(ground: Ground, folder: &Path) -> Result<Arc<Self>, String> {
        let heights = half_floats(ground.terrain.faces.iter().flatten());
        let (side, rivers) = ground.rivers.as_ref().map_or_else(
            || (1, vec![[0; 4]; 6]),
            |map| (RiverMap::RESOLUTION as u32, map.faces.concat()),
        );
        let (seed, strength) = ground.plate_warp;
        let mut plates = plate_motion_bytes(&ground.plates, seed, strength);
        if ground.plates.len() > OPEN_ARRAY_LENGTH {
            return Err("too many plates for Blender".to_owned());
        }
        let missing = OPEN_ARRAY_LENGTH - ground.plates.len().max(1);
        plates.resize(plates.len() + missing * size_of::<PlateGpu>(), 0);
        Ok(Arc::new(Self {
            height: Texture::cube(folder, ground.terrain.resolution, "R16F", &heights)?,
            rivers: Texture::cube(folder, side, "RGBA8", rivers.as_flattened())?,
            plates: SentFile::new(folder, &plates)?,
            ground,
        }))
    }
}

/// The fields of one planet, on their way to Blender.
pub(super) struct Fields {
    planet: PlanetFile,
    ground: Arc<SentGround>,
    wind: Texture,
    clouds: [Texture; 2],
}

/// Whether Blender needs other fields to show `planet`.
pub(super) fn outdated(fields: Option<&Arc<Fields>>, planet: &PlanetFile) -> bool {
    fields.is_none_or(|fields| rebuild_between(&fields.planet, planet) != Rebuild::View)
}

/// Makes the fields of `planet` from what it shares with those made `before`.
/// None once `cancel` is set.
pub(super) fn make_fields(
    gpu: &GpuContext,
    planet: &PlanetFile,
    before: Option<&Arc<Fields>>,
    meshes: &MeshCache,
    folder: &Path,
    cancel: &AtomicBool,
) -> Result<Option<Arc<Fields>>, String> {
    let kept = before
        .filter(|before| rebuild_between(&before.planet, planet) != Rebuild::Terrain)
        .map(|before| Arc::clone(&before.ground));
    let ground = match kept {
        Some(ground) => ground,
        None => match Ground::new(gpu, planet, DEFAULT_PREVIEW_SIZE, meshes, cancel)? {
            Some(ground) => SentGround::new(ground, folder)?,
            None => return Ok(None),
        },
    };
    let weather = Weather::new(gpu, planet, &ground.ground.terrain)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let cube =
        |side, texels: Vec<f32>| Texture::cube(folder, side, "RGBA16F", &half_floats(&texels));
    let Weather { wind, clouds, .. } = &weather;
    Ok(Some(Arc::new(Fields {
        planet: planet.clone(),
        ground,
        wind: cube(wind.resolution, wind.read_wind(gpu))?,
        clouds: [
            cube(clouds.resolution, clouds.read_mass(gpu))?,
            cube(clouds.resolution, clouds.read_geometry(gpu))?,
        ],
    })))
}

/// The message with all that Blender draws the planet from, except its views.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Live {
    planet: Arc<SentFile>,
    /// Draws the clouds of a view ahead of the planet, if it has any.
    columns: Option<Arc<SentFile>>,
    textures: HashMap<u32, Texture>,
    buffers: HashMap<u32, Arc<SentFile>>,
}

/// Works out [`Live`] messages and keeps what the next one shares with the last.
pub(super) struct LiveSender {
    folder: PathBuf,
    /// The fields that Blender has, and the settings it draws them with.
    sent: Option<(Arc<Fields>, PlanetFile)>,
    planet_programs: HashMap<Version, Arc<SentFile>>,
    columns_program: Option<Arc<SentFile>>,
    air: Option<(Atmosphere, [Texture; 3])>,
    systems: Option<(Vec<u8>, Arc<SentFile>)>,
    no_detail: Option<(Texture, Arc<SentFile>)>,
    /// The last two messages: Blender may still be reading the files of the
    /// first of them.
    messages: [Option<Live>; 2],
}

impl LiveSender {
    pub(super) fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            sent: None,
            planet_programs: HashMap::new(),
            columns_program: None,
            air: None,
            systems: None,
            no_detail: None,
            messages: [None, None],
        }
    }

    /// The settings that `fields` can show: those of the app, or the former ones
    /// while fields for the app's are being made.
    fn shown_with(&self, fields: &Arc<Fields>, shown: &PlanetFile) -> PlanetFile {
        if !outdated(Some(fields), shown) {
            return shown.clone();
        }
        self.sent
            .as_ref()
            .filter(|(sent, _)| Arc::ptr_eq(sent, fields))
            .map_or_else(|| fields.planet.clone(), |(_, planet)| planet.clone())
    }

    /// The next message, with the uniforms that belong to it. None if Blender is
    /// up to date.
    pub(super) fn next(
        &mut self,
        fields: &Arc<Fields>,
        shown: &PlanetFile,
    ) -> Result<Option<(Live, LiveUniforms)>, String> {
        let planet = self.shown_with(fields, shown);
        let up_to_date = self
            .sent
            .as_ref()
            .is_some_and(|(sent, former)| Arc::ptr_eq(sent, fields) && *former == planet);
        if up_to_date {
            return Ok(None);
        }
        let derived = scene::derived(&planet);
        let mut uniforms =
            scene::preview_uniforms(&planet, &derived, Some(fields::snapshot(&planet)));
        uniforms.view_mode = 0;
        let ground = &fields.ground;
        let systems = fields::weather_systems(&planet, &ground.ground.terrain);
        let version = Version::new(&uniforms, systems.strength() > 0.0);
        let columns = version
            .draws_columns()
            .then(|| self.columns_program())
            .transpose()?;
        let mut textures = HashMap::from([
            (binding::HEIGHT, ground.height.clone()),
            (binding::RIVERS, ground.rivers.clone()),
            (binding::WIND, fields.wind.clone()),
            (binding::CLOUD_MASS, fields.clouds[0].clone()),
            (binding::CLOUD_GEOMETRY, fields.clouds[1].clone()),
        ]);
        let air = self.air_tables(&uniforms)?;
        textures.extend(binding::AIR_TABLES.into_iter().zip(air));
        let (atlas, pages) = self.no_detail()?;
        textures.insert(binding::DETAIL, atlas);
        let live = Live {
            planet: self.planet_program(version)?,
            columns,
            textures,
            buffers: HashMap::from([
                (binding::PLATES, Arc::clone(&ground.plates)),
                (
                    binding::WEATHER_SYSTEMS,
                    self.systems_file(bytemuck::bytes_of(&systems))?,
                ),
                (binding::DETAIL_PAGES, pages),
            ]),
        };
        self.messages.swap(0, 1);
        self.messages[1] = Some(live.clone());
        self.sent = Some((Arc::clone(fields), planet.clone()));
        let uniforms = LiveUniforms {
            planet,
            uniforms,
            draws_columns: version.draws_columns(),
        };
        Ok(Some((live, uniforms)))
    }

    fn program(&self, wgsl: &str, entry_point: &str) -> Result<Arc<SentFile>, String> {
        let program = blender_shader::translate(wgsl, entry_point)?;
        let json = serde_json::to_vec(&program).map_err(|e| e.to_string())?;
        SentFile::new(&self.folder, &json)
    }

    fn planet_program(&mut self, version: Version) -> Result<Arc<SentFile>, String> {
        if let Some(program) = self.planet_programs.get(&version) {
            return Ok(Arc::clone(program));
        }
        let program = self.program(&version.planet_source(), "fs_layers")?;
        self.planet_programs.insert(version, Arc::clone(&program));
        Ok(program)
    }

    fn columns_program(&mut self) -> Result<Arc<SentFile>, String> {
        let program = match &self.columns_program {
            Some(program) => Arc::clone(program),
            None => self.program(
                &crate::preview::elsewhere::columns_source(),
                "fs_cloud_columns",
            )?,
        };
        self.columns_program = Some(Arc::clone(&program));
        Ok(program)
    }

    fn air_tables(&mut self, uniforms: &PreviewUniforms) -> Result<[Texture; 3], String> {
        let atmosphere = Atmosphere::from_uniforms(uniforms);
        if let Some((_, tables)) = self.air.as_ref().filter(|(air, _)| *air == atmosphere) {
            return Ok(tables.clone());
        }
        let tables = Tables::new(&atmosphere);
        let textures = [
            Texture::table(&self.folder, &tables.transmittance)?,
            Texture::table(&self.folder, &tables.multiple_scattering)?,
            Texture::table(&self.folder, &tables.skylight)?,
        ];
        self.air = Some((atmosphere, textures.clone()));
        Ok(textures)
    }

    fn systems_file(&mut self, bytes: &[u8]) -> Result<Arc<SentFile>, String> {
        if let Some((_, file)) = self.systems.as_ref().filter(|(former, _)| former == bytes) {
            return Ok(Arc::clone(file));
        }
        let file = SentFile::new(&self.folder, bytes)?;
        self.systems = Some((bytes.to_vec(), Arc::clone(&file)));
        Ok(file)
    }

    /// An empty atlas and page table: only the app has the fine terrain so far.
    fn no_detail(&mut self) -> Result<(Texture, Arc<SentFile>), String> {
        if let Some(detail) = &self.no_detail {
            return Ok(detail.clone());
        }
        let atlas = Texture {
            file: SentFile::new(&self.folder, &[0; 2])?,
            size: [1, 1],
            faces: 1,
            format: "R16F",
        };
        let pages = SentFile::new(&self.folder, &vec![0; 4 * (1 + OPEN_ARRAY_LENGTH)])?;
        self.no_detail = Some((atlas.clone(), Arc::clone(&pages)));
        Ok((atlas, pages))
    }
}

/// The uniforms of the planet that Blender draws, as the app would see it.
pub(super) struct LiveUniforms {
    planet: PlanetFile,
    uniforms: PreviewUniforms,
    draws_columns: bool,
}

/// A view that Blender is about to draw.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(super) struct ViewRequest {
    /// Comes back with the answer.
    pub(super) number: u64,
    camera: LinkedCamera,
    /// Pixels along one side of the square around the view.
    size: u32,
}

/// Uniforms for [`ViewRequest`], base64 of the bytes that the shader reads.
#[derive(Debug, Serialize)]
pub(super) struct View {
    number: u64,
    /// None while there is nothing to draw.
    planet: Option<String>,
    columns: Option<String>,
    margin: u32,
}

impl ViewRequest {
    pub(super) fn answer(&self, live: Option<&LiveUniforms>) -> View {
        let uniforms = live
            .filter(|_| (1..=LARGEST_VIEW).contains(&self.size))
            .zip(self.camera.framed())
            .map(|(live, framed)| {
                let mut uniforms = live.uniforms;
                scene::look_through(&mut uniforms, &live.planet, &framed.camera, framed.star);
                (ViewUniforms::new(&uniforms, self.size), live.draws_columns)
            });
        let encoded = |uniforms: &PreviewUniforms| {
            base64::engine::general_purpose::STANDARD.encode(bytemuck::bytes_of(uniforms))
        };
        View {
            number: self.number,
            planet: uniforms.as_ref().map(|(view, _)| encoded(&view.planet)),
            columns: uniforms
                .as_ref()
                .filter(|(_, draws_columns)| *draws_columns)
                .map(|(view, _)| encoded(&view.columns)),
            margin: uniforms.map_or(0, |(view, _)| view.margin),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version_of(planet: &PlanetFile) -> Version {
        let uniforms = scene::preview_uniforms(
            planet,
            &scene::derived(planet),
            Some(fields::snapshot(planet)),
        );
        Version::new(&uniforms, planet.cloud_synthesis > 0.0)
    }

    #[test]
    fn blender_can_declare_all_that_the_planets_shader_reads() {
        let translate = |wgsl: &str, entry_point: &str| {
            blender_shader::translate(wgsl, entry_point).expect("a program")
        };
        let bindings = |program: &blender_shader::Program| {
            let mut bindings: Vec<_> = program.resources.iter().map(|r| r.binding).collect();
            bindings.sort_unstable();
            bindings
        };
        for preset in ["EARTH", "MARS", "JUPITER"] {
            let version = version_of(&crate::presets::preset_file(preset));
            let program = translate(&version.planet_source(), "fs_layers");
            assert_eq!(program.outputs.len(), 3, "{preset}");
            // Those that `LiveSender` sends, the uniforms and the cloud columns.
            assert!(bindings(&program).iter().all(|&b| b < 16 && b != 2));
            assert_eq!(program.typedefs.matches("struct Uniforms").count(), 1);
        }
        let columns = translate(
            &crate::preview::elsewhere::columns_source(),
            "fs_cloud_columns",
        );
        assert_eq!(columns.outputs.len(), 2);
    }
}
