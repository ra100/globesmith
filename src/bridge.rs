//! Live link to Blender: the add-on connects to the running app and gets new
//! maps of the planet whenever it changes.
//!
//! The app listens on this computer only and leaves its port, with a key that a
//! client must send first, in a file that only the user can read. Messages are
//! lines of JSON. The maps themselves are files of a small export in a temporary
//! folder; Blender takes a copy, so a folder only has to last until the next one.
//!
//! All of this runs on threads and a GPU device of its own. The app's window can
//! be hidden or busy without holding up the maps, and the maps never hold up the
//! preview.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::atmosphere::Table;
use crate::atmosphere::shell::Shell;
use crate::camera::Placed;
use crate::export::{self, ExportConfig, ExportLayers, ExportProgress};
use crate::gpu::GpuContext;
use crate::history::SharedHistory;
use crate::layers::Picture;
use crate::openexr_writer::AtomicScanlineExrWriter;
use crate::planet_file::PlanetFile;
use crate::rivers::MeshCache;
use crate::scene;
use crate::settings::{self, Kind, Section};
use crate::weather::DEFAULT_WEATHER_RESOLUTION;

mod live_view;

use crate::terrain_detail::DetailView;
use live_view::{Detail, Fields, Live, LiveSender, LiveUniforms, Tiles, View, ViewRequest};

/// Heights of the maps that Blender can ask for; the first is the quick one.
pub const SIZES: [u32; 3] = [1024, 2048, 4096];
/// Raised when an add-on for the former version cannot talk to the app.
const PROTOCOL: u32 = 7;
const FOLDER_PREFIX: &str = "planet-gen-live-";
const LONGEST_LINE: u64 = 4096;
/// New maps are made once a setting has not moved in Blender for this long.
const MAPS_PAUSE: Duration = Duration::from_millis(400);
/// After this long it has been let go, and the change is one step to undo.
const STEP_PAUSE: Duration = Duration::from_secs(1);
const GREETING_TIMEOUT: Duration = Duration::from_secs(5);
/// Messages are short, so one that does not fit in the socket's buffer for this
/// long means that Blender has stopped reading.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// What the app shows about the link.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkStatus {
    /// Nobody has connected.
    Waiting,
    /// Connected and up to date, with the height of the last maps.
    Current(u32),
    /// Connected, but the app or Blender needs the GPU for something else.
    Paused,
    /// The running step of the maps on their way.
    Working(String),
    Failed(String),
}

/// A message from Blender. Fields that are absent change nothing.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Request {
    key: Option<String>,
    /// Height of the maps in pixels.
    size: Option<u32>,
    /// Blender is rendering and wants the GPU to itself.
    busy: Option<bool>,
    edit: Option<Edit>,
    /// Steps to redo in the app, or to undo if negative.
    history: Option<i32>,
    camera: Option<Camera>,
    picture: Option<PictureRequest>,
    /// Whether Blender draws the planet in its viewport and wants its fields.
    live: Option<bool>,
    view: Option<ViewRequest>,
}

/// The view that the app shows.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Camera {
    /// Its own.
    Own,
    Linked(LinkedCamera),
}

/// Blender's camera. Vectors are in the frame of the maps, as for [`Sun`].
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
struct LinkedCamera {
    /// From the planet's centre, in planet radii.
    place: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    /// Away from what it looks at.
    back: [f32; 3],
    /// Tangents of half the angles that the picture spans across and down, or
    /// half its sides in planet radii if the rays are `parallel`.
    half: [f32; 2],
    parallel: bool,
    /// Unit vector to Blender's sun, which can be turned by hand, or stay behind
    /// when the planet is turned.
    sun: Option<[f32; 3]>,
}

/// Layers of one frame for Blender's compositor.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct PictureRequest {
    frame: i32,
    folder: PathBuf,
    size: [u32; 2],
    /// See [`Picture`], as for `sky`.
    shift: [f32; 2],
    camera: LinkedCamera,
    sky: [[f32; 3]; 3],
    radius: f32,
}

impl PictureRequest {
    fn job(self) -> Result<PictureJob, String> {
        let framed = self.camera.framed().ok_or("the camera shows nothing")?;
        let numbers = self
            .sky
            .as_flattened()
            .iter()
            .chain(&self.shift)
            .chain([&self.radius]);
        if !numbers.copied().all(f32::is_finite) {
            return Err("the camera shows nothing".to_owned());
        }
        Ok(PictureJob {
            frame: self.frame,
            folder: self.folder,
            picture: Picture {
                size: self.size,
                shift: self.shift,
                camera: Placed {
                    half_width: self.camera.half[0],
                    ..framed.camera
                },
                star: framed.star,
                sky: self.sky,
                radius: self.radius,
            },
        })
    }
}

/// A frame that the app is to draw and write.
#[derive(Debug, Clone, PartialEq)]
pub struct PictureJob {
    pub frame: i32,
    pub folder: PathBuf,
    pub picture: Picture,
}

/// Blender's camera for the app's view, and the part of the square view that it
/// frames: width and height from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Framed {
    pub camera: Placed,
    /// Unit vector to the star in the planet's frame, if Blender has one.
    pub star: Option<[f32; 3]>,
    pub frame: [f32; 2],
}

impl LinkedCamera {
    /// None for numbers that make no picture.
    fn framed(&self) -> Option<Framed> {
        let half_width = self.half[0].max(self.half[1]);
        let is_sound = [self.place, self.right, self.up, self.back]
            .as_flattened()
            .iter()
            .chain(&self.half)
            .chain(self.sun.iter().flatten())
            .all(|number| number.is_finite())
            && self.half[0].min(self.half[1]) > 0.0;
        let planet = |[x, y, z]: [f32; 3]| [x, -y, z];
        is_sound.then(|| Framed {
            camera: Placed {
                place: planet(self.place),
                axes: [
                    planet(self.right),
                    planet(self.up.map(|c| -c)),
                    planet(self.back),
                ],
                half_width,
                parallel: self.parallel,
            },
            star: self.sun.map(planet),
            frame: self.half.map(|half| half / half_width),
        })
    }
}

/// Settings changed in Blender.
#[derive(Debug, Deserialize)]
struct Edit {
    /// Comes back with the settings, so that Blender can tell those from before
    /// its change from those after it.
    number: u64,
    /// Applied before `set`.
    preset: Option<String>,
    #[serde(default)]
    set: serde_json::Map<String, serde_json::Value>,
}

