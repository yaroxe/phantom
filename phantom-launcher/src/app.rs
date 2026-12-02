//! The window: left rail, middle pages, bottom dock.

use crate::{
    config::Config,
    fx, java, launch,
    modrinth::{self, Hit, Kind},
    tabs::{builds_tab, mods::{self, InstalledFile}},
    theme,
};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, CursorIcon, FontId, Frame, Layout, Margin,
    Painter, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke, TextEdit, TextureHandle,
    text::{LayoutJob, TextFormat},
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver, Sender},
    thread,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Home,
    Builds,
    Mods,
    Servers,
    Skin,
    Settings,
}

pub enum Msg {
    Launch(Result<String, String>),
    LaunchStatus(String),
    Search(Result<Vec<Hit>, String>),
    Download(String, Result<String, String>),
    Icon(String, Result<Vec<u8>, String>),
    Unpack(usize, usize),
    UpdateAvailable(crate::updater::UpdateInfo),
    UpdateProgress { downloaded: u64, total: u64 },
    UpdateExtracting,
    UpdateSuccess { tag: String },
    UpdateError(String),
    SkinImport(Result<(String, PathBuf, bool), String>),
}

pub struct App {
    pub cfg: Config,
    pub tab: Tab,
    pub javas: Vec<PathBuf>,
    pub versions: Vec<String>,
    pub status: Option<(bool, String)>,
    pub launching: bool,
    pub tx: Sender<Msg>,
    pub rx: Receiver<Msg>,
    // Modrinth
    pub query: String,
    pub kind: Kind,
    pub loader: String,
    pub game_ver: String,
    pub hits: Vec<Hit>,
    pub searching: bool,
    pub mods_loaded: bool,
    pub downloading: HashSet<String>,
    pub mod_status: Option<(bool, String)>,
    pub install_target: String,
    // Icon cache
    pub icons: HashMap<String, TextureHandle>,
    pub loading_icons: HashSet<String>,
    pub creating_profile: bool,
    pub new_profile_name: String,
    pub server_mgr: crate::server::ServerManager,
    /// resources.tar unpacking: (files done, files total).
    pub unpack: Option<(usize, usize)>,
    pub skin_front_tex: Option<egui::TextureHandle>,
    pub skin_side_tex: Option<egui::TextureHandle>,
    pub skin_3d_tex: Option<egui::TextureHandle>,
    pub skin_preview_yaw: f32,
    pub skin_preview_pitch: f32,
    pub skin_preview_dirty: bool,
    pub cached_skin_raw: Option<(String, image::RgbaImage)>,
    pub cached_cape_raw: Option<Option<image::RgbaImage>>,
    pub skin_card_cache: HashMap<String, egui::TextureHandle>,
    pub skin_tab_page: usize,
    pub skin_import_input: String,
    pub skin_importing: bool,
    pub pending_join: Option<String>,
    pub update_state: crate::updater::UpdateState,
    pub phantom_extras: PhantomExtrasState,
}

#[derive(Clone)]
pub struct PhantomExtrasState {
    pub voice_chat: bool,
    pub minimap: bool,
    pub zoom: bool,
    pub dynamic_lights: bool,
    pub waypoints: bool,
    pub p2p_udp: bool,
    pub skin_sync: bool,
    pub entity_lod: bool,
    pub fast_textures: bool,
    pub quick_menu: bool,
    pub pipeline_cache: bool,
    pub dirty_batching: bool,
    pub dynamic_frame_budget: bool,
    pub mob_lod: bool,
    pub drop_cpu_mips: bool,
    pub minimap_mobs: bool,
    pub minimap_players: bool,
    pub minimap_round: bool,
    pub minimap_rotate: bool,
    pub item_durability: bool,
    pub frustum_streaming: bool,
    pub weak_pc_mode: bool,
    pub low_spec_budget: bool,
    pub fast_boot: bool,
    pub dynamic_resolution: bool,
}

impl Default for PhantomExtrasState {
    fn default() -> Self {
        Self {
            voice_chat: true,
            minimap: true,
            zoom: true,
            dynamic_lights: true,
            waypoints: true,
            p2p_udp: true,
            skin_sync: true,
            entity_lod: true,
            fast_textures: true,
            quick_menu: true,
            pipeline_cache: true,
            dirty_batching: true,
            dynamic_frame_budget: true,
            mob_lod: true,
            drop_cpu_mips: true,
            minimap_mobs: true,
            minimap_players: true,
            minimap_round: false,
            minimap_rotate: false,
            item_durability: true,
            frustum_streaming: true,
            weak_pc_mode: false,
            low_spec_budget: true,
            fast_boot: true,
            dynamic_resolution: true,
        }
    }
}

impl PhantomExtrasState {
    fn file_path(game_dir: &Path) -> PathBuf {
        game_dir.join("horizon-extras.txt")
    }

