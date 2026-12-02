//! Modrinth open REST API v2: search and download shaders, resourcepacks and mods.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const API: &str = "https://api.modrinth.com/v2";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Shader,
    ResourcePack,
    Datapack,
    Mod,
    Modpack,
}

impl Kind {
    pub fn facet(self) -> &'static str {
        match self {
            Kind::Shader => "shader",
            Kind::ResourcePack => "resourcepack",
            Kind::Datapack => "datapack",
            Kind::Mod => "mod",
            Kind::Modpack => "modpack",
        }
    }
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Shader => "shaderpacks",
            Kind::ResourcePack => "resourcepacks",
            Kind::Datapack => "datapacks",
            Kind::Mod => "mods",
            Kind::Modpack => "modpacks",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Shader => "Шейдеры",
            Kind::ResourcePack => "Ресурспаки",
            Kind::Datapack => "Датапаки",
            Kind::Mod => "Моды",
            Kind::Modpack => "Модпаки (.mrpack)",
        }
    }
}

#[derive(Deserialize, Clone)]
pub struct Hit {
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub icon_url: Option<String>,
}

#[derive(Deserialize)]
struct Search {
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
struct Version {
    files: Vec<VFile>,
}

#[derive(Deserialize)]
struct VFile {
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent("phantom/phantom-launcher/1.0")
        .timeout(Duration::from_secs(30))
        .build()
}

fn clean(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect()
}

pub fn search(
    query: &str,
    kind: Kind,
    loader: &str,
    game_version: &str,
) -> Result<Vec<Hit>, String> {
    let (loader, ver) = (clean(loader), clean(game_version));
    let mut facets = vec![format!("[\"project_type:{}\"]", kind.facet())];
    if (kind == Kind::Mod || kind == Kind::Modpack) && !loader.is_empty() {
        facets.push(format!("[\"categories:{loader}\"]"));
    }
    if (kind == Kind::Mod || kind == Kind::Modpack) && !ver.is_empty() {
        facets.push(format!("[\"versions:{ver}\"]"));
    }
    let facets = format!("[{}]", facets.join(","));
    let mut req = agent()
        .get(&format!("{API}/search"))
        .query("facets", &facets)
        .query("limit", "24");

    let q = query.trim();
    if !q.is_empty() {
        req = req.query("query", q);
    } else {
        req = req.query("index", "downloads");
    }

    let res: Search = req
        .call()
        .map_err(|e| format!("Modrinth: {e}"))?
        .into_json()
        .map_err(|e| format!("Modrinth: {e}"))?;
    Ok(res.hits)
}

pub fn download(
    project_id: &str,
    kind: Kind,
    loader: &str,
    game_version: &str,
    dest: &Path,
) -> Result<String, String> {
    let (loader, ver) = (clean(loader), clean(game_version));
    let url = format!("{API}/project/{}/version", clean(project_id));
    
    // First try with filters
    let mut req = agent().get(&url);
    if kind == Kind::Mod && !loader.is_empty() {
        req = req.query("loaders", &format!("[\"{loader}\"]"));
    }
    if kind == Kind::Mod && !ver.is_empty() {
        req = req.query("game_versions", &format!("[\"{ver}\"]"));
    }
    
    let mut versions: Vec<Version> = req
        .call()
        .ok()
        .and_then(|r| r.into_json().ok())
        .unwrap_or_default();

    // Fallback: if no versions matched strict filter, fetch the latest available version without filters
    if versions.is_empty() {
        let fallback_req = agent().get(&url);
        versions = fallback_req
            .call()
            .map_err(|e| format!("Modrinth: {e}"))?
            .into_json()
            .map_err(|e| format!("Modrinth: {e}"))?;
    }

    let file = versions
        .into_iter()
        .next()
        .and_then(|v| {
            let primary = v.files.iter().position(|f| f.primary).unwrap_or(0);
            v.files.into_iter().nth(primary)
        })
        .ok_or("Нет подходящей версии на Modrinth")?;

    let name = Path::new(&file.filename)
        .file_name()
        .ok_or("Некорректное имя файла")?
        .to_string_lossy()
        .to_string();

    fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let target: PathBuf = dest.join(&name);
    let part = dest.join(format!("{name}.part"));

    let resp = agent()
        .get(&file.url)
        .call()
        .map_err(|e| format!("Скачивание: {e}"))?;
    if resp.status() != 200 {
        return Err(format!("Ошибка HTTP {}: {}", resp.status(), file.url));
    }
    let mut reader = resp.into_reader();
    let mut out = fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    std::io::copy(&mut reader, &mut out).map_err(|e| format!("Скачивание: {e}"))?;
    out.flush().map_err(|e| format!("{}: {e}", part.display()))?;
    out.sync_all().map_err(|e| format!("{}: {e}", part.display()))?;
    let meta = out.metadata().map_err(|e| format!("{}: {e}", part.display()))?;
    if meta.len() == 0 {
        drop(out);
        let _ = fs::remove_file(&part);
        return Err("Скачанный файл пустой (0 байт)".into());
    }
    drop(out);
    fs::rename(&part, &target).map_err(|e| format!("{}: {e}", target.display()))?;

    Ok(name)
}

pub fn fetch_icon(url: &str) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    agent()
        .get(url)
        .call()
        .map_err(|e| format!("{e}"))?
        .into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| format!("{e}"))?;
    Ok(buf)
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct InstalledRecord {
    pub filename: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub title: String,
}

