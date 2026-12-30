//! The fields that a planet is drawn from, made without the app's window:
//! terrain and rivers first, wind and weather over them.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::cloud_synthesis::{CloudSynthesisGpu, weather_systems_with_storms};
use crate::export::sample_cubemap_height;
use crate::gpu::GpuContext;
use crate::planet_file::PlanetFile;
use crate::plates::PlateGpu;
use crate::rivers::{MeshCache, RiverMap, RiverNetwork};
use crate::scene;
use crate::task::Pacer;
use crate::terrain_compute::{
    DynamicsTextures, TectonicTerrain, TerrainComputePipeline, WindFieldPipeline,
    earth_relative_rotation_rate,
};
use crate::terrain_detail::TileMaker;
use crate::weather::{
    DEFAULT_WEATHER_RESOLUTION, WeatherFieldPipeline, WeatherSnapshot, WeatherTextures,
};

/// Smallest cube face for the wind.
const LEAST_WIND_RESOLUTION: u32 = 192;

/// The solid planet with its rivers.
pub struct Ground {
    pub plates: Vec<PlateGpu>,
    /// Seed and strength of the plates' ragged edges.
    pub plate_warp: (u32, f32),
    pub terrain: TectonicTerrain,
    /// The terrain before rivers shaped it, if any did.
    pub raw: Option<TectonicTerrain>,
    /// None on planets without water.
    pub rivers: Option<RiverMap>,
}

impl Ground {
    /// Makes finer tiles of this ground, which `file` describes.
    pub fn tile_maker(&self, gpu: &GpuContext, file: &PlanetFile) -> TileMaker {
        let derived = scene::derived(file);
        let mut maker = TileMaker::new(gpu, TerrainComputePipeline::new(gpu));
        maker.set_terrain(
            gpu,
            &self.plates,
            scene::terrain_params(file, &derived),
            self.terrain.resolution,
            scene::terrain_sea_level(&derived, file.water_loss),
        );
        maker.set_carving(gpu, self.raw.as_ref(), &self.terrain);
        maker
    }

    /// Makes the ground with `resolution` texels along a cube face. None once
    /// `cancel` is set.
    pub fn new(
        gpu: &GpuContext,
        file: &PlanetFile,
        resolution: u32,
        meshes: &MeshCache,
        cancel: &AtomicBool,
    ) -> Result<Option<Self>, String> {
        let derived = scene::derived(file);
        // The app builds terrain with the terrain-path rounding.
        let sea_level = scene::terrain_sea_level(&derived, file.water_loss);
        let plates = crate::tectonic_history::planet_records(
            &scene::plate_params(file, &derived),
            file.mantle_flow,
            file.geologic_time_myr,
        );
        let params = scene::terrain_params(file, &derived);
        let compute = TerrainComputePipeline::new(gpu);
        let mut terrain = compute.generate_params(gpu, &plates, resolution, &params);
        let rivers = scene::rivers(
            &scene::planet_params(file),
            &derived,
            file.river_valleys,
            file.glaciers,
        );
        let mut river_map = None;
        let mut raw = None;
        if rivers.flow() && !cancel.load(Ordering::Relaxed) {
            // Rivers are the same at every resolution.
            let relief = (resolution != RiverNetwork::RELIEF_RESOLUTION).then(|| {
                compute.generate_params(gpu, &plates, RiverNetwork::RELIEF_RESOLUTION, &params)
            });
            let relief = relief.as_ref().unwrap_or(&terrain);
            let pipeline = WindFieldPipeline::new(gpu)?;
            let winds =
                pollster::block_on(pipeline.prevailing_winds(gpu, relief, sea_level, &rivers))?;
            if cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let mut pacer = Pacer::default();
            let network = pollster::block_on(RiverNetwork::trace(
                meshes,
                relief,
                sea_level,
                &rivers,
                Some(&winds),
                &mut pacer,
            ));
            if let Some(network) = network {
                raw = Some(terrain.clone());
                pollster::block_on(network.carve(&mut terrain, &mut pacer));
                river_map = Some(pollster::block_on(network.map(&mut pacer)));
            }
        }
        Ok((!cancel.load(Ordering::Relaxed)).then_some(Self {
            plates,
            plate_warp: (params.seed, params.warp_strength),
            terrain,
            raw,
            rivers: river_map,
        }))
    }
}

/// Wind and clouds.
pub struct Weather {
    pub snapshot: WeatherSnapshot,
    pub wind: DynamicsTextures,
    pub clouds: WeatherTextures,
}

impl Weather {
    /// Solves the weather over `terrain`.
    pub fn new(
        gpu: &GpuContext,
        file: &PlanetFile,
        terrain: &TectonicTerrain,
    ) -> Result<Self, String> {
        let snapshot = snapshot(file);
        let pipeline = WindFieldPipeline::new(gpu)?;
        let wind = pipeline.create_textures(
            gpu,
            (terrain.resolution / 2).max(LEAST_WIND_RESOLUTION),
            terrain,
            scene::terrain_sea_level(&scene::derived(file), file.water_loss),
        );
        pipeline.generate_gpu(
            gpu,
            terrain,
            &wind,
            snapshot.seed,
            snapshot.ocean_level,
            snapshot.axial_tilt_rad,
            snapshot.season,
            earth_relative_rotation_rate(snapshot.rotation_rate_rad_s),
            snapshot.base_temp_c,
            snapshot.surface_pressure_bar,
            snapshot.wind_scale,
        );
        let solver = WeatherFieldPipeline::new(gpu)?;
        let clouds = solver.create_textures(gpu, DEFAULT_WEATHER_RESOLUTION);
        solver.generate(gpu, snapshot, terrain, &wind, &clouds);
        Ok(Self {
            snapshot,
            wind,
            clouds,
        })
    }
}

/// What the weather of `file` is solved from.
pub fn snapshot(file: &PlanetFile) -> WeatherSnapshot {
    let derived = scene::derived(file);
    let sea_level = scene::sea_level(&derived, file.water_loss);
    scene::weather_snapshot(file, &derived, DEFAULT_WEATHER_RESOLUTION, sea_level)
}

/// The storms and other weather systems that `file` draws into the clouds. Its
/// storm controls count even where the weather was solved for others.
pub fn weather_systems(file: &PlanetFile, terrain: &TectonicTerrain) -> CloudSynthesisGpu {
    let snapshot = snapshot(file);
    weather_systems_with_storms(
        &snapshot,
        file.cloud_synthesis,
        file.storm_intensity,
        |direction| sample_cubemap_height(terrain, direction) < snapshot.ocean_level,
    )
}