    pub fn load(game_dir: &Path) -> Self {
        let mut s = Self::default();
        let Ok(raw) = fs::read_to_string(Self::file_path(game_dir)) else {
            return s;
        };
        for line in raw.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let b = v.trim().eq_ignore_ascii_case("true");
            match k.trim() {
                "voiceChat" => s.voice_chat = b,
                "minimap" => s.minimap = b,
                "zoom" => s.zoom = b,
                "dynamicLights" => s.dynamic_lights = b,
                "waypoints" => s.waypoints = b,
                "p2pUdp" => s.p2p_udp = b,
                "skinSync" => s.skin_sync = b,
                "entityLod" => s.entity_lod = b,
                "fastTextures" => s.fast_textures = b,
                "quickMenu" => s.quick_menu = b,
                "pipelineCache" => s.pipeline_cache = b,
                "dirtyBatching" => s.dirty_batching = b,
                "dynamicFrameBudget" => s.dynamic_frame_budget = b,
                "mobLod" => s.mob_lod = b,
                "dropCpuMips" => s.drop_cpu_mips = b,
                "minimapMobs" => s.minimap_mobs = b,
                "minimapPlayers" => s.minimap_players = b,
                "minimapShape" => s.minimap_round = v.trim() == "round",
                "minimapRotate" => s.minimap_rotate = b,
                "itemDurability" => s.item_durability = b,
                "frustumStreaming" => s.frustum_streaming = b,
                "weakPcMode" => s.weak_pc_mode = b,
                "lowSpecBudget" => s.low_spec_budget = b,
                "fastBoot" => s.fast_boot = b,
                "dynamicResolution" => s.dynamic_resolution = b,
                _ => {}
            }
        }
        s
    }

    pub fn save(&self, game_dir: &Path) {
        let path = Self::file_path(game_dir);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let pairs: [(&str, String); 25] = [
            ("voiceChat", self.voice_chat.to_string()),
            ("minimap", self.minimap.to_string()),
            ("zoom", self.zoom.to_string()),
            ("dynamicLights", self.dynamic_lights.to_string()),
            ("waypoints", self.waypoints.to_string()),
            ("p2pUdp", self.p2p_udp.to_string()),
            ("skinSync", self.skin_sync.to_string()),
            ("entityLod", self.entity_lod.to_string()),
            ("fastTextures", self.fast_textures.to_string()),
            ("quickMenu", self.quick_menu.to_string()),
            ("pipelineCache", self.pipeline_cache.to_string()),
            ("dirtyBatching", self.dirty_batching.to_string()),
            ("dynamicFrameBudget", self.dynamic_frame_budget.to_string()),
            ("mobLod", self.mob_lod.to_string()),
            ("dropCpuMips", self.drop_cpu_mips.to_string()),
            ("minimapMobs", self.minimap_mobs.to_string()),
            ("minimapPlayers", self.minimap_players.to_string()),
            ("minimapShape", if self.minimap_round { "round" } else { "square" }.into()),
            ("minimapRotate", self.minimap_rotate.to_string()),
            ("itemDurability", self.item_durability.to_string()),
            ("frustumStreaming", self.frustum_streaming.to_string()),
            ("weakPcMode", self.weak_pc_mode.to_string()),
            ("lowSpecBudget", self.low_spec_budget.to_string()),
            ("fastBoot", self.fast_boot.to_string()),
            ("dynamicResolution", self.dynamic_resolution.to_string()),
        ];
        let existing = fs::read_to_string(&path).unwrap_or_default();
        let mut seen = [false; 25];
        let mut lines: Vec<String> = existing
            .lines()
            .map(|line| {
                if let Some((k, _)) = line.split_once(':') {
                    let kt = k.trim();
                    for (i, (key, val)) in pairs.iter().enumerate() {
                        if kt == *key {
                            seen[i] = true;
                            return format!("{key}:{val}");
                        }
                    }
                }
                line.to_string()
            })
            .collect();
        for (i, (key, val)) in pairs.iter().enumerate() {
            if !seen[i] {
                lines.push(format!("{key}:{val}"));
            }
        }
        let mut out = lines.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = fs::write(&path, out);
    }
}

impl App {
    pub fn new() -> App {
        let cfg = Config::load();
        let (tx, rx) = channel();
        let selected = cfg.selected.clone();

        crate::updater::cleanup_old_launcher();

        let tx_upd = tx.clone();
        let cur_ver = crate::updater::get_current_version();
        thread::spawn(move || {
            if let Some(info) = crate::updater::check_for_updates(&cur_ver) {
                let _ = tx_upd.send(Msg::UpdateAvailable(info));
            }
        });

        let phantom_extras = PhantomExtrasState::load(cfg.game_dir());
        App {
            javas: java::detect(cfg.game_dir()),
            versions: launch::installed_versions(cfg.game_dir()),
            cfg,
            tab: Tab::Home,
            status: None,
            launching: false,
            tx,
            rx,
            query: String::new(),
            kind: Kind::Shader,
            loader: "fabric".into(),
            game_ver: String::new(),
            hits: Vec::new(),
            searching: false,
            mods_loaded: false,
            downloading: HashSet::new(),
            mod_status: None,
            install_target: selected,
            icons: HashMap::new(),
            loading_icons: HashSet::new(),
            creating_profile: false,
            new_profile_name: String::new(),
            server_mgr: crate::server::ServerManager::new(),
            unpack: None,
            skin_front_tex: None,
            skin_side_tex: None,
            skin_3d_tex: None,
            skin_preview_yaw: 25.0,
            skin_preview_pitch: 10.0,
            skin_preview_dirty: true,
            cached_skin_raw: None,
            cached_cape_raw: None,
            skin_card_cache: HashMap::new(),
            skin_tab_page: 0,
            skin_import_input: String::new(),
            skin_importing: false,
            pending_join: None,
            update_state: crate::updater::UpdateState::Idle,
            phantom_extras,
        }
    }

    pub fn rescan(&mut self) {
        self.javas = java::detect(self.cfg.game_dir());
        self.versions = launch::installed_versions(self.cfg.game_dir());
        self.phantom_extras = PhantomExtrasState::load(self.cfg.game_dir());
    }

    pub fn entries(&self) -> Vec<(String, &'static str)> {
        let mut e: Vec<(String, &'static str)> = vec![("phantom".into(), "NATIVE")];
        e.extend(self.versions.iter().map(|v| (format!("java:{v}"), "JAVA")));
        e.extend(
            self.cfg
                .custom_jars
                .iter()
                .map(|j| (format!("jar:{j}"), "JAR")),
        );
        e
    }

    pub fn target_folder(&self) -> PathBuf {
        PathBuf::from(self.cfg.game_dir()).join(self.kind.folder())
    }

    pub fn start_play(&mut self, ctx: &egui::Context) {
        self.start_play_server(ctx, None);
    }

    pub fn start_play_server(&mut self, ctx: &egui::Context, server: Option<String>) {
        self.launching = true;
        self.status = None;
        let (cfg, tx, ctx) = (self.cfg.clone(), self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let tx_prog = tx.clone();
            let ctx_prog = ctx.clone();
            if let Err(e) = launch::unpack_resources_if_needed(move |done, total, _| {
                let _ = tx_prog.send(Msg::Unpack(done, total));
                ctx_prog.request_repaint();
            }) {
                let _ = tx.send(Msg::Launch(Err(e)));
                ctx.request_repaint();
                return;
            }
            let _ = tx.send(Msg::Launch(launch::play_server(&cfg, server.as_deref())));
            ctx.request_repaint();
        });
    }

