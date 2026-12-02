//! Horizon's extras in the game (`docs/extras.md`); a native mod's minimap
//! (`native_minimap`: its tiles, image and HUD) and zoom (`native_zoom`) on the camera; clicks
//! and frame times for mods (`native_clicks`, `native_frame_rate`).
//! Each hook does nothing while its extra is off and no mod uses it.
use super::{Dim, Game, Screen, native_hooks::NativeMinimap};
use phantom_client::{
    extras::{Corner, Cps, FpsCounter, fov_target},
    extras_hud::{self, Corners},
    hud::{HudBatch, MINIMAP_SPRITE, WORLD_MAP_SIZE, WORLD_MAP_SPRITE},
    minimap::{self, Layer, Minimap, View},
    multiplayer,
    reconnect::{Retry, Tracker},
    title::Mode,
};
use std::time::Duration;
use winit::event::MouseButton;

#[derive(Default)]
pub(super) struct ExtrasState {
    fps: FpsCounter,
    /// Left and right mouse buttons: held, and their clicks.
    mouse: [bool; 2],
    cps: [Cps; 2],
    minimap: Minimap,
    /// The dimension the minimap's tiles belong to.
    minimap_dim: Option<Dim>,
    /// Auto-reconnect's attempts at the current server.
    reconnect: Tracker,
    /// Built-in zoom key (`Extras::zoom_key`, default `C`) held while playing.
    zoom_held: bool,
    /// Temporary zoom multiplier adjusted via scroll wheel while zooming.
    zoom_wheel_level: Option<u8>,
    /// In-game Quick Overlay Menu (`O` key) open state.
    quick_menu_open: bool,
    /// Fullscreen World Map (`M` key) state.
    pub(super) world_map_open: bool,
    world_map_center: [f64; 2],
    world_map_zoom: f32,
    world_map_dirty: bool,
    world_map_drag: bool,
    world_map_rect: [f32; 4],
    world_map_last_compose: Option<std::time::Instant>,
    world_map_image: Vec<u8>,
}
/// CPU time the minimap's tiles may take per frame.
const MINIMAP_BUDGET: Duration = Duration::from_micros(300);
const MINIMAP_BUDGET_WEAK: Duration = Duration::from_micros(120);

