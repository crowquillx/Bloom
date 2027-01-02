//! Draws the pictures that cover most of a window: what is behind a page, and the cards on it.
//!
//! Rune's shader for pictures also does gradients, borders, filters and more. An integrated GPU
//! needs 20 ms to cover a 4K screen with it once, which is more than a whole frame may take. The
//! shader here only samples, rounds and clips. `El::effect` keeps the places in Rune's order.

use rune::render::{EffectSite, Instance, Kind};
use rune::{Color, El, Frame, Pixels, el, wgpu};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// `El::effect` marks. Layers behind a page are tiny and lie on each other, so they become one
/// picture first. Shades are small too, but lie on something sharp.
const LAYER: u32 = 0xb100_0001;
const SHADE: u32 = 0xb100_0002;
const PICTURE: u32 = 0xb100_0003;
/// Pictures out of sight stay in the GPU's memory up to this many bytes, and known up to that many.
const KEPT: usize = 24 << 20;
const KNOWN: usize = 96 << 20;
/// How long a frame may spend on sending pictures to the GPU. The others follow in the next ones.
const SENDING: Duration = Duration::from_millis(3);
/// How finely the layers behind a page are joined. They are smooth.
const JOINED_W: u32 = 960;
/// Numbers for one slot, all of them 32 bits wide.
const PARAMS: usize = 32;
const LAYERS: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[derive(Default)]
struct Known { turn: u64, pictures: HashMap<u32, (Pixels, u64)> }

thread_local! { /// The pictures that slots in the view may name.
    static KNOWN_PICTURES: RefCell<Known> = RefCell::new(Known::default()); }

fn bytes(pixels: &Pixels) -> usize { let (w, h) = pixels.size(); w as usize * h as usize * 4 }

impl Known {
    fn note(&mut self, pixels: &Pixels) {
        self.pictures.insert(pixels.signature().0 as u32, (pixels.clone(), self.turn));
    }

    /// Forgets the ones named longest ago.
    fn trim(&mut self, room: usize) {
        self.turn += 1;
        let mut used: usize = self.pictures.values().map(|(pixels, _)| bytes(pixels)).sum();
        if used <= room { return; }
        let mut old: Vec<(u64, u32)> = self.pictures.iter().map(|(id, (_, turn))| (*turn, *id)).collect();
        old.sort_unstable();
        for (turn, id) in old {
            if used <= room || turn + 2 > self.turn { break; }
            if let Some((pixels, _)) = self.pictures.remove(&id) { used -= bytes(&pixels); }
        }
    }
}

fn slot(e: El, mark: u32, pixels: &Pixels, border: Color) -> El {
    KNOWN_PICTURES.with_borrow_mut(|known| known.note(pixels));
    let (id, generation) = pixels.signature();
    let rgb = u32::from_str_radix(&border.alpha(1.0).hex()[1..7], 16).unwrap_or(0);
    let line = rgb.swap_bytes() >> 8 | ((border.a * 255.0).round() as u32) << 24;
    e.effect(mark).effect_data([id as u32, generation as u32, line, 0].map(f32::from_bits)).effect_applies_opacity(true)
}

/// Makes `e` one of the small layers behind a page.
pub fn layer(e: El, pixels: &Pixels) -> El { slot(e, LAYER, pixels, Color::TRANSPARENT) }

/// Makes `e` a small, smooth picture over a sharp one.
pub fn shade(e: El, pixels: &Pixels) -> El { slot(e, SHADE, pixels, Color::TRANSPARENT) }

/// Lays `pixels` over `e`, cropped to its shape. Whatever their size: Rune samples pictures it did
/// not decode itself in the same way, without smaller copies.
pub fn covered(e: El, pixels: &Pixels) -> El { slot(e, PICTURE, pixels, Color::TRANSPARENT) }