    pub fn start_search(&mut self, ctx: &egui::Context) {
        if self.searching {
            return;
        }
        self.searching = true;
        self.mod_status = None;
        let (q, kind, loader, ver) = (
            self.query.clone(),
            self.kind,
            self.loader.clone(),
            self.game_ver.clone(),
        );
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(Msg::Search(modrinth::search(&q, kind, &loader, &ver)));
            ctx.request_repaint();
        });
    }

    pub fn start_download(&mut self, ctx: &egui::Context, id: String) {
        if !self.downloading.insert(id.clone()) {
            return;
        }
        let dest = self.target_folder();
        let phantom_dir = PathBuf::from(&self.cfg.phantom_dir);
        let is_shader = self.kind == Kind::Shader;
        let is_rp = self.kind == Kind::ResourcePack;
        let (kind, loader, ver) = (self.kind, self.loader.clone(), self.game_ver.clone());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        let title = self
            .hits
            .iter()
            .find(|h| h.project_id == id)
            .map(|h| h.title.clone())
            .unwrap_or_else(|| id.clone());

        thread::spawn(move || {
            if kind == Kind::Modpack {
                let game_dir = dest.parent().unwrap_or(&dest).to_path_buf();
                let res = modrinth::install_mrpack(&id, &loader, &ver, &game_dir, |done, total, name| {
                    let _ = tx.send(Msg::LaunchStatus(format!(
                        "Установка модпака ({done}/{total}): {name}"
                    )));
                    ctx.request_repaint();
                });
                let _ = tx.send(Msg::Download(id, res));
                ctx.request_repaint();
                return;
            }
            let res = modrinth::download(&id, kind, &loader, &ver, &dest);
            if let Ok(ref filename) = res {
                let downloaded_file = dest.join(filename);
                crate::modrinth::record_installed(&dest, &id, filename, &id, &title);
                if is_shader {
                    let p_shader = phantom_dir.join("shaderpacks");
                    let _ = fs::create_dir_all(&p_shader);
                    let _ = fs::copy(&downloaded_file, p_shader.join(filename));
                    crate::modrinth::record_installed(&p_shader, &id, filename, &id, &title);

                    let versions_dir = crate::config::data_root()
                        .join("phantom-launcher")
                        .join("versions");
                    if let Ok(entries) = fs::read_dir(&versions_dir) {
                        for e in entries.flatten() {
                            let p = e.path();
                            if p.is_dir() {
                                let v_shader_dir = p.join("shaderpacks");
                                let _ = fs::create_dir_all(&v_shader_dir);
                                let _ = fs::copy(&downloaded_file, v_shader_dir.join(filename));
                                crate::modrinth::record_installed(&v_shader_dir, &id, filename, &id, &title);
                            }
                        }
                    }
                } else if is_rp {
                    let p_rp = phantom_dir.join("resourcepacks");
                    let _ = fs::create_dir_all(&p_rp);
                    let _ = fs::copy(&downloaded_file, p_rp.join(filename));
                    crate::modrinth::record_installed(&p_rp, &id, filename, &id, &title);
                }
            }
            let _ = tx.send(Msg::Download(id, res));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(addr) = self.pending_join.take() {
            self.start_play_server(ctx, Some(addr));
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::LaunchStatus(s) => {
                    self.status = Some((true, s));
                }
                Msg::Unpack(done, total) => {
                    self.unpack = Some((done, total));
                    self.status = Some((true, format!("Распаковка ресурсов: {done}/{total}")));
                }
                Msg::Launch(r) => {
                    self.launching = false;
                    self.unpack = None;
                    self.status = Some(match r {
                        Ok(m) => (true, m),
                        Err(e) => (false, e),
                    });
                }
                Msg::Search(r) => {
                    self.searching = false;
                    match r {
                        Ok(h) => {
                            if h.is_empty() {
                                self.mod_status = Some((true, "Ничего не найдено".into()));
                            }
                            self.hits = h;
                        }
                        Err(e) => self.mod_status = Some((false, e)),
                    }
                }
                Msg::Download(id, r) => {
                    self.downloading.remove(&id);
                    self.mod_status = Some(match r {
                        Ok(f) => (true, format!("Установлено: {f}")),
                        Err(e) => (false, e),
                    });
                }
                Msg::Icon(id, r) => {
                    self.loading_icons.remove(&id);
                    if let Ok(bytes) = r {
                        if let Ok(img) = image::load_from_memory(&bytes) {
                            let rgba = img.to_rgba8();
                            let (w, h) = rgba.dimensions();
                            let color_image = egui::ColorImage::from_rgba_unmultiplied(
                                [w as usize, h as usize],
                                &rgba.into_raw(),
                            );
                            let texture = ctx.load_texture(
                                format!("icon_{id}"),
                                color_image,
                                egui::TextureOptions::LINEAR,
                            );
                            self.icons.insert(id, texture);
                        }
                    }
                }
                Msg::UpdateAvailable(info) => {
                    self.update_state = crate::updater::UpdateState::Available(info);
                }
                Msg::UpdateProgress { downloaded, total } => {
                    if let crate::updater::UpdateState::Downloading { ref tag, .. } = self.update_state {
                        let tag = tag.clone();
                        self.update_state = crate::updater::UpdateState::Downloading { tag, downloaded, total };
                    }
                }
                Msg::UpdateExtracting => {
                    if let crate::updater::UpdateState::Downloading { ref tag, .. } = self.update_state {
                        let tag = tag.clone();
                        self.update_state = crate::updater::UpdateState::Extracting { tag };
                    }
                }
                Msg::UpdateSuccess { tag } => {
                    self.update_state = crate::updater::UpdateState::ReadyToRestart { tag };
                }
                Msg::UpdateError(err) => {
                    self.update_state = crate::updater::UpdateState::Error(err);
                }
                Msg::SkinImport(res) => {
                    self.skin_importing = false;
                    match res {
                        Ok((name, lib_path, is_slim)) => {
                            self.cfg.skin_path = lib_path.to_string_lossy().to_string();
                            self.cfg.skin_model = if is_slim { "slim".into() } else { "classic".into() };
                            self.skin_preview_dirty = true;
                            self.skin_card_cache.clear();
                            self.cfg.save();
                            self.status = Some((true, format!("Скин «{}» импортирован и применён!", name)));
                        }
                        Err(e) => {
                            self.status = Some((false, format!("Ошибка импорта скина: {e}")));
                        }
                    }
                }
            }
        }
    }

    pub fn start_update(&mut self, ctx: &egui::Context, info: crate::updater::UpdateInfo) {
        self.update_state = crate::updater::UpdateState::Downloading {
            tag: info.tag.clone(),
            downloaded: 0,
            total: info.size_bytes,
        };
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let tx_p = tx.clone();
            let ctx_p = ctx.clone();
            let tx_ext = tx.clone();
            let ctx_ext = ctx.clone();
            let tag = info.tag.clone();

            let res = crate::updater::perform_update(
                &info,
                move |downloaded, total| {
                    let _ = tx_p.send(Msg::UpdateProgress { downloaded, total });
                    ctx_p.request_repaint();
                },
                move || {
                    let _ = tx_ext.send(Msg::UpdateExtracting);
                    ctx_ext.request_repaint();
                },
            );

            match res {
                Ok(()) => {
                    let _ = tx.send(Msg::UpdateSuccess { tag });
                }
                Err(e) => {
                    let _ = tx.send(Msg::UpdateError(e));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn update_banner(&mut self, ctx: &egui::Context, t: f32) {
        let state = &self.update_state;
        if matches!(state, crate::updater::UpdateState::Idle) {
            return;
        }

        let (bg, stroke) = match state {
            crate::updater::UpdateState::ReadyToRestart { .. } => (
                Color32::from_rgb(0x0e, 0x1f, 0x15),
                Stroke::new(1., theme::OK),
            ),
            crate::updater::UpdateState::Error(..) => (
                Color32::from_rgb(0x22, 0x11, 0x11),
                Stroke::new(1., theme::DANGER),
            ),
            _ => (
                Color32::from_rgb(0x18, 0x19, 0x11),
                Stroke::new(1., theme::YELLOW),
            ),
        };

        let frame = Frame::none()
            .fill(bg)
            .stroke(stroke)
            .inner_margin(Margin::symmetric(24., 8.));

        let mut action_start_update: Option<crate::updater::UpdateInfo> = None;
        let mut action_dismiss = false;

        egui::TopBottomPanel::top("update_banner")
            .exact_height(46.)
            .frame(frame)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    match &self.update_state {
                        crate::updater::UpdateState::Available(info) => {
                            let shimmer_yellow = fx::shimmer(t * 0.2);
                            ui.label(RichText::new("⚡").size(17.).color(shimmer_yellow).strong());
                            ui.label(
                                RichText::new(format!("Доступно обновление {}!", info.tag))
                                    .size(14.)
                                    .color(theme::YELLOW)
                                    .strong(),
                            );
                            if info.size_bytes > 0 {
                                let mb = info.size_bytes as f64 / (1024.0 * 1024.0);
                                ui.label(muted(&format!("({mb:.1} МБ)")));
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(RichText::new("✕").size(14.).color(theme::MUTED)).clicked() {
                                    action_dismiss = true;
                                }
                                ui.add_space(8.);
                                let btn = Button::new(
                                    RichText::new("⬇ СКАЧАТЬ И ОБНОВИТЬ")
                                        .size(13.)
                                        .color(Color32::BLACK)
                                        .strong(),
                                )
                                .fill(theme::YELLOW);
                                if ui.add(btn).clicked() {
                                    action_start_update = Some(info.clone());
                                }
                            });
                        }
                        crate::updater::UpdateState::Downloading { tag, downloaded, total } => {
                            ui.spinner();
                            let pct = if *total > 0 {
                                ((*downloaded as f64 / *total as f64) * 100.0) as u32
                            } else {
                                0
                            };
                            let d_mb = *downloaded as f64 / (1024.0 * 1024.0);
                            let t_mb = *total as f64 / (1024.0 * 1024.0);
                            ui.label(
                                RichText::new(format!(
                                    "Скачивание обновления {tag}: {pct}%... ({d_mb:.1}/{t_mb:.1} МБ)"
                                ))
                                .size(14.)
                                .color(theme::TEXT)
                                .strong(),
                            );

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let frac = if *total > 0 {
                                    (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                progress_bar(ui, t, frac, vec2(160., 12.));
                            });
                        }
                        crate::updater::UpdateState::Extracting { tag } => {
                            ui.spinner();
                            ui.label(
                                RichText::new(format!("Установка и распаковка обновления {tag}..."))
                                    .size(14.)
                                    .color(theme::TEXT)
                                    .strong(),
                            );
                        }
                        crate::updater::UpdateState::ReadyToRestart { tag } => {
                            ui.label(
                                RichText::new(format!("✅ Обновлено до {tag}! Перезапустите лаунчер."))
                                    .size(14.)
                                    .color(theme::OK)
                                    .strong(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let btn = Button::new(
                                    RichText::new("🔄 ПЕРЕЗАПУСТИТЬ ЛАУНЧЕР")
                                        .size(13.)
                                        .color(Color32::BLACK)
                                        .strong(),
                                )
                                .fill(theme::OK);
                                if ui.add(btn).clicked() {
                                    crate::updater::restart_launcher();
                                }
                            });
                        }
                        crate::updater::UpdateState::Error(err) => {
                            ui.label(
                                RichText::new(format!("❌ Ошибка обновления: {err}"))
                                    .size(13.)
                                    .color(theme::DANGER),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(RichText::new("✕ ЗАКРЫТЬ").size(12.)).clicked() {
                                    action_dismiss = true;
                                }
                            });
                        }
                        crate::updater::UpdateState::Idle => {}
                    }
                });
            });

        if let Some(info) = action_start_update {
            self.start_update(ctx, info);
        }
        if action_dismiss {
            self.update_state = crate::updater::UpdateState::Idle;
        }
    }

    pub fn hit_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        t: f32,
        i: usize,
        h: &Hit,
        installed: &[InstalledFile],
        installed_map: &crate::modrinth::InstalledMap,
    ) -> Option<String> {
        let mut download_click = None;

        // Check if installed via .phantom_installed.json or matching files
        let is_installed = installed_map.contains_key(&h.project_id)
            || installed.iter().any(|f| {
                let c = f.clean_name.to_lowercase();
                let t = h.title.to_lowercase();
                c.contains(&t) || t.contains(&c)
            });

        // Request icon if needed
        if let Some(ref url) = h.icon_url {
            if !self.icons.contains_key(&h.project_id)
                && !self.loading_icons.contains(&h.project_id)
            {
                self.loading_icons.insert(h.project_id.clone());
                let (tx, id, url, ctx) = (
                    self.tx.clone(),
                    h.project_id.clone(),
                    url.clone(),
                    ctx.clone(),
                );
                thread::spawn(move || {
                    let res = modrinth::fetch_icon(&url);
                    let _ = tx.send(Msg::Icon(id, res));
                    ctx.request_repaint();
                });
            }
        }

        let r = Frame::none()
            .fill(theme::CARD)
            .stroke(Stroke::new(1., theme::BORDER))
            .rounding(Rounding::same(2.))
            .inner_margin(Margin::same(12.))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let icon_size = vec2(44., 44.);
                    if let Some(tex) = self.icons.get(&h.project_id) {
                        ui.image((tex.id(), icon_size));
                    } else {
                        let (a, _) = ui.allocate_exact_size(icon_size, Sense::hover());
                        ui.painter().rect_filled(a, 2., theme::SIDE);
                        ui.painter()
                            .rect_stroke(a, 2., Stroke::new(1., theme::BORDER));
                        let letter = h
                            .title
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_uppercase()
                            .to_string();
                        ui.painter().text(
                            a.center(),
                            Align2::CENTER_CENTER,
                            letter,
                            FontId::proportional(20.),
                            fx::shimmer(t * 0.2 + i as f32 * 0.08),
                        );
                    }

                    let mid_w = (ui.available_width() - 130.0).max(100.0);
                    ui.allocate_ui_with_layout(
                        vec2(mid_w, 44.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            let title: String = h.title.chars().take(24).collect();
                            ui.label(RichText::new(title).size(15.).color(theme::TEXT).strong());
                            ui.label(muted(&format!(
                                "{} · {}",
                                h.author,
                                short_num(h.downloads)
                            )));
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.downloading.contains(&h.project_id) {
                            ui.spinner();
                        } else if is_installed {
                            let _ = ui.add_sized(
                                [120., 32.],
                                Button::new(RichText::new("✓ УСТАНОВЛЕНО").size(13.).color(Color32::from_rgb(0, 40, 10)).strong())
                                    .fill(Color32::from_rgb(34, 197, 94))
                                    .sense(Sense::hover()),
                            );
                        } else if ui
                            .add_sized([110., 32.], primary_button("СКАЧАТЬ"))
                            .clicked()
                        {
                            download_click = Some(h.project_id.clone());
                        }
                    });
                });
                ui.add_space(4.);
                let desc_raw: String = h.description.chars().take(65).collect();
                let desc = if h.description.chars().count() > 65 {
                    format!("{}...", desc_raw.trim_end())
                } else {
                    desc_raw
                };
                ui.label(RichText::new(desc).size(13.));
            });

        let k = ctx.animate_bool_with_time(
            r.response.id.with("hov"),
            r.response.contains_pointer(),
            0.18,
        );
        if k > 0. {
            let col = fx::shimmer(t * 0.3 + i as f32 * 0.1);
            fx::halo(ui.painter(), r.response.rect, col, k, 10. * k);
            ui.painter().rect_stroke(
                r.response.rect,
                2.,
                Stroke::new(1. + k, col.gamma_multiply(0.4 + 0.6 * k)),
            );
        }

        download_click
    }

    fn rail(&mut self, ctx: &egui::Context, t: f32) {
        let frame = Frame::none()
            .fill(theme::SIDE)
            .stroke(Stroke::new(1., theme::BORDER));
        egui::SidePanel::left("rail")
            .exact_width(92.)
            .resizable(false)
            .frame(frame)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(0., 0.);
                let (r, _) = ui.allocate_exact_size(vec2(92., 88.), Sense::hover());
                let c = r.center();
                ui.painter().add(Shape::closed_line(
                    fx::hexagon(c, 21., t * 0.3),
                    Stroke::new(2.5, fx::shimmer(t * 0.2)),
                ));
                ui.painter().text(
                    c,
                    Align2::CENTER_CENTER,
                    "P",
                    FontId::proportional(20.),
                    theme::TEXT,
                );

                let base = ui.cursor().top();
                let left = ui.max_rect().left();
                for (tab, label) in [
                    (Tab::Home, "ГЛАВНАЯ"),
                    (Tab::Builds, "СБОРКИ"),
                    (Tab::Mods, "МОДЫ"),
                    (Tab::Servers, "СЕРВЕРЫ"),
                    (Tab::Skin, "СКИН"),
                    (Tab::Settings, "НАСТРОЙКИ"),
                ] {
                    let (r, resp) = ui.allocate_exact_size(vec2(92., 74.), Sense::click());
                    let active = self.tab == tab;
                    let hot = resp.hovered();
                    let p = ui.painter();
                    if active || hot {
                        let a = if active { 1. } else { 0.6 };
                        p.rect_filled(r, 0., theme::CARD_HI.gamma_multiply(a));
                    }
                    let col = if active {
                        fx::shimmer(t * 0.2)
                    } else if hot {
                        theme::TEXT
                    } else {
                        theme::MUTED
                    };
                    tab_icon(p, tab, pos2(r.center().x, r.top() + 31.), col);
                    p.text(
                        pos2(r.center().x, r.bottom() - 17.),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(13.),
                        col,
                    );
                    if resp.clicked() {
                        self.tab = tab;
                    }
                    resp.on_hover_cursor(CursorIcon::PointingHand);
                }
                // The indicator glides to the active tab instead of jumping.
                let idx = [Tab::Home, Tab::Builds, Tab::Mods, Tab::Servers, Tab::Skin, Tab::Settings]
                    .iter()
                    .position(|x| *x == self.tab)
                    .unwrap_or(0);
                let y = ctx.animate_value_with_time(
                    egui::Id::new("rail_indicator"),
                    base + idx as f32 * 74.,
                    0.25,
                );
                fx::gradient(
                    ui.painter(),
                    Rect::from_min_size(pos2(left, y + 10.), vec2(4., 54.)),
                    t,
                    true,
                    1.,
                );

                // Version display in the sidebar corner
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.add_space(8.0);
                    let cur_ver = crate::updater::get_current_version();
                    ui.label(
                        egui::RichText::new(cur_ver)
                            .size(10.5)
                            .color(theme::MUTED),
                    );
                });
            });
    }

    fn dock(&mut self, ctx: &egui::Context, t: f32) {
        let frame = Frame::none()
            .fill(theme::SIDE)
            .inner_margin(Margin::symmetric(24., 0.));
        egui::TopBottomPanel::bottom("dock")
            .exact_height(100.)
            .frame(frame)
            .show(ctx, |ui| {
                let r = ui.max_rect();
                ui.painter().line_segment(
                    [r.left_top(), r.right_top()],
                    Stroke::new(1., theme::BORDER),
                );
                ui.horizontal_centered(|ui| {
                    // Player input
                    let (avatar_r, _) = ui.allocate_exact_size(vec2(44., 44.), Sense::hover());
                    draw_avatar(ui.painter(), avatar_r, &self.cfg.nickname, t);

                    ui.vertical(|ui| {
                        ui.label(muted("ИГРОК · OFFLINE"));
                        let r = ui.add(
                            TextEdit::singleline(&mut self.cfg.nickname)
                                .desired_width(140.)
                                .font(FontId::proportional(15.)),
                        );
                        if r.lost_focus() {
                            self.cfg.save();
                        }
                    });

                    ui.add_space(20.);

                    // Build selector
                    ui.vertical(|ui| {
                        ui.label(muted("СБОРКА"));
                        let title = build_title(&self.cfg.selected);
                        ui.menu_button(
                            RichText::new(title)
                                .size(15.)
                                .color(theme::TEXT)
                                .strong(),
                            |ui| {
                                ui.set_min_width(240.);
                                for (id, tag) in self.entries() {
                                    let active = id == self.cfg.selected;
                                    let label = format!("[{tag}] {}", build_title(&id));
                                    if ui.selectable_label(active, label).clicked() {
                                        self.cfg.selected = id.clone();
                                        self.install_target = id;
                                        self.cfg.save();
                                        ui.close_menu();
                                    }
                                }
                            },
                        );
                    });

                    ui.add_space(16.);

                    // Status or unpack progress; never wraps under the button.
                    ui.allocate_ui_with_layout(
                        vec2(300., 44.),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if let Some((d, n)) = self.unpack {
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(format!("Распаковка ресурсов {d}/{n}"))
                                            .size(14.)
                                            .color(theme::YELLOW),
                                    );
                                    progress_bar(ui, t, d as f32 / n.max(1) as f32, vec2(280., 8.));
                                });
                            } else if let Some((ok, msg)) = &self.status {
                                let col = if *ok { theme::TEXT_SOFT } else { theme::DANGER };
                                let short: String = msg.chars().take(40).collect();
                                ui.label(RichText::new(short).size(14.).color(col));
                            }
                        },
                    );

                    // PLAY button on right
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_size = vec2(200., 52.);
                        let (r, resp) = ui.allocate_exact_size(btn_size, Sense::click());
                        let hot = resp.hovered();
                        let p = ui.painter();

                        let fill = if self.launching {
                            theme::CARD_HI
                        } else if hot {
                            theme::YELLOW
                        } else {
                            theme::YELLOW.gamma_multiply(0.9)
                        };

                        p.rect_filled(r, 2., fill);
                        p.rect_stroke(r, 2., Stroke::new(1., theme::YELLOW));
                        if hot && !self.launching {
                            fx::gradient(p, r, t, false, 0.4);
                        }

                        let text = if self.launching {
                            "ЗАПУСК..."
                        } else {
                            "▶  ИГРАТЬ"
                        };
                        p.text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            text,
                            FontId::proportional(16.),
                            Color32::BLACK,
                        );

                        if resp.clicked() && !self.launching {
                            self.start_play(ctx);
                        }
                        resp.on_hover_cursor(CursorIcon::PointingHand);
                    });
                });
            });
    }

    fn home(&mut self, ui: &mut egui::Ui, t: f32) {
        egui::ScrollArea::vertical()
            .id_source("home_tab_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                let w = ui.available_width();
                let (hero, _) = ui.allocate_exact_size(vec2(w, 240.), Sense::hover());
                let p = ui.painter().clone();
                p.rect_filled(hero, 4., theme::CARD);
                fx::grid(&p, hero, t);
                fx::particles(&p, hero, t);
                p.rect_stroke(hero, 4., Stroke::new(1., theme::BORDER));
                fx::brackets(&p, hero.shrink(10.), 20., fx::shimmer(t * 0.2));
                fx::reactor(&p, pos2(hero.right() - 150., hero.center().y), 80., t);

                let left = hero.left() + 36.;
                p.text(
                    pos2(left, hero.top() + 28.),
                    Align2::LEFT_TOP,
                    "PHANTOM ENGINE  ·  RUST  ·  WGPU / VULKAN",
                    FontId::proportional(13.),
                    theme::MUTED,
                );
                let mut job = LayoutJob::default();
                for (i, ch) in "PHANTOM".chars().enumerate() {
                    job.append(
                        &ch.to_string(),
                        0.,
                        TextFormat {
                            font_id: FontId::proportional(72.),
                            extra_letter_spacing: 3.,
                            color: fx::shimmer(t * 0.15 + i as f32 * 0.06),
                            ..Default::default()
                        },
                    );
                }
                let galley = p.fonts(|f| f.layout_job(job));
                p.galley(pos2(left, hero.top() + 52.), galley, Color32::WHITE);
                p.text(
                    pos2(left, hero.top() + 150.),
                    Align2::LEFT_TOP,
                    "Нативный движок Rust 26.3 · wgpu / Vulkan",
                    FontId::proportional(15.),
                    theme::TEXT_SOFT,
                );
                p.text(
                    pos2(left, hero.top() + 176.),
                    Align2::LEFT_TOP,
                    "Без аккаунтов. Без ожиданий. Просто играть.",
                    FontId::proportional(15.),
                    theme::MUTED,
                );
                fx::gradient(
                    &p,
                    Rect::from_min_size(pos2(hero.left(), hero.bottom() - 3.), vec2(w, 3.)),
                    t,
                    false,
                    1.,
                );

                ui.add_space(18.);
                if let Some((d, n)) = self.unpack {
                    card(ui, |ui| {
                        ui.label(
                            RichText::new(format!("Распаковка ресурсов: {d} из {n}"))
                                .size(15.)
                                .color(theme::YELLOW)
                                .strong(),
                        );
                        progress_bar(ui, t, d as f32 / n.max(1) as f32, vec2(ui.available_width(), 12.));
                    });
                    ui.add_space(10.);
                }

                ui.columns(3, |cols| {
                    cols[0].vertical(|ui| {
                        card(ui, |ui| {
                            ui.label(muted("СБОРКА ДВИЖКА"));
                            ui.label(RichText::new("Phantom Multi-Core").size(17.).color(theme::YELLOW).strong());
                            ui.label(muted("26.3 · Vulkan / Rayon"));
                        });
                    });
                    cols[1].vertical(|ui| {
                        card(ui, |ui| {
                            ui.label(muted("АКТИВНЫЙ ИГРОК"));
                            let nick_display: String = self.cfg.nickname.chars().take(15).collect();
                            ui.label(RichText::new(nick_display).size(17.).color(theme::TEXT).strong());
                            ui.label(muted("Offline UUID"));
                        });
                    });
                    cols[2].vertical(|ui| {
                        card(ui, |ui| {
                            ui.label(muted("ВЫДЕЛЕНИЕ RAM"));
                            ui.label(RichText::new(format!("{} GB", self.cfg.ram_gb)).size(17.).color(theme::TEXT).strong());
                            ui.label(muted("Для Java версий"));
                        });
                    });
                });
                ui.add_space(60.);
            });
    }

    fn builds(&mut self, ui: &mut egui::Ui, t: f32) {
        builds_tab::render(self, ui, t);
    }

    fn mods(&mut self, ui: &mut egui::Ui, t: f32) {
        mods::render(self, ui, t);
    }

    fn settings(&mut self, ui: &mut egui::Ui, t: f32) {
        heading(ui, t, "НАСТРОЙКИ", "Функции Phantom, память, папки и Java");
        let mut changed = false;
        let mut extras_changed = false;
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("ФУНКЦИИ И ОПТИМИЗАЦИЯ PHANTOM")
                                .color(theme::YELLOW)
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(outline_button("ВКЛЮЧИТЬ ВСЁ ПО УМОЛЧАНИЮ")).clicked() {
                                self.phantom_extras = PhantomExtrasState::default();
                                extras_changed = true;
                            }
                        });
                    });
                    ui.label(muted("Все настройки сохраняются в horizon-extras.txt и доступны в игре по клавише O."));
                    ui.add_space(6.);
                    egui::Grid::new("phantom_extras_grid")
                        .num_columns(2)
                        .spacing([24., 6.])
                        .show(ui, |ui| {
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.voice_chat, "Голосовой чат (микрофон)")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.minimap, "Миникарта в HUD")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.zoom, "Приближение камеры (клавиша C)")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.dynamic_lights, "Динамический свет (факел в руке)")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.waypoints, "Точки на карте (Waypoints)")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.p2p_udp, "Быстрый P2P UDP транспорт")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.skin_sync, "Синхронизация скинов")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.entity_lod, "Умный LOD сущностей (>48/64 бл.)")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.fast_textures, "Быстрая загрузка текстур и кэш")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.quick_menu, "Быстрое оверлей-меню (O + 1..8)")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.pipeline_cache, "Дисковый кэш шейдеров (GPU)")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.dirty_batching, "Пакетный пересчёт секций")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.dynamic_frame_budget, "Адаптивный бюджет кадра")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.mob_lod, "LOD далёких мобов (>48 бл.)")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.drop_cpu_mips, "Очистка CPU-копий текстур")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.frustum_streaming, "Приоритет чанков при полёте")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.minimap_mobs, "Карта: Иконки мобов")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.minimap_players, "Карта: Иконки игроков")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.minimap_round, "Карта: Круглая рамка")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.minimap_rotate, "Карта: Поворот за камерой")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.item_durability, "Прочность предметов при наведении")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.fast_boot, "Быстрый вход в мир и старт")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.low_spec_budget, "Лимит частиц и предметов (FPS)")
                                .changed();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.dynamic_resolution, "Динамическое разрешение при лагах")
                                .changed();
                            ui.end_row();
                            extras_changed |= ui
                                .checkbox(&mut self.phantom_extras.weak_pc_mode, "Режим слабого ПК (i3 / 2015)")
                                .changed();
                            ui.end_row();
                        });
                });
                card(ui, |ui| {
                    let max_ram = crate::config::total_ram_gb();
                    ui.label(muted(&format!("ОПЕРАТИВНАЯ ПАМЯТЬ (RAM) ДЛЯ JAVA (ВСЕГО В ПК: {max_ram} GB)")));
                    changed |= ui
                        .add(egui::Slider::new(&mut self.cfg.ram_gb, 2..=max_ram).suffix(" GB"))
                        .changed();
                });
                card(ui, |ui| {
                    changed |= path_row(
                        ui,
                        "ПАПКА ИГРЫ JAVA (.minecraft)",
                        &mut self.cfg.game_dir,
                        true,
                    );
                });
                card(ui, |ui| {
                    changed |= path_row(
                        ui,
                        "ПАПКА PHANTOM (%APPDATA%\\phantom)",
                        &mut self.cfg.phantom_dir,
                        true,
                    );
                });
                card(ui, |ui| {
                    changed |= path_row(
                        ui,
                        "ПУТЬ К КЛИЕНТУ (phantom-client.exe)",
                        &mut self.cfg.phantom_client,
                        false,
                    );
                });
                card(ui, |ui| {
                    changed |= path_row(
                        ui,
                        "ПУТЬ К JAVAW (javaw.exe)",
                        &mut self.cfg.java_path,
                        false,
                    );
                    if ui.add(outline_button("ПОИСК JAVA ЗАНОВО")).clicked() {
                        self.rescan();
                    }
                });
                ui.add_space(60.);
            });
        if changed {
            self.cfg.save();
            self.phantom_extras = PhantomExtrasState::load(self.cfg.game_dir());
        }
        if extras_changed {
            self.phantom_extras.save(self.cfg.game_dir());
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        if self.tab == Tab::Mods && !self.mods_loaded {
            self.mods_loaded = true;
            self.start_search(ctx);
        }
        ctx.request_repaint_after(Duration::from_millis(33));
        let t = ctx.input(|i| i.time) as f32;

        self.rail(ctx, t);
        self.dock(ctx, t);
        self.update_banner(ctx, t);
        let area = ctx.available_rect();
        let frame = Frame::none()
            .fill(theme::BG)
            .inner_margin(Margin::same(28.));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            fx::dotgrid(ui.painter(), area, 28., theme::BORDER.gamma_multiply(0.7));
            match self.tab {
                Tab::Home => self.home(ui, t),
                Tab::Builds => self.builds(ui, t),
                Tab::Mods => self.mods(ui, t),
                Tab::Servers => crate::server::render_server_tab(&mut self.server_mgr, &self.cfg, ui, t),
                Tab::Skin => crate::tabs::skin_tab::render(self, ui, t),
                Tab::Settings => self.settings(ui, t),
            }
        });
    }
}

