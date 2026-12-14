use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

pub const DEFAULT_SPLIT_RATIO: f32 = 0.45;
pub const MIN_BROWSER_SPLIT_PANE_PX: f32 = 280.0;
pub const MIN_SPLIT_RATIO: f32 = 0.20;
pub const MAX_SPLIT_RATIO: f32 = 0.80;

pub fn clamp_split_ratio(ratio: f32, container_width: f32) -> f32 {
    if !ratio.is_finite() {
        return DEFAULT_SPLIT_RATIO;
    }
    if container_width.is_finite() && container_width > MIN_BROWSER_SPLIT_PANE_PX * 2.0 {
        let min_r = (MIN_BROWSER_SPLIT_PANE_PX / container_width).max(MIN_SPLIT_RATIO);
        let max_r = (1.0 - MIN_BROWSER_SPLIT_PANE_PX / container_width).min(MAX_SPLIT_RATIO);
        ratio.clamp(min_r.min(max_r), max_r)
    } else {
        ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
    }
}

pub fn split_ratio_from_pointer_x(
    pointer_x: f32,
    container_left: f32,
    container_width: f32,
) -> f32 {
    if !pointer_x.is_finite()
        || !container_left.is_finite()
        || !container_width.is_finite()
        || container_width <= 1.0
    {
        return DEFAULT_SPLIT_RATIO;
    }
    let browser_width = (container_left + container_width) - pointer_x;
    clamp_split_ratio(browser_width / container_width, container_width)
}

pub const DEFAULT_URL: &str = "about:blank";
pub const GOOGLE_SIGNIN_URL: &str = "https://accounts.google.com";

/// How long a hidden pane may sit idle before its Chrome is closed. Long on purpose: a
/// session switch must not cost the user their docked browser.
pub const DEFAULT_HIBERNATE_AFTER_MS: u64 = 60 * 60 * 1_000;

#[derive(Debug, Default)]
pub struct BrowserTab {
    pub open: bool,
    pub url: Option<String>,
    pub hibernated: bool,
    hidden_since_ms: Option<u64>,
}

#[derive(Debug)]
pub struct BrowserPaneState {
    tabs: HashMap<String, BrowserTab>,
    visible: Option<String>,
    pub split_ratio: f32,
    pub hibernated_after_ms: u64,
}

impl Default for BrowserPaneState {
    fn default() -> Self {
        Self {
            tabs: HashMap::new(),
            visible: None,
            split_ratio: DEFAULT_SPLIT_RATIO,
            hibernated_after_ms: DEFAULT_HIBERNATE_AFTER_MS,
        }
    }
}

impl BrowserPaneState {
    pub fn tab(&self, session: &str) -> Option<&BrowserTab> {
        self.tabs.get(session)
    }

    pub fn is_open(&self, session: &str) -> bool {
        self.tab(session).is_some_and(|tab| tab.open)
    }

    pub fn toggle(&mut self, session: &str) -> bool {
        let tab = self.tabs.entry(session.to_owned()).or_default();
        tab.open = !tab.open;
        if !tab.open {
            tab.hidden_since_ms = None;
        }
        tab.open
    }

    pub fn open_sessions(&self) -> impl Iterator<Item = &str> {
        self.tabs
            .iter()
            .filter_map(|(key, tab)| tab.open.then_some(key.as_str()))
    }

    pub fn close_all(&mut self) {
        for tab in self.tabs.values_mut() {
            tab.open = false;
            tab.hidden_since_ms = None;
        }
        self.visible = None;
    }

    pub fn set_url(&mut self, session: &str, url: String) {
        self.tabs.entry(session.to_owned()).or_default().url = Some(url);
    }

    pub fn select_visible(&mut self, session: Option<&str>, now_ms: u64) {
        let next = session.filter(|key| self.is_open(key));
        if self.visible.as_deref() == next {
            return;
        }
        if let Some(tab) = self.visible.take().and_then(|key| self.tabs.get_mut(&key)) {
            tab.hidden_since_ms = tab.open.then_some(now_ms);
        }
        if let Some(key) = next {
            let tab = self.tabs.get_mut(key).expect("open tab exists");
            tab.hidden_since_ms = None;
            tab.hibernated = false;
            self.visible = Some(key.to_owned());
        }
    }

    pub fn release_all_tabs(&mut self) {
        self.visible = None;
        for tab in self.tabs.values_mut() {
            tab.hidden_since_ms = None;
            tab.hibernated = tab.open;
        }
    }

    pub fn next_hibernation_ms(&self) -> Option<u64> {
        self.tabs
            .values()
            .filter_map(|tab| {
                tab.hidden_since_ms
                    .map(|time| time.saturating_add(self.hibernated_after_ms))
            })
            .min()
    }

    /// Restarts the idle window of a hidden tab that is still doing work, so an agent
    /// driving a background session's browser never loses it to hibernation.
    pub fn touch_activity(&mut self, session: &str, now_ms: u64) {
        if let Some(tab) = self.tabs.get_mut(session)
            && tab.hidden_since_ms.is_some()
        {
            tab.hidden_since_ms = Some(now_ms);
        }
    }

    pub fn hibernate_idle(&mut self, now_ms: u64) -> impl Iterator<Item = &str> {
        self.hibernate_idle_where(now_ms, |_| false)
    }

    /// Hibernates hidden tabs whose idle window elapsed, except the ones `keep_alive`
    /// protects. A protected tab restarts its window now, so it gets the full idle window
    /// measured from the last moment it was busy.
    pub fn hibernate_idle_where(
        &mut self,
        now_ms: u64,
        keep_alive: impl Fn(&str) -> bool,
    ) -> impl Iterator<Item = &str> {
        let timeout = self.hibernated_after_ms;
        self.tabs.iter_mut().filter_map(move |(key, tab)| {
            let hidden = tab.hidden_since_ms?;
            if keep_alive(key) {
                tab.hidden_since_ms = Some(now_ms);
                return None;
            }
            if now_ms.saturating_sub(hidden) < timeout {
                return None;
            }
            tab.hidden_since_ms = None;
            tab.hibernated = true;
            Some(key.as_str())
        })
    }
}

/// Derives the browser root from the platform's roaming configuration directory.
pub fn browser_profile_root(roaming_app_data: &Path) -> PathBuf {
    roaming_app_data.join("Multibot").join("browser-profile")
}

/// Session keys include server-provided names. A hash keeps them out of path components.
pub fn session_profile(root: &Path, session: &str) -> PathBuf {
    root.join(format!("{:x}", Sha256::digest(session.as_bytes())))
}

/// Chrome first, Edge second. Search explicit installation roots and avoid PATH/current directory.
pub fn discover_browser(roots: &[PathBuf], is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    [
        "Google/Chrome/Application/chrome.exe",
        "Microsoft/Edge/Application/msedge.exe",
    ]
    .into_iter()
    .flat_map(|relative| {
        roots
            .iter()
            .filter(|root| root.is_absolute())
            .map(move |root| root.join(relative))
    })
    .find(|path| is_file(path))
}