/// Artwork that fills a card with this corner radius, with a hairline around it. The card itself
/// draws nothing: where a list fades out, whatever has several layers is drawn twice.
pub fn artwork(pixels: &Pixels, radius: f32, border: Color) -> El {
    let e = el().key("artwork").absolute(0.0, 0.0).w_full().h_full().radius(radius);
    slot(e, PICTURE, pixels, border)
}

fn named(data: [f32; 4]) -> u32 { data[0].to_bits() }

/// The part of a picture that covers a place of another shape: offset and size, 0 to 1.
fn cover(picture: (u32, u32), place: (f32, f32)) -> [f32; 4] {
    let (picture, place) = (picture.0 as f32 / picture.1.max(1) as f32, place.0 / place.1.max(1.0));
    let (w, h) = if picture > place { (place / picture, 1.0) } else { (1.0, picture / place) };
    [(1.0 - w) / 2.0, (1.0 - h) / 2.0, w, h]
}

struct Uploaded { generation: u64, size: (u32, u32), bind: wgpu::BindGroup, turn: u64 }

/// The layers behind the page in one picture, and what they were.
struct Joined { of: Vec<(u32, u64, f32)>, size: (u32, u32), view: wgpu::TextureView, bind: wgpu::BindGroup }

struct Gpu {
    device: rune::compose::DeviceKey,
    shader: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    pipelines: HashMap<(wgpu::TextureFormat, &'static str), wgpu::RenderPipeline>,
    slots: wgpu::Buffer,
    written: Vec<[u32; PARAMS]>,
    uploaded: HashMap<u32, Uploaded>,
    joined: Option<Joined>,
    turn: u64,
}

/// The app's part in drawing a frame; everything else in it is Rune's.
#[derive(Default)]
pub struct Stretch { gpu: Option<Gpu>, instances: Vec<Instance> }

/// What to draw at a slot.
#[derive(Clone, Copy)]
enum Draw { Nothing, Joined, Shade(u32), Picture(u32) }

impl<S: 'static> rune::Compositor<S> for Stretch {
    fn render(&mut self, f: &mut Frame<'_, S>) {
        let key = f.device_key();
        if self.gpu.as_ref().is_some_and(|gpu| gpu.device != key) { self.gpu = None; }
        let gpu = self.gpu.get_or_insert_with(|| Gpu::new(f.device, key));
        gpu.turn += 1;
        let slots: Vec<(u32, u32, u32, [f32; 4], f32)> = f.rt.effect_slots().filter(|slot| matches!(slot.mark, LAYER | SHADE | PICTURE))
            .map(|slot| (slot.index, slot.mark, named(slot.data), slot.rect, slot.opacity)).collect();
        let (mut more, mut came) = (false, false);
        KNOWN_PICTURES.with_borrow_mut(|known| {
            let turn = known.turn;
            let (began, all) = (Instant::now(), crate::is_rehearsal());
            // What is behind the page comes first.
            for kind in [LAYER, SHADE, PICTURE] { for (_, _, id, ..) in slots.iter().filter(|slot| slot.1 == kind) {
                let Some((pixels, named)) = known.pictures.get_mut(id) else { continue };
                *named = turn;
                if !gpu.has(*id, pixels) { if all || began.elapsed() < SENDING { gpu.upload(f.device, f.queue, *id, pixels); came = true; } else { more = true; } }
            } }
            known.trim(KNOWN);
        });
        if more { f.request_redraw(); }
        gpu.forget();
        // The layers behind a page follow one another.
        let first = slots.iter().position(|slot| slot.1 == LAYER);
        let behind: Vec<_> = first.map_or_else(Vec::new, |first| slots[first..].iter().enumerate()
            .take_while(|(at, slot)| slot.1 == LAYER && slot.0 == slots[first].0 + *at as u32 && slot.3 == slots[first].3).map(|(_, slot)| *slot).collect());
        // A sharp picture right over them hides them.
        let hidden = behind.last().is_some_and(|last| slots.iter().any(|slot| slot.0 == last.0 + 1 && slot.1 == PICTURE && slot.3 == last.3 && slot.4 >= 1.0));
        let draws: HashMap<u32, Draw> = slots.iter().map(|&(index, mark, id, ..)| (index, match mark {
            LAYER => if !hidden && behind.first().is_some_and(|slot| slot.0 == index) { Draw::Joined } else { Draw::Nothing },
            SHADE => Draw::Shade(id),
            _ => Draw::Picture(id),
        })).collect();
        gpu.make_room(f.device, slots.len() + behind.len());
        for format in [f.format, LAYERS] { for entry in ["behind", "shade", "picture"] { gpu.pipeline(f.device, format, entry); } }
        let mut next = 0;
        if !hidden && !behind.is_empty() { gpu.join(f.device, f.queue, f.encoder, &behind, &mut next); }
        // The page's own colour is under everything, and it is what the window is cleared with.
        self.instances.clone_from(&f.rt.instances);
        let whole = [0.0, 0.0, f.size.0 as f32, f.size.1 as f32];
        if let Some(own) = self.instances.first_mut() && own.kind() == Some(Kind::Rect) && own.rect == whole && own.fill == f.rt.clear_color() { own.rect = [0.0; 4]; }
        let clear = f.rt.clear_color();
        // Every slot shows the picture it names, so equal slots look equal, unless one just came.
        if !came { f.effects_unchanged(); }
        f.ui.set_fade_stops(f.rt.fade_stops());
        f.ui.prepare(f.device, f.queue, &mut f.rt.text.atlas, &self.instances, f.size);
        let queue = f.queue;
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| gpu.draw(queue, pass, site, draws.get(&site.index).copied().unwrap_or(Draw::Nothing), &mut next));
    }

    fn release_gpu(&mut self) { self.gpu = None; }

    fn draws_own(&self) -> bool { false }

    fn partial_frames(&self) -> bool { true }
}

