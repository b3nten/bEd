//! Layered, lazy-loaded monochrome SVG icon packs.
//!
//! Icons are identified by string-backed [`IconKey`]s and resolved through a
//! global [`IconRegistry`] with explicit priority tiers:
//! `Library` < `App` < `User`. Within each tier, later registrations override
//! earlier ones. SVGs are parsed lazily on first use and cached; missing keys
//! (or broken SVGs with no valid lower layer) render a built-in `?` fallback.
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

/// A string-backed icon identifier (e.g. `"ui/close"`, `"git/branch"`).
///
/// Cheap to clone (`Cow::Borrowed` for all static constants) and usable as an
/// ECS component (for example, a panel's tab icon).
#[derive(
    Component, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct IconKey(Cow<'static, str>);

impl IconKey {
    pub const fn new(key: &'static str) -> Self {
        Self(Cow::Borrowed(key))
    }

    pub fn owned(key: impl Into<String>) -> Self {
        Self(Cow::Owned(key.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IconKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for IconKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<&'static str> for IconKey {
    fn from(key: &'static str) -> Self {
        Self::new(key)
    }
}

impl From<String> for IconKey {
    fn from(key: String) -> Self {
        Self(Cow::Owned(key))
    }
}

impl From<&IconKey> for IconKey {
    fn from(key: &IconKey) -> Self {
        key.clone()
    }
}

/// Declare a crate's embedded SVG icon constants and pack table in one place.
///
/// ```ignore
/// bedtime_ui::define_icons! {
///     prefix: "git",
///     dir: "../assets/icons",
///     pub BRANCH => "branch",
/// }
/// ```
#[macro_export]
macro_rules! define_icons {
    (
        prefix: $prefix:literal,
        dir: $dir:literal,
        $($vis:vis $ident:ident => $file:literal,)*
    ) => {
        $(
            $vis const $ident: $crate::IconKey =
                $crate::IconKey::new(concat!($prefix, "/", $file));
        )*
        pub const ALL: &'static [$crate::IconKey] = &[$($ident,)*];
        pub const PACK: &'static [(&'static str, &'static [u8])] = &[
            $((
                concat!($prefix, "/", $file),
                include_bytes!(concat!($dir, "/", $file, ".svg")),
            ),)*
        ];
    };
}

/// Priority tier for an [`IconPack`]. Higher tiers override lower tiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IconTier {
    /// Framework / plugin defaults (`bedtime-*` crates).
    Library,
    /// Application icons and app-level overrides (`bed`).
    App,
    /// User-supplied packs on disk.
    User,
}

/// A source of monochrome SVG icons keyed by [`IconKey`] string.
#[derive(Clone, Debug)]
pub enum IconPack {
    /// Compile-time embedded `(key, svg_bytes)` pairs. Parsed lazily on first use.
    Embedded {
        name: Cow<'static, str>,
        entries: &'static [(&'static str, &'static [u8])],
    },
    /// Directory of `.svg` files; relative paths without `.svg` become keys
    /// (e.g. `<root>/git/branch.svg` -> `"git/branch"`).
    Directory {
        name: Cow<'static, str>,
        root: PathBuf,
    },
}

impl IconPack {
    pub fn embedded(
        name: impl Into<Cow<'static, str>>,
        entries: &'static [(&'static str, &'static [u8])],
    ) -> Self {
        Self::Embedded {
            name: name.into(),
            entries,
        }
    }

    pub fn directory(name: impl Into<Cow<'static, str>>, root: impl Into<PathBuf>) -> Self {
        Self::Directory {
            name: name.into(),
            root: root.into(),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Embedded { name, .. } | Self::Directory { name, .. } => name,
        }
    }
}

/// Validated monochrome SVG artwork. Clones share the parsed immutable tree.
#[derive(Clone)]
pub struct Icon {
    pub(crate) tree: Arc<resvg::usvg::Tree>,
}

impl Icon {
    pub fn from_svg(bytes: &[u8]) -> io::Result<Self> {
        let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Self {
            tree: Arc::new(tree),
        })
    }

    pub(crate) fn rasterize(&self, pixels: u32) -> io::Result<Vec<u8>> {
        let mut image = resvg::tiny_skia::Pixmap::new(pixels, pixels)
            .ok_or_else(|| io::Error::other("Unable to allocate icon pixels"))?;
        let size = self.tree.size();
        let scale = pixels as f32 / size.width().max(size.height());
        let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(
            (pixels as f32 - size.width() * scale) * 0.5,
            (pixels as f32 - size.height() * scale) * 0.5,
        );
        resvg::render(&self.tree, transform, &mut image.as_mut());
        // Alpha is the silhouette. White RGB allows theme tinting at draw time,
        // and avoids treating tiny-skia's premultiplied RGB as straight alpha.
        for pixel in image.data_mut().chunks_exact_mut(4) {
            pixel[..3].fill(255);
        }
        Ok(image.take())
    }
}

const FALLBACK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"/><path d="M12 17h.01"/></svg>"##;

pub(crate) fn fallback_icon() -> Icon {
    static FALLBACK: OnceLock<Icon> = OnceLock::new();
    FALLBACK
        .get_or_init(|| Icon::from_svg(FALLBACK_SVG).expect("Fallback SVG must be valid"))
        .clone()
}

/// Validate that every `(key, svg_bytes)` entry in an embedded pack parses and
/// produces a non-empty monochrome silhouette. Intended for crate unit tests.
pub fn validate_pack(entries: &[(&str, &[u8])]) {
    let mut seen = BTreeSet::new();
    for &(key, bytes) in entries {
        assert!(seen.insert(key), "Duplicate icon key in pack: {key}");
        let icon = Icon::from_svg(bytes)
            .unwrap_or_else(|error| panic!("Invalid SVG for icon {key:?}: {error}"));
        let pixels = icon
            .rasterize(32)
            .unwrap_or_else(|error| panic!("Failed to rasterize icon {key:?}: {error}"));
        assert!(
            pixels.chunks_exact(4).any(|p| p[3] > 0),
            "Icon {key:?} must have a visible silhouette"
        );
        assert!(
            pixels.chunks_exact(4).all(|p| p[..3] == [255; 3]),
            "Icon {key:?} must rasterize to white RGB silhouette"
        );
    }
}

enum PackEntries {
    Embedded(HashMap<&'static str, &'static [u8]>),
    Directory {
        root: PathBuf,
        files: BTreeMap<String, PathBuf>,
    },
}

struct RegisteredPack {
    id: u64,
    tier: IconTier,
    _name: Cow<'static, str>,
    entries: PackEntries,
}

impl RegisteredPack {
    fn from_pack(id: u64, tier: IconTier, pack: IconPack) -> Self {
        match pack {
            IconPack::Embedded { name, entries } => {
                let map = entries.iter().copied().collect();
                Self {
                    id,
                    tier,
                    _name: name,
                    entries: PackEntries::Embedded(map),
                }
            }
            IconPack::Directory { name, root } => {
                let files = scan_directory(&root);
                Self {
                    id,
                    tier,
                    _name: name,
                    entries: PackEntries::Directory { root, files },
                }
            }
        }
    }

    fn contains(&self, key: &str) -> bool {
        match &self.entries {
            PackEntries::Embedded(map) => map.contains_key(key),
            PackEntries::Directory { files, .. } => files.contains_key(key),
        }
    }

    fn load_svg(&self, key: &str) -> Option<Result<Icon, (String, String)>> {
        match &self.entries {
            PackEntries::Embedded(map) => {
                let bytes = *map.get(key)?;
                Some(Icon::from_svg(bytes).map_err(|e| (key.to_owned(), e.to_string())))
            }
            PackEntries::Directory { files, .. } => {
                let path = files.get(key)?;
                let result = std::fs::read(path)
                    .and_then(|bytes| Icon::from_svg(&bytes))
                    .map_err(|e| (path.display().to_string(), e.to_string()));
                Some(result)
            }
        }
    }

    fn keys<'a>(&'a self, out: &mut BTreeSet<String>) {
        match &self.entries {
            PackEntries::Embedded(map) => {
                for &key in map.keys() {
                    out.insert(key.to_owned());
                }
            }
            PackEntries::Directory { files, .. } => {
                for key in files.keys() {
                    out.insert(key.clone());
                }
            }
        }
    }
}