pub fn shared_profile(root: &Path) -> PathBuf {
    root.join("default")
}

pub fn workspace_profile(root: &Path, workspace_name: &str) -> PathBuf {
    let name = workspace_name.trim().to_ascii_lowercase();
    root.join(format!("own-{:x}", Sha256::digest(name.as_bytes())))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BrowserProfileSpec {
    Shared,
    Workspace(String),
}

impl BrowserProfileSpec {
    pub fn profile_path(&self, root: &Path) -> PathBuf {
        match self {
            Self::Shared => shared_profile(root),
            Self::Workspace(name) => workspace_profile(root, name),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Shared => "shared",
            Self::Workspace(name) => name,
        }
    }
}

pub const LEGACY_BROWSER_OWN_PROFILE_FILE: &str = "browser-own-profile.txt";

const LEGACY_PROFILE_FILE_MAX_BYTES: u64 = 1024 * 1024;

/// Chrome caches that carry no user data and are rebuilt on the next launch.
const LEGACY_EXCLUDED_PROFILE_DIRS: [&str; 18] = [
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "ShaderCache",
    "CacheStorage",
    "ScriptCache",
    "blob_storage",
    "Crashpad",
    "optimization_guide_hint_cache_store",
    "optimization_guide_model_metadata_store",
    "Download Service",
    "VideoDecodeStats",
    "Shared Dictionary",
];

/// Files Chrome holds open while running. Copying them would fail or corrupt the clone.
const LEGACY_EXCLUDED_PROFILE_FILES: [&str; 4] =
    ["lockfile", "SingletonLock", "SingletonCookie", "SingletonSocket"];

fn is_symlink_or_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink() || (meta.file_attributes() & 0x0400) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn is_plain_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.is_dir() && !is_symlink_or_reparse(&meta))
        .unwrap_or(false)
}

fn read_plain_file_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) || meta.len() > max_bytes {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn trim_legacy_line(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, ' ' | '\t' | '\r'))
}

fn trim_legacy_token(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, ' ' | '\t'))
}

/// Parses the legacy opt-in file into `(key, chosen seed)` pairs in file order.
fn legacy_own_profile_entries(contents: &str) -> Vec<(&str, &str)> {
    let body = contents.strip_prefix('\u{FEFF}').unwrap_or(contents);
    let mut entries = Vec::new();
    for raw in body.split('\n') {
        let line = trim_legacy_line(raw);
        if line.is_empty() {
            continue;
        }
        let (key, pinned) = match line.rsplit_once('=') {
            Some((key, pinned)) => (trim_legacy_token(key), trim_legacy_token(pinned)),
            None => (line, ""),
        };
        let chosen = if pinned.is_empty() { key } else { pinned };
        if chosen.is_empty() {
            continue;
        }
        entries.push((key, chosen));
    }
    entries
}

/// Legacy Multiprompt's `browser-own-profile.txt` lookup: one workspace per line, either a
/// bare workspace id or `name=<seed>`. An exact id wins, then an exact name, then a case
/// insensitive name, so an opt-in survives a regenerated workspace id.
pub fn legacy_own_profile_seed(
    contents: &str,
    workspace_id: &str,
    workspace_name: &str,
) -> Option<String> {
    if workspace_id.is_empty() && workspace_name.is_empty() {
        return None;
    }
    let entries = legacy_own_profile_entries(contents);
    if !workspace_id.is_empty()
        && let Some((_, chosen)) = entries.iter().find(|(key, _)| *key == workspace_id)
    {
        return Some((*chosen).to_owned());
    }
    if !workspace_name.is_empty()
        && let Some((_, chosen)) = entries.iter().find(|(key, _)| *key == workspace_name)
    {
        return Some((*chosen).to_owned());
    }
    let trimmed = workspace_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    entries
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(trimmed))
        .map(|(_, chosen)| (*chosen).to_owned())
}

/// Legacy profile folder name for a seed: `own-` plus the first 24 hex chars of SHA-256.
pub fn legacy_own_profile_token(seed: &str) -> Option<String> {
    if seed.is_empty() {
        return None;
    }
    let hex = format!("{:x}", Sha256::digest(seed.as_bytes()));
    Some(format!("own-{}", hex.get(..24)?))
}

/// True when `dir` already holds Chrome profile data: a `Local State` file or any profile
/// directory with a `Preferences` file. Symlinks and Windows reparse points never count.
pub fn has_chrome_profile_data(dir: &Path) -> bool {
    if !is_plain_directory(dir) {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) {
            continue;
        }
        if meta.is_file() && name.eq_ignore_ascii_case("Local State") {
            return true;
        }
        if !meta.is_dir() {
            continue;
        }
        let Ok(children) = std::fs::read_dir(entry.path()) else {
            continue;
        };
        for child in children.flatten() {
            if !child
                .file_name()
                .to_str()
                .is_some_and(|child_name| child_name.eq_ignore_ascii_case("Preferences"))
            {
                continue;
            }
            if std::fs::symlink_metadata(child.path())
                .map(|child_meta| child_meta.is_file() && !is_symlink_or_reparse(&child_meta))
                .unwrap_or(false)
            {
                return true;
            }
        }
    }
    false
}

/// Locates the legacy `%LOCALAPPDATA%\ZigShell` Chrome folder for a profile, strictly
/// read-only. Dedicated profiles are `BrowserWorkspaces\chrome\own-<hash>`; the shared one
/// is `ChromeUserData`.
pub fn discover_legacy_profile_source(
    spec: &BrowserProfileSpec,
    workspace_id: Option<&str>,
    roaming_zigshel: &Path,
    local_zigshel: &Path,
) -> Option<PathBuf> {
    if !is_plain_directory(local_zigshel) {
        return None;
    }
    match spec {
        BrowserProfileSpec::Shared => {
            let candidate = local_zigshel.join("ChromeUserData");
            has_chrome_profile_data(&candidate).then_some(candidate)
        }
        BrowserProfileSpec::Workspace(name) => {
            let mut seeds: Vec<String> = Vec::new();
            if is_plain_directory(roaming_zigshel) {
                let opt_in = roaming_zigshel.join(LEGACY_BROWSER_OWN_PROFILE_FILE);
                if let Some(contents) =
                    read_plain_file_capped(&opt_in, LEGACY_PROFILE_FILE_MAX_BYTES)
                    && let Some(seed) =
                        legacy_own_profile_seed(&contents, workspace_id.unwrap_or(""), name)
                {
                    seeds.push(seed);
                }
            }
            if let Some(id) = workspace_id.map(str::trim).filter(|id| !id.is_empty()) {
                seeds.push(id.to_owned());
            }
            let trimmed_name = name.trim();
            if !trimmed_name.is_empty() {
                seeds.push(trimmed_name.to_owned());
            }
            let mut seen = HashSet::new();
            let chrome = local_zigshel.join("BrowserWorkspaces").join("chrome");
            for seed in seeds {
                if !seen.insert(seed.clone()) {
                    continue;
                }
                let Some(token) = legacy_own_profile_token(&seed) else {
                    continue;
                };
                let candidate = chrome.join(token);
                if has_chrome_profile_data(&candidate) {
                    return Some(candidate);
                }
            }
            None
        }
    }
}

