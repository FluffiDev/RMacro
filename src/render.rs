//! A small CPU rasterizer for egui meshes, so the app needs no GPU driver.
//!
//! Triangles are rasterized with exact fixed-point edge functions (top-left fill
//! rule, so shared edges are never blended twice). Colors are premultiplied and
//! blended in gamma space, which is what egui's own GPU backends do.

use egui::epaint::{ClippedPrimitive, ColorImage, ImageData, Primitive, Vertex};
use egui::{Color32, TextureId, TexturesDelta};
use std::collections::HashMap;
use std::sync::Arc;

/// Sub-pixel precision: 8 fractional bits.
const SUB: i64 = 256;
const HALF: i64 = SUB / 2;
/// Coordinates are clamped to this many pixels to keep edge math inside i64.
const LIMIT_PX: f32 = (1 << 20) as f32;

#[derive(Default)]
pub struct SoftRenderer {
    // Arc: a full texture upload from egui is adopted without copying it.
    textures: HashMap<TextureId, Arc<ColorImage>>,
}

struct Clip {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl SoftRenderer {
    pub fn update_textures(&mut self, delta: &TexturesDelta) {
        for (id, image_deltas) in &delta.set {
            for image_delta in image_deltas {
                let ImageData::Color(src) = &image_delta.image;
                let Some([x, y]) = image_delta.pos else {
                    self.textures.insert(*id, Arc::clone(src));
                    continue;
                };
                let Some(texture) = self.textures.get_mut(id) else {
                    continue;
                };
                let texture = Arc::make_mut(texture);
                let [tw, th] = texture.resolution();
                let [sw, sh] = src.resolution();
                let w = sw.min(tw.saturating_sub(x));
                for row in 0..sh.min(th.saturating_sub(y)) {
                    let dst = (y + row) * tw + x;
                    texture.pixels_mut()[dst..dst + w]
                        .copy_from_slice(&src.pixels()[row * sw..row * sw + w]);
                }
            }
        }
    }

    pub fn free_textures(&mut self, delta: &TexturesDelta) {
        for id in &delta.free {
            self.textures.remove(id);
        }
        if !delta.free.is_empty() {
            self.textures.shrink_to_fit();
        }
    }