fn scan_directory(root: &Path) -> BTreeMap<String, PathBuf> {
    let mut files = BTreeMap::new();
    scan_dir_rec(root, root, &mut files);
    files
}

fn scan_dir_rec(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_dir_rec(root, &path, out);
        } else if path.extension().is_some_and(|ext| ext == "svg")
            && let Ok(rel) = path.strip_prefix(root)
        {
            let stem = rel.with_extension("");
            let key: Vec<_> = stem
                .components()
                .filter_map(|c| c.as_os_str().to_str())
                .collect();
            if !key.is_empty() {
                out.insert(key.join("/"), path);
            }
        }
    }
}

#[derive(Default)]
struct RegistryInner {
    next_id: u64,
    generation: u64,
    packs: Vec<RegisteredPack>,
    /// Lazily parsed SVGs keyed by `(pack_id, icon_key)`. `None` means parsing
    /// failed so we don't re-read/re-parse broken files every frame.
    parsed: HashMap<(u64, String), Option<Icon>>,
    /// Parse / read errors encountered while resolving icons: `(source, error)`.
    errors: Vec<(String, String)>,
}

/// Global layered registry of icon packs (`Library` < `App` < `User`).
///
/// Cheaply clonable (`Arc` handle) so per-camera [`IconCache`]s can resolve
/// icons lazily during widget draw without borrowing the Bevy `World`.
#[derive(Resource, Clone, Default)]
pub struct IconRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