/// True when one path is the other or sits beneath it, so a clone can never write into
/// the folder it is reading from.
fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn has_plain_preferences(dir: &Path) -> io::Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("Preferences"))
        {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_file() && !is_symlink_or_reparse(&meta) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_excluded_profile_dir(name: &str) -> bool {
    LEGACY_EXCLUDED_PROFILE_DIRS
        .iter()
        .any(|excluded| name.eq_ignore_ascii_case(excluded))
}

fn is_excluded_profile_file(name: &str) -> bool {
    LEGACY_EXCLUDED_PROFILE_FILES
        .iter()
        .any(|excluded| name.eq_ignore_ascii_case(excluded))
}

fn link_error(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("legacy browser profile contains a link: {}", path.display()),
    )
}

fn copy_profile_directory(source: &Path, dest: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if is_symlink_or_reparse(&meta) {
            return Err(link_error(&path));
        }
        if meta.is_dir() {
            if is_excluded_profile_dir(&name) {
                continue;
            }
            let target = dest.join(&name);
            std::fs::create_dir(&target)?;
            copy_profile_directory(&path, &target)?;
        } else if meta.is_file() {
            if is_excluded_profile_file(&name) {
                continue;
            }
            std::fs::copy(&path, dest.join(&name))?;
        }
    }
    Ok(())
}

/// Copies `Local State` and every profile directory that holds a `Preferences` file.
/// Returns how many profile directories were copied.
fn copy_profile_root(source: &Path, partial: &Path) -> io::Result<usize> {
    let mut profiles = 0;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if is_symlink_or_reparse(&meta) {
            return Err(link_error(&path));
        }
        if meta.is_file() {
            if name.eq_ignore_ascii_case("Local State") {
                std::fs::copy(&path, partial.join(&name))?;
            }
            continue;
        }
        if !meta.is_dir() || !has_plain_preferences(&path)? {
            continue;
        }
        let target = partial.join(&name);
        std::fs::create_dir(&target)?;
        copy_profile_directory(&path, &target)?;
        profiles += 1;
    }
    Ok(profiles)
}

/// One-time, strictly read-only carry-over of a legacy ZigShell Chrome profile into this
/// app's isolated profile directory. Returns `Ok(false)` when the destination already holds
/// profile data, when the source has nothing to copy, or when a stale staging directory
/// cannot be reused. Copies skip caches and lockfiles, stage next to the destination, and
/// rename into place so a half-written profile never ships.
pub fn clone_chrome_profile_if_empty(source: &Path, dest: &Path) -> io::Result<bool> {
    if has_chrome_profile_data(dest) {
        return Ok(false);
    }
    if !is_plain_directory(source) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "legacy browser profile source is not a plain directory",
        ));
    }
    if paths_overlap(source, dest) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "browser profile destination overlaps its legacy source",
        ));
    }
    match std::fs::symlink_metadata(dest) {
        Ok(meta) if !meta.is_dir() || is_symlink_or_reparse(&meta) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser profile destination is not a plain directory",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let parent = dest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser profile destination has no parent directory",
            )
        })?;
    let file_name = dest.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "browser profile destination has no file name",
        )
    })?;
    std::fs::create_dir_all(parent)?;
    let mut staged_name = file_name.to_os_string();
    staged_name.push(".partial");
    let partial = parent.join(staged_name);

    match std::fs::symlink_metadata(&partial) {
        Ok(meta) if meta.is_dir() && !is_symlink_or_reparse(&meta) => {
            std::fs::remove_dir_all(&partial)?;
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser profile staging path is not a plain directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    std::fs::create_dir(&partial)?;

    let copied = match copy_profile_root(source, &partial) {
        Ok(copied) => copied,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&partial);
            return Err(error);
        }
    };
    if copied == 0 {
        let _ = std::fs::remove_dir_all(&partial);
        return Ok(false);
    }

    if std::fs::symlink_metadata(dest).is_ok()
        && let Err(error) = std::fs::remove_dir(dest)
    {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&partial, dest) {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(error);
    }
    Ok(true)
}

/// The Google account Chrome shows for a profile, read without touching the profile.
/// Prefers `Default/Preferences` (`account_info` email, then full name) and falls back
/// to `Local State` (`user_name`, then `gaia_name`). Missing or malformed files give `None`.
pub fn read_profile_account_label(profile_dir: &Path) -> Option<String> {
    fn read_json(path: &Path) -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }
    fn first_text<'a>(
        values: impl IntoIterator<Item = &'a serde_json::Value>,
        key: &str,
    ) -> Option<String> {
        values
            .into_iter()
            .filter_map(|value| value.get(key)?.as_str())
            .map(str::trim)
            .find(|text| !text.is_empty())
            .map(str::to_owned)
    }
    let from_preferences = read_json(&profile_dir.join("Default").join("Preferences"))
        .and_then(|preferences| {
            let accounts = preferences.get("account_info")?.as_array()?;
            first_text(accounts, "email").or_else(|| first_text(accounts, "full_name"))
        });
    from_preferences.or_else(|| {
        let state = read_json(&profile_dir.join("Local State"))?;
        let default = state.pointer("/profile/info_cache/Default")?;
        first_text([default], "user_name").or_else(|| first_text([default], "gaia_name"))
    })
}