// ---------------------------------------------------------------- helpers & widgets

pub fn muted(s: &str) -> RichText {
    RichText::new(s).size(13.).color(theme::MUTED)
}

pub fn heading(ui: &mut egui::Ui, t: f32, title: &str, sub: &str) {
    ui.label(RichText::new(title).size(30.).color(theme::TEXT).strong());
    ui.label(muted(sub));
    let (r, _) = ui.allocate_exact_size(vec2(120., 3.), Sense::hover());
    fx::gradient(ui.painter(), r, t, false, 1.);
    ui.add_space(8.);
}

pub fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::none()
        .fill(theme::CARD)
        .stroke(Stroke::new(1., theme::BORDER))
        .rounding(Rounding::same(2.))
        .inner_margin(Margin::same(16.))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

pub fn primary_button(text: &str) -> Button<'static> {
    Button::new(RichText::new(text).size(14.).color(Color32::BLACK).strong())
        .fill(theme::YELLOW)
        .stroke(Stroke::new(1., theme::YELLOW))
}

pub fn outline_button(text: &str) -> Button<'static> {
    Button::new(RichText::new(text).size(14.).color(theme::YELLOW))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1., theme::YELLOW))
}

pub fn status_line(ui: &mut egui::Ui, status: &Option<(bool, String)>) {
    if let Some((ok, msg)) = status {
        let color = if *ok { theme::OK } else { theme::DANGER };
        ui.label(RichText::new(msg).color(color));
    }
}