impl IconRegistry {
    /// Register an icon pack at `tier`. Later registrations within the same
    /// tier override earlier ones.
    pub fn register(&self, tier: IconTier, pack: IconPack) {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id += 1;
        inner.packs.push(RegisteredPack::from_pack(id, tier, pack));
        inner.generation += 1;
    }

    /// Replace all packs in `tier` with `packs` (in lowest-to-highest priority
    /// order within that tier) and clear cached parses for removed packs.
    pub fn replace_tier(&self, tier: IconTier, packs: Vec<IconPack>) {
        let mut inner = self.inner.lock().unwrap();
        let removed: BTreeSet<u64> = inner
            .packs
            .iter()
            .filter(|p| p.tier == tier)
            .map(|p| p.id)
            .collect();
        inner.packs.retain(|p| p.tier != tier);
        inner.parsed.retain(|(id, _), _| !removed.contains(id));
        for pack in packs {
            let id = inner.next_id;
            inner.next_id += 1;
            inner.packs.push(RegisteredPack::from_pack(id, tier, pack));
        }
        inner.errors.clear();
        inner.generation += 1;
    }

    /// Re-scan directory-backed packs and invalidate their parsed cache.
    pub fn reload_directories(&self) {
        let mut inner = self.inner.lock().unwrap();
        let mut reloaded_ids = BTreeSet::new();
        for pack in &mut inner.packs {
            if let PackEntries::Directory { root, files } = &mut pack.entries {
                *files = scan_directory(root);
                reloaded_ids.insert(pack.id);
            }
        }
        if !reloaded_ids.is_empty() {
            inner
                .parsed
                .retain(|(id, _), _| !reloaded_ids.contains(id));
            inner.errors.clear();
            inner.generation += 1;
        }
    }

    /// Monotonically increasing counter bumped whenever packs change.
    pub fn generation(&self) -> u64 {
        self.inner.lock().unwrap().generation
    }

    /// All distinct icon keys registered across all packs, sorted.
    pub fn keys(&self) -> Vec<IconKey> {
        let inner = self.inner.lock().unwrap();
        let mut keys = BTreeSet::new();
        for pack in &inner.packs {
            pack.keys(&mut keys);
        }
        keys.into_iter().map(IconKey::owned).collect()
    }

    /// Read or parse errors recorded during lazy resolution.
    pub fn errors(&self) -> Vec<(String, String)> {
        self.inner.lock().unwrap().errors.clone()
    }