pub fn beacon_url(nonce: &str) -> String {
    // Encode the title so arbitrary nonces cannot escape the data URL's HTML.
    let escaped = nonce
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let title: String = escaped
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'-' {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!(
        "data:text/html,<title>{title}</title><style>html,body{{background:%230d0d0d;margin:0}}</style>"
    )
}

pub fn window_matches_beacon(
    class_name: &str,
    title: &str,
    nonce: &str,
    width: i32,
    height: i32,
) -> bool {
    class_name == "Chrome_WidgetWin_1"
        && !nonce.is_empty()
        && title.contains(nonce)
        && width > 0
        && height > 0
}

pub fn locked_popup_style(style: u32) -> u32 {
    // Win32 style values stay here so docking policy can be tested on Linux.
    (style
        & !(0x00C00000
            | 0x00040000
            | 0x00800000
            | 0x00080000
            | 0x00020000
            | 0x00010000
            | 0x40000000))
        | 0x80000000
}

pub fn toolwindow_ex_style(ex_style: u32) -> u32 {
    (ex_style & !0x00040000) | 0x00000080
}

pub fn client_to_screen_rect(
    rect: BrowserPaneRect,
    client_origin_x: i32,
    client_origin_y: i32,
) -> BrowserPaneRect {
    BrowserPaneRect {
        x: rect.x.saturating_add(client_origin_x),
        y: rect.y.saturating_add(client_origin_y),
        ..rect
    }
}

pub fn signin_launch_args(profile: &Path) -> Vec<OsString> {
    let mut profile_arg = OsString::from("--user-data-dir=");
    profile_arg.push(profile);
    vec![profile_arg, GOOGLE_SIGNIN_URL.into()]
}

pub fn launch_args(profile: &Path, url: &str) -> Vec<OsString> {
    launch_args_with_bounds(profile, url, None)
}

pub fn launch_args_with_bounds(
    profile: &Path,
    url: &str,
    screen_rect: Option<BrowserPaneRect>,
) -> Vec<OsString> {
    let mut profile_arg = OsString::from("--user-data-dir=");
    profile_arg.push(profile);
    let mut args = vec![
        profile_arg,
        "--remote-debugging-address=127.0.0.1".into(),
        "--remote-debugging-port=0".into(),
        "--disable-background-mode".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--hide-crash-restore-bubble".into(),
    ];
    if let Some(rect) = screen_rect.filter(|rect| rect.width > 0 && rect.height > 0) {
        args.push(format!("--window-position={},{}", rect.x, rect.y).into());
        args.push(format!("--window-size={},{}", rect.width, rect.height).into());
    }
    args.extend(["--new-window".into(), url.into()]);
    args
}

/// Chromium writes the ephemeral loopback port and the browser WebSocket path.
pub fn parse_devtools_active_port(contents: &str) -> Option<(u16, &str)> {
    let mut lines = contents.lines();
    let port = lines
        .next()?
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)?;
    let path = lines.next()?;
    let id = path.strip_prefix("/devtools/browser/")?;
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return None;
    }
    if lines.any(|line| !line.is_empty()) {
        return None;
    }
    Some((port, path))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserPaneRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub fn browser_placement_unchanged(
    cached: Option<BrowserPaneRect>,
    requested: Option<BrowserPaneRect>,
    currently_visible: bool,
) -> bool {
    // A hidden docked window that Chromium re-showed must be hidden again, so an
    // unplaced window counts as unchanged only while it is really hidden.
    cached == requested && requested.is_some() == currently_visible
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockedWindowEvent {
    Show,
    Foreground,
    MoveSizeEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockedWindowAction {
    None,
    HideHidden { restore_parent_focus: bool },
    Reposition(BrowserPaneRect),
}

/// Background sessions drive their docked browser over CDP, and Chromium answers
/// `Target.activateTarget` by showing the window again. This decides what a docked
/// window's OS event means: hide a window that has no docked rect, keep a docked one
/// in place, and only pull focus back when the window stole it.
pub fn docked_window_event_action(
    event: DockedWindowEvent,
    client_rect: Option<BrowserPaneRect>,
) -> DockedWindowAction {
    match (event, client_rect) {
        (DockedWindowEvent::Show | DockedWindowEvent::MoveSizeEnd, None) => {
            DockedWindowAction::HideHidden {
                restore_parent_focus: false,
            }
        }
        (DockedWindowEvent::Foreground, None) => DockedWindowAction::HideHidden {
            restore_parent_focus: true,
        },
        (DockedWindowEvent::MoveSizeEnd, Some(rect)) => DockedWindowAction::Reposition(rect),
        (DockedWindowEvent::Show | DockedWindowEvent::Foreground, Some(_)) => {
            DockedWindowAction::None
        }
    }
}

impl BrowserPaneRect {
    pub fn split_width(width: f32, ratio: f32) -> f32 {
        width.max(0.) * clamp_split_ratio(ratio, width)
    }

    pub fn from_bounds(x: f32, y: f32, width: f32, height: f32, scale: f32) -> Self {
        let pixels = |value: f32| (value * scale.max(0.)).round() as i32;
        let left = pixels(x);
        let top = pixels(y);
        Self {
            x: left,
            y: top,
            width: pixels(x + width.max(0.)).saturating_sub(left),
            height: pixels(y + height.max(0.)).saturating_sub(top),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_profile(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "multibot-profile-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Default")).unwrap();
        dir
    }

    #[test]
    fn profile_account_label_prefers_preferences_email() {
        let dir = temp_profile("email");
        std::fs::write(
            dir.join("Default").join("Preferences"),
            r#"{"account_info":[{"email":"  ","full_name":"Ignored"},{"email":" valentin@inne.io ","full_name":"Valentin"}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("Local State"),
            r#"{"profile":{"info_cache":{"Default":{"user_name":"other@example.com"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            read_profile_account_label(&dir).as_deref(),
            Some("valentin@inne.io")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_account_label_falls_back_to_full_name() {
        let dir = temp_profile("full-name");
        std::fs::write(
            dir.join("Default").join("Preferences"),
            r#"{"account_info":[{"full_name":"Valentin Yeo"}]}"#,
        )
        .unwrap();
        assert_eq!(
            read_profile_account_label(&dir).as_deref(),
            Some("Valentin Yeo")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_account_label_falls_back_to_local_state() {
        let dir = temp_profile("local-state");
        std::fs::write(
            dir.join("Default").join("Preferences"),
            r#"{"account_info":[]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("Local State"),
            r#"{"profile":{"info_cache":{"Default":{"user_name":" valentin.yeo@gmail.com ","gaia_name":"Valentin"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            read_profile_account_label(&dir).as_deref(),
            Some("valentin.yeo@gmail.com")
        );
        std::fs::write(
            dir.join("Local State"),
            r#"{"profile":{"info_cache":{"Default":{"user_name":"","gaia_name":"Valentin"}}}}"#,
        )
        .unwrap();
        assert_eq!(read_profile_account_label(&dir).as_deref(), Some("Valentin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_account_label_is_none_for_missing_or_malformed_profiles() {
        let missing = std::env::temp_dir().join(format!(
            "multibot-profile-missing-{}",
            std::process::id()
        ));
        assert_eq!(read_profile_account_label(&missing), None);
        let dir = temp_profile("malformed");
        std::fs::write(dir.join("Default").join("Preferences"), "{not json").unwrap();
        std::fs::write(dir.join("Local State"), "[]").unwrap();
        assert_eq!(read_profile_account_label(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn browser_placement_retries_hidden_windows_but_deduplicates_visible_ones() {
        let rect = BrowserPaneRect {
            x: 10,
            y: 20,
            width: 400,
            height: 600,
        };
        assert!(!browser_placement_unchanged(Some(rect), Some(rect), false));
        assert!(browser_placement_unchanged(Some(rect), Some(rect), true));
        assert!(!browser_placement_unchanged(None, Some(rect), false));
        assert!(!browser_placement_unchanged(
            Some(rect),
            Some(BrowserPaneRect { x: 11, ..rect }),
            true,
        ));
    }

    #[test]
    fn browser_placement_hides_once_and_deduplicates_hidden_rects() {
        let rect = Some(BrowserPaneRect {
            x: 10,
            y: 20,
            width: 400,
            height: 600,
        });
        assert!(browser_placement_unchanged(None, None, false));
        // A hidden window Chromium showed again has to be hidden again.
        assert!(!browser_placement_unchanged(None, None, true));
        assert!(!browser_placement_unchanged(rect, None, false));
        assert!(!browser_placement_unchanged(rect, None, true));
    }

    #[test]
    fn docked_window_events_hide_hidden_windows_and_keep_docked_ones_put() {
        let rect = BrowserPaneRect {
            x: 10,
            y: 20,
            width: 400,
            height: 600,
        };
        assert_eq!(
            docked_window_event_action(DockedWindowEvent::Show, None),
            DockedWindowAction::HideHidden {
                restore_parent_focus: false
            }
        );
        assert_eq!(
            docked_window_event_action(DockedWindowEvent::Show, Some(rect)),
            DockedWindowAction::None
        );
        assert_eq!(
            docked_window_event_action(DockedWindowEvent::Foreground, None),
            DockedWindowAction::HideHidden {
                restore_parent_focus: true
            }
        );
        assert_eq!(
            docked_window_event_action(DockedWindowEvent::Foreground, Some(rect)),
            DockedWindowAction::None
        );
        assert_eq!(
            docked_window_event_action(DockedWindowEvent::MoveSizeEnd, None),
            DockedWindowAction::HideHidden {
                restore_parent_focus: false
            }
        );
        assert_eq!(
            docked_window_event_action(DockedWindowEvent::MoveSizeEnd, Some(rect)),
            DockedWindowAction::Reposition(rect)
        );
    }

    #[test]
    fn split_pointer_direction_and_minimum_widths() {
        assert_eq!(split_ratio_from_pointer_x(500., 200., 1000.), 0.7);
        assert_eq!(split_ratio_from_pointer_x(900., 200., 1000.), 0.3);
        assert_eq!(split_ratio_from_pointer_x(-1000., 200., 1000.), 0.72);
        assert_eq!(split_ratio_from_pointer_x(2000., 200., 1000.), 0.28);
        assert_eq!(clamp_split_ratio(0., 600.), 280. / 600.);
        assert_eq!(clamp_split_ratio(1., 600.), 1. - 280. / 600.);
        assert_eq!(clamp_split_ratio(0., 2000.), 0.2);
        assert_eq!(clamp_split_ratio(1., 2000.), 0.8);
        assert_eq!(BrowserPaneRect::split_width(1000., 1.), 720.);
    }

    #[test]
    fn split_invalid_and_small_geometry_is_safe() {
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(clamp_split_ratio(invalid, 1000.), DEFAULT_SPLIT_RATIO);
            assert_eq!(
                split_ratio_from_pointer_x(invalid, 0., 1000.),
                DEFAULT_SPLIT_RATIO
            );
            assert_eq!(
                split_ratio_from_pointer_x(0., invalid, 1000.),
                DEFAULT_SPLIT_RATIO
            );
            assert_eq!(
                split_ratio_from_pointer_x(0., 0., invalid),
                DEFAULT_SPLIT_RATIO
            );
        }
        for width in [-100., 0., 1.] {
            assert_eq!(
                split_ratio_from_pointer_x(0., 0., width),
                DEFAULT_SPLIT_RATIO
            );
        }
        for width in [0., 400., 560., f32::NAN, f32::INFINITY] {
            assert_eq!(clamp_split_ratio(-1., width), MIN_SPLIT_RATIO);
            assert_eq!(clamp_split_ratio(2., width), MAX_SPLIT_RATIO);
        }
    }

    #[test]
    fn signin_uses_only_shared_profile_and_google_url() {
        let profile = shared_profile(&browser_profile_root(Path::new("roaming path")));
        let args = signin_launch_args(&profile);
        let mut profile_arg = OsString::from("--user-data-dir=");
        profile_arg.push(&profile);
        assert_eq!(args, vec![profile_arg, OsString::from(GOOGLE_SIGNIN_URL)]);
    }

    #[test]
    fn signin_has_no_debugging_automation_or_sync_disabling_flags() {
        for arg in signin_launch_args(Path::new("profile")) {
            let arg = arg.to_string_lossy();
            for forbidden in [
                "--remote-debugging",
                "--enable-automation",
                "--disable-sync",
                "--load-extension",
            ] {
                assert!(!arg.starts_with(forbidden), "forbidden sign-in flag: {arg}");
            }
        }
    }

    #[test]
    fn closing_all_tabs_preserves_urls_and_allows_immediate_reopen() {
        let mut state = BrowserPaneState::default();
        state.toggle("a");
        state.toggle("b");
        state.set_url("a", "https://example.com".into());
        state.select_visible(Some("a"), 0);
        state.select_visible(Some("b"), 10);
        state.close_all();
        assert!(!state.is_open("a"));
        assert!(!state.is_open("b"));
        assert_eq!(state.next_hibernation_ms(), None);
        assert_eq!(
            state.tab("a").unwrap().url.as_deref(),
            Some("https://example.com")
        );
        assert!(state.toggle("a"));
    }

    #[test]
    fn workspace_profiles_are_stable_isolated_and_keep_names_out_of_paths() {
        let root = browser_profile_root(Path::new("roaming"));
        assert_eq!(root, Path::new("roaming/Multibot/browser-profile"));
        assert_eq!(
            workspace_profile(&root, "inne"),
            workspace_profile(&root, " INNE ")
        );
        assert_ne!(
            workspace_profile(&root, "inne"),
            workspace_profile(&root, "other")
        );
        for name in [
            "inne",
            "../ZigShell",
            "..\\Multiprompt",
            "/legacy",
            "C:\\legacy",
        ] {
            let profile = workspace_profile(&root, name);
            assert_eq!(profile.parent(), Some(root.as_path()));
            let component = profile.file_name().unwrap().to_str().unwrap();
            let hash = component.strip_prefix("own-").unwrap();
            assert_eq!(hash.len(), 64);
            assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert_ne!(profile, shared_profile(&root));
            let spec = BrowserProfileSpec::Workspace(name.into());
            assert_eq!(spec.profile_path(&root), profile);
            assert_eq!(spec.label(), name);
        }
        assert_eq!(
            BrowserProfileSpec::Shared.profile_path(&root),
            shared_profile(&root)
        );
        assert_eq!(BrowserProfileSpec::Shared.label(), "shared");
    }

    #[test]
    fn shared_profile_is_always_inside_multibot() {
        let root = browser_profile_root(Path::new("roaming"));
        assert_eq!(
            shared_profile(&root),
            Path::new("roaming/Multibot/browser-profile/default")
        );
    }

    #[test]
    fn beacon_only_matches_a_real_window_for_this_launch() {
        let nonce = "MBPANE-123-4";
        assert!(beacon_url(nonce).contains(&format!("<title>{nonce}</title>")));
        assert!(beacon_url(nonce).contains("background:%230d0d0d"));
        assert!(beacon_url("</title>").contains("%26lt%3B%2Ftitle%26gt%3B"));
        assert!(window_matches_beacon(
            "Chrome_WidgetWin_1",
            &format!("{nonce} - Chrome"),
            nonce,
            800,
            600
        ));
        for (class, title, nonce, w, h) in [
            ("Other", nonce, nonce, 800, 600),
            ("Chrome_WidgetWin_1", "Other", nonce, 800, 600),
            ("Chrome_WidgetWin_1", nonce, "", 800, 600),
            ("Chrome_WidgetWin_1", nonce, nonce, 0, 600),
            ("Chrome_WidgetWin_1", nonce, nonce, 800, -1),
        ] {
            assert!(!window_matches_beacon(class, title, nonce, w, h));
        }
    }

    #[test]
    fn popup_has_no_native_frame_and_is_not_a_child_or_taskbar_window() {
        let removed = 0x00C00000
            | 0x00040000
            | 0x00800000
            | 0x00080000
            | 0x00020000
            | 0x00010000
            | 0x40000000;
        assert_eq!(locked_popup_style(removed | 0x10000000), 0x90000000);
        assert_eq!(locked_popup_style(0), 0x80000000);
        assert_eq!(toolwindow_ex_style(0x00040000 | 0x00000008), 0x00000088);
    }

    #[test]
    fn pane_coordinates_and_launch_bounds_support_negative_screen_origins() {
        let client = BrowserPaneRect {
            x: 400,
            y: 44,
            width: 600,
            height: 700,
        };
        let screen = client_to_screen_rect(client, -1920, 100);
        assert_eq!(
            screen,
            BrowserPaneRect {
                x: -1520,
                y: 144,
                ..client
            }
        );
        let args = launch_args_with_bounds(Path::new("profile"), DEFAULT_URL, Some(screen));
        assert!(args.contains(&"--window-position=-1520,144".into()));
        assert!(args.contains(&"--window-size=600,700".into()));
        assert_eq!(&args[args.len() - 2..], ["--new-window", DEFAULT_URL]);
        assert_eq!(
            launch_args_with_bounds(
                Path::new("profile"),
                DEFAULT_URL,
                Some(BrowserPaneRect { width: 0, ..client })
            ),
            launch_args(Path::new("profile"), DEFAULT_URL)
        );
    }

    #[test]
    fn devtools_active_port_parses_only_loopback_port_and_browser_path() {
        assert_eq!(
            parse_devtools_active_port("9222\n/devtools/browser/abc-123\n"),
            Some((9222, "/devtools/browser/abc-123"))
        );
        assert_eq!(
            parse_devtools_active_port("9222\r\n/devtools/browser/abc-123\r\n"),
            Some((9222, "/devtools/browser/abc-123"))
        );
        for invalid in [
            "",
            "0\n/devtools/browser/id",
            "65536\n/devtools/browser/id",
            "localhost:9222\n/devtools/browser/id",
            "9222\nws://evil",
            "9222\n/devtools/browser/",
            "9222\n/devtools/browser/id?x=1",
            "9222\n/devtools/browser/id\nextra",
        ] {
            assert!(parse_devtools_active_port(invalid).is_none(), "{invalid:?}");
        }
    }

    #[test]
    fn each_chat_remembers_its_url_and_toggle() {
        let mut state = BrowserPaneState::default();
        assert!(state.toggle("host-a/chat"));
        state.set_url("host-a/chat", "https://example.com".into());
        assert!(!state.is_open("host-b/chat"));
        assert!(state.toggle("host-b/chat"));
        assert!(!state.toggle("host-a/chat"));
        assert!(state.is_open("host-b/chat"));
        assert!(state.toggle("host-a/chat"));
        assert_eq!(
            state.tab("host-a/chat").unwrap().url.as_deref(),
            Some("https://example.com")
        );
    }

    #[test]
    fn default_hibernation_window_is_an_hour() {
        assert_eq!(DEFAULT_HIBERNATE_AFTER_MS, 3_600_000);
        assert_eq!(
            BrowserPaneState::default().hibernated_after_ms,
            DEFAULT_HIBERNATE_AFTER_MS
        );
    }

    #[test]
    fn working_sessions_keep_their_browser_and_get_a_fresh_idle_window() {
        let mut state = BrowserPaneState {
            hibernated_after_ms: 100,
            ..Default::default()
        };
        state.toggle("working");
        state.toggle("idle");
        state.toggle("visible");
        state.select_visible(Some("working"), 0);
        state.select_visible(Some("idle"), 10);
        state.select_visible(Some("visible"), 20);

        let expired: Vec<String> = state
            .hibernate_idle_where(105, |key| key == "working")
            .map(str::to_owned)
            .collect();
        assert!(expired.is_empty(), "hibernated {expired:?}");
        assert!(!state.tab("working").unwrap().hibernated);
        // The working tab restarted at the sweep (105 + 100 = 205), so idle is next at 120.
        assert_eq!(state.next_hibernation_ms(), Some(120));

        assert_eq!(state.hibernate_idle(120).collect::<Vec<_>>(), ["idle"]);
        assert!(!state.tab("working").unwrap().hibernated);

        // Work stopped, so the refreshed window runs out and the pane hibernates.
        assert_eq!(state.hibernate_idle(204).count(), 0);
        assert_eq!(state.hibernate_idle(205).collect::<Vec<_>>(), ["working"]);
        assert!(state.tab("working").unwrap().hibernated);
    }

    #[test]
    fn browser_commands_from_a_background_session_push_hibernation_back() {
        let mut state = BrowserPaneState {
            hibernated_after_ms: 100,
            ..Default::default()
        };
        state.toggle("background");
        state.toggle("visible");
        state.select_visible(Some("background"), 0);
        state.select_visible(Some("visible"), 10);

        state.touch_activity("background", 90);
        assert_eq!(state.hibernate_idle(150).count(), 0);
        state.touch_activity("background", 150);
        assert_eq!(state.hibernate_idle(249).count(), 0);
        assert!(!state.tab("background").unwrap().hibernated);
        assert_eq!(state.hibernate_idle(250).collect::<Vec<_>>(), ["background"]);
        assert!(state.tab("background").unwrap().hibernated);
    }

    #[test]
    fn switching_back_cancels_hibernation_and_reopening_wakes_a_tab() {
        let mut state = BrowserPaneState {
            hibernated_after_ms: 100,
            ..Default::default()
        };
        state.toggle("a");
        state.toggle("b");
        state.select_visible(Some("a"), 0);
        state.select_visible(Some("b"), 20);
        assert_eq!(state.next_hibernation_ms(), Some(120));
        assert_eq!(state.hibernate_idle(119).count(), 0);
        state.select_visible(Some("a"), 119);
        assert_eq!(state.hibernate_idle(120).count(), 0);
        assert_eq!(state.hibernate_idle(219).collect::<Vec<_>>(), ["b"]);
        assert!(state.tab("b").unwrap().hibernated);
        state.select_visible(Some("b"), 220);
        assert!(!state.tab("b").unwrap().hibernated);
        assert!(state.is_open("b"));
    }

    #[test]
    fn turning_the_pane_off_releases_background_tabs_without_losing_their_addresses() {
        let mut state = BrowserPaneState::default();
        state.toggle("a");
        state.set_url("a", "https://example.com".into());
        state.toggle("b");
        state.select_visible(Some("a"), 0);
        state.select_visible(Some("b"), 1);
        assert!(state.next_hibernation_ms().is_some());

        assert!(!state.toggle("b"));
        state.release_all_tabs();
        assert_eq!(state.next_hibernation_ms(), None);
        assert!(!state.is_open("b"));
        let parked = state.tab("a").unwrap();
        assert!(parked.open && parked.hibernated);
        assert_eq!(parked.url.as_deref(), Some("https://example.com"));
        state.select_visible(Some("a"), 2);
        assert!(!state.tab("a").unwrap().hibernated);
    }

    #[test]
    fn profile_paths_keep_session_names_out_of_the_filesystem() {
        let roaming = Path::new("roaming");
        let root = browser_profile_root(roaming);
        assert_eq!(root, roaming.join("Multibot/browser-profile"));
        for session in ["../ZigShell", "..\\Multiprompt", "/legacy", "C:\\legacy"] {
            let profile = session_profile(&root, session);
            assert_eq!(profile.parent(), Some(root.as_path()));
            assert_eq!(profile.file_name().unwrap().len(), 64);
            let args = launch_args(&profile, DEFAULT_URL);
            assert!(
                args[0]
                    .to_string_lossy()
                    .ends_with(&*profile.to_string_lossy())
            );
            assert!(!args.contains(&"--disable-gpu".into()));
        }
        assert_ne!(session_profile(&root, "a"), session_profile(&root, "b"));
    }

    #[test]
    fn discovery_prefers_chrome_across_roots_and_falls_back_to_edge() {
        let root = std::env::current_dir().unwrap().join("Program Files");
        let local = std::env::current_dir().unwrap().join("LocalAppData");
        assert!(discover_browser(&[PathBuf::from(".")], |_| true).is_none());
        assert_eq!(
            discover_browser(&[root.clone(), local.clone()], |path| {
                path == root.join("Microsoft/Edge/Application/msedge.exe")
                    || path == local.join("Google/Chrome/Application/chrome.exe")
            }),
            Some(local.join("Google/Chrome/Application/chrome.exe"))
        );
        assert!(
            discover_browser(std::slice::from_ref(&root), |path| path
                .ends_with("msedge.exe"))
            .unwrap()
            .ends_with("msedge.exe")
        );
        assert!(discover_browser(&[root], |_| false).is_none());
    }

    #[test]
    fn launch_uses_a_full_browser_window_with_hardware_acceleration() {
        for url in [DEFAULT_URL, "https://example.com/path?q=hello%20world"] {
            let args = launch_args_with_bounds(Path::new("profile"), url, None);
            assert_eq!(&args[args.len() - 2..], ["--new-window", url]);
            assert!(
                !args
                    .iter()
                    .any(|arg| arg.to_string_lossy().starts_with("--app="))
            );
            for flag in [
                "--user-data-dir=profile",
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=0",
                "--disable-background-mode",
                "--no-first-run",
                "--no-default-browser-check",
                "--hide-crash-restore-bubble",
            ] {
                assert!(args.contains(&flag.into()), "missing {flag}");
            }
            for forbidden in [
                "--disable-gpu",
                "--disable-gpu-compositing",
                "--disable-accelerated-video-decode",
            ] {
                assert!(
                    !args.contains(&forbidden.into()),
                    "unexpected GPU-disabling flag {forbidden}"
                );
            }
        }
    }

    #[test]
    fn split_and_scaled_edges() {
        assert_eq!(
            BrowserPaneRect::split_width(900., BrowserPaneState::default().split_ratio),
            405.
        );
        assert_eq!(
            BrowserPaneRect::from_bounds(0.3, 44., 10.3, 20., 1.25),
            BrowserPaneRect {
                x: 0,
                y: 55,
                width: 13,
                height: 25
            }
        );
        assert_eq!(BrowserPaneRect::from_bounds(10., 44., -1., 0., 2.).width, 0);
    }

    fn legacy_root(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "multibot-legacy-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_profile_file(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn profile_dir_with_preferences(root: &Path, relative: &str) -> PathBuf {
        let dir = root.join(relative);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Preferences"), "{}").unwrap();
        dir
    }

    #[test]
    fn legacy_own_profile_token_matches_legacy_vector() {
        assert_eq!(
            legacy_own_profile_token("ws-own-test"),
            Some("own-adee37bbc9fa6013ec24ccfd".into())
        );
        assert_eq!(legacy_own_profile_token(""), None);
        let token = legacy_own_profile_token("ws-own-test").unwrap();
        assert_eq!(token.len(), 28);
        assert_ne!(token, legacy_own_profile_token("ws-other-test").unwrap());
    }

    #[test]
    fn legacy_own_profile_seed_parses_bom_crlf_and_pins() {
        assert_eq!(
            legacy_own_profile_seed("ws-own-test\n", "ws-own-test", ""),
            Some("ws-own-test".into())
        );
        assert_eq!(
            legacy_own_profile_seed("\u{feff}ws-a\r\n  ws-own-test  \r\n", "ws-own-test", ""),
            Some("ws-own-test".into())
        );
        assert_eq!(
            legacy_own_profile_seed("inne=ws-before-sync\n", "ws-after-sync", "inne"),
            Some("ws-before-sync".into())
        );
        assert_eq!(
            legacy_own_profile_seed("\u{feff}inne = ws-before-sync \r\n", "", "Inne"),
            Some("ws-before-sync".into())
        );
        assert_eq!(
            legacy_own_profile_seed("ws-own-test-2\n", "ws-own-test", ""),
            None
        );
        assert_eq!(legacy_own_profile_seed("", "ws-own-test", ""), None);
        assert_eq!(legacy_own_profile_seed("ws-own-test\n", "", ""), None);
        assert_eq!(
            legacy_own_profile_seed(
                "inne=ws-name-seed\nws-current=ws-id-seed\n",
                "ws-current",
                "inne"
            ),
            Some("ws-id-seed".into())
        );
        assert_eq!(
            legacy_own_profile_seed("inne=ws-name-seed\n", "ws-regenerated", "INNE"),
            Some("ws-name-seed".into())
        );
        assert_eq!(
            legacy_own_profile_seed("inne=ws-name-seed\n", "ws-regenerated", "inne chat"),
            None
        );
    }

    #[test]
    fn has_chrome_profile_data_needs_local_state_or_a_profile_directory() {
        let root = legacy_root("has-data");
        assert!(!has_chrome_profile_data(&root));
        std::fs::create_dir_all(root.join("Empty")).unwrap();
        assert!(!has_chrome_profile_data(&root));
        std::fs::write(root.join("Local State"), "{}").unwrap();
        assert!(has_chrome_profile_data(&root));

        let other = legacy_root("has-preferences");
        profile_dir_with_preferences(&other, "Profile 1");
        assert!(has_chrome_profile_data(&other));
        assert!(!has_chrome_profile_data(&other.join("missing")));
    }

    #[test]
    fn discover_legacy_profile_source_finds_dedicated_and_shared_folders() {
        let root = legacy_root("discover");
        let roaming = root.join("roaming").join("ZigShell");
        let local = root.join("local").join("ZigShell");
        let chrome = local.join("BrowserWorkspaces").join("chrome");
        let pinned = legacy_own_profile_token("ws-pinned").unwrap();
        profile_dir_with_preferences(&chrome, &format!("{pinned}/Default"));
        let by_id = legacy_own_profile_token("ws-direct").unwrap();
        profile_dir_with_preferences(&chrome, &format!("{by_id}/Default"));
        let by_name = legacy_own_profile_token("Inne").unwrap();
        profile_dir_with_preferences(&chrome, &format!("{by_name}/Default"));
        profile_dir_with_preferences(&local, "ChromeUserData/Default");
        std::fs::create_dir_all(&roaming).unwrap();

        let workspace = |id: Option<&str>, name: &str, file: &str| {
            std::fs::write(roaming.join(LEGACY_BROWSER_OWN_PROFILE_FILE), file).unwrap();
            discover_legacy_profile_source(
                &BrowserProfileSpec::Workspace(name.into()),
                id,
                &roaming,
                &local,
            )
        };
        assert_eq!(
            workspace(Some("ws-current"), "inne", "inne=ws-pinned\n"),
            Some(chrome.join(&pinned))
        );
        assert_eq!(
            workspace(Some("ws-direct"), "inne", ""),
            Some(chrome.join(&by_id))
        );
        assert_eq!(workspace(None, "Inne", ""), Some(chrome.join(&by_name)));
        assert_eq!(workspace(Some("ws-missing"), "missing", ""), None);
        assert_eq!(
            discover_legacy_profile_source(&BrowserProfileSpec::Shared, None, &roaming, &local),
            Some(local.join("ChromeUserData"))
        );

        let empty = legacy_root("discover-empty");
        let empty_local = empty.join("local").join("ZigShell");
        std::fs::create_dir_all(empty_local.join("ChromeUserData")).unwrap();
        let empty_roaming = empty.join("roaming").join("ZigShell");
        assert_eq!(
            discover_legacy_profile_source(
                &BrowserProfileSpec::Shared,
                None,
                &empty_roaming,
                &empty_local
            ),
            None
        );
        assert_eq!(
            discover_legacy_profile_source(
                &BrowserProfileSpec::Workspace("inne".into()),
                None,
                &empty_roaming,
                &empty_local
            ),
            None
        );
    }

    #[test]
    fn clone_chrome_profile_copies_user_data_and_skips_caches_and_locks() {
        let root = legacy_root("clone");
        let source = root.join("source");
        write_profile_file(&source, "Local State", "state");
        write_profile_file(&source, "Default/Preferences", "prefs");
        write_profile_file(&source, "Default/Bookmarks", "bookmarks");
        write_profile_file(&source, "Default/Cookies", "cookies");
        write_profile_file(&source, "Default/History", "history");
        write_profile_file(&source, "Default/lockfile", "lock");
        write_profile_file(&source, "Default/SingletonLock", "lock");
        write_profile_file(&source, "Default/SingletonCookie", "lock");
        write_profile_file(&source, "Default/SingletonSocket", "lock");
        for excluded in LEGACY_EXCLUDED_PROFILE_DIRS {
            write_profile_file(&source, &format!("Default/{excluded}/blob"), "cache");
        }
        write_profile_file(&source, "Default/Local Storage/leveldb/000001.log", "db");
        write_profile_file(&source, "Not A Profile/file", "skip");
        write_profile_file(&source, "Other Root File", "skip");
        let dest = root.join("dest");

        assert!(clone_chrome_profile_if_empty(&source, &dest).unwrap());
        assert_eq!(
            std::fs::read_to_string(dest.join("Local State")).unwrap(),
            "state"
        );
        for relative in ["Default/Preferences", "Default/Bookmarks", "Default/Cookies"] {
            assert!(dest.join(relative).is_file(), "missing {relative}");
        }
        assert!(dest.join("Default/Local Storage/leveldb/000001.log").is_file());
        for excluded in LEGACY_EXCLUDED_PROFILE_DIRS {
            assert!(
                !dest.join("Default").join(excluded).exists(),
                "copied cache {excluded}"
            );
        }
        for lock in LEGACY_EXCLUDED_PROFILE_FILES {
            assert!(
                !dest.join("Default").join(lock).exists(),
                "copied lock {lock}"
            );
        }
        assert!(!dest.join("Not A Profile").exists());
        assert!(!dest.join("Other Root File").exists());
        assert!(!root.join("dest.partial").exists());
        assert!(source.join("Default/Cache").exists());
        assert!(source.join("Default/lockfile").is_file());
        assert!(!clone_chrome_profile_if_empty(&source, &dest).unwrap());
    }

    #[test]
    fn clone_chrome_profile_cleans_staging_and_accepts_an_empty_destination() {
        let root = legacy_root("clone-staging");
        let source = root.join("source");
        write_profile_file(&source, "Default/Preferences", "prefs");
        let dest = root.join("dest");
        write_profile_file(&root, "dest.partial/leftover", "stale");
        std::fs::create_dir_all(&dest).unwrap();

        assert!(clone_chrome_profile_if_empty(&source, &dest).unwrap());
        assert!(dest.join("Default/Preferences").is_file());
        assert!(!root.join("dest.partial").exists());

        let nothing = root.join("nothing");
        std::fs::create_dir_all(&nothing).unwrap();
        let untouched = root.join("untouched");
        assert!(!clone_chrome_profile_if_empty(&nothing, &untouched).unwrap());
        assert!(!untouched.exists());
        assert!(!root.join("untouched.partial").exists());
        assert_eq!(
            clone_chrome_profile_if_empty(&source, &source.join("nested"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
}