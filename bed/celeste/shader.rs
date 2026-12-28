//! Per-panel WGSL angelcore halo shader for Celeste chat panels.
//!
//! Each `CelesteChatPanel` owns an offscreen `Camera2d` + `viewport_image`
//! texture rendered by `halo.wgsl`. While a panel is idle and faded out, its
//! camera is deactivated so it costs zero GPU work.
use std::time::Duration;

use bedtime::ui::{MotionPolicy, egui, viewport_image};
use bevy::{
    camera::{RenderTarget, visibility::RenderLayers},
    core_pipeline::{Core2d, upscaling::upscaling},
    ecs::{lifecycle::HookContext, world::DeferredWorld},
    prelude::*,
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        extract_component::{
            ComponentUniforms, DynamicUniformIndex, ExtractComponent, ExtractComponentPlugin,
            UniformComponentPlugin,
        },
        render_resource::{binding_types::uniform_buffer, *},
        renderer::{RenderContext, ViewQuery},
        view::ViewTarget,
    },
};
use bevy_egui::{EguiTextureHandle, EguiUserTextures, render::egui_pass};

use crate::celeste::ambient::{self, AmbientMood};
use crate::celeste::chat::CelesteChatPanel;
use crate::celeste::state::{ChatLink, ChatState, ChatView};

const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;
pub const HALO_HEIGHT_FRACTION: f32 = 0.50;
const DEFAULT_WIDTH: u32 = 640;
const DEFAULT_HEIGHT: u32 = 320;

/// Shared compiled handle for `halo.wgsl`.
#[derive(Resource, Clone)]
struct HaloShader(Handle<Shader>);

/// Attached to a `CelesteChatPanel` entity once its offscreen render target is
/// created. Automatically despawns the offscreen camera when the panel closes.
#[derive(Component)]
#[component(on_discard = despawn_drawing)]
pub struct HaloTarget {
    drawing: Entity,
    image: Handle<Image>,
    pub texture_id: egui::TextureId,
    pub intensity: f32,
    size: UVec2,
    last_mood: AmbientMood,
}

fn despawn_drawing(mut world: DeferredWorld, context: HookContext) {
    if let Some(target) = world.get::<HaloTarget>(context.entity) {
        let drawing = target.drawing;
        world.commands().entity(drawing).try_despawn();
    }
}

/// Marker on the offscreen camera that runs the halo shader pass.
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
struct HaloPass;

/// Uniform matching `struct Halo` in `halo.wgsl`.
#[derive(Component, Clone, Copy, Default, ShaderType, ExtractComponent)]
#[extract_app(RenderApp)]
struct HaloUniform {
    resolution: Vec2,
    time: f32,
    intensity: f32,
    mood: f32,
    scale: f32,
    _pad: Vec2,
    color_a: Vec4,
    color_b: Vec4,
    color_glint: Vec4,
}

pub(crate) fn install(app: &mut App) {
    if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
        let handle = shaders.add(Shader::from_wgsl(
            include_str!("halo.wgsl"),
            "celeste://halo.wgsl",
        ));
        app.insert_resource(HaloShader(handle));
    }

    app.add_plugins((
        ExtractComponentPlugin::<HaloPass>::default(),
        ExtractComponentPlugin::<HaloUniform>::default(),
        UniformComponentPlugin::<HaloUniform>::default(),
    ));

    let shader_res = app.world().get_resource::<HaloShader>().cloned();
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        if let Some(shader) = shader_res {
            render_app.insert_resource(shader);
        }
        render_app
            .add_systems(RenderStartup, prepare_pipeline)
            .add_systems(Render, queue_pipeline.in_set(RenderSystems::Queue))
            .add_systems(Core2d, render.after(egui_pass).before(upscaling));
    }
}