/// A message to Blender.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Message<'a> {
    Welcome {
        protocol: u32,
        app: &'a str,
    },
    Controls(Controls),
    Settings(&'a Settings),
    Working {
        step: &'a str,
    },
    Maps(Maps<'a>),
    Light(Light<'a>),
    Failed {
        reason: &'a str,
    },
    /// The layers of a frame are written, or why they are not.
    Drawn(&'a Drawn),
    Live(&'a Live),
    Detail(&'a Detail),
    /// The live view has its fields, and Blender has had the maps for longer.
    UpToDate {},
    View(View),
}

#[derive(Debug, Serialize)]
struct Drawn {
    frame: i32,
    error: Option<String>,
}

/// The controls that Blender offers.
#[derive(Debug, Serialize)]
struct Controls {
    presets: &'static [&'static str],
    sections: Vec<ControlSection>,
}

#[derive(Debug, Serialize)]
struct ControlSection {
    title: &'static str,
    controls: Vec<Control>,
}

#[derive(Debug, Serialize)]
struct Control {
    field: &'static str,
    label: &'static str,
    tip: &'static str,
    unit: &'static str,
    kind: Kind,
    min: f32,
    max: f32,
    digits: usize,
    advanced: bool,
}

/// Where the controls stand.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Settings {
    /// The last change from Blender that is in here.
    edit: u64,
    values: serde_json::Map<String, serde_json::Value>,
    automatic: std::collections::BTreeMap<&'static str, f32>,
    without_effect: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct Maps<'a> {
    folder: &'a Path,
    size: u32,
    /// Whether the planet has clouds. Without them there are no cloud maps.
    clouds: bool,
    seconds: f32,
    /// Sea level in the units of `height.exr` (1 unit is 5 km).
    sea_level: f32,
    radius_km: f32,
    planet: &'a PlanetFile,
}

/// Sun and air, which follow the app at once, without new maps.
#[derive(Debug, Serialize)]
struct Light<'a> {
    #[serde(flatten)]
    sun: Sun,
    air: Option<Air<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
struct Sun {
    /// Unit vector to the star, in the frame of the maps: y points to the top row.
    direction: [f32; 3],
    /// Linear sRGB, brightest channel 1.
    color: [f32; 3],
    /// Width of the disk in radians.
    angle: f32,
}

/// The picture that `atmosphere::shell` describes.
#[derive(Debug, Serialize)]
struct Air<'a> {
    file: &'a Path,
    /// Of the shell, in planet radii.
    height: f32,
}

/// Where Blender finds the app.
#[derive(Debug, Serialize, Deserialize)]
struct Address {
    port: u16,
    key: String,
    /// Folder of the maps.
    folder: PathBuf,
}

struct State {
    /// The settings that the app shows.
    shown: Option<PlanetFile>,
    /// The planet of the maps, older than `shown` if that has the same maps.
    planet: Option<PlanetFile>,
    light: Option<(Sun, Shell)>,
    settings: Option<Settings>,
    /// The planet as Blender changed it, until the app has taken it over.
    edited: Option<PlanetFile>,
    edited_at: Option<Instant>,
    history: SharedHistory,
    camera: Option<Framed>,
    /// Frames that the app has yet to draw, and the answers Blender has yet to get.
    pictures: VecDeque<PictureJob>,
    drawn: VecDeque<Drawn>,
    /// Blender draws the planet in its viewport.
    wants_fields: bool,
    /// Revision whose fields Blender has, or that failed and need not be tried again.
    fields_done: Option<u64>,
    fields: Option<Arc<Fields>>,
    /// What belongs to the fields that Blender has.
    live: Option<LiveUniforms>,
    /// What Blender looked at last, for the fine terrain.
    detail_view: Option<DetailView>,
    /// Counts the planets shown, so that a client knows which one it has.
    revision: u64,
    size: u32,
    connected: bool,
    /// The app is closing.
    closed: bool,
    app_busy: bool,
    blender_busy: bool,
    status: LinkStatus,
    /// Stops the maps being made.
    cancel: Arc<AtomicBool>,
}

impl State {
    /// The maps being made are not wanted any more.
    fn drop_work(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Follows `planet`. Its maps are only made again if they change.
    fn show(&mut self, planet: &PlanetFile) {
        if self.shown.as_ref() == Some(planet) {
            return;
        }
        self.shown = Some(planet.clone());
        self.light = Some(light(planet));
        self.settings = Some(Settings {
            edit: self.settings.as_ref().map_or(0, |settings| settings.edit),
            values: settings::values(planet),
            automatic: settings::automatic(planet).into(),
            without_effect: settings::without_effect(planet),
        });
        if !self
            .planet
            .as_ref()
            .is_some_and(|shown| same_maps(shown, planet))
        {
            self.planet = Some(planet.clone());
            self.revision += 1;
            self.drop_work();
        }
    }

    /// Changes the planet as Blender asks.
    fn edit(&mut self, edit: &Edit) -> Result<(), String> {
        let shown = self.shown.clone().ok_or("the app shows no planet yet")?;
        let planet = edit
            .preset
            .as_ref()
            .map_or(Ok(shown.clone()), |name| settings::preset(&shown, name))
            .and_then(|planet| settings::changed(&planet, &edit.set));
        if let Ok(planet) = &planet {
            // The app records steps too, but stands still while its window is hidden.
            if self.left_of(STEP_PAUSE).is_none() {
                self.history.lock().record(&shown);
            }
            self.take_edit(planet);
        }
        // A refused change counts as seen, so that Blender goes back to the settings.
        if let Some(settings) = &mut self.settings {
            settings.edit = edit.number;
        }
        planet.map(|_| ())
    }

    fn draw(&mut self, request: PictureRequest) {
        let frame = request.frame;
        match request.job() {
            Ok(job) => self.pictures.push_back(job),
            Err(error) => self.drawn.push_back(Drawn {
                frame,
                error: Some(error),
            }),
        }
    }

    /// Goes `steps` forward in the app's history, or back if negative.
    fn walk_history(&mut self, steps: i32) {
        for _ in 0..steps.unsigned_abs() {
            let Some(shown) = self.shown.clone() else {
                return;
            };
            let planet = if steps < 0 {
                self.history.lock().undo(&shown)
            } else {
                self.history.lock().redo(&shown)
            };
            let Some(planet) = planet else {
                return;
            };
            self.take_edit(&planet);
        }
    }

    /// Shows `planet` in Blender, and later in the app.
    fn take_edit(&mut self, planet: &PlanetFile) {
        self.show(planet);
        self.edited = Some(planet.clone());
        self.edited_at = Some(Instant::now());
    }

    /// What is left of a pause of this length since the last change in Blender.
    fn left_of(&self, pause: Duration) -> Option<Duration> {
        pause
            .checked_sub(self.edited_at?.elapsed())
            .filter(|left| !left.is_zero())
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    repaint: egui::Context,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_status(&self, status: LinkStatus) {
        let mut state = self.state();
        if state.status != status {
            state.status = status;
            drop(state);
            self.repaint.request_repaint();
        }
    }
}

/// The app's end of the link. It listens until it is dropped.
pub struct Bridge {
    shared: Arc<Shared>,
    address: PathBuf,
    port: u16,
    folder: PathBuf,
}

impl Bridge {
    /// Starts to listen, and leaves the address where the add-on looks for it.
    pub fn start(
        repaint: &egui::Context,
        meshes: MeshCache,
        history: SharedHistory,
    ) -> Result<Self, String> {
        let folder = user_folder().ok_or("no folder for user data")?;
        Self::start_in(&folder, repaint, meshes, history)
    }

    fn start_in(
        user_folder: &Path,
        repaint: &egui::Context,
        meshes: MeshCache,
        history: SharedHistory,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let key = random_name()?;
        let address = user_folder.join("blender-link.json");
        remove_leftovers(&address);
        let folder = std::env::temp_dir().join(format!("{FOLDER_PREFIX}{}", random_name()?));
        create_private_folder(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        write_address(
            &address,
            &Address {
                port,
                key: key.clone(),
                folder: folder.clone(),
            },
        )
        .map_err(|e| format!("{}: {e}", address.display()))?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                shown: None,
                planet: None,
                light: None,
                settings: None,
                edited: None,
                edited_at: None,
                history,
                camera: None,
                pictures: VecDeque::new(),
                drawn: VecDeque::new(),
                wants_fields: false,
                fields_done: None,
                detail_view: None,
                fields: None,
                live: None,
                revision: 0,
                size: SIZES[0],
                connected: false,
                closed: false,
                app_busy: false,
                blender_busy: false,
                status: LinkStatus::Waiting,
                cancel: Arc::default(),
            }),
            changed: Condvar::new(),
            repaint: repaint.clone(),
        });
        let mut maker = MapMaker {
            gpu: Arc::default(),
            meshes,
            folder: folder.clone(),
            made: 0,
            sent: None,
            old: Vec::new(),
        };
        let listening = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("blender link".to_owned())
            .spawn(move || {
                for stream in listener.incoming() {
                    if listening.state().closed {
                        return;
                    }
                    let result = stream
                        .map_err(|e| e.to_string())
                        .and_then(|stream| serve(&listening, &mut maker, stream, &key));
                    if let Err(error) = result {
                        log::warn!("Blender link closed: {error}");
                    }
                    // Its memory is of no use until Blender comes back.
                    maker.gpu = Arc::default();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            shared,
            address,
            port,
            folder,
        })
    }

    /// Makes Blender follow `planet`. Cheap when its maps are the same.
    pub fn show(&self, planet: &PlanetFile) {
        let mut state = self.shared.state();
        // A change from Blender that the app has not taken over yet is newer.
        if state.edited.is_none() {
            state.history.lock().record(planet);
            state.show(planet);
            self.shared.changed.notify_all();
        }
    }

    /// The planet as Blender changed it since the last call.
    pub fn take_edited(&self) -> Option<PlanetFile> {
        self.shared.state().edited.take()
    }

    /// Blender's camera, while the app's view is to follow it.
    pub fn camera(&self) -> Option<Framed> {
        self.shared.state().camera
    }

    /// The next frame to draw. Answer it with [`Self::picture_drawn`].
    pub fn take_picture(&self) -> Option<PictureJob> {
        self.shared.state().pictures.pop_front()
    }

    pub fn picture_drawn(&self, frame: i32, result: Result<(), String>) {
        self.shared.state().drawn.push_back(Drawn {
            frame,
            error: result.err(),
        });
        self.shared.changed.notify_all();
    }

    /// While a setting moves in Blender: the time until it may count as let go.
    pub fn edit_pause_left(&self) -> Option<Duration> {
        let state = self.shared.state();
        // One that came while the app was busy is still to be taken over.
        let waiting = state.edited.as_ref().map(|_| Duration::ZERO);
        waiting.or_else(|| state.left_of(STEP_PAUSE))
    }

    /// Keeps the GPU free while the app needs all of it.
    pub fn set_app_busy(&self, busy: bool) {
        let mut state = self.shared.state();
        if state.app_busy != busy {
            state.app_busy = busy;
            if busy {
                state.drop_work();
            }
            self.shared.changed.notify_all();
        }
    }

    pub fn status(&self) -> LinkStatus {
        self.shared.state().status.clone()
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state();
            state.closed = true;
            state.drop_work();
        }
        self.shared.changed.notify_all();
        // Wakes the thread if it waits for a client.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        // Another app may have started since and left its own address.
        let ours = read_address(&self.address).is_some_and(|address| address.port == self.port);
        if ours {
            let _ = std::fs::remove_file(&self.address);
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn read_address(path: &Path) -> Option<Address> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Deletes the maps of an app that was stopped before it could do so itself.
fn remove_leftovers(address: &Path) {
    let Some(former) = read_address(address) else {
        return;
    };
    let is_map_folder = former
        .folder
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(FOLDER_PREFIX));
    // It may be running next to this one.
    let is_running = TcpStream::connect((Ipv4Addr::LOCALHOST, former.port)).is_ok();
    if is_map_folder && !is_running {
        let _ = std::fs::remove_dir_all(former.folder);
    }
}

/// Sun and air of the planet as the app shows it.
fn light(planet: &PlanetFile) -> (Sun, Shell) {
    let uniforms = scene::preview_uniforms(planet, &scene::derived(planet), None);
    let [x, y, z] = scene::star_direction(planet);
    let star = scene::planet_params(planet).star;
    let sun = Sun {
        direction: [x, -y, z],
        color: star.color(),
        angle: 2.0 * star.angular_radius(planet.star_distance_au),
    };
    (sun, Shell::from_uniforms(&uniforms))
}

/// Settings that change how the app draws a planet but none of its maps.
fn same_maps(a: &PlanetFile, b: &PlanetFile) -> bool {
    /// Below this insolation (Earth is 1) no rock melts under the star (1350 K at
    /// noon, `rk_magma` in rocky.wgsl), so where the star stands does not matter.
    const MELTING: f32 = 137.0;
    let mut a = a.clone();
    let insolation = |file: &PlanetFile| {
        let distance = scene::planet_params(file).sunlike_distance_au();
        1.0 / (distance * distance)
    };
    if insolation(b) > MELTING && scene::star_direction(&a) != scene::star_direction(b) {
        return false;
    }
    a.light_azimuth = b.light_azimuth;
    a.light_elevation = b.light_elevation;
    a.exposure = b.exposure;
    a.lens_glare = b.lens_glare;
    a.height_scale = b.height_scale;
    a.show_atmosphere = b.show_atmosphere;
    a.show_ao = b.show_ao;
    a.show_water = b.show_water;
    a.show_ice = b.show_ice;
    a.show_biomes = b.show_biomes;
    a.show_clouds = b.show_clouds;
    a.show_cloud_shadows = b.show_cloud_shadows;
    a.show_cities = b.show_cities;
    a.cloud_opacity = b.cloud_opacity;
    a.cloud_detail = b.cloud_detail;
    a.ring_inner = b.ring_inner;
    a.ring_outer = b.ring_outer;
    a.ring_tilt = b.ring_tilt;
    a.ring_opacity = b.ring_opacity;
    a.aurora = b.aurora;
    a.high_layers = b.high_layers;
    a.haze = b.haze;
    a.haze_tint = b.haze_tint;
    a.city_light_hue = b.city_light_hue;
    a.planet_name.clone_from(&b.planet_name);
    crate::history::same_planet(&a, b)
}

/// Talks to one client until it leaves.
fn serve(
    shared: &Shared,
    maker: &mut MapMaker,
    stream: TcpStream,
    key: &str,
) -> Result<(), String> {
    let text = |e: std::io::Error| e.to_string();
    stream.set_write_timeout(Some(SEND_TIMEOUT)).map_err(text)?;
    let mut reader = BufReader::new(stream.try_clone().map_err(text)?);
    reader
        .get_ref()
        .set_read_timeout(Some(GREETING_TIMEOUT))
        .map_err(text)?;
    let greeting = read_request(&mut reader)?.ok_or("no greeting")?;
    if greeting.key.as_deref() != Some(key) {
        return Err("a client without the right key".to_owned());
    }
    // Windows keeps the timeout with each handle, so it goes from the one that reads.
    reader.get_ref().set_read_timeout(None).map_err(text)?;
    {
        let mut state = shared.state();
        state.connected = true;
        state.blender_busy = false;
        state.wants_fields = false;
        state.fields_done = None;
        // The next Blender counts its changes from the start.
        if let Some(settings) = &mut state.settings {
            settings.edit = 0;
        }
        apply(&mut state, &greeting);
    }
    let client = Client {
        stream: &stream,
        turn: Mutex::new(()),
    };
    client.send(&Message::Welcome {
        protocol: PROTOCOL,
        app: env!("CARGO_PKG_VERSION"),
    })?;
    let folder = maker.folder.clone();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            while let Ok(Some(mut request)) = read_request(&mut reader) {
                if let Some(picture) = request.picture.take() {
                    shared.state().draw(picture);
                    shared.repaint.request_repaint();
                }
                if let Some(view) = &request.view {
                    // Blender waits for this in the middle of drawing.
                    let (answer, detail_view) = view.answer(shared.state().live.as_ref());
                    let _ = client.send(&Message::View(answer));
                    if detail_view.is_some() {
                        shared.state().detail_view = detail_view;
                        shared.changed.notify_all();
                    }
                    continue;
                }
                apply(&mut shared.state(), &request);
                shared.changed.notify_all();
                if request.edit.is_some() || request.history.is_some() || request.camera.is_some() {
                    shared.repaint.request_repaint();
                }
            }
            let mut state = shared.state();
            state.connected = false;
            state.camera = None;
            state.pictures.clear();
            state.drawn.clear();
            state.fields = None;
            state.live = None;
            state.detail_view = None;
            state.drop_work();
            shared.changed.notify_all();
            shared.repaint.request_repaint();
        });
        scope.spawn(|| {
            if let Err(error) = send_scene_while_connected(shared, &folder, &client) {
                log::warn!("no light and settings for Blender: {error}");
            }
        });
        let (gpu, folder) = (Arc::clone(&maker.gpu), maker.folder.clone());
        let client = &client;
        scope.spawn(move || {
            if let Err(error) = send_tiles_while_connected(shared, &gpu, &folder, client) {
                log::warn!("no fine terrain for Blender: {error}");
            }
        });
        let result = send_maps_while_connected(shared, maker, client);
        // Ends the reading thread too.
        let _ = stream.shutdown(std::net::Shutdown::Both);
        result
    });
    shared.set_status(LinkStatus::Waiting);
    result
}