    /// Number of SVGs parsed so far (diagnostics / tests).
    pub fn parsed_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap()
            .parsed
            .values()
            .filter(|icon| icon.is_some())
            .count()
    }

    /// Resolve `key` through `User` -> `App` -> `Library`, parsing lazily on
    /// first access. Falls back to the built-in `?` icon if no valid SVG exists.
    pub(crate) fn resolve(&self, key: &str) -> Icon {
        let mut inner = self.inner.lock().unwrap();
        for tier in [IconTier::User, IconTier::App, IconTier::Library] {
            // Walk in reverse registration order so later packs win within a tier.
            let matching_ids: Vec<usize> = inner
                .packs
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, p)| p.tier == tier && p.contains(key))
                .map(|(idx, _)| idx)
                .collect();
            for idx in matching_ids {
                let pack_id = inner.packs[idx].id;
                let cache_key = (pack_id, key.to_owned());
                if let Some(cached) = inner.parsed.get(&cache_key) {
                    if let Some(icon) = cached {
                        return icon.clone();
                    }
                    // Known broken entry in this pack; fall through to lower layer.
                    continue;
                }
                let loaded = inner.packs[idx].load_svg(key);
                match loaded {
                    Some(Ok(icon)) => {
                        inner.parsed.insert(cache_key, Some(icon.clone()));
                        return icon;
                    }
                    Some(Err(err)) => {
                        inner.parsed.insert(cache_key, None);
                        inner.errors.push(err);
                    }
                    None => {}
                }
            }
        }
        fallback_icon()
    }
}

/// Extension methods for registering icon packs on a Bevy [`App`].
pub trait IconRegistryAppExt {
    fn register_icon_pack(&mut self, tier: IconTier, pack: IconPack) -> &mut Self;
}

impl IconRegistryAppExt for App {
    fn register_icon_pack(&mut self, tier: IconTier, pack: IconPack) -> &mut Self {
        self.init_resource::<IconRegistry>();
        self.world().resource::<IconRegistry>().register(tier, pack);
        self
    }
}

define_icons! {
    prefix: "ui",
    dir: "../assets/icons",
    pub BOT => "bot",
    pub BOX => "box",
    pub CHEVRON_DOWN => "chevron-down",
    pub CHEVRON_LEFT => "chevron-left",
    pub CHEVRON_RIGHT => "chevron-right",
    pub CHEVRON_UP => "chevron-up",
    pub CIRCLE_ALERT => "circle-alert",
    pub CLOSE => "close",
    pub CODE => "code",
    pub DEBUG => "debug",
    pub DIAGNOSTICS => "diagnostics",
    pub EXTERNAL_LINK => "external-link",
    pub FILES => "files",
    pub FILTER => "filter",
    pub FIT => "fit",
    pub FOLDER => "folder",
    pub FOLDER_OPEN => "folder-open",
    pub GIT_BRANCH => "git-branch",
    pub HEX => "hex",
    pub INFO => "info",
    pub KEY_COMMAND => "key-command",
    pub KEY_CONTROL => "key-control",
    pub KEY_OPTION => "key-option",
    pub KEY_SHIFT => "key-shift",
    pub LAYERS => "layers",
    pub LOCK => "lock",
    pub MINUS => "minus",
    pub MOON => "moon",
    pub NEW_FILE => "new-file",
    pub PANEL_LEFT => "panel-left",
    pub PAUSE => "pause",
    pub PIN => "pin",
    pub PLAY => "play",
    pub PLUS => "plus",
    pub REFRESH_CW => "refresh-cw",
    pub REPEAT => "repeat",
    pub ROTATE_CCW => "rotate-ccw",
    pub SAVE => "save",
    pub SEARCH => "search",
    pub SETTINGS => "settings",
    pub SLIDERS => "sliders",
    pub SPLIT_DOWN => "split_down",
    pub SPLIT_RIGHT => "split_right",
    pub STRUCTURE => "structure",
    pub SUN => "sun",
    pub TERMINAL => "terminal",
    pub TEXT => "text",
    pub TRASH => "trash",
    pub VIEWER_IMAGE => "viewer-image",
    pub VOLUME => "volume",
    pub VOLUME_OFF => "volume-off",
    pub WAVEFORM => "waveform",
    pub WRENCH => "wrench",
}

pub(crate) fn install(app: &mut App) {
    app.register_icon_pack(IconTier::Library, IconPack::embedded("bedtime-ui", PACK));
}