impl Game<'_> {
    fn extras_now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
    /// Mouse buttons while playing, for mods' clicks.
    pub(super) fn extras_mouse(&mut self, button: MouseButton, pressed: bool) {
        self.native_mouse_event(button, pressed);
        let i = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            _ => return,
        };
        self.extras.mouse[i] = pressed;
        // For mods (`input.clicks-per-second`, `native_clicks`).
        if pressed {
            let now = self.extras_now();
            self.extras.cps[i].click(now);
        }
    }
    /// Once per frame: the frame's time, and keys let go behind screens.
    pub(super) fn extras_frame(&mut self, elapsed: Duration) {
        // Under agent control the window may lack focus without pausing.
        let focused = self.focused || self.control.is_some();
        let playing = self.screen == Screen::Playing && self.title.is_none() && focused;
        if !playing {
            self.extras.mouse = [false; 2];
            self.extras.zoom_held = false;
            self.extras.zoom_wheel_level = None;
            self.extras.quick_menu_open = false;
            self.extras.world_map_drag = false;
            if self.screen != Screen::Playing || self.title.is_some() {
                self.extras.world_map_open = false;
            }
        }
        self.update_minimap();
        self.update_world_map();
        // For mods (`render.frame-stats`, `native_frame_rate`).
        let now = self.extras_now();
        self.extras.fps.record(now, elapsed.as_secs_f32() * 1000.0);
        self.native_frame(elapsed);
        self.pvp_frame();
        self.recipes_received_now();
    }
    /// The frame counter for mods: fps, min, 1% low.
    pub(super) fn frame_reading(&self) -> (u32, u32, u32) {
        let r = self.extras.fps.reading();
        (r.fps, r.min, r.low)
    }
    /// Attack and use clicks in the last second, and whether each is held.
    pub(super) fn mouse_reading(&mut self) -> ((u32, u32), [bool; 2]) {
        let now = self.extras_now();
        let [l, r] = &mut self.extras.cps;
        let cps = (l.per_second(now) as u32, r.per_second(now) as u32);
        (cps, self.extras.mouse)
    }
    /// Auto-reconnect: a connection to `address` as `name` starts.
    pub(super) fn extras_connecting(&mut self, address: &str, name: &str, lan: bool) {
        self.extras.reconnect.connecting(address, name, lan);
    }
    /// The server this game connected to last.
    pub(super) fn server_address(&self) -> Option<&str> {
        self.extras.reconnect.address()
    }
    /// Auto-reconnect: the server let the player in.
    pub(super) fn extras_joined(&mut self) {
        self.extras.reconnect.joined(std::time::Instant::now());
    }
    /// Auto-reconnect: the player left the server on purpose.
    pub(super) fn extras_left(&mut self) {
        self.extras.reconnect.reset();
    }
    /// Auto-reconnect's next attempt after a disconnect, when it is on and
    /// the reason allows one.
    pub(super) fn reconnect_after(
        &mut self,
        reason: &str,
        key: Option<&str>,
        from_server: bool,
    ) -> Option<Retry> {
        if !self.settings.extras.auto_reconnect {
            self.extras.reconnect.reset();
            return None;
        }
        let now = std::time::Instant::now();
        self.extras.reconnect.ended(reason, key, from_server, now)
    }
    /// Show the attempt's countdown on the Disconnected screen.
    pub(super) fn offer_reconnect(&mut self, retry: Option<Retry>) {
        let Some(retry) = retry else {
            return;
        };
        if let Some(title) = self.title.as_mut()
            && let Mode::Multiplayer(multiplayer::Screen::Disconnected { retry: slot, .. }) =
                &mut title.mode
        {
            log::info!(
                "Phantom: reconnecting to {} in {} s",
                phantom_client::net::shown_address(&retry.address),
                retry.seconds_left(std::time::Instant::now())
            );
            *slot = Some(retry);
        }
    }
    /// Auto-reconnect: connect again once the countdown is over. An
    /// online-mode server gets the signed-in account again: `connect_server`
    /// takes it from `auth::current()`, held in memory for the whole run
    /// (the launcher's session file is gone after the first read).
    pub(super) fn extras_retry(&mut self) -> phantom_client::Result<()> {
        if let Some(retry) = self.title.as_mut().and_then(|t| t.due_retry()) {
            self.connect_server_with_options(&retry.address, &retry.name, None, retry.lan)?;
        }
        Ok(())
    }
    /// The minimap a mod shows (`native_minimap`): its corner, its side
    /// in GUI pixels and its view of the player.
    fn minimap_shown(&self) -> Option<(Corner, f32, View)> {
        let p = self.player.as_ref()?;
        if self.title.is_some() || self.ui.hide_gui {
            return None;
        }
        let m = self.minimap_wanted()?;
        let view = View {
            x: p.position.x,
            z: p.position.z,
            yaw: self.yaw,
            rotate: m.rotate,
            blocks_per_pixel: m.blocks_per_pixel,
            round: m.round,
        };
        Some((m.corner, m.size, view))
    }
    /// The minimap shown: a native mod's (`native_minimap`) or the built-in minimap.
    fn minimap_wanted(&self) -> Option<NativeMinimap> {
        if let Some(m) = self.native_minimap_now() {
            return Some(m);
        }
        self.settings.extras.minimap.then(|| NativeMinimap {
            corner: self.settings.extras.minimap_corner,
            size: f32::from(self.settings.extras.minimap_size).clamp(16.0, 256.0),
            round: self.settings.extras.minimap_round,
            blocks_per_pixel: self.settings.extras.minimap_zoom.clamp(0.5, 4.0),
            rotate: self.settings.extras.minimap_rotate,
        })
    }
    /// Refresh the minimap's tiles within the frame budget, recompose its
    /// image when the view or a tile changed, and queue the upload.
    fn update_minimap(&mut self) {
        let Some((_, _, view)) = self.minimap_shown() else {
            if self.minimap_wanted().is_none() || self.player.is_none() {
                self.extras.minimap.clear();
                self.extras.minimap_dim = None;
            }
            return;
        };
        if self.extras.minimap_dim != Some(self.dim) {
            if let Some(old_dim) = self.extras.minimap_dim {
                self.save_world_map_cache(old_dim);
            }
            self.extras.minimap.clear();
            self.extras.minimap_dim = Some(self.dim);
            self.load_world_map_cache(self.dim);
            self.extras.world_map_dirty = true;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let head = (p.position.y + f64::from(p.dimensions.eye_height)).floor() as i32;
        let (bx, bz) = (view.x.floor() as i32, view.z.floor() as i32);
        // Underground, under a roof or in the Nether: the floor around the player.
        let covered = self.world.light(bx, head, bz) >> 4 == 0;
        let layer = if self.dim == Dim::Nether || covered {
            Layer::Below(head)
        } else {
            Layer::Surface
        };
        // The chunks the image can reach (its corners when it turns).
        let reach = minimap::SIZE as f32 / 2.0 * view.blocks_per_pixel * std::f32::consts::SQRT_2;
        let weak = self.settings.extras.weak_pc_mode
            || self.renderer.as_ref().is_some_and(|r| r.is_weak_gpu());
        let radius = ((reach / 16.0).ceil() as i32 + 1)
            .min(self.settings.render_distance.max(2))
            .min(if weak { 4 } else { i32::MAX });
        let budget = if weak { MINIMAP_BUDGET_WEAK } else { MINIMAP_BUDGET };
        self.extras.minimap.update(
            &self.world,
            self.res.facts(),
            (bx >> 4, bz >> 4),
            radius,
            layer,
            budget,
        );
        if !self.extras.minimap.compose(view) {
            return;
        }
        let Some(rect) = self.gui.atlas.sprites.get(MINIMAP_SPRITE).copied() else {
            return;
        };
        let (w, h) = (self.gui.atlas.width as f32, self.gui.atlas.height as f32);
        self.map_patches.push(phantom_client::font::Patch {
            x: (rect.u0 * w).round() as u32,
            y: (rect.v0 * h).round() as u32,
            width: minimap::SIZE as u32,
            height: minimap::SIZE as u32,
            rgba: self.extras.minimap.image.clone(),
        });
    }

    fn world_map_cache_path(&self, dim: Dim) -> Option<std::path::PathBuf> {
        let tag = match dim {
            Dim::Overworld => "overworld",
            Dim::Nether => "nether",
            Dim::End => "end",
        };
        let mut h: u64 = 0xcbf29ce484222325;
        let mix_source = self
            .remote
            .as_ref()
            .map(|r| r.session.address.as_str())
            .unwrap_or(self.level.name.as_str());
        for &b in mix_source.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        std::env::current_dir()
            .ok()
            .map(|d| d.join(".horizon-cache").join(format!("world_map_v2_{tag}_{h:016x}.bin")))
    }

    fn save_world_map_cache(&self, dim: Dim) {
        if let Some(path) = self.world_map_cache_path(dim) {
            self.extras.minimap.save_world_map(&path);
        }
    }

    fn load_world_map_cache(&mut self, dim: Dim) {
        if let Some(path) = self.world_map_cache_path(dim) {
            self.extras.minimap.load_world_map(&path);
        }
    }

    fn update_world_map(&mut self) {
        if !self.extras.world_map_open || !self.extras.world_map_dirty {
            return;
        }
        if self.extras.world_map_drag
            && self
                .extras
                .world_map_last_compose
                .is_some_and(|t| t.elapsed() < Duration::from_millis(45))
        {
            return;
        }
        self.extras.world_map_dirty = false;
        self.extras.world_map_last_compose = Some(std::time::Instant::now());
        let zoom = if self.extras.world_map_zoom <= 0.0 {
            1.0
        } else {
            self.extras.world_map_zoom
        };
        self.extras.minimap.compose_world_map(
            self.extras.world_map_center[0],
            self.extras.world_map_center[1],
            zoom,
            WORLD_MAP_SIZE as usize,
            self.extras.world_map_drag,
            &mut self.extras.world_map_image,
        );
        let Some(rect) = self.gui.atlas.sprites.get(WORLD_MAP_SPRITE).copied() else {
            return;
        };
        let (w, h) = (self.gui.atlas.width as f32, self.gui.atlas.height as f32);
        self.map_patches.push(phantom_client::font::Patch {
            x: (rect.u0 * w).round() as u32,
            y: (rect.v0 * h).round() as u32,
            width: WORLD_MAP_SIZE,
            height: WORLD_MAP_SIZE,
            rgba: self.extras.world_map_image.clone(),
        });
    }

    pub(super) fn extras_world_map_wheel(&mut self, delta: f32) -> bool {
        if !self.extras.world_map_open || delta.abs() < 0.01 {
            return false;
        }
        let zoom = if self.extras.world_map_zoom <= 0.0 {
            2.0
        } else {
            self.extras.world_map_zoom
        };
        let next = if delta > 0.0 {
            (zoom * 0.75).max(0.05)
        } else {
            (zoom * 1.35).min(64.0)
        };
        self.extras.world_map_zoom = next;
        self.extras.world_map_dirty = true;
        true
    }

    pub(super) fn extras_world_map_drag(&mut self, previous: (f32, f32)) -> bool {
        if !self.extras.world_map_open || !self.extras.world_map_drag {
            return false;
        }
        let scale = self.extras.world_map_rect[3];
        if scale > 0.001 {
            let dx = f64::from(self.cursor.0 - previous.0) / f64::from(scale);
            let dz = f64::from(self.cursor.1 - previous.1) / f64::from(scale);
            self.extras.world_map_center[0] -= dx;
            self.extras.world_map_center[1] -= dz;
            self.extras.world_map_dirty = true;
        }
        true
    }

    pub(super) fn extras_world_map_mouse(
        &mut self,
        button: winit::event::MouseButton,
        pressed: bool,
    ) -> bool {
        use winit::event::MouseButton;
        if !self.extras.world_map_open {
            return false;
        }
        let [mx, my, side, scale] = self.extras.world_map_rect;
        let (cx, cy) = self.cursor;
        if button == MouseButton::Left {
            if !pressed {
                if self.extras.world_map_drag {
                    self.extras.world_map_drag = false;
                    self.extras.world_map_last_compose = None;
                    self.extras.world_map_dirty = true;
                }
                return true;
            }
            // Check header quick buttons: [Убр.метку] [На себя] [+] [-] [X]
            let btn_y = my - 22.0;
            if cy >= btn_y && cy <= btn_y + 16.0 {
                let close_x = mx + side - 20.0;
                let minus_x = close_x - 24.0;
                let plus_x = minus_x - 24.0;
                let center_x = plus_x - 60.0;
                let clear_wp_x = center_x - 74.0;
                if cx >= close_x && cx <= close_x + 20.0 {
                    self.extras.world_map_open = false;
                    self.extras.world_map_drag = false;
                    self.save_world_map_cache(self.dim);
                    self.capture(true);
                    return true;
                }
                if cx >= minus_x && cx <= minus_x + 20.0 {
                    self.extras.world_map_zoom = (self.extras.world_map_zoom * 1.35).min(64.0);
                    self.extras.world_map_dirty = true;
                    return true;
                }
                if cx >= plus_x && cx <= plus_x + 20.0 {
                    self.extras.world_map_zoom = (self.extras.world_map_zoom * 0.75).max(0.05);
                    self.extras.world_map_dirty = true;
                    return true;
                }
                if cx >= center_x && cx <= center_x + 56.0 {
                    if let Some(p) = self.player.as_ref() {
                        self.extras.world_map_center = [p.position.x, p.position.z];
                        self.extras.world_map_dirty = true;
                    }
                    return true;
                }
                if cx >= clear_wp_x && cx <= clear_wp_x + 70.0 {
                    self.custom_waypoint = None;
                    self.death_waypoint = None;
                    return true;
                }
            }
            if cx >= mx && cx <= mx + side && cy >= my && cy <= my + side {
                self.extras.world_map_drag = true;
            }
            return true;
        }
        if button == MouseButton::Right && pressed && scale > 0.001
            && cx >= mx && cx <= mx + side && cy >= my && cy <= my + side
        {
            let map_cx = mx + side * 0.5;
            let map_cy = my + side * 0.5;
            let wx = self.extras.world_map_center[0] + f64::from((cx - map_cx) / scale);
            let wz = self.extras.world_map_center[1] + f64::from((cy - map_cy) / scale);
            let y = self.player.as_ref().map_or(64.0, |p| p.position.y);
            self.custom_waypoint = Some(([wx, y, wz], self.dim));
            return true;
        }
        true
    }

    pub(super) fn extras_world_map_key(
        &mut self,
        key: winit::keyboard::KeyCode,
        pressed: bool,
    ) -> bool {
        use winit::keyboard::KeyCode;
        if !pressed {
            return false;
        }
        let playing = self.screen == Screen::Playing
            && self.title.is_none()
            && self.sign_edit.is_none()
            && self.book.is_none()
            && !self.dialog_open();
        if !playing {
            return false;
        }
        if key == KeyCode::KeyM {
            self.extras.world_map_open = !self.extras.world_map_open;
            if self.extras.world_map_open {
                self.capture(false);
                if let Some(p) = self.player.as_ref() {
                    self.extras.world_map_center = [p.position.x, p.position.z];
                }
                if self.extras.world_map_zoom <= 0.0 {
                    self.extras.world_map_zoom = 1.0;
                }
                self.extras.world_map_dirty = true;
            } else {
                self.extras.world_map_drag = false;
                self.save_world_map_cache(self.dim);
                self.capture(true);
            }
            return true;
        }
        if !self.extras.world_map_open {
            return false;
        }
        let step = 32.0 * f64::from(self.extras.world_map_zoom.max(0.5));
        match key {
            KeyCode::Escape => {
                self.extras.world_map_open = false;
                self.extras.world_map_drag = false;
                self.save_world_map_cache(self.dim);
                self.capture(true);
            }
            KeyCode::KeyW | KeyCode::ArrowUp => {
                self.extras.world_map_center[1] -= step;
                self.extras.world_map_dirty = true;
            }
            KeyCode::KeyS | KeyCode::ArrowDown => {
                self.extras.world_map_center[1] += step;
                self.extras.world_map_dirty = true;
            }
            KeyCode::KeyA | KeyCode::ArrowLeft => {
                self.extras.world_map_center[0] -= step;
                self.extras.world_map_dirty = true;
            }
            KeyCode::KeyD | KeyCode::ArrowRight => {
                self.extras.world_map_center[0] += step;
                self.extras.world_map_dirty = true;
            }
            KeyCode::Equal | KeyCode::NumpadAdd => {
                self.extras.world_map_zoom = (self.extras.world_map_zoom * 0.75).max(0.05);
                self.extras.world_map_dirty = true;
            }
            KeyCode::Minus | KeyCode::NumpadSubtract => {
                self.extras.world_map_zoom = (self.extras.world_map_zoom * 1.35).min(64.0);
                self.extras.world_map_dirty = true;
            }
            KeyCode::Delete | KeyCode::Backspace => {
                self.custom_waypoint = None;
                self.death_waypoint = None;
            }
            KeyCode::KeyC => {
                if let Some(p) = self.player.as_ref() {
                    self.extras.world_map_center = [p.position.x, p.position.z];
                    self.extras.world_map_dirty = true;
                }
            }
            KeyCode::KeyN => {
                let y = self.player.as_ref().map_or(64.0, |p| p.position.y);
                self.custom_waypoint = Some((
                    [
                        self.extras.world_map_center[0],
                        y,
                        self.extras.world_map_center[1],
                    ],
                    self.dim,
                ));
            }
            _ => return false,
        }
        true
    }
    /// Handle `O` key to toggle the in-game Quick Overlay Menu, and `1..8` to toggle extras inside it.
    pub(super) fn extras_quick_menu_key(
        &mut self,
        key: winit::keyboard::KeyCode,
        pressed: bool,
    ) -> bool {
        use winit::keyboard::KeyCode;
        if !pressed || !self.settings.extras.quick_menu {
            return false;
        }
        let playing = self.screen == Screen::Playing
            && self.title.is_none()
            && self.sign_edit.is_none()
            && self.book.is_none()
            && !self.dialog_open();
        if !playing {
            return false;
        }
        if key == KeyCode::KeyO {
            self.extras.quick_menu_open = !self.extras.quick_menu_open;
            return true;
        }
        if !self.extras.quick_menu_open {
            return false;
        }
        let e = &mut self.settings.extras;
        let toggled = match key {
            KeyCode::Digit1 => {
                e.voice_chat = !e.voice_chat;
                true
            }
            KeyCode::Digit2 => {
                e.minimap = !e.minimap;
                true
            }
            KeyCode::Digit3 => {
                e.zoom = !e.zoom;
                true
            }
            KeyCode::Digit4 => {
                e.dynamic_lights = !e.dynamic_lights;
                true
            }
            KeyCode::Digit5 => {
                e.waypoints = !e.waypoints;
                true
            }
            KeyCode::Digit6 => {
                e.p2p_udp = !e.p2p_udp;
                true
            }
            KeyCode::Digit7 => {
                e.skin_sync = !e.skin_sync;
                true
            }
            KeyCode::Digit8 => {
                e.entity_lod = !e.entity_lod;
                true
            }
            KeyCode::Escape => {
                self.extras.quick_menu_open = false;
                return true;
            }
            _ => false,
        };
        if toggled {
            let dir = self
                .options
                .game_dir
                .clone()
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            self.settings.extras.save(&dir);
        }
        toggled
    }

    /// Handle built-in zoom key press/release while playing (`Extras::zoom_key`, default `C`).
    pub(super) fn extras_zoom_key(&mut self, key: winit::keyboard::KeyCode, pressed: bool) {
        if !self.settings.extras.zoom {
            self.extras.zoom_held = false;
            self.extras.zoom_wheel_level = None;
            return;
        }
        let playing = self.screen == Screen::Playing
            && self.title.is_none()
            && self.sign_edit.is_none()
            && self.book.is_none()
            && !self.dialog_open();
        if !pressed {
            if phantom_client::keybinds::key_name(key)
                .is_some_and(|n| n == self.settings.extras.zoom_key)
            {
                self.extras.zoom_held = false;
                self.extras.zoom_wheel_level = None;
            }
            return;
        }
        if playing
            && phantom_client::keybinds::key_name(key)
                .is_some_and(|n| n == self.settings.extras.zoom_key)
        {
            self.extras.zoom_held = true;
        }
    }
    /// Adjust zoom magnification with mouse wheel while holding zoom key.
    pub(super) fn extras_zoom_wheel(&mut self, delta: f32) -> bool {
        if !self.settings.extras.zoom || !self.extras.zoom_held || delta == 0.0 {
            return false;
        }
        let cur = self
            .extras
            .zoom_wheel_level
            .unwrap_or_else(|| self.settings.extras.zoom_level.clamp(2, 10));
        let next = if delta > 0.0 {
            cur.saturating_add(1).min(12)
        } else {
            cur.saturating_sub(1).max(2)
        };
        self.extras.zoom_wheel_level = Some(next);
        true
    }
    /// A mod's zoom in effect (`native_zoom`), or Horizon's built-in zoom (`Extras::zoom`):
    /// (factor, smooth, turning scale); none is 1.
    fn zoom_now(&self) -> (f32, bool, f64) {
        if let Some(z) = self.native_zoom_now() {
            return (z.factor, z.smooth, f64::from(z.turn));
        }
        if self.settings.extras.zoom && self.extras.zoom_held {
            let level = self
                .extras
                .zoom_wheel_level
                .unwrap_or_else(|| self.settings.extras.zoom_level.clamp(2, 10));
            let factor = f32::from(level);
            let turn = if self.settings.extras.zoom_sensitivity {
                1.0 / f64::from(factor)
            } else {
                1.0
            };
            return (factor, self.settings.extras.zoom_smooth, turn);
        }
        (1.0, true, 1.0)
    }
    /// The field-of-view modifier target, divided by a smooth zoom.
    pub(super) fn zoomed_fov_target(&self, vanilla: f32) -> f32 {
        match self.zoom_now() {
            (factor, true, _) => fov_target(vanilla, factor),
            _ => vanilla,
        }
    }
    /// The field of view in degrees, divided by an instant zoom.
    pub(super) fn zoomed_fov_degrees(&self, fov: f32) -> f32 {
        match self.zoom_now() {
            (factor, false, _) => fov / factor,
            _ => fov,
        }
    }
    /// Mouse turning while zoomed.
    pub(super) fn zoom_turn_scale(&self) -> f64 {
        self.zoom_now().2
    }
    /// The minimap and mods' corner panels, in the HUD layer (hidden with F1
    /// by the caller). The top left corner gives way to the debug screen.
    pub(super) fn draw_extras(&mut self, batch: &mut HudBatch) {
        let map = self.minimap_shown();
        let visible = |corner| !(self.debug && corner == Corner::TopLeft);
        let mut corners = Corners::new(batch.width, batch.height, self.effect_rows_height());
        let atlas = &self.gui.atlas;
        if let Some((map_corner, map_size, view)) = map
            && visible(map_corner)
            && !self.extras.minimap.image.is_empty()
            && let Some(image) = atlas.sprites.get(MINIMAP_SPRITE).copied()
        {
            let arrow = if view.rotate { 0.0 } else { 180.0 + view.yaw };
            let coords = self.player.as_ref().map(|p| {
                [
                    p.position.x.floor() as i32,
                    p.position.y.floor() as i32,
                    p.position.z.floor() as i32,
                ]
            });
            let mut markers = Vec::new();
            let show_mobs = self.settings.extras.minimap_mobs;
            let show_players = self.settings.extras.minimap_players;
            if (show_mobs || show_players) && let Some(player) = self.player.as_ref() {
                let (r_ax, f_ax) = view.axes();
                let scale = (map_size / minimap::SIZE as f32) / view.blocks_per_pixel;
                let max_r = map_size * 0.5 - 4.0;
                let mut mob_list: Vec<(f64, f32, f32, u32)> = Vec::new();
                for mob in &self.mobs {
                    if mob.removed {
                        continue;
                    }
                    let is_player = &*mob.kind.id == "minecraft:player";
                    if (is_player && !show_players) || (!is_player && !show_mobs) {
                        continue;
                    }
                    let dx = mob.position.x - player.position.x;
                    let dz = mob.position.z - player.position.z;
                    let d2 = dx * dx + dz * dz;
                    if !is_player && d2 > 36.0 * 36.0 {
                        continue;
                    }
                    // Project world delta onto minimap axes (u right, v down).
                    let u = ((dx * r_ax[0] + dz * r_ax[1]) as f32) * scale;
                    let v = (-(dx * f_ax[0] + dz * f_ax[1]) as f32) * scale;
                    let inside = if view.round {
                        u * u + v * v <= max_r * max_r
                    } else {
                        u.abs() <= max_r && v.abs() <= max_r
                    };
                    if !inside {
                        continue;
                    }
                    let color = if is_player {
                        phantom_client::hud::rgba(60, 220, 255, 255)
                    } else if mob.kind.category == "monster" {
                        phantom_client::hud::rgba(255, 90, 75, 255)
                    } else {
                        phantom_client::hud::rgba(110, 235, 115, 255)
                    };
                    if is_player {
                        markers.push(extras_hud::MinimapMarker {
                            u,
                            v,
                            color,
                            size: 3.5,
                        });
                    } else {
                        mob_list.push((d2, u, v, color));
                    }
                }
                mob_list.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (_, u, v, color) in mob_list.into_iter().take(12) {
                    markers.push(extras_hud::MinimapMarker {
                        u,
                        v,
                        color,
                        size: 2.5,
                    });
                }
            }
            let look = extras_hud::MinimapLook {
                corner: map_corner,
                size: map_size,
                image,
                arrow,
                round: view.round,
                coords,
                markers: &markers,
            };
            extras_hud::draw_minimap(batch, atlas, &mut corners, &look);
        }
        self.draw_pvp_hud(batch, &mut corners);
        self.native_hud(batch, &mut corners);
        self.draw_phantom_hud(batch, &mut corners);
    }

    fn draw_phantom_hud(&mut self, batch: &mut HudBatch, corners: &mut Corners) {
        let atlas = &self.gui.atlas;
        // 1. Voice Chat HUD widget (BottomLeft)
        if self.settings.extras.voice_chat
            && self.settings.extras.voice_hud
            && self.remote.is_some()
        {
            let mut owned: Vec<(String, u32)> = Vec::new();
            let p2p_tag = if self.settings.extras.p2p_udp && self.p2p.has_direct_peers() {
                " [P2P]"
            } else {
                ""
            };
            if self.voice_muted {
                owned.push((format!("MIC OFF [V]{p2p_tag}"), 0xFF6B6B));
            } else if self.voice_ptt {
                owned.push((format!("MIC ON [V]{p2p_tag}"), 0x4ADE80));
            } else {
                owned.push((format!("MIC [V]{p2p_tag}"), 0xA1A1AA));
            }
            for id in self.voice.active_speaker_ids() {
                owned.push((format!("> {}", self.speaker_name(id)), 0xFACC15));
            }
            let refs: Vec<(&str, u32)> = owned.iter().map(|(s, c)| (s.as_str(), *c)).collect();
            extras_hud::draw_lines(batch, atlas, corners, Corner::BottomLeft, &refs);
        }

        // 2. Waypoints HUD widget (BottomLeft)
        if self.settings.extras.waypoints
            && let Some(p) = &self.player
        {
            let mut owned: Vec<(String, u32)> = Vec::new();
            let format_wp = |label: &str, wp: ([f64; 3], Dim)| -> Option<String> {
                if wp.1 != self.dim {
                    return None;
                }
                let dx = wp.0[0] - p.position.x;
                let dz = wp.0[2] - p.position.z;
                let dist = (dx * dx + dz * dz).sqrt().round() as i32;
                let target_yaw = (-dx).atan2(dz).to_degrees() as f32;
                let rel = (target_yaw - p.yaw).rem_euclid(360.0);
                let arrow = match ((rel + 22.5) / 45.0).floor() as i32 % 8 {
                    0 => "Прямо",
                    1 => "Пр-вперёд",
                    2 => "Справа",
                    3 => "Пр-назад",
                    4 => "Сзади",
                    5 => "Лев-назад",
                    6 => "Слева",
                    _ => "Лев-вперёд",
                };
                Some(format!("{label}: {dist}m [{arrow}]"))
            };
            if let Some(wp) = self.death_waypoint
                && let Some(line) = format_wp("Death", wp)
            {
                owned.push((line, 0xF87171));
            }
            if let Some(wp) = self.custom_waypoint
                && let Some(line) = format_wp("Метка", wp)
            {
                owned.push((line, 0x38BDF8));
            }
            if !owned.is_empty() {
                let refs: Vec<(&str, u32)> = owned.iter().map(|(s, c)| (s.as_str(), *c)).collect();
                extras_hud::draw_lines(batch, atlas, corners, Corner::BottomLeft, &refs);
            }
        }

        // 3. In-game Quick Overlay Menu (`O` key)
        if self.settings.extras.quick_menu && self.extras.quick_menu_open {
            let e = &self.settings.extras;
            let state = |on: bool| if on { "ON" } else { "OFF" };
            let col = |on: bool| if on { 0x4ADE80 } else { 0xF87171 };
            let owned = [
                ("PHANTOM БЫСТРОЕ МЕНЮ [O]".to_string(), 0xFACC15),
                (format!("[1] Голосовой чат (V/K): {}", state(e.voice_chat)), col(e.voice_chat)),
                (format!("[2] Миникарта: {}", state(e.minimap)), col(e.minimap)),
                (format!("[3] Зум (C): {}", state(e.zoom)), col(e.zoom)),
                (format!("[4] Динам. свет (Факел): {}", state(e.dynamic_lights)), col(e.dynamic_lights)),
                (format!("[5] Метки (N / Death): {}", state(e.waypoints)), col(e.waypoints)),
                (format!("[6] Прямой P2P UDP: {}", state(e.p2p_udp)), col(e.p2p_udp)),
                (format!("[7] Скины и плащи: {}", state(e.skin_sync)), col(e.skin_sync)),
                (format!("[8] Entity LOD: {}", state(e.entity_lod)), col(e.entity_lod)),
            ];
            let refs: Vec<(&str, u32)> = owned.iter().map(|(s, c)| (s.as_str(), *c)).collect();
            extras_hud::draw_lines(batch, atlas, corners, Corner::TopLeft, &refs);
        }

        // 4. Fullscreen World Map (`M` key)
        if self.extras.world_map_open {
            let sw = batch.width as f32;
            let sh = batch.height as f32;
            batch.fill(atlas, 0.0, 0.0, sw, sh, phantom_client::hud::rgba(6, 8, 12, 200));
            let side = (sw.min(sh) * 0.78).clamp(180.0, 440.0);
            let mx = (sw - side) * 0.5;
            let my = (sh - side) * 0.5 + 4.0;
            let zoom = self.extras.world_map_zoom.max(0.05);
            let scale = (side / WORLD_MAP_SIZE as f32) / zoom;
            self.extras.world_map_rect = [mx, my, side, scale];
            // Outer shadow + gold frame + header/footer panels
            batch.fill(atlas, mx - 4.0, my - 26.0, side + 8.0, side + 46.0, phantom_client::hud::rgba(10, 12, 18, 240));
            batch.fill(atlas, mx - 2.0, my - 2.0, side + 4.0, side + 4.0, phantom_client::hud::rgba(232, 184, 52, 230));
            if let Some(rect) = atlas.sprites.get(WORLD_MAP_SPRITE).copied() {
                batch.rect_uv(mx, my, side, side, rect, u32::MAX);
            }
            let cx = mx + side * 0.5;
            let cy = my + side * 0.5;
            let map_cx = self.extras.world_map_center[0];
            let map_cz = self.extras.world_map_center[1];
            let mut draw_dot = |wx: f64, wz: f64, sz: f32, col: u32, label: Option<&str>| {
                let px = cx + ((wx - map_cx) as f32) * scale;
                let py = cy + ((wz - map_cz) as f32) * scale;
                if px >= mx + 4.0 && px <= mx + side - 4.0 && py >= my + 4.0 && py <= my + side - 4.0 {
                    batch.fill(atlas, px - sz * 0.5 - 1.0, py - sz * 0.5 - 1.0, sz + 2.0, sz + 2.0, phantom_client::hud::rgba(0, 0, 0, 230));
                    batch.fill(atlas, px - sz * 0.5, py - sz * 0.5, sz, sz, col);
                    if let Some(txt) = label {
                        batch.text(atlas, txt, px + sz * 0.6 + 2.0, py - 4.0, col, true);
                    }
                }
            };
            if let Some(p) = self.player.as_ref() {
                draw_dot(p.position.x, p.position.z, 5.5, phantom_client::hud::rgba(255, 255, 255, 255), Some("Вы"));
                if self.settings.extras.minimap_mobs {
                    let mut nearby: Vec<(f64, f64, f64, u32)> = Vec::new();
                    for mob in &self.mobs {
                        if mob.removed {
                            continue;
                        }
                        let is_player = &*mob.kind.id == "minecraft:player";
                        if is_player {
                            draw_dot(mob.position.x, mob.position.z, 4.5, phantom_client::hud::rgba(60, 220, 255, 255), None);
                        } else {
                            let dx = mob.position.x - p.position.x;
                            let dz = mob.position.z - p.position.z;
                            let d2 = dx * dx + dz * dz;
                            if d2 <= 40.0 * 40.0 {
                                let col = if mob.kind.category == "monster" {
                                    phantom_client::hud::rgba(255, 90, 75, 255)
                                } else {
                                    phantom_client::hud::rgba(110, 235, 115, 255)
                                };
                                nearby.push((d2, mob.position.x, mob.position.z, col));
                            }
                        }
                    }
                    nearby.sort_by(|a, b| a.0.total_cmp(&b.0));
                    for (_, wx, wz, col) in nearby.into_iter().take(12) {
                        draw_dot(wx, wz, 2.5, col, None);
                    }
                }
            }
            if let Some((wp, dim)) = self.death_waypoint
                && dim == self.dim
            {
                draw_dot(wp[0], wp[2], 5.0, phantom_client::hud::rgba(248, 113, 113, 255), Some("Смерть"));
            }
            if let Some((wp, dim)) = self.custom_waypoint
                && dim == self.dim
            {
                draw_dot(wp[0], wp[2], 5.0, phantom_client::hud::rgba(56, 189, 248, 255), Some("Метка"));
            }
            // Cursor world coordinates in header
            let (cur_x, cur_y) = self.cursor;
            let cursor_info = if cur_x >= mx && cur_x <= mx + side && cur_y >= my && cur_y <= my + side {
                let wx = (map_cx + f64::from((cur_x - cx) / scale)).round() as i32;
                let wz = (map_cz + f64::from((cur_y - cy) / scale)).round() as i32;
                format!("Курсор: {wx}, {wz}   Зум: {zoom:.1}x")
            } else {
                format!("Центр: {}, {}   Зум: {zoom:.1}x", map_cx.round() as i32, map_cz.round() as i32)
            };
            batch.text(atlas, &cursor_info, mx + 4.0, my - 19.0, phantom_client::hud::rgba(250, 204, 21, 255), true);
            // Header clickable buttons: [Убр.метку] [На себя] [+] [-] [X]
            let btn_y = my - 22.0;
            let close_x = mx + side - 20.0;
            let minus_x = close_x - 24.0;
            let plus_x = minus_x - 24.0;
            let center_x = plus_x - 60.0;
            let clear_wp_x = center_x - 74.0;
            let mut draw_btn = |bx: f32, bw: f32, txt: &str, col: u32| {
                let hov = cur_x >= bx && cur_x <= bx + bw && cur_y >= btn_y && cur_y <= btn_y + 16.0;
                let bg = if hov { phantom_client::hud::rgba(60, 68, 88, 245) } else { phantom_client::hud::rgba(30, 35, 48, 235) };
                batch.fill(atlas, bx, btn_y, bw, 16.0, bg);
                batch.text(atlas, txt, bx + 4.0, btn_y + 4.0, col, true);
            };
            if self.custom_waypoint.is_some() || self.death_waypoint.is_some() {
                draw_btn(clear_wp_x, 70.0, "Убр.метку", phantom_client::hud::rgba(248, 113, 113, 255));
            }
            draw_btn(center_x, 56.0, "На себя", phantom_client::hud::rgba(240, 244, 250, 255));
            draw_btn(plus_x, 20.0, " +", phantom_client::hud::rgba(74, 222, 128, 255));
            draw_btn(minus_x, 20.0, " -", phantom_client::hud::rgba(248, 113, 113, 255));
            draw_btn(close_x, 20.0, " X", phantom_client::hud::rgba(248, 113, 113, 255));

            let hint = "[ЛКМ] Двигать  [Колесо] Зум  [ПКМ] Метка  [Del] Убр.метку  [M/Esc] Закрыть";
            batch.text(atlas, hint, mx + 4.0, my + side + 6.0, phantom_client::hud::rgba(210, 215, 225, 240), true);
        }
    }
    /// The height the status effect icons take at the top right
    /// (`Hud.extractEffects`: beneficial at y 1, harmful at y 26).
    fn effect_rows_height(&self) -> f32 {
        let effects = &self.potions.effects.list;
        if effects.is_empty() || self.screen != Screen::Playing || self.pvp_effects_shown() {
            return 0.0;
        }
        let harmful = effects.iter().any(|e| {
            phantom_client::brewing::effect(e.id)
                .is_some_and(|d| d.category != phantom_client::brewing::Category::Beneficial)
        });
        if harmful { 50.0 } else { 25.0 }
    }
}