fn apply(state: &mut State, request: &Request) {
    if let Some(size) = request.size.filter(|size| SIZES.contains(size))
        && size != state.size
    {
        state.size = size;
        state.drop_work();
    }
    if let Some(busy) = request.busy {
        state.blender_busy = busy;
        if busy {
            state.drop_work();
        }
    }
    if let Some(live) = request.live {
        state.wants_fields = live;
        if !live {
            state.fields = None;
            state.fields_done = None;
            state.live = None;
        }
    }
    if let Some(edit) = &request.edit
        && let Err(error) = state.edit(edit)
    {
        log::warn!("a change from Blender is left out: {error}");
    }
    state.walk_history(request.history.unwrap_or(0));
    if let Some(camera) = &request.camera {
        state.camera = match camera {
            Camera::Own => None,
            Camera::Linked(linked) => linked.framed(),
        };
    }
}

fn controls() -> Controls {
    let control = |setting: &settings::Setting| Control {
        field: setting.field,
        label: setting.param.label,
        tip: setting.param.tip,
        unit: setting.param.suffix.trim(),
        kind: setting.kind,
        min: setting.min,
        max: setting.max,
        digits: setting.param.digits,
        advanced: setting.param.advanced,
    };
    let section = |section: &Section| ControlSection {
        title: section.title,
        controls: section.settings.iter().map(control).collect(),
    };
    Controls {
        presets: &crate::presets::PRESETS,
        sections: settings::SECTIONS.iter().map(section).collect(),
    }
}