    /// Draws `primitives` into `target`, a `width`-pixel-wide 0x00RRGGBB buffer.
    pub fn paint(
        &self,
        target: &mut [u32],
        width: usize,
        clear: Color32,
        primitives: &[ClippedPrimitive],
        pixels_per_point: f32,
    ) {
        target.fill(pack(clear.r() as f32, clear.g() as f32, clear.b() as f32));
        let height = target.len() / width.max(1);

        for primitive in primitives {
            let rect = primitive.clip_rect * pixels_per_point;
            let clip = Clip {
                x0: (rect.min.x.round().max(0.0) as i64).min(width as i64),
                y0: (rect.min.y.round().max(0.0) as i64).min(height as i64),
                x1: (rect.max.x.round().max(0.0) as i64).min(width as i64),
                y1: (rect.max.y.round().max(0.0) as i64).min(height as i64),
            };
            if clip.x0 >= clip.x1 || clip.y0 >= clip.y1 {
                continue;
            }
            match &primitive.primitive {
                Primitive::Mesh(mesh) => {
                    let texture = self.textures.get(&mesh.texture_id).map(|t| &**t);
                    for tri in mesh.indices.chunks_exact(3) {
                        let (Some(a), Some(b), Some(c)) = (
                            mesh.vertices.get(tri[0] as usize),
                            mesh.vertices.get(tri[1] as usize),
                            mesh.vertices.get(tri[2] as usize),
                        ) else {
                            continue;
                        };
                        raster_triangle(target, width, &clip, texture, [a, b, c], pixels_per_point);
                    }
                }
                Primitive::Clear(area) => {
                    let area = *area * pixels_per_point;
                    let x0 = (area.min.x.round() as i64).clamp(clip.x0, clip.x1) as usize;
                    let x1 = (area.max.x.round() as i64).clamp(clip.x0, clip.x1) as usize;
                    let y0 = (area.min.y.round() as i64).clamp(clip.y0, clip.y1) as usize;
                    let y1 = (area.max.y.round() as i64).clamp(clip.y0, clip.y1) as usize;
                    for y in y0..y1 {
                        target[y * width + x0..y * width + x1].fill(0);
                    }
                }
                Primitive::Callback(_) => {}
            }
        }
    }
}

#[inline]
fn pack(r: f32, g: f32, b: f32) -> u32 {
    ((r.min(255.0) as u32) << 16) | ((g.min(255.0) as u32) << 8) | b.min(255.0) as u32
}

/// Premultiplied "source over" blend.
#[inline]
fn blend(dst: &mut u32, [r, g, b, a]: [f32; 4]) {
    if a >= 254.5 {
        *dst = pack(r, g, b);
        return;
    }
    if a <= 0.0 && r <= 0.0 && g <= 0.0 && b <= 0.0 {
        return;
    }
    let keep = 1.0 - a * (1.0 / 255.0);
    let d = *dst;
    *dst = pack(
        r + ((d >> 16) & 0xff) as f32 * keep,
        g + ((d >> 8) & 0xff) as f32 * keep,
        b + (d & 0xff) as f32 * keep,
    );
}

#[inline]
fn edge(a: (i64, i64), b: (i64, i64), p: (i64, i64)) -> i64 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

#[inline]
fn rgba(c: Color32) -> [f32; 4] {
    [c.r() as f32, c.g() as f32, c.b() as f32, c.a() as f32]
}

#[inline]
fn modulate(color: [f32; 4], texel: [f32; 4]) -> [f32; 4] {
    const INV: f32 = 1.0 / 255.0;
    [
        color[0] * texel[0] * INV,
        color[1] * texel[1] * INV,
        color[2] * texel[2] * INV,
        color[3] * texel[3] * INV,
    ]
}

struct Sampler<'a> {
    pixels: &'a [Color32],
    width: usize,
    height: usize,
}

impl Sampler<'_> {
    /// Nearest-neighbour lookup; `u`/`v` are in texels. egui rasterizes its font
    /// atlas at the physical pixel size, so text maps 1:1 onto screen pixels.
    #[inline]
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        if self.pixels.is_empty() {
            return [255.0; 4];
        }
        let x = (u.max(0.0) as usize).min(self.width - 1);
        let y = (v.max(0.0) as usize).min(self.height - 1);
        rgba(self.pixels[y * self.width + x])
    }
}