const LABEL: Option<&str> = Some("pictures");

impl Gpu {
    fn new(device: &wgpu::Device, key: rune::compose::DeviceKey) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: LABEL, entries: &[
            wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::FRAGMENT, count: None, ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false } },
            wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, count: None, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering) },
        ] });
        let source = [rune::render::CLIP_WGSL, include_str!("stretch.wgsl")].join("\n");
        Self {
            pipeline_layout: device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: LABEL, bind_group_layouts: &[Some(&layout)], ..Default::default() }),
            device: key, layout, pipelines: HashMap::new(), written: Vec::new(), uploaded: HashMap::new(), joined: None, turn: 0,
            shader: device.create_shader_module(wgpu::ShaderModuleDescriptor { label: LABEL, source: wgpu::ShaderSource::Wgsl(source.into()) }),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor { label: LABEL, mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() }),
            slots: Self::buffer(device, 0),
        }
    }

    fn buffer(device: &wgpu::Device, slots: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor { label: LABEL, size: (slots.max(1) * PARAMS * 4) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    fn make_room(&mut self, device: &wgpu::Device, slots: usize) {
        if slots <= self.written.len() { return; }
        let slots = slots.next_power_of_two().max(32);
        self.slots = Self::buffer(device, slots);
        self.written = vec![[u32::MAX; PARAMS]; slots];
    }

    fn pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, entry: &'static str) {
        self.pipelines.entry((format, entry)).or_insert_with(|| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: LABEL, layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState { module: &self.shader, entry_point: Some("corner"), compilation_options: Default::default(), buffers: &[wgpu::VertexBufferLayout {
                array_stride: (PARAMS * 4) as u64, step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Uint32x4, 7 => Uint32x4],
            }.into()] },
            fragment: Some(wgpu::FragmentState { module: &self.shader, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState {
                format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL,
            })] }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None, multisample: Default::default(), multiview_mask: None, cache: None,
        }));
    }

    fn texture(device: &wgpu::Device, (width, height): (u32, u32), format: wgpu::TextureFormat, more: wgpu::TextureUsages) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: LABEL, size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1,
            dimension: wgpu::TextureDimension::D2, format, usage: wgpu::TextureUsages::TEXTURE_BINDING | more, view_formats: &[],
        })
    }

    fn bind(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: LABEL, layout: &self.layout, entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
        ] })
    }

    /// Whether the GPU has this picture as it is now; it is in use then.
    fn has(&mut self, id: u32, pixels: &Pixels) -> bool {
        let Some(known) = self.uploaded.get_mut(&id) else { return false };
        known.turn = self.turn;
        known.generation == pixels.signature().1
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: u32, pixels: &Pixels) {
        let (turn, generation) = (self.turn, pixels.signature().1);
        let made = pixels.with_rgba(|width, height, rgba| {
            let texture = Self::texture(device, (width, height), wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::COPY_DST);
            queue.write_texture(texture.as_image_copy(), rgba, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) }, texture.size());
            Uploaded { generation, size: (width, height), bind: self.bind(device, &texture.create_view(&Default::default())), turn }
        });
        if let Some(made) = made { self.uploaded.insert(id, made); }
    }

    /// Lets go of pictures out of sight, the oldest first.
    fn forget(&mut self) {
        let bytes = |one: &Uploaded| one.size.0 as usize * one.size.1 as usize * 4;
        let mut spare: Vec<(u64, u32, usize)> = self.uploaded.iter().filter(|(_, one)| one.turn != self.turn).map(|(id, one)| (one.turn, *id, bytes(one))).collect();
        let mut used: usize = spare.iter().map(|one| one.2).sum();
        if used <= KEPT { return; }
        spare.sort_unstable();
        for (_, id, bytes) in spare { if used <= KEPT { break; } self.uploaded.remove(&id); used -= bytes; }
    }

    /// Draws the layers behind a page into one picture, when they are not the ones it shows.
    fn join(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, layers: &[(u32, u32, u32, [f32; 4], f32)], next: &mut usize) {
        let [_, _, w, h] = layers[0].3;
        let size = (JOINED_W, ((JOINED_W as f32 * h / w.max(1.0)).round() as u32).clamp(1, JOINED_W * 4));
        let of: Vec<(u32, u64, f32)> = layers.iter().map(|&(_, _, id, _, opacity)| (id, self.uploaded.get(&id).map_or(0, |one| one.generation), opacity)).collect();
        if self.joined.as_ref().is_some_and(|joined| joined.of == of && joined.size == size) { return; }
        if self.joined.as_ref().is_none_or(|joined| joined.size != size) {
            let view = Self::texture(device, size, LAYERS, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
            self.joined = Some(Joined { of: Vec::new(), size, bind: self.bind(device, &view), view });
        }
        let Some(view) = self.joined.as_ref().map(|joined| joined.view.clone()) else { return };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor { label: LABEL, color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
        })], ..Default::default() });
        for &(id, _, opacity) in &of {
            let Some(layer) = self.uploaded.get(&id) else { continue };
            let mut params = [0; PARAMS];
            params[..4].copy_from_slice(&[-1.0f32, 1.0, 2.0, -2.0].map(f32::to_bits));
            params[4..8].copy_from_slice(&cover(layer.size, (w, h)).map(f32::to_bits));
            params[8] = opacity.to_bits();
            Self::one(queue, &self.slots, &mut self.written, &mut pass, &self.pipelines[&(LAYERS, "behind")], &layer.bind, params, next);
        }
        drop(pass);
        if let Some(joined) = &mut self.joined { joined.of = of; }
    }

    fn draw(&mut self, queue: &wgpu::Queue, pass: &mut wgpu::RenderPass<'_>, site: &EffectSite<'_>, draw: Draw, next: &mut usize) {
        let ([x, y, w, h], (across, down)) = (site.instance.rect, (site.size[0] as f32, site.size[1] as f32));
        let (entry, size, bind) = match draw {
            Draw::Nothing => return,
            Draw::Joined => { let Some(joined) = &self.joined else { return }; ("shade", joined.size, &joined.bind) }
            Draw::Shade(id) | Draw::Picture(id) => { let Some(one) = self.uploaded.get(&id) else { return }; (if matches!(draw, Draw::Shade(_)) { "shade" } else { "picture" }, one.size, &one.bind) }
        };
        let Some(pipeline) = self.pipelines.get(&(site.format, entry)) else { return };
        let mut params = [0; PARAMS];
        let (left, top) = ((x - site.origin[0]) / across, (y - site.origin[1]) / down);
        params[..4].copy_from_slice(&[left * 2.0 - 1.0, 1.0 - top * 2.0, w / across * 2.0, h / down * -2.0].map(f32::to_bits));
        params[4..8].copy_from_slice(&cover(size, (w, h)).map(f32::to_bits));
        params[8..12].copy_from_slice(&[site.opacity, f32::from(u8::from(site.srgb_blend)), site.origin[0], site.origin[1]].map(f32::to_bits));
        params[12..16].copy_from_slice(&site.instance.rect.map(f32::to_bits));
        params[16..20].copy_from_slice(&site.instance.radii.map(f32::to_bits));
        params[20..24].copy_from_slice(&site.instance.clip.map(f32::to_bits));
        params[24..28].copy_from_slice(&site.instance.fade);
        (params[28], params[29]) = (site.data[2].to_bits(), site.scale.to_bits());
        Self::one(queue, &self.slots, &mut self.written, pass, pipeline, bind, params, next);
    }

    fn one(queue: &wgpu::Queue, slots: &wgpu::Buffer, written: &mut [[u32; PARAMS]], pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline, bind: &wgpu::BindGroup, params: [u32; PARAMS], next: &mut usize) {
        let Some(known) = written.get_mut(*next) else { return };
        if *known != params {
            queue.write_buffer(slots, (*next * PARAMS * 4) as u64, params.map(u32::to_ne_bytes).as_flattened());
            *known = params;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.set_vertex_buffer(0, slots.slice(..));
        pass.draw(0..4, *next as u32..*next as u32 + 1);
        *next += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_covers_its_place() {
        assert_eq!(cover((1600, 900), (1920.0, 1080.0)), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(cover((200, 100), (100.0, 100.0)), [0.25, 0.0, 0.5, 1.0]);
        assert_eq!(cover((100, 200), (100.0, 100.0)), [0.0, 0.25, 1.0, 0.5]);
    }

    /// Rune's own shader costs an integrated GPU several times as much.
    #[test]
    fn a_large_picture_on_a_small_card_is_drawn_here_too() {
        let art = Pixels::from_rgba(480, 720, vec![255; 480 * 720 * 4]);
        let view = |art: &Pixels, _: &mut rune::Cx<Pixels>| el().size(100.0, 150.0).child(artwork(art, 8.0, Color::BLACK));
        let mut rt = rune::Runtime::new(art, view, (200.0, 200.0), rune::Env::default());
        rt.frame(0.0);
        assert_eq!(rt.effect_slots().map(|slot| slot.mark).collect::<Vec<_>>(), [PICTURE]);
    }

    #[test]
    fn pictures_named_lately_stay_known() {
        let mut known = Known::default();
        let pictures: Vec<Pixels> = (0..4).map(|_| Pixels::from_rgba(10, 10, vec![0; 400])).collect();
        for picture in &pictures { known.note(picture); known.trim(usize::MAX); }
        known.note(&pictures[0]);
        known.trim(800);
        let knows = |at: usize| known.pictures.contains_key(&(pictures[at].signature().0 as u32));
        assert_eq!([0, 1, 2, 3].map(knows), [true, false, false, true]);
    }
}