/// Sends settings, sun and air whenever they change, also while maps are being
/// made.
fn send_scene_while_connected(
    shared: &Shared,
    folder: &Path,
    client: &Client<'_>,
) -> Result<(), String> {
    client.send(&Message::Controls(controls()))?;
    let mut sent: Option<(Sun, Shell)> = None;
    let mut sent_settings: Option<Settings> = None;
    // The pictures that Blender may be reading, the newest last.
    let mut pictures: Vec<PathBuf> = Vec::new();
    let mut made = 0;
    let mut live_sender = LiveSender::new(folder);
    // The fields and settings that the live view was last brought up to.
    let mut seen: Option<(Arc<Fields>, PlanetFile)> = None;
    loop {
        let (light, settings, drawn, live) = {
            let mut state = shared.state();
            loop {
                if !state.connected || state.closed {
                    return Ok(());
                }
                let light = state.light.filter(|light| sent != Some(*light));
                let settings = state
                    .settings
                    .as_ref()
                    .filter(|settings| sent_settings.as_ref() != Some(settings));
                let live = state.fields.as_ref().zip(state.shown.as_ref());
                let live = live.filter(|(fields, shown)| {
                    seen.as_ref().is_none_or(|(seen, settings)| {
                        !Arc::ptr_eq(seen, fields) || settings != *shown
                    })
                });
                if light.is_some()
                    || settings.is_some()
                    || live.is_some()
                    || !state.drawn.is_empty()
                {
                    let settings = settings.cloned();
                    let live = live.map(|(fields, shown)| (Arc::clone(fields), shown.clone()));
                    break (light, settings, std::mem::take(&mut state.drawn), live);
                }
                state = shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        for drawn in &drawn {
            client.send(&Message::Drawn(drawn))?;
        }
        if let Some(settings) = settings {
            client.send(&Message::Settings(&settings))?;
            sent_settings = Some(settings);
        }
        if let Some((fields, shown)) = live {
            if let Some((live, uniforms)) = live_sender.next(&fields, &shown)? {
                {
                    let mut state = shared.state();
                    // Blender may have stopped drawing in the meantime.
                    if state.fields.is_some() {
                        state.live = Some(uniforms);
                    }
                }
                // Last, since Blender may ask for a view as soon as it has this.
                client.send(&Message::Live(&live))?;
            }
            seen = Some((fields, shown));
        }
        let Some((sun, shell)) = light else {
            continue;
        };
        if shell.is_visible() && sent.is_none_or(|(_, former)| former != shell) {
            made += 1;
            let file = folder.join(format!("air-{made}.exr"));
            write_picture(&file, &shell.picture())?;
            pictures.push(file);
            if pictures.len() > 2 {
                let _ = std::fs::remove_file(pictures.remove(0));
            }
        }
        sent = Some((sun, shell));
        client.send(&Message::Light(Light {
            sun,
            air: pictures
                .last()
                .filter(|_| shell.is_visible())
                .map(|file| Air {
                    file,
                    height: shell.height(),
                }),
        }))?;
    }
}

fn write_picture(path: &Path, picture: &Table) -> Result<(), String> {
    let [width, height] = picture.size;
    let mut writer = AtomicScanlineExrWriter::create(path, width, height, &["R", "G", "B", "A"])?;
    for row in picture.texels.chunks_exact(width as usize) {
        writer.write_scanline(row.as_flattened())?;
    }
    writer.finish()
}

/// Sends the fine terrain of the view that Blender draws. On a thread of its own,
/// because the maps take many times as long.
fn send_tiles_while_connected(
    shared: &Shared,
    gpu: &SharedGpu,
    folder: &Path,
    client: &Client<'_>,
) -> Result<(), String> {
    let mut tiles: Option<Tiles> = None;
    loop {
        let (fields, view) = {
            let mut state = shared.state();
            loop {
                if !state.connected || state.closed {
                    return Ok(());
                }
                if !state.app_busy
                    && !state.blender_busy
                    && let Some(fields) = &state.fields
                    && let Some(view) = state.detail_view
                    && !tiles
                        .as_ref()
                        .is_some_and(|tiles| tiles.are_of(fields) && tiles.are_done(view))
                {
                    break (Arc::clone(fields), view);
                }
                state = shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        let detail = gpu.run(&AtomicBool::new(false), |gpu| {
            let tiles = match tiles.take() {
                Some(kept) if kept.are_of(&fields) => tiles.insert(kept),
                _ => tiles.insert(Tiles::new(gpu, &fields)),
            };
            tiles.update(gpu, view, folder)
        })?;
        if let Some(detail) = detail {
            client.send(&Message::Detail(&detail))?;
        }
    }
}

fn send_maps_while_connected(
    shared: &Shared,
    maker: &mut MapMaker,
    client: &Client<'_>,
) -> Result<(), String> {
    // Revision and size that Blender has, or that failed and need not be tried again.
    let mut done = None;
    loop {
        let (planet, wanted, fields, cancel) = {
            let mut state = shared.state();
            loop {
                if !state.connected || state.closed {
                    return Ok(());
                }
                let wanted = (state.revision, state.size);
                let wants_fields = state.wants_fields && state.fields_done != Some(state.revision);
                let is_done = done == Some(wanted) && !wants_fields;
                let paused = state.app_busy || state.blender_busy;
                let edit_pause = state.left_of(MAPS_PAUSE);
                if !is_done && paused {
                    drop(state);
                    shared.set_status(LinkStatus::Paused);
                    state = shared.state();
                } else if !is_done
                    && edit_pause.is_none()
                    && let Some(planet) = state.planet.clone()
                {
                    state.cancel = Arc::default();
                    let fields = wants_fields.then(|| state.fields.clone());
                    if wants_fields {
                        // Now, so that switching off meanwhile can take it back.
                        state.fields_done = Some(wanted.0);
                    }
                    break (planet, wanted, fields, Arc::clone(&state.cancel));
                }
                // Looks again now and then, since a change could have come while
                // the status was set.
                let (next, _) = shared
                    .changed
                    .wait_timeout(state, edit_pause.unwrap_or(Duration::from_millis(500)))
                    .unwrap_or_else(PoisonError::into_inner);
                state = next;
            }
        };
        let started = Instant::now();
        // They are quick, so Blender's viewport shows a change long before it has the maps.
        if let Some(before) = fields {
            if live_view::outdated(before.as_ref(), &planet) {
                let step = "Live view";
                shared.set_status(LinkStatus::Working(step.to_owned()));
                client.send(&Message::Working { step })?;
                match maker.make_fields(&planet, before.as_ref(), &cancel) {
                    Ok(Some(fields)) => {
                        log::info!("fields for Blender: {:.2?}", started.elapsed());
                        let mut state = shared.state();
                        if state.wants_fields {
                            state.fields = Some(fields);
                            shared.changed.notify_all();
                        }
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        log::error!("no live view for Blender: {reason}");
                        client.send(&Message::Failed { reason: &reason })?;
                    }
                }
            }
            if cancel.load(Ordering::Relaxed) {
                shared.state().fields_done = None;
                continue;
            }
            if done == Some(wanted) {
                shared.set_status(LinkStatus::Current(wanted.1));
                client.send(&Message::UpToDate {})?;
                continue;
            }
        }
        let started = Instant::now();
        let result = maker.make(&planet, wanted.1, &cancel, |step| {
            shared.set_status(LinkStatus::Working(step.to_owned()));
            // A client that has left is noticed by the reading thread.
            let _ = client.send(&Message::Working { step });
        });
        if cancel.load(Ordering::Relaxed) {
            maker.old.extend(result.ok());
            continue;
        }
        done = Some(wanted);
        match result {
            Ok(folder) => {
                let derived = scene::derived(&planet);
                let seconds = started.elapsed().as_secs_f32();
                log::info!("maps for Blender, {} px high: {seconds:.2} s", wanted.1);
                shared.set_status(LinkStatus::Current(wanted.1));
                client.send(&Message::Maps(Maps {
                    folder: &folder,
                    size: wanted.1,
                    clouds: scene::has_clouds(&planet, &derived),
                    seconds,
                    sea_level: scene::terrain_sea_level(&derived, planet.water_loss),
                    radius_km: derived.radius_km,
                    planet: &planet,
                }))?;
                maker.old.extend(maker.sent.replace(folder));
            }
            Err(reason) => {
                log::error!("no maps for Blender: {reason}");
                client.send(&Message::Failed { reason: &reason })?;
                shared.set_status(LinkStatus::Failed(reason));
            }
        }
    }
}

/// Reads one line, or `None` at the end.
fn read_request(reader: &mut BufReader<TcpStream>) -> Result<Option<Request>, String> {
    let mut line = String::new();
    let length = reader
        .take(LONGEST_LINE)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    if length == 0 {
        return Ok(None);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|e| format!("a message that is not understood: {e}"))
}

/// The connection as the two sending threads share it.
struct Client<'a> {
    stream: &'a TcpStream,
    /// Keeps their lines apart.
    turn: Mutex<()>,
}

impl Client<'_> {
    fn send(&self, message: &Message<'_>) -> Result<(), String> {
        let mut line = serde_json::to_vec(message).map_err(|e| e.to_string())?;
        line.push(b'\n');
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stream = self.stream;
        stream.write_all(&line).map_err(|e| e.to_string())
    }
}

/// The link's own GPU device, made when it is first needed.
#[derive(Default)]
struct SharedGpu(Mutex<Option<Arc<GpuContext>>>);

impl SharedGpu {
    fn run<T>(
        &self,
        cancel: &AtomicBool,
        work: impl FnOnce(&GpuContext) -> Result<T, String>,
    ) -> Result<T, String> {
        let current = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let gpu = {
            let mut current = current();
            match &*current {
                Some(gpu) => Arc::clone(gpu),
                None => {
                    let gpu = Arc::new(GpuContext::new().map_err(|e| e.to_string())?);
                    Arc::clone(current.insert(gpu))
                }
            }
        };
        // Running out of GPU memory panics inside wgpu; the app goes on.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&gpu)))
            .unwrap_or_else(|_| Err("the GPU could not make this".to_owned()));
        // After a failure the next work starts on a fresh device.
        if result.is_err() && !cancel.load(Ordering::Relaxed) {
            current().take_if(|current| Arc::ptr_eq(current, &gpu));
        }
        result
    }
}

/// Exports the maps for Blender.
struct MapMaker {
    gpu: Arc<SharedGpu>,
    meshes: MeshCache,
    folder: PathBuf,
    /// Number of the last folder of maps.
    made: u64,
    /// The maps that Blender heard of last and may still be reading.
    sent: Option<PathBuf>,
    /// Folders that go before the next maps are made.
    old: Vec<PathBuf>,
}

impl MapMaker {
    /// Writes the maps of `planet` into a new folder. `on_step` hears the name
    /// of every step as it begins.
    fn make(
        &mut self,
        planet: &PlanetFile,
        size: u32,
        cancel: &AtomicBool,
        on_step: impl Fn(&str) + Send + Sync,
    ) -> Result<PathBuf, String> {
        for folder in self.old.drain(..) {
            let _ = std::fs::remove_dir_all(folder);
        }
        self.made += 1;
        let name = self.made.to_string();
        let config = live_config(planet, size, &self.folder, &name, self.meshes.clone());
        let result = self.gpu.run(cancel, |gpu| {
            std::thread::scope(|scope| {
                let (progress_tx, progress_rx) = std::sync::mpsc::channel();
                scope.spawn(move || {
                    let mut labels = Vec::new();
                    let mut last = None;
                    for progress in progress_rx {
                        match progress {
                            ExportProgress::Plan(steps) => labels = steps,
                            ExportProgress::Progress { step, .. } if last != Some(step) => {
                                last = Some(step);
                                if let Some(step) = labels.get(step) {
                                    on_step(&step.label);
                                }
                            }
                            _ => {}
                        }
                    }
                });
                let derived = scene::derived(planet);
                export::run_export(
                    gpu,
                    &config,
                    &scene::planet_params(planet),
                    &derived,
                    planet.continental_scale,
                    planet.water_loss,
                    scene::terrain_params(planet, &derived),
                    &progress_tx,
                    cancel,
                )
            })
        });
        if result.is_err() {
            self.old.push(self.folder.join(name));
        }
        result
    }

    /// Makes the fields that Blender draws `planet` from.
    fn make_fields(
        &mut self,
        planet: &PlanetFile,
        before: Option<&Arc<Fields>>,
        cancel: &AtomicBool,
    ) -> Result<Option<Arc<Fields>>, String> {
        let (meshes, folder) = (self.meshes.clone(), self.folder.clone());
        self.gpu.run(cancel, |gpu| {
            live_view::make_fields(gpu, planet, before, &meshes, &folder, cancel)
        })
    }
}

/// The maps that the add-on's live planet reads.
fn live_config(
    planet: &PlanetFile,
    size: u32,
    folder: &Path,
    name: &str,
    river_meshes: MeshCache,
) -> ExportConfig {
    let derived = scene::derived(planet);
    let sea_level = scene::sea_level(&derived, planet.water_loss);
    ExportConfig {
        face_resolution: size,
        tile_size: export::TILE_SIZE.min(size),
        output_dir: folder.to_owned(),
        planet_name: name.to_owned(),
        river_valleys: planet.river_valleys,
        glaciers: planet.glaciers,
        layers: ExportLayers {
            height: true,
            albedo: true,
            ao: false,
            normals: false,
            roughness: true,
            water_mask: false,
            clouds: scene::has_clouds(planet, &derived),
            emission: true,
            cloud_reconstruction: false,
            cloud_drivers: false,
        },
        weather: scene::weather_snapshot(planet, &derived, DEFAULT_WEATHER_RESOLUTION, sea_level),
        night_lights: planet.night_lights,
        albedo_ao: None,
        cloud_thin_lift: planet.cloud_thin_lift,
        cloud_synthesis: planet.cloud_synthesis,
        storm_intensity: planet.storm_intensity,
        lava_glow: planet.lava_glow,
        star_direction: scene::star_direction(planet),
        river_meshes,
    }
}

/// The folder where app and add-on meet; `blender_addon/live.py` looks in the
/// same one.
fn user_folder() -> Option<PathBuf> {
    let base = if cfg!(target_os = "windows") {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".cache")
    };
    Some(base.join("planet-gen"))
}

fn random_name() -> Result<String, String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn create_private_folder(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Replaces the address in one step, readable by this user only.
fn write_address(path: &Path, address: &Address) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let unfinished = path.with_extension(format!("{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&unfinished);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&unfinished)?;
    file.write_all(&serde_json::to_vec(address)?)?;
    drop(file);
    std::fs::rename(&unfinished, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Blender(BufReader<TcpStream>);

    impl Blender {
        fn connect(bridge: &Bridge, key: Option<&str>) -> Self {
            let json = std::fs::read(&bridge.address).expect("an address");
            let address: Address = serde_json::from_slice(&json).expect("a valid address");
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, address.port)).expect("the app");
            stream
                .set_read_timeout(Some(Duration::from_secs(300)))
                .expect("a timeout");
            let mut client = Self(BufReader::new(stream));
            let key = key.unwrap_or(&address.key);
            client.send(&format!(r#"{{"key":"{key}"}}"#));
            client
        }

        fn send(&mut self, message: &str) {
            writeln!(self.0.get_mut(), "{message}").expect("a listening app");
        }

        fn next(&mut self) -> Option<serde_json::Value> {
            let mut line = String::new();
            // A closed connection can end in an error or in an empty read.
            self.0.read_line(&mut line).ok().filter(|&n| n > 0)?;
            Some(serde_json::from_str(&line).expect("a line of JSON"))
        }

        fn next_of(&mut self, kind: &str) -> serde_json::Value {
            loop {
                let mut message = self.next().expect("the app stays connected");
                assert!(message.get("failed").is_none(), "{message}");
                if let Some(content) = message.get_mut(kind) {
                    return content.take();
                }
            }
        }

        fn maps(&mut self) -> serde_json::Value {
            self.next_of("maps")
        }
    }

    /// The storms of JUPITER are a little brighter than white.
    #[test]
    fn preview_gpu_the_maps_of_a_giant_arrive() {
        let (bridge, folder) = bridge("giant");
        bridge.show(&crate::presets::preset_file("JUPITER"));
        assert_eq!(Blender::connect(&bridge, None).maps()["clouds"], false);
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn preview_gpu_the_star_moves_without_new_maps() {
        let (bridge, folder) = bridge("light");
        let mut planet = crate::presets::preset_file("EARTH");
        bridge.show(&planet);
        let mut client = Blender::connect(&bridge, None);
        client.send(r#"{"busy":true}"#);
        let first = client.next_of("light");
        let air = PathBuf::from(first["air"]["file"].as_str().expect("a path"));
        assert!(air.exists() && first["air"]["height"].as_f64() > Some(0.0));
        let revision = bridge.shared.state().revision;
        planet.light_azimuth += 30.0;
        bridge.show(&planet);
        let second = client.next_of("light");
        assert_ne!(second["direction"], first["direction"]);
        assert_eq!(second["color"], first["color"]);
        assert_eq!(bridge.shared.state().revision, revision);
        drop(client);
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }

    /// The live view gets its fields before the maps, and keeps up with changes
    /// that need no new fields.
    #[test]
    fn preview_gpu_blender_gets_what_it_draws_the_planet_from() {
        const VIEW: &str = r#"{"view":{"number":7,"size":600,"size_at_rest":600,"camera":{"place":[0,3,0],
            "right":[1,0,0],"up":[0,0,-1],"back":[0,1,0],"half":[0.5,0.5],"parallel":false}}}"#;
        let view = VIEW.replace('\n', "");
        let (bridge, folder) = bridge("live");
        let mut planet = crate::presets::preset_file("EARTH");
        bridge.show(&planet);
        let mut client = Blender::connect(&bridge, None);
        client.send(&view);
        assert!(client.next_of("view")["planet"].is_null());

        client.send(r#"{"live":true}"#);
        let first = client.next_of("live");
        let size = |file: &serde_json::Value| {
            let path = file.as_str().expect("a path");
            std::fs::metadata(path).expect("a file").len()
        };
        for (binding, texel) in [("1", 2), ("3", 8), ("4", 8), ("5", 8), ("9", 8), ("11", 4)] {
            let texture = &first["textures"][binding];
            let number = |value: &serde_json::Value| value.as_u64().expect("a number");
            let texels = number(&texture["size"][0]) * number(&texture["size"][1]);
            let expected = texels * number(&texture["faces"]) * texel;
            assert_eq!(size(&texture["file"]), expected, "{binding}: {texture}");
        }
        assert!(size(&first["planet"]) > 0 && size(&first["columns"]) > 0);
        client.send(&view);
        let answer = client.next_of("view");
        assert_eq!(answer["number"], 7);
        assert!(answer["planet"].is_string() && answer["columns"].is_string());

        // Close to the ground, its fine terrain follows.
        client.send(&view.replace("[0,3,0]", "[0,1.1,0]"));
        let detail = client.next_of("detail");
        assert_eq!(detail["ground"], first["textures"]["1"]["file"]);
        let pages = detail["pages"].as_array().expect("tiles");
        let tiles = detail["tiles"].as_u64().expect("a number");
        assert!(!pages.is_empty() && tiles >= 4);
        for page in pages {
            assert!(page[0].as_u64() < Some(6 * tiles * tiles));
            assert_eq!(size(&page[1]), 256 * 256 * 2);
        }

        // The light needs no new fields, a haze another shader.
        planet.light_azimuth += 30.0;
        bridge.show(&planet);
        assert_eq!(client.next_of("live"), first);
        client.send(&view);
        assert_ne!(client.next_of("view")["planet"], answer["planet"]);
        planet.haze = 0.5;
        bridge.show(&planet);
        let hazy = client.next_of("live");
        assert_ne!(hazy["planet"], first["planet"]);
        assert_eq!(hazy["textures"]["1"], first["textures"]["1"]);

        // Nothing has changed when it is switched on again.
        client.send(r#"{"live":false}"#);
        client.send(r#"{"live":true}"#);
        assert_eq!(client.next_of("live")["planet"], hazy["planet"]);
        drop(client);
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }

    fn bridge(name: &str) -> (Bridge, PathBuf) {
        let folder = std::env::temp_dir().join(format!("bridge-{name}-{}", std::process::id()));
        let bridge = Bridge::start_in(
            &folder,
            &egui::Context::default(),
            MeshCache::default(),
            SharedHistory::new(crate::presets::preset_file("EARTH")),
        )
        .expect("a free port");
        (bridge, folder)
    }

    #[test]
    fn maps_of_a_killed_app_are_deleted_but_not_those_of_a_running_one() {
        let (running, folder) = bridge("leftovers");
        let (second, _) = bridge("leftovers");
        assert!(running.folder.exists());
        // An address that nobody listens at any more.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let port = listener.local_addr().expect("an address").port();
        drop(listener);
        let left = folder.join(format!("{FOLDER_PREFIX}left"));
        std::fs::create_dir_all(&left).expect("a folder");
        let address = Address {
            port,
            key: String::new(),
            folder: left.clone(),
        };
        write_address(&second.address, &address).expect("an address file");
        let (_third, _) = bridge("leftovers");
        assert!(!left.exists());
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_quiet_blender_stays_connected() {
        let (bridge, folder) = bridge("quiet");
        let mut client = Blender::connect(&bridge, None);
        client.next_of("controls");
        std::thread::sleep(GREETING_TIMEOUT + Duration::from_secs(1));
        assert!(bridge.shared.state().connected);
        drop(client);
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_drag_in_blender_is_one_step() {
        let (bridge, folder) = bridge("drag");
        let earth = crate::presets::preset_file("EARTH");
        bridge.show(&earth);
        {
            let mut state = bridge.shared.state();
            for (number, water_loss) in [(1, 0.125), (2, 0.25), (3, 0.75)] {
                let edit = format!(r#"{{"number":{number},"set":{{"water_loss":{water_loss}}}}}"#);
                let edit = serde_json::from_str(&edit).expect("an edit");
                // However slow this computer is, the drag has not rested.
                state.edited_at = state.edited_at.map(|_| Instant::now());
                state.edit(&edit).expect("a sound change");
            }
            state.walk_history(-1);
            assert_eq!(state.shown, Some(earth));
        }
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }

    /// Nothing calls the bridge between the steps, as with a minimized window.
    #[test]
    fn blender_walks_the_history_while_the_app_stands_still() {
        let (bridge, folder) = bridge("history");
        bridge.show(&crate::presets::preset_file("EARTH"));
        let mut client = Blender::connect(&bridge, None);
        client.send(r#"{"busy":true}"#);
        let start = client.next_of("settings")["values"]["water_loss"].take();
        let mut water_loss_after = |request: &str| {
            client.send(request);
            client.next_of("settings")["values"]["water_loss"].take()
        };
        water_loss_after(r#"{"edit":{"number":1,"set":{"water_loss":0.25}}}"#);
        std::thread::sleep(STEP_PAUSE);
        water_loss_after(r#"{"edit":{"number":2,"set":{"water_loss":0.75}}}"#);
        assert_eq!(water_loss_after(r#"{"history":-1}"#), 0.25);
        assert_eq!(water_loss_after(r#"{"history":-1}"#), start);
        assert_eq!(water_loss_after(r#"{"history":1}"#), 0.25);
        // The app catches up with the present, and takes nothing for a new step.
        let edited = bridge.take_edited().expect("a change");
        assert_eq!(edited.water_loss, 0.25);
        bridge.show(&edited);
        assert_eq!(water_loss_after(r#"{"history":1}"#), 0.75);
        drop(client);
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_setting_changed_in_blender_reaches_the_app() {
        let (bridge, folder) = bridge("edit");
        let earth = crate::presets::preset_file("EARTH");
        bridge.show(&earth);
        let mut client = Blender::connect(&bridge, None);
        client.send(r#"{"busy":true}"#);
        let controls = client.next_of("controls");
        assert_eq!(controls["presets"][0], "EARTH");
        assert_eq!(client.next_of("settings")["edit"], 0);

        client.send(r#"{"edit":{"number":1,"set":{"water_loss":0.25}}}"#);
        let settings = client.next_of("settings");
        assert_eq!(settings["edit"], 1);
        assert_eq!(settings["values"]["water_loss"], 0.25);
        // The app's former settings must not undo a change it has yet to see.
        bridge.show(&earth);
        assert!(bridge.edit_pause_left().is_some());
        let edited = bridge.take_edited().expect("a change");
        assert_eq!(edited.water_loss, 0.25);
        assert_eq!(bridge.take_edited(), None);

        // Blender hears that a change was refused, and the planet stays.
        client.send(r#"{"edit":{"number":2,"set":{"water_loss":"dry"}}}"#);
        let settings = client.next_of("settings");
        assert_eq!(settings["edit"], 2);
        assert_eq!(settings["values"]["water_loss"], 0.25);

        client.send(r#"{"edit":{"number":3,"preset":"MARS"}}"#);
        assert_eq!(client.next_of("settings")["values"]["dichotomy"], 1.0);

        let camera = r#"{"camera":{"linked":{"place":[0,3,0],"right":[1,0,0],"up":[0,0,-1],
            "back":[0,1,0],"half":[0.5,0.25],"parallel":false,"sun":[0,1,0]}}}"#;
        client.send(&camera.replace('\n', ""));
        while bridge.camera().is_none() {
            std::thread::yield_now();
        }
        let Framed {
            camera,
            star,
            frame,
        } = bridge.camera().expect("a camera");
        assert_eq!(star, Some([0.0, -1.0, 0.0]));
        // The preview has y pointing down.
        assert_eq!(
            camera.axes,
            [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]]
        );
        assert_eq!((camera.place, frame), ([0.0, -3.0, 0.0], [1.0, 0.5]));
        client.send(r#"{"camera":"own"}"#);
        while bridge.camera().is_some() {
            std::thread::yield_now();
        }
        drop(client);
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn only_a_client_with_the_key_is_let_in() {
        let (bridge, folder) = bridge("key");
        assert_eq!(Blender::connect(&bridge, Some("guess")).next(), None);
        let welcome = Blender::connect(&bridge, None).next().expect("a welcome");
        assert_eq!(welcome["welcome"]["protocol"], PROTOCOL);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path| {
                std::fs::metadata(path)
                    .expect("exists")
                    .permissions()
                    .mode()
            };
            assert_eq!(mode(&bridge.address) & 0o077, 0);
            assert_eq!(mode(&bridge.folder) & 0o077, 0);
        }
        let live = bridge.folder.clone();
        drop(bridge);
        assert!(!live.exists() && !folder.join("blender-link.json").exists());
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn only_settings_that_change_a_map_count_as_a_change() {
        let earth = crate::presets::preset_file("EARTH");
        let mut turned = earth.clone();
        turned.light_azimuth += 1.0;
        turned.zoom = 4.0;
        turned.aurora = 1.0;
        assert!(same_maps(&earth, &turned));
        for change in [
            |file: &mut PlanetFile| file.seed += 1,
            |file: &mut PlanetFile| file.cloud_coverage += 0.1,
            |file: &mut PlanetFile| file.night_lights += 0.5,
        ] {
            let mut changed = earth.clone();
            change(&mut changed);
            assert!(!same_maps(&earth, &changed));
        }
        // The magma ocean follows the star.
        let lava = crate::presets::preset_file("LAVA WORLD");
        let mut turned = lava.clone();
        turned.light_azimuth += 1.0;
        assert!(!same_maps(&lava, &turned));
    }

    /// Blender only offers settings that change something there.
    #[test]
    fn every_control_changes_maps_or_light() {
        let mut planet = crate::presets::preset_file("EARTH");
        planet.haze = 0.5;
        for setting in settings::SECTIONS
            .iter()
            .flat_map(|section| section.settings)
        {
            let value = match setting.kind {
                Kind::Toggle => serde_json::json!(setting.param.default < 0.5),
                _ => serde_json::json!(f64::from(setting.min) * 0.6 + f64::from(setting.max) * 0.4),
            };
            let changes = serde_json::Map::from_iter([(setting.field.to_owned(), value)]);
            let changed = settings::changed(&planet, &changes).expect("valid");
            assert!(
                !same_maps(&planet, &changed) || light(&planet) != light(&changed),
                "{}",
                setting.field
            );
        }
    }

    #[test]
    fn preview_gpu_a_changed_planet_reaches_a_connected_client() {
        let (bridge, folder) = bridge("maps");
        let mut planet = crate::presets::preset_file("MOON");
        bridge.show(&planet);
        let mut client = Blender::connect(&bridge, None);
        let first = client.maps();
        let path = PathBuf::from(first["folder"].as_str().expect("a path"));
        for map in ["albedo.png", "roughness.png", "height.exr", "emission.exr"] {
            assert!(path.join(map).exists(), "{map}");
        }
        assert!(first["clouds"] == false && !path.join("cloud_density.exr").exists());
        assert_eq!(bridge.status(), LinkStatus::Current(SIZES[0]));
        // Nothing comes while Blender renders, and the newest planet after that.
        client.send(r#"{"busy":true}"#);
        while !bridge.shared.state().blender_busy {
            std::thread::yield_now();
        }
        planet.seed += 1;
        bridge.show(&planet);
        planet.seed += 1;
        bridge.show(&planet);
        client.send(r#"{"busy":false}"#);
        let second = client.maps();
        assert_eq!(second["planet"]["seed"], planet.seed);
        assert_ne!(second["folder"], first["folder"]);
        drop(client);
        while bridge.status() != LinkStatus::Waiting {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(bridge);
        let _ = std::fs::remove_dir_all(folder);
    }
}