pub fn build_title(id: &str) -> String {
    if id == "phantom" {
        "Phantom Engine (Rust)".into()
    } else if let Some(v) = id.strip_prefix("java:") {
        format!("Minecraft {v}")
    } else if let Some(j) = id.strip_prefix("jar:") {
        Path::new(j)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| j.to_string())
    } else {
        id.to_string()
    }
}

fn short_num(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.)
    } else if n >= 1_000 {
        format!("{:.0}K", n as f64 / 1_000.)
    } else {
        n.to_string()
    }
}

fn tab_icon(p: &Painter, tab: Tab, c: Pos2, col: Color32) {
    let s = Stroke::new(1.8, col);
    match tab {
        Tab::Home => {
            p.line_segment([pos2(c.x - 9., c.y + 2.), pos2(c.x, c.y - 7.)], s);
            p.line_segment([pos2(c.x, c.y - 7.), pos2(c.x + 9., c.y + 2.)], s);
            p.rect_stroke(
                Rect::from_center_size(pos2(c.x, c.y + 3.), vec2(12., 10.)),
                0.,
                s,
            );
        }
        Tab::Builds => {
            for (dx, dy) in [(-6., -6.), (6., -6.), (-6., 6.), (6., 6.)] {
                p.rect_stroke(
                    Rect::from_center_size(pos2(c.x + dx, c.y + dy), vec2(8., 8.)),
                    0.,
                    s,
                );
            }
        }
        Tab::Mods => {
            p.circle_stroke(c, 7., s);
            for a in [
                0.0f32,
                std::f32::consts::FRAC_PI_2,
                std::f32::consts::PI,
                std::f32::consts::PI + std::f32::consts::FRAC_PI_2,
            ] {
                p.line_segment(
                    [
                        pos2(c.x + a.cos() * 7., c.y + a.sin() * 7.),
                        pos2(c.x + a.cos() * 10., c.y + a.sin() * 10.),
                    ],
                    s,
                );
            }
        }
        Tab::Servers => {
            for dy in [-5.0f32, 1.0f32, 7.0f32] {
                let rect = Rect::from_center_size(pos2(c.x, c.y + dy), vec2(15., 4.5));
                p.rect_stroke(rect, 0.5, s);
                p.circle_filled(pos2(c.x + 4.5, c.y + dy), 1.0, col);
            }
        }
        Tab::Skin => {
            // Character head
            p.rect_stroke(Rect::from_center_size(pos2(c.x, c.y - 3.), vec2(10., 10.)), 1., s);
            // Character shoulders
            p.line_segment([pos2(c.x - 7., c.y + 7.), pos2(c.x + 7., c.y + 7.)], s);
            p.line_segment([pos2(c.x - 7., c.y + 7.), pos2(c.x - 4., c.y + 3.)], s);
            p.line_segment([pos2(c.x + 7., c.y + 7.), pos2(c.x + 4., c.y + 3.)], s);
        }
        Tab::Settings => {
            p.circle_stroke(c, 8., s);
            p.circle_filled(c, 3., col);
        }
    }
}