fn raster_triangle(
    target: &mut [u32],
    stride: usize,
    clip: &Clip,
    texture: Option<&ColorImage>,
    vertices: [&Vertex; 3],
    pixels_per_point: f32,
) {
    let fix = |c: f32| ((c * pixels_per_point).clamp(-LIMIT_PX, LIMIT_PX) * SUB as f32).round() as i64;
    let mut v = vertices;
    let mut p = v.map(|v| (fix(v.pos.x), fix(v.pos.y)));
    let mut area = edge(p[0], p[1], p[2]);
    if area == 0 {
        return;
    }
    if area < 0 {
        p.swap(1, 2);
        v.swap(1, 2);
        area = -area;
    }

    // Pixel x is covered by the bounding box when its center x*SUB+HALF lies inside.
    let (min_x, max_x) = (p.iter().map(|q| q.0).min().unwrap(), p.iter().map(|q| q.0).max().unwrap());
    let (min_y, max_y) = (p.iter().map(|q| q.1).min().unwrap(), p.iter().map(|q| q.1).max().unwrap());
    let x_start = (min_x - HALF + SUB - 1).div_euclid(SUB).max(clip.x0);
    let x_end = ((max_x - HALF).div_euclid(SUB) + 1).min(clip.x1);
    let y_start = (min_y - HALF + SUB - 1).div_euclid(SUB).max(clip.y0);
    let y_end = ((max_y - HALF).div_euclid(SUB) + 1).min(clip.y1);
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    // Edge i is opposite vertex i, so its value is vertex i's barycentric weight.
    let edges = [(p[1], p[2]), (p[2], p[0]), (p[0], p[1])];
    let start = (x_start * SUB + HALF, y_start * SUB + HALF);
    let mut row_w = [0i64; 3];
    let mut step_x = [0i64; 3];
    let mut step_y = [0i64; 3];
    let mut bias = [0i64; 3];
    for (i, &(a, b)) in edges.iter().enumerate() {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        row_w[i] = edge(a, b, start);
        step_x[i] = -dy * SUB;
        step_y[i] = dx * SUB;
        // Top-left rule: pixels exactly on an edge belong to only one triangle.
        let top_left = dy < 0 || (dy == 0 && dx > 0);
        bias[i] = if top_left { 0 } else { -1 };
    }

    let sampler = match texture {
        Some(t) => Sampler {
            pixels: t.pixels(),
            width: t.width(),
            height: t.height(),
        },
        None => Sampler {
            pixels: &[],
            width: 1,
            height: 1,
        },
    };
    let colors = v.map(|v| rgba(v.color));
    let uvs = v.map(|v| (v.uv.x * sampler.width as f32, v.uv.y * sampler.height as f32));
    let flat_color = v[0].color == v[1].color && v[1].color == v[2].color;
    let flat_uv = v[0].uv == v[1].uv && v[1].uv == v[2].uv;
    // Solid shapes all sample the same white texel: compute their color once.
    let flat = (flat_color && flat_uv).then(|| modulate(colors[0], sampler.sample(uvs[0].0, uvs[0].1)));
    if flat.is_some_and(|c| c[3] <= 0.0 && c[0] <= 0.0 && c[1] <= 0.0 && c[2] <= 0.0) {
        return;
    }
    let inv_area = 1.0 / area as f32;
    let opaque = flat.filter(|c| c[3] >= 254.5).map(|c| pack(c[0], c[1], c[2]));

    'rows: for y in y_start..y_end {
        // Solve each edge for the covered span of this row instead of testing every pixel.
        let (mut lo, mut hi) = (x_start, x_end - 1);
        for i in 0..3 {
            let value = row_w[i] + bias[i]; // edge value at x_start, must stay >= 0
            let step = step_x[i];
            if step > 0 {
                lo = lo.max(x_start + (-value + step - 1).div_euclid(step));
            } else if step < 0 {
                hi = hi.min(x_start + value.div_euclid(-step));
            } else if value < 0 {
                for i in 0..3 {
                    row_w[i] += step_y[i];
                }
                continue 'rows;
            }
        }
        if lo <= hi {
            let row = &mut target[y as usize * stride..(y as usize + 1) * stride];
            let span = &mut row[lo as usize..=hi as usize];
            match (opaque, flat) {
                (Some(color), _) => span.fill(color),
                (None, Some(color)) => span.iter_mut().for_each(|px| blend(px, color)),
                (None, None) => {
                    let offset = lo - x_start;
                    let mut w: [i64; 3] = std::array::from_fn(|i| row_w[i] + step_x[i] * offset);
                    for px in span {
                        let l0 = w[0] as f32 * inv_area;
                        let l1 = w[1] as f32 * inv_area;
                        let l2 = 1.0 - l0 - l1;
                        let color = if flat_color {
                            colors[0]
                        } else {
                            std::array::from_fn(|i| {
                                colors[0][i] * l0 + colors[1][i] * l1 + colors[2][i] * l2
                            })
                        };
                        let texel = sampler.sample(
                            uvs[0].0 * l0 + uvs[1].0 * l1 + uvs[2].0 * l2,
                            uvs[0].1 * l0 + uvs[1].1 * l1 + uvs[2].1 * l2,
                        );
                        blend(px, modulate(color, texel));
                        for i in 0..3 {
                            w[i] += step_x[i];
                        }
                    }
                }
            }
        }
        for i in 0..3 {
            row_w[i] += step_y[i];
        }
    }
}
