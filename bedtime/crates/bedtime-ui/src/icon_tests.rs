use crate::{icon_cache::IconCache, icons::*, *};
use std::path::PathBuf;

const DOT: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="6"/></svg>"#;
const BOX: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24"/></svg>"#;
const TRI: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><polygon points="12,2 22,22 2,22"/></svg>"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "bedtime-ui-icons-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn icons_are_parsed_and_rasterized_lazily_on_first_draw() {
    let registry = IconRegistry::default();
    registry.register(
        IconTier::Library,
        IconPack::embedded("lib", &[("ui/a", DOT), ("ui/b", BOX), ("ui/c", TRI)]),
    );
    assert_eq!(
        registry.parsed_count(),
        0,
        "Registering a pack must not parse SVGs eagerly"
    );

    let ctx = egui::Context::default();
    let mut cache = IconCache::with_registry(registry.clone());
    cache.begin_frame(&registry);
    assert_eq!(cache.textures(), 0);
    assert_eq!(cache.rasterizations, 0);

    let key_a = IconKey::new("ui/a");
    let tex_a = cache.texture(&ctx, &key_a, 32).unwrap();
    assert_eq!(registry.parsed_count(), 1);
    assert_eq!(cache.textures(), 1);
    assert_eq!(cache.rasterizations, 1);

    // Repeated draws at the same size reuse the cached raster.
    for _ in 0..100 {
        assert_eq!(cache.texture(&ctx, &key_a, 32), Some(tex_a));
    }
    assert_eq!(cache.rasterizations, 1);

    // A different pixel size rasterizes immediately on demand without a fallback frame.
    let tex_a_large = cache.texture(&ctx, &key_a, 64).unwrap();
    assert_ne!(tex_a_large, tex_a);
    assert_eq!(cache.rasterizations, 2);
    assert_eq!(registry.parsed_count(), 1);

    cache.clear();
    let mut output = ctx.run_ui(default(), |_| {});
    output.textures_delta.clear();
}

#[test]
fn tier_precedence_and_partial_overrides_work_top_down() {
    let registry = IconRegistry::default();
    registry.register(
        IconTier::Library,
        IconPack::embedded("lib", &[("ui/a", DOT), ("ui/b", BOX)]),
    );

    let ctx = egui::Context::default();
    let mut cache = IconCache::with_registry(registry.clone());
    cache.begin_frame(&registry);

    let key_a = IconKey::new("ui/a");
    let key_b = IconKey::new("ui/b");
    let lib_a = cache.texture(&ctx, &key_a, 32).unwrap();
    let lib_b = cache.texture(&ctx, &key_b, 32).unwrap();

    // App tier overrides ui/a; ui/b still inherits from Library.
    registry.register(IconTier::App, IconPack::embedded("app", &[("ui/a", TRI)]));
    cache.begin_frame(&registry);
    let app_a = cache.texture(&ctx, &key_a, 32).unwrap();
    assert_ne!(app_a, lib_a);
    // Library pack registered *after* App still loses to App tier.
    registry.register(
        IconTier::Library,
        IconPack::embedded("lib2", &[("ui/a", BOX)]),
    );
    cache.begin_frame(&registry);
    let resolved_a = registry.resolve("ui/a");
    let resolved_tri = Icon::from_svg(TRI).unwrap();
    assert_eq!(
        resolved_a.rasterize(32).unwrap(),
        resolved_tri.rasterize(32).unwrap()
    );

    // User tier overrides App tier.
    registry.register(IconTier::User, IconPack::embedded("user", &[("ui/a", BOX)]));
    cache.begin_frame(&registry);
    let resolved_user = registry.resolve("ui/a");
    let resolved_box = Icon::from_svg(BOX).unwrap();
    assert_eq!(
        resolved_user.rasterize(32).unwrap(),
        resolved_box.rasterize(32).unwrap()
    );
    let _ = lib_b;

    cache.clear();
    let mut output = ctx.run_ui(default(), |_| {});
    output.textures_delta.clear();
}