fn draw_avatar(p: &Painter, r: Rect, nick: &str, t: f32) {
    p.rect_filled(r, 2., theme::CARD_HI);
    p.rect_stroke(r, 2., Stroke::new(1., theme::BORDER));
    let letter = nick.chars().next().unwrap_or('?').to_uppercase().to_string();
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        letter,
        FontId::proportional(22.),
        fx::shimmer(t * 0.15),
    );
}

fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String, dir: bool) -> bool {
    let mut changed = false;
    ui.label(muted(label));
    ui.horizontal(|ui| {
        let r = ui.add(TextEdit::singleline(value).desired_width(ui.available_width() - 80.));
        changed |= r.changed();
        if ui.button("ОБЗОР").clicked() {
            let picked = if dir {
                rfd::FileDialog::new().pick_folder()
            } else {
                rfd::FileDialog::new().pick_file()
            };
            if let Some(p) = picked {
                *value = p.to_string_lossy().to_string();
                changed = true;
            }
        }
    });
    changed
}

pub fn add_tile(ui: &mut egui::Ui) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(160., 70.), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    let stroke = if hot { Stroke::new(1., theme::YELLOW) } else { Stroke::new(1., theme::BORDER) };
    p.rect_stroke(r, 2., stroke);
    p.text(r.center(), Align2::CENTER_CENTER, "+ Добавить .jar", FontId::proportional(13.), if hot { theme::YELLOW } else { theme::MUTED });
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// A flat progress bar filled with the flowing shimmer.
pub fn progress_bar(ui: &mut egui::Ui, t: f32, frac: f32, size: egui::Vec2) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 2., theme::SIDE);
    p.rect_stroke(r, 2., Stroke::new(1., theme::BORDER));
    let f = frac.clamp(0., 1.);
    if f > 0. {
        fx::gradient(p, Rect::from_min_size(r.min, vec2(r.width() * f, r.height())), t, false, 1.);
    }
}
