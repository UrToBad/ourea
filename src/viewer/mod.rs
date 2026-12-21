//! 3D viewer: loads an area of the world, meshes it, then lets you fly around it.

mod camera;
mod daylight;
mod gpu;
mod layers;
mod mesh;
mod panel;
mod scene;
mod shadows;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use glam::Vec3;
use rayon::prelude::*;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::schematic::{self, Schematic};
use crate::textures;
use crate::world::{Area, Dimension, find_region_dir, region_files};
use camera::Camera;
use daylight::{Daylight, MIDNIGHT, NOON};
use gpu::Gpu;
use mesh::ChunkMesh;
use scene::Blocks;

pub struct Settings {
    pub world: PathBuf,
    pub dimension: Dimension,
    pub center: (i32, i32),
    pub radius: u32,
    /// World coordinates; by default the camera starts south of the centre, above everything.
    pub camera_position: Option<[f32; 3]>,
    /// Hour of the day to start at, from 0 to 24.
    pub hour: f32,
    /// Let time go by, a whole day lasting this many minutes; a key starts or stops it.
    pub cycle: Option<f32>,
    pub shadows: bool,
    /// Save the first frame there and quit.
    pub screenshot: Option<PathBuf>,
    /// The game's jar to read textures from; by default, the one found for the world.
    pub jar: Option<PathBuf>,
    /// Without textures, blocks have plain colours.
    pub textures: bool,
}

const BLOCKS_PER_SECOND: f32 = 24.0;
const RADIANS_PER_PIXEL: f32 = 0.0035;
const SPRINT_FACTOR: f32 = 5.0;
/// While a key that changes the time is held.
const HOURS_PER_SECOND: f32 = 2.0;
const DEFAULT_CYCLE_MINUTES: f32 = 5.0;

pub fn run(settings: Settings) -> Result<()> {
    let start = Instant::now();
    let textures =
        if settings.textures { textures::load_for_world(&settings.world, settings.jar.as_deref()) } else { None };

    // For a schematic, the centre of its box and its widest side.
    let is_schematic = schematic::is_schematic(&settings.world);
    let (blocks, origin, radius) = if is_schematic {
        let schematic = Schematic::read(&settings.world)?;
        let [size_x, size_y, size_z] = schematic.size;
        let chunks = schematic.chunks(textures.as_ref());
        if chunks.is_empty() {
            bail!("the schematic holds only air");
        }
        println!(
            "Read a schematic of {size_x} × {size_y} × {size_z} blocks in {:.2} s",
            start.elapsed().as_secs_f64()
        );
        let origin = ((size_x / 2) as i32, (size_z / 2) as i32);
        (Blocks::from_schematic(chunks), origin, size_x.max(size_z).max(16) as u32)
    } else {
        let dir = find_region_dir(&settings.world, settings.dimension)?;
        let files = region_files(&dir)?;
        let area = Area::around(settings.center, settings.radius);
        let (blocks, stats) = Blocks::load(&files, area, textures.as_ref())?;
        if stats.chunks == 0 {
            bail!("no finished chunk in this area (centre {:?}, radius {})", settings.center, settings.radius);
        }
        println!(
            "{} chunks loaded ({} unfinished skipped, {} unreadable) in {:.2} s",
            stats.chunks,
            stats.unfinished,
            stats.errors,
            start.elapsed().as_secs_f64()
        );
        (blocks, settings.center, settings.radius)
    };

    let levels = textures.as_ref().map(|textures| mesh::light_levels(&blocks, textures)).unwrap_or_default();
    let mut meshes: Vec<ChunkMesh> = blocks
        .chunk_coords()
        .par_iter()
        .filter_map(|&(chunk_x, chunk_z)| mesh::build(&blocks, chunk_x, chunk_z, origin, textures.as_ref(), &levels))
        .collect();
    let texture_layers = layers::gather(&mut meshes, textures.as_ref());
    drop(textures);
    let triangles: usize = meshes.iter().map(|m| (m.opaque.indices.len() + m.water.indices.len()) / 3).sum();
    println!("{} triangles built in {:.2} s", triangles, start.elapsed().as_secs_f64());

    let highest_block = meshes.iter().map(|m| m.highest_block).max().unwrap_or(64);
    let center_height = blocks.column(origin.0, origin.1).map_or(highest_block, |column| column.top);
    let mut target = Vec3::new(0.0, center_height as f32, 0.0);
    let position = match settings.camera_position {
        Some([x, y, z]) => Vec3::new(x - origin.0 as f32, y, z - origin.1 as f32),
        // A build is seen whole, from the south-east, three quarters up.
        None if is_schematic => {
            target.y = highest_block as f32 / 2.0;
            let distance = radius as f32 * 0.7 + highest_block as f32 * 0.3;
            target + Vec3::new(0.55, 0.5, 0.75).normalize() * distance
        }
        None => Vec3::new(0.0, highest_block as f32 + 15.0, (radius as f32 * 0.7).min(180.0)),
    };
    let camera = Camera::looking_at(position, target);
    drop(blocks);

    println!("Controls: WASD, ZQSD or the arrows to move, Space / Shift to go up / down,");
    println!("          hold the right mouse button to look around, Ctrl to go faster,");
    println!("          mouse wheel to set the speed, N for day or night,");
    println!("          Page Up / Page Down to change the time, C to let it go by,");
    println!("          F2 for a screenshot, H to hide or show these keys in the window, Esc to quit.");

    let event_loop = EventLoop::new()?;
    let mut app = App {
        meshes,
        texture_layers,
        fog_distance: radius as f32 * 2.0 + 64.0,
        hour: settings.hour,
        cycle_minutes: settings.cycle.unwrap_or(DEFAULT_CYCLE_MINUTES),
        time_goes_by: settings.cycle.is_some(),
        shadows: settings.shadows,
        shows_panel: true,
        panel_lines: Vec::new(),
        screenshot_and_quit: settings.screenshot,
        gpu: None,
        error: None,
        camera,
        held_keys: HashSet::new(),
        looking_around: false,
        speed: BLOCKS_PER_SECOND,
        screenshot_requested: false,
        last_frame: Instant::now(),
        frames_since_title: 0,
        last_title: Instant::now(),
    };
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

struct App {
    /// Emptied once uploaded to the GPU, like the textures.
    meshes: Vec<ChunkMesh>,
    texture_layers: Vec<Vec<u8>>,
    fog_distance: f32,
    hour: f32,
    cycle_minutes: f32,
    time_goes_by: bool,
    shadows: bool,
    shows_panel: bool,
    /// As last drawn; empty when hidden.
    panel_lines: Vec<panel::Line>,
    screenshot_and_quit: Option<PathBuf>,
    gpu: Option<Gpu>,
    error: Option<anyhow::Error>,
    camera: Camera,
    held_keys: HashSet<KeyCode>,
    looking_around: bool,
    speed: f32,
    screenshot_requested: bool,
    last_frame: Instant,
    frames_since_title: u32,
    last_title: Instant,
}

fn timestamped_screenshot_path() -> PathBuf {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    PathBuf::from(format!("ourea-{seconds}.png"))
}

impl App {
    fn move_camera(&mut self, seconds: f32) {
        let held = |keys: &[KeyCode]| keys.iter().any(|key| self.held_keys.contains(key));
        let (forward, right) = self.camera.horizontal_axes();
        let mut direction = Vec3::ZERO;
        // Physical keys: KeyW and KeyA are Z and Q on an AZERTY keyboard.
        if held(&[KeyCode::KeyW, KeyCode::ArrowUp]) {
            direction += forward;
        }
        if held(&[KeyCode::KeyS, KeyCode::ArrowDown]) {
            direction -= forward;
        }
        if held(&[KeyCode::KeyD, KeyCode::ArrowRight]) {
            direction += right;
        }
        if held(&[KeyCode::KeyA, KeyCode::ArrowLeft]) {
            direction -= right;
        }
        if held(&[KeyCode::Space]) {
            direction += Vec3::Y;
        }
        if held(&[KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
            direction -= Vec3::Y;
        }
        let sprint = if held(&[KeyCode::ControlLeft, KeyCode::ControlRight]) { SPRINT_FACTOR } else { 1.0 };
        self.camera.position += direction.normalize_or_zero() * self.speed * sprint * seconds;
    }

    fn pass_time(&mut self, seconds: f32) {
        let mut hours = 0.0;
        if self.time_goes_by {
            hours += seconds * 24.0 / (self.cycle_minutes * 60.0);
        }
        if self.held_keys.contains(&KeyCode::PageUp) {
            hours += seconds * HOURS_PER_SECOND;
        }
        if self.held_keys.contains(&KeyCode::PageDown) {
            hours -= seconds * HOURS_PER_SECOND;
        }
        self.hour = (self.hour + hours).rem_euclid(24.0);
    }

    /// Draws the panel again only when it has something new to say.
    fn update_panel(&mut self) {
        let status = panel::Status { speed: self.speed, hour: self.hour, time_goes_by: self.time_goes_by };
        let lines = if self.shows_panel { panel::lines(&status) } else { Vec::new() };
        if let Some(gpu) = self.gpu.as_mut().filter(|_| lines != self.panel_lines) {
            let picture = (!lines.is_empty()).then(|| panel::draw(&lines));
            gpu.set_panel(picture.as_ref());
            self.panel_lines = lines;
        }
    }

    fn draw_frame(&mut self, event_loop: &ActiveEventLoop) {
        let seconds = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        self.move_camera(seconds);
        self.pass_time(seconds);
        self.update_panel();

        let screenshot = match &self.screenshot_and_quit {
            Some(path) => Some(path.clone()),
            None => std::mem::take(&mut self.screenshot_requested).then(timestamped_screenshot_path),
        };
        let Some(gpu) = &mut self.gpu else { return };
        match (gpu.render(&self.camera, &Daylight::at(self.hour), screenshot.as_deref()), &screenshot) {
            (Ok(()), Some(path)) => println!("Screenshot saved: {}", path.display()),
            (Err(error), _) if self.screenshot_and_quit.is_some() => self.error = Some(error),
            (Err(error), _) => eprintln!("Screenshot failed: {error:#}"),
            (Ok(()), None) => {}
        }
        if self.screenshot_and_quit.is_some() {
            event_loop.exit();
        }
        self.update_title();
    }

    fn update_title(&mut self) {
        self.frames_since_title += 1;
        let elapsed = self.last_title.elapsed().as_secs_f32();
        if elapsed < 0.5 {
            return;
        }
        if let Some(gpu) = &self.gpu {
            let p = self.camera.position;
            gpu.window.set_title(&format!(
                "ourea 3D — {:.0} fps — {} — x {:.0} y {:.0} z {:.0} — speed {:.0} — {}{}",
                self.frames_since_title as f32 / elapsed,
                daylight::clock(self.hour),
                p.x,
                p.y,
                p.z,
                self.speed,
                gpu.adapter_name,
                if self.shows_panel { "" } else { " — H for the keys" }
            ));
        }
        self.frames_since_title = 0;
        self.last_title = Instant::now();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let attributes = Window::default_attributes().with_title("ourea 3D").with_inner_size(LogicalSize::new(1280, 800));
        let gpu = event_loop
            .create_window(attributes)
            .map_err(anyhow::Error::from)
            .and_then(|window| {
                let window = Arc::new(window);
                pollster::block_on(Gpu::new(window, &self.meshes, &self.texture_layers, self.fog_distance, self.shadows))
            });
        match gpu {
            Ok(gpu) => {
                self.meshes = Vec::new();
                self.texture_layers = Vec::new();
                self.last_frame = Instant::now();
                self.gpu = Some(gpu);
            }
            Err(error) => {
                self.error = Some(error);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.resize(size);
                }
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent { physical_key: PhysicalKey::Code(key), state, repeat, .. }, ..
            } => match (key, state) {
                (KeyCode::Escape, ElementState::Pressed) => event_loop.exit(),
                (KeyCode::F2, ElementState::Pressed) => self.screenshot_requested = true,
                (KeyCode::KeyN, ElementState::Pressed) if !repeat => {
                    let is_day = (6.0..18.0).contains(&self.hour);
                    self.hour = if is_day { MIDNIGHT } else { NOON };
                }
                (KeyCode::KeyH, ElementState::Pressed) if !repeat => self.shows_panel = !self.shows_panel,
                (KeyCode::KeyC, ElementState::Pressed) if !repeat => self.time_goes_by = !self.time_goes_by,
                (_, ElementState::Pressed) => {
                    self.held_keys.insert(key);
                }
                (_, ElementState::Released) => {
                    self.held_keys.remove(&key);
                }
            },
            WindowEvent::Focused(false) => {
                self.held_keys.clear();
                self.looking_around = false;
            }
            WindowEvent::MouseInput { state, button: MouseButton::Right, .. } => {
                self.looking_around = state == ElementState::Pressed;
                if let Some(gpu) = &self.gpu {
                    gpu.window.set_cursor_visible(!self.looking_around);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let notches = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                self.speed = (self.speed * 1.25f32.powf(notches)).clamp(2.0, 2000.0);
            }
            WindowEvent::RedrawRequested => self.draw_frame(event_loop),
            _ => {}
        }
    }

    fn device_event(&mut self, _event_loop: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            if self.looking_around {
                self.camera.turn(dx as f32 * RADIANS_PER_PIXEL, dy as f32 * RADIANS_PER_PIXEL);
            }
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(gpu) = &self.gpu {
            gpu.window.request_redraw();
        }
    }
}