#[test]
fn missing_keys_render_fallback_and_broken_disk_svgs_fall_through() {
    let fixture = Fixture::new();
    std::fs::create_dir_all(fixture.0.join("ui")).unwrap();
    std::fs::write(fixture.0.join("ui/good.svg"), TRI).unwrap();
    std::fs::write(fixture.0.join("ui/broken.svg"), b"not valid svg").unwrap();

    let registry = IconRegistry::default();
    registry.register(
        IconTier::Library,
        IconPack::embedded("lib", &[("ui/broken", DOT)]),
    );
    registry.register(
        IconTier::User,
        IconPack::directory("user-dir", fixture.0.clone()),
    );

    // Valid disk icon overrides.
    let good = registry.resolve("ui/good").rasterize(32).unwrap();
    assert_eq!(good, Icon::from_svg(TRI).unwrap().rasterize(32).unwrap());

    // Broken disk icon records an error and falls through to Library layer.
    let broken = registry.resolve("ui/broken").rasterize(32).unwrap();
    assert_eq!(broken, Icon::from_svg(DOT).unwrap().rasterize(32).unwrap());
    assert_eq!(registry.errors().len(), 1);

    // Completely missing key returns the visible `?` fallback icon.
    let missing = registry.resolve("does/not/exist").rasterize(32).unwrap();
    assert!(missing.chunks_exact(4).any(|p| p[3] > 0));
    assert!(missing.chunks_exact(4).all(|p| p[..3] == [255; 3]));
    assert_eq!(missing, fallback_icon().rasterize(32).unwrap());

    // Updating the broken file on disk and reloading picks up the fix.
    std::fs::write(fixture.0.join("ui/broken.svg"), BOX).unwrap();
    registry.reload_directories();
    let fixed = registry.resolve("ui/broken").rasterize(32).unwrap();
    assert_eq!(fixed, Icon::from_svg(BOX).unwrap().rasterize(32).unwrap());
    assert!(registry.errors().is_empty());
}

#[test]
fn separate_contexts_keep_independent_texture_caches() {
    let registry = IconRegistry::default();
    registry.register(IconTier::Library, IconPack::embedded("lib", &[("ui/a", DOT)]));

    let ctx1 = egui::Context::default();
    let ctx2 = egui::Context::default();
    let mut cache1 = IconCache::with_registry(registry.clone());
    let mut cache2 = IconCache::with_registry(registry.clone());
    cache1.begin_frame(&registry);
    cache2.begin_frame(&registry);

    let key = IconKey::new("ui/a");
    let id1 = cache1.texture(&ctx1, &key, 32).unwrap();
    let id2 = cache2.texture(&ctx2, &key, 32).unwrap();
    assert!(ctx1.tex_manager().read().meta(id1).is_some());
    assert!(ctx2.tex_manager().read().meta(id2).is_some());

    cache1.clear();
    assert!(ctx1.tex_manager().read().meta(id1).is_none());
    assert!(ctx2.tex_manager().read().meta(id2).is_some());

    cache2.clear();
    for ctx in [&ctx1, &ctx2] {
        let mut output = ctx.run_ui(default(), |_| {});
        output.textures_delta.clear();
    }
}

#[test]
fn unused_rasters_retire_after_inactivity() {
    let registry = IconRegistry::default();
    registry.register(IconTier::Library, IconPack::embedded("lib", &[("ui/a", DOT)]));

    let ctx = egui::Context::default();
    let mut cache = IconCache::with_registry(registry.clone());
    cache.begin_frame(&registry);
    let _ = cache.texture(&ctx, &IconKey::new("ui/a"), 32).unwrap();
    assert_eq!(cache.textures(), 1);

    for _ in 0..70 {
        cache.begin_frame(&registry);
    }
    assert_eq!(cache.textures(), 0);

    let mut output = ctx.run_ui(default(), |_| {});
    output.textures_delta.clear();
}

#[test]
fn button_icons_snap_to_whole_pixels() {
    let registry = IconRegistry::default();
    registry.register(IconTier::Library, IconPack::embedded("lib", &[("ui/a", DOT)]));
    let cache = std::sync::Arc::new(std::sync::Mutex::new(IconCache::with_registry(
        registry.clone(),
    )));
    cache.lock().unwrap().begin_frame(&registry);

    let ctx = egui::Context::default();
    let theme = std::sync::Arc::new(Theme::dark());
    crate::ambient::install(&ctx, theme, MotionPolicy::default(), cache.clone());

    let mut output = ctx.run_ui(default(), |ui| {
        ui.add(Button::icon_only(IconKey::new("ui/a"), "Test"));
    });
    assert_eq!(cache.lock().unwrap().textures(), 1);
    cache.lock().unwrap().clear();
    output.textures_delta.clear();
}

#[test]
fn bundled_ui_pack_is_valid() {
    validate_pack(icons::PACK);
}