/// Synchronize per-panel offscreen halo targets and uniforms before UI draws.
pub(crate) fn sync_halos(world: &mut World) {
    if world.get_resource::<HaloShader>().is_none()
        || world.get_resource::<Assets<Image>>().is_none()
        || world.get_resource::<EguiUserTextures>().is_none()
    {
        return;
    }

    // 1. Spawn offscreen targets for any newly opened or restored chat panels.
    let missing: Vec<Entity> = world
        .query_filtered::<Entity, (With<CelesteChatPanel>, Without<HaloTarget>)>()
        .iter(world)
        .collect();
    for entity in missing {
        let size = UVec2::new(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let image = world
            .resource_mut::<Assets<Image>>()
            .add(viewport_image(size));
        let texture_id = world
            .resource_mut::<EguiUserTextures>()
            .add_image(EguiTextureHandle::Weak(image.id()));
        let drawing = world
            .spawn((
                Camera2d,
                Camera {
                    order: -2,
                    is_active: false,
                    clear_color: Color::NONE.into(),
                    ..default()
                },
                RenderTarget::Image(image.clone().into()),
                RenderLayers::none(),
                Msaa::Off,
                HaloPass,
                HaloUniform::default(),
            ))
            .id();
        world.entity_mut(entity).insert(HaloTarget {
            drawing,
            image,
            texture_id,
            intensity: 0.0,
            size,
            last_mood: AmbientMood::Thinking,
        });
    }

    // 2. Update intensity, mood palette, target size, and camera activity.
    let (elapsed, dt) = world
        .get_resource::<Time<Real>>()
        .map_or((0.0, 1.0 / 60.0), |t| {
            (t.elapsed_secs_wrapped(), t.delta_secs().clamp(0.0, 0.1))
        });
    let motion_enabled = world
        .query::<&MotionPolicy>()
        .iter(world)
        .next()
        .is_none_or(|policy| policy.enabled);

    let panels: Vec<(Entity, AmbientMood, UVec2, f32)> = world
        .query::<(Entity, &ChatView, &ChatLink)>()
        .iter(world)
        .filter_map(|(entity, state, link)| {
            let mood = ambient::mood_for(world.get::<ChatState>(link.0)?);
            let desired = state.halo_band_px.max(UVec2::new(64, 32));
            let scale = state.halo_scale.max(1.0);
            Some((entity, mood, desired, scale))
        })
        .collect();

    for (entity, mood, desired_size, scale) in panels {
        let Some(mut target) = world.get_mut::<HaloTarget>(entity) else {
            continue;
        };

        let target_intensity = if mood == AmbientMood::Idle { 0.0 } else { 1.0 };
        if motion_enabled {
            let rate = if target_intensity > target.intensity {
                5.5
            } else {
                3.2
            };
            let blend = 1.0 - (-rate * dt).exp();
            target.intensity += (target_intensity - target.intensity) * blend;
            if (target.intensity - target_intensity).abs() < 0.002 {
                target.intensity = target_intensity;
            }
        } else {
            target.intensity = target_intensity;
        }

        if mood != AmbientMood::Idle {
            target.last_mood = mood;
        }

        let active = target.intensity > 0.002;
        let drawing = target.drawing;
        let image_handle = target.image.clone();
        let intensity = target.intensity;
        let render_mood = target.last_mood;

        let clamped = UVec2::new(
            desired_size.x.clamp(64, 1920),
            desired_size.y.clamp(32, 1280),
        );
        let needs_resize = active && target.size != clamped;
        if needs_resize {
            target.size = clamped;
        }
        let current_size = target.size;

        if needs_resize {
            if let Some(mut image) = world.resource_mut::<Assets<Image>>().get_mut(&image_handle) {
                image.resize(Extent3d {
                    width: clamped.x,
                    height: clamped.y,
                    depth_or_array_layers: 1,
                });
            }
        }

        if let Some(mut camera) = world.get_mut::<Camera>(drawing) {
            camera.is_active = active;
        }

        if active {
            let (color_a, color_b, color_glint) = mood_palette(render_mood);
            let uniform = HaloUniform {
                resolution: Vec2::new(current_size.x as f32, current_size.y as f32),
                time: if motion_enabled { elapsed } else { 0.0 },
                intensity,
                mood: mood_code(render_mood),
                scale,
                _pad: Vec2::ZERO,
                color_a,
                color_b,
                color_glint,
            };
            world.entity_mut(drawing).insert(uniform);
        }
    }
}

/// Paint the offscreen WGSL halo texture across the top half of a chat panel.
pub(crate) fn paint_halo_texture(ui: &egui::Ui, panel_rect: egui::Rect, target: &HaloTarget) {
    if target.intensity <= 0.002 || !panel_rect.is_positive() {
        return;
    }
    let band_height = (panel_rect.height() * HALO_HEIGHT_FRACTION).max(32.0);
    let band_rect = egui::Rect::from_min_max(
        panel_rect.min,
        egui::pos2(panel_rect.right(), panel_rect.top() + band_height),
    );
    egui::Image::new(egui::load::SizedTexture::new(
        target.texture_id,
        band_rect.size(),
    ))
    .paint_at(ui, band_rect);

    if MotionPolicy::of(ui).enabled {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

fn srgb_to_linear(r: f32, g: f32, b: f32) -> Vec4 {
    let linear = Color::srgb(r, g, b).to_linear();
    Vec4::new(linear.red, linear.green, linear.blue, 1.0)
}

/// Angelcore palette per mood (primary base, luminous core, starlight glint).
fn mood_palette(mood: AmbientMood) -> (Vec4, Vec4, Vec4) {
    match mood {
        // Plum-violet -> rose-pearl -> silver-blush (signature angelcore)
        AmbientMood::Thinking | AmbientMood::Idle => (
            srgb_to_linear(0.56, 0.31, 0.68),
            srgb_to_linear(0.94, 0.78, 0.89),
            srgb_to_linear(0.98, 0.94, 1.00),
        ),
        // Icy-cerulean -> soft amethyst -> pale ice
        AmbientMood::ToolRunning => (
            srgb_to_linear(0.32, 0.62, 0.88),
            srgb_to_linear(0.68, 0.56, 0.92),
            srgb_to_linear(0.88, 0.96, 1.00),
        ),
        // Rose-pearl -> silver-ice -> pure starlight
        AmbientMood::Streaming => (
            srgb_to_linear(0.84, 0.62, 0.84),
            srgb_to_linear(0.82, 0.91, 0.99),
            srgb_to_linear(1.00, 0.98, 1.00),
        ),
        // Deep amethyst -> cool lavender -> silver
        AmbientMood::Compacting => (
            srgb_to_linear(0.45, 0.28, 0.62),
            srgb_to_linear(0.76, 0.68, 0.92),
            srgb_to_linear(0.92, 0.92, 0.98),
        ),
        // Warm luminous gold-amber -> rose-peach -> bright ivory
        AmbientMood::AwaitingApproval => (
            srgb_to_linear(0.90, 0.64, 0.28),
            srgb_to_linear(0.95, 0.56, 0.52),
            srgb_to_linear(1.00, 0.94, 0.82),
        ),
        // Crimson-rose -> magenta-rose -> pale rose
        AmbientMood::Error => (
            srgb_to_linear(0.82, 0.22, 0.34),
            srgb_to_linear(0.94, 0.44, 0.52),
            srgb_to_linear(1.00, 0.82, 0.86),
        ),
    }
}

fn mood_code(mood: AmbientMood) -> f32 {
    match mood {
        AmbientMood::Idle => 0.0,
        AmbientMood::Thinking => 1.0,
        AmbientMood::ToolRunning => 2.0,
        AmbientMood::Streaming => 3.0,
        AmbientMood::Compacting => 4.0,
        AmbientMood::AwaitingApproval => 5.0,
        AmbientMood::Error => 6.0,
    }
}

#[derive(Resource)]
struct HaloPipeline {
    layout: BindGroupLayoutDescriptor,
    pipeline: Option<CachedRenderPipelineId>,
}

fn prepare_pipeline(mut commands: Commands) {
    commands.insert_resource(HaloPipeline {
        layout: BindGroupLayoutDescriptor::new(
            "Celeste halo",
            &BindGroupLayoutEntries::single(
                ShaderStages::FRAGMENT,
                uniform_buffer::<HaloUniform>(true),
            ),
        ),
        pipeline: None,
    });
}

fn queue_pipeline(
    shader: Option<Res<HaloShader>>,
    mut state: ResMut<HaloPipeline>,
    cache: Res<PipelineCache>,
) {
    if state.pipeline.is_some() {
        return;
    }
    let Some(shader) = shader else {
        return;
    };
    let id = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("Celeste halo".into()),
        layout: vec![state.layout.clone()],
        vertex: VertexState {
            shader: shader.0.clone(),
            shader_defs: Vec::new(),
            entry_point: Some("halo_vertex".into()),
            buffers: Vec::new(),
            constants: Vec::new(),
        },
        fragment: Some(FragmentState {
            shader: shader.0.clone(),
            entry_point: Some("halo_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        ..default()
    });
    state.pipeline = Some(id);
}

fn render(
    view: ViewQuery<(&ViewTarget, &HaloPass, &DynamicUniformIndex<HaloUniform>)>,
    state: Res<HaloPipeline>,
    cache: Res<PipelineCache>,
    uniforms: Res<ComponentUniforms<HaloUniform>>,
    mut ctx: RenderContext,
) {
    let (target, _, index) = view.into_inner();
    if target.main_texture_format() != FORMAT {
        return;
    }
    let Some(pipeline) = state.pipeline.and_then(|id| cache.get_render_pipeline(id)) else {
        return;
    };
    let Some(binding) = uniforms.uniforms().binding() else {
        return;
    };
    let group = ctx.render_device().create_bind_group(
        "Celeste halo",
        &cache.get_bind_group_layout(&state.layout),
        &BindGroupEntries::single(binding),
    );
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("Celeste halo"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target.main_texture_view(),
                depth_slice: None,
                resolve_target: None,
                ops: Operations::default(),
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &group, &[index.index()]);
    pass.draw(0..3, 0..1);
}