pub type InstalledMap = HashMap<String, InstalledRecord>;

pub fn load_installed_map(dir: &Path) -> InstalledMap {
    let path = dir.join(".phantom_installed.json");
    if let Ok(data) = fs::read_to_string(&path) {
        if let Ok(map) = serde_json::from_str::<InstalledMap>(&data) {
            let mut pruned = InstalledMap::new();
            for (k, v) in map {
                let file_p = dir.join(&v.filename);
                let disabled_p = dir.join(format!("{}.disabled", v.filename));
                if file_p.is_file() || disabled_p.is_file() {
                    pruned.insert(k, v);
                }
            }
            return pruned;
        }
    }
    InstalledMap::new()
}

pub fn save_installed_map(dir: &Path, map: &InstalledMap) {
    let path = dir.join(".phantom_installed.json");
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = fs::write(&path, json);
    }
}

pub fn record_installed(dir: &Path, project_id: &str, filename: &str, slug: &str, title: &str) {
    let mut map = load_installed_map(dir);
    map.insert(
        project_id.to_string(),
        InstalledRecord {
            filename: filename.to_string(),
            slug: slug.to_string(),
            title: title.to_string(),
        },
    );
    save_installed_map(dir, &map);
}

pub fn remove_installed_by_file(dir: &Path, file_path: &Path) {
    let filename = file_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let clean = filename.strip_suffix(".disabled").unwrap_or(&filename);
    let mut map = load_installed_map(dir);
    map.retain(|_, v| v.filename != filename && v.filename != clean);
    save_installed_map(dir, &map);
}

#[derive(Deserialize)]
struct MrpackIndex {
    #[serde(default)]
    name: String,
    #[serde(default)]
    files: Vec<MrpackFile>,
}

#[derive(Deserialize)]
struct MrpackFile {
    path: String,
    #[serde(default)]
    downloads: Vec<String>,
    #[serde(default)]
    env: Option<MrpackEnv>,
}

#[derive(Deserialize)]
struct MrpackEnv {
    #[serde(default)]
    client: String,
}

/// Downloads and installs a Modrinth `.mrpack` modpack into `game_dir`:
/// downloads all client files from `modrinth.index.json` and extracts `overrides/` & `client-overrides/`.
pub fn install_mrpack<F: Fn(usize, usize, &str)>(
    project_id: &str,
    loader: &str,
    game_version: &str,
    game_dir: &Path,
    on_progress: F,
) -> Result<String, String> {
    let packs_dir = game_dir.join("modpacks");
    let mrpack_name = download(project_id, Kind::Modpack, loader, game_version, &packs_dir)?;
    let mrpack_path = packs_dir.join(&mrpack_name);

    let file = fs::File::open(&mrpack_path).map_err(|e| format!("Открытие .mrpack: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Чтение .mrpack: {e}"))?;

    let index: MrpackIndex = {
        let mut idx_file = archive
            .by_name("modrinth.index.json")
            .map_err(|_| "В архиве отсутствует modrinth.index.json".to_string())?;
        let mut s = String::new();
        idx_file
            .read_to_string(&mut s)
            .map_err(|e| format!("Чтение индекса: {e}"))?;
        serde_json::from_str(&s).map_err(|e| format!("Парсинг индекса: {e}"))?
    };

    let client_files: Vec<&MrpackFile> = index
        .files
        .iter()
        .filter(|f| f.env.as_ref().is_none_or(|e| e.client != "unsupported"))
        .collect();
    let total = client_files.len();
    let http = agent();

    for (i, mf) in client_files.iter().enumerate() {
        let rel = mf.path.replace('\\', "/");
        if rel.contains("..") || rel.starts_with('/') {
            continue;
        }
        on_progress(i + 1, total, &rel);
        let dest = game_dir.join(&rel);
        if dest.is_file() {
            continue;
        }
        if let Some(parent) = dest.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Some(url) = mf.downloads.first() else {
            continue;
        };
        if let Ok(resp) = http.get(url).call() {
            if resp.status() == 200 {
                let mut reader = resp.into_reader();
                if let Ok(mut out) = fs::File::create(&dest) {
                    let _ = std::io::copy(&mut reader, &mut out);
                }
            }
        }
    }

    // Extract overrides/ and client-overrides/
    for idx in 0..archive.len() {
        let Ok(mut entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        let rel = name
            .strip_prefix("client-overrides/")
            .or_else(|| name.strip_prefix("overrides/"));
        let Some(rel) = rel else {
            continue;
        };
        if rel.is_empty() || rel.contains("..") || rel.starts_with('/') {
            continue;
        }
        let dest = game_dir.join(rel);
        if let Some(parent) = dest.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut out) = fs::File::create(&dest) {
            let _ = std::io::copy(&mut entry, &mut out);
        }
    }

    let label = if index.name.is_empty() { mrpack_name } else { index.name };
    Ok(format!("Модпак «{label}» ({total} файлов)"))
}
