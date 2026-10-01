//! Paints egui's triangles on the CPU into a pixel buffer, which the window copies to the screen.
//! No graphics driver is loaded, which keeps the launcher's memory small.
//!
//! Works like egui_glow: colours and textures are premultiplied sRGB, multiplied together and
//! blended in gamma space (ONE, ONE_MINUS_SRC_ALPHA).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use egui::epaint::{ClippedPrimitive, ImageDelta, Mesh, Primitive, Vertex};
use egui::{ImageData, TextureFilter, TextureId};

struct Texture {
    width: usize,
    height: usize,
    /// Premultiplied sRGBA.
    pixels: Vec<[u8; 4]>,
    linear: bool,
}

impl Texture {
    fn texel(&self, x: isize, y: isize) -> [u8; 4] {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        self.pixels[y * self.width + x]
    }

    /// Colour at texture coordinates (0..1), clamped to the edges.
    fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        let (x, y) = (u * self.width as f32, v * self.height as f32);
        if !self.linear {
            return self.texel(x.floor() as isize, y.floor() as isize);
        }
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as isize, y0 as isize);
        let [a, b, c, d] = [
            self.texel(x0, y0),
            self.texel(x0 + 1, y0),
            self.texel(x0, y0 + 1),
            self.texel(x0 + 1, y0 + 1),
        ];
        std::array::from_fn(|i| {
            let top = a[i] as f32 + (b[i] as f32 - a[i] as f32) * fx;
            let bottom = c[i] as f32 + (d[i] as f32 - c[i] as f32) * fx;
            (top + (bottom - top) * fy + 0.5) as u8
        })
    }
}

/// Bands per thread: enough that threads finish together; a triangle crossing bands is set up
/// once in each.
const BANDS_PER_THREAD: usize = 4;

/// Pixels an area should have per thread; smaller areas (a hovered row) are painted on the
/// calling thread alone, where starting threads would cost more than it saves.
const PIXELS_PER_THREAD: usize = 32 * 1024;

/// Part of a frame to paint, in pixels: [x0, x1) x [y0, y1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

/// Pixels a primitive may touch: [x0, x1) x [y0, y1).
#[derive(Clone, Copy)]
struct Clip {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

#[derive(Default)]
pub struct Painter {
    textures: HashMap<TextureId, Texture>,
}

impl Painter {
    pub fn set_textures(&mut self, set: &[(TextureId, ImageDelta)]) {
        for (id, delta) in set {
            let ImageData::Color(img) = &delta.image;
            let [w, h] = img.size;
            let pixels: Vec<[u8; 4]> = img.pixels.iter().map(|c| c.to_array()).collect();
            match delta.pos {
                None => {
                    self.textures.insert(
                        *id,
                        Texture {
                            width: w,
                            height: h,
                            pixels,
                            linear: delta.options.magnification == TextureFilter::Linear,
                        },
                    );
                }
                Some([x, y]) => {
                    let t = self
                        .textures
                        .get_mut(id)
                        .expect("egui only updates part of a texture it created");
                    for (row, src) in pixels.chunks_exact(w).enumerate() {
                        let start = (y + row) * t.width + x;
                        t.pixels[start..start + w].copy_from_slice(src);
                    }
                }
            }
        }
    }

    pub fn free_textures(&mut self, free: &[TextureId]) {
        for id in free {
            self.textures.remove(id);
        }
    }

    /// Paints `area` of a frame into `buf` (0x00RRGGBB, `width` pixels per row) over `clear`;
    /// the pixels outside keep what they were. The area is cut into bands of rows that all
    /// threads take in turn, so busy rows don't hold one back. Triangles are sorted into the
    /// bands they reach first, so each band only sees its own.
    pub fn paint(
        &self,
        buf: &mut [u32],
        width: usize,
        pixels_per_point: f32,
        primitives: &[ClippedPrimitive],
        clear: [u8; 3],
        area: Area,
    ) {
        if area.x0 >= area.x1 || area.y0 >= area.y1 {
            return;
        }
        let (ax0, ay0, ax1, ay1) = (area.x0 as i32, area.y0 as i32, area.x1 as i32, area.y1 as i32);
        let meshes: Vec<(&Mesh, &Texture, Clip)> = primitives
            .iter()
            .filter_map(|p| {
                let Primitive::Mesh(mesh) = &p.primitive else {
                    unreachable!("the launcher draws no paint callbacks");
                };
                let tex = self
                    .textures
                    .get(&mesh.texture_id)
                    .expect("egui sends a texture before meshes use it");
                let r = p.clip_rect;
                let clip = Clip {
                    x0: ((r.min.x * pixels_per_point).round() as i32).clamp(ax0, ax1),
                    y0: ((r.min.y * pixels_per_point).round() as i32).clamp(ay0, ay1),
                    x1: ((r.max.x * pixels_per_point).round() as i32).clamp(ax0, ax1),
                    y1: ((r.max.y * pixels_per_point).round() as i32).clamp(ay0, ay1),
                };
                (clip.x0 < clip.x1 && clip.y0 < clip.y1).then_some((mesh, tex, clip))
            })
            .collect();

        let height = area.y1 - area.y0;
        let threads = ((area.x1 - area.x0) * height / PIXELS_PER_THREAD).clamp(
            1,
            std::thread::available_parallelism()
                .expect("Windows reports its processor count")
                .get(),
        );
        let rows = height.div_ceil(threads * BANDS_PER_THREAD);
        let mut quads = Vec::new();
        let mut bins: Vec<Vec<Item>> = vec![Vec::new(); height.div_ceil(rows)];
        for (m, (mesh, _, clip)) in meshes.iter().enumerate() {
            let mut t = 0;
            while t < mesh.indices.len() / 3 {
                let (item, first, end) = match quad(mesh, t, pixels_per_point) {
                    Some(q) => {
                        let (first, end) = (pixel_edge(q.min.1), pixel_edge(q.max.1));
                        quads.push(q);
                        t += 2;
                        (Item::Quad(m as u32, quads.len() as u32 - 1), first, end)
                    }
                    None => {
                        let tri = &mesh.indices[t * 3..][..3];
                        let ys = [0, 1, 2]
                            .map(|i| mesh.vertices[tri[i] as usize].pos.y * pixels_per_point);
                        t += 1;
                        // Same rows as the bounding box in `triangle`.
                        (
                            Item::Triangle(m as u32, t as u32 - 1),
                            ys[0].min(ys[1]).min(ys[2]).floor() as i32,
                            ys[0].max(ys[1]).max(ys[2]).ceil() as i32 + 1,
                        )
                    }
                };
                let (first, end) = (first.max(clip.y0), end.min(clip.y1));
                if first >= end {
                    continue;
                }
                let bins_reached = (first - ay0) as usize / rows..=(end - 1 - ay0) as usize / rows;
                for bin in &mut bins[bins_reached] {
                    bin.push(item);
                }
            }
        }

        let bands: Vec<Mutex<&mut [u32]>> = buf[area.y0 * width..area.y1 * width]
            .chunks_mut(rows * width)
            .map(Mutex::new)
            .collect();
        let scene = Scene {
            meshes: &meshes,
            quads: &quads,
            pixels_per_point,
            columns: area.x0..area.x1,
        };
        let next = AtomicUsize::new(0);
        let work = || {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(band) = bands.get(i) else { return };
                let mut band = band.lock().expect("a band is only painted once");
                paint_band(&mut band, width, area.y0 + i * rows, &scene, &bins[i], clear);
            }
        };
        std::thread::scope(|s| {
            for _ in 1..threads.min(bands.len()) {
                s.spawn(work);
            }
            work();
        });
    }
}

/// What one frame draws: meshes with their texture and clip, and the rectangles found in them.
struct Scene<'a> {
    meshes: &'a [(&'a Mesh, &'a Texture, Clip)],
    quads: &'a [Quad],
    pixels_per_point: f32,
    /// Columns of the painted area.
    columns: std::ops::Range<usize>,
}

/// Something a band draws: a triangle (mesh, triangle) or a rectangle (mesh, index in `quads`).
#[derive(Clone, Copy)]
enum Item {
    Triangle(u32, u32),
    Quad(u32, u32),
}

/// Two triangles of a mesh that make an axis-aligned rectangle of one colour, with the texture
/// mapped straight onto it: glyphs, images and plain boxes. Positions in pixels.
struct Quad {
    min: (f32, f32),
    max: (f32, f32),
    uv_min: (f32, f32),
    uv_max: (f32, f32),
    color: [u8; 4],
}

/// Paints the rows from `top` that `band` holds: `items` in order.
fn paint_band(
    band: &mut [u32],
    width: usize,
    top: usize,
    scene: &Scene,
    items: &[Item],
    clear: [u8; 3],
) {
    for row in band.chunks_exact_mut(width) {
        row[scene.columns.clone()].fill(u32::from_be_bytes([0, clear[0], clear[1], clear[2]]));
    }
    let (top, bottom) = (top as i32, (top + band.len() / width) as i32);
    for &item in items {
        let (Item::Triangle(m, _) | Item::Quad(m, _)) = item;
        let (mesh, tex, clip) = &scene.meshes[m as usize];
        let clip = Clip {
            y0: clip.y0.max(top),
            y1: clip.y1.min(bottom),
            ..*clip
        };
        match item {
            Item::Triangle(_, t) => {
                let tri = &mesh.indices[t as usize * 3..][..3];
                let v = [0, 1, 2].map(|i| &mesh.vertices[tri[i] as usize]);
                triangle(band, width, top, &clip, tex, scene.pixels_per_point, v);
            }
            Item::Quad(_, q) => rectangle(band, width, top, &clip, tex, &scene.quads[q as usize]),
        }
    }
}

/// Triangles `t` and `t + 1` of `mesh` as one rectangle, when that is what they are.
fn quad(mesh: &Mesh, t: usize, ppp: f32) -> Option<Quad> {
    let indices = mesh.indices.get(t * 3..t * 3 + 6)?;
    let v: [&Vertex; 6] = std::array::from_fn(|i| &mesh.vertices[indices[i] as usize]);
    let (min_x, max_x) = v.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
        (lo.min(p.pos.x), hi.max(p.pos.x))
    });
    let (min_y, max_y) = v.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
        (lo.min(p.pos.y), hi.max(p.pos.y))
    });
    if min_x >= max_x || min_y >= max_y {
        return None;
    }
    // Every vertex sits on a corner (bit 0: right, bit 1: bottom), and each side has one
    // texture coordinate.
    let mut u = [None; 2];
    let mut t = [None; 2];
    let mut corners = [0u8; 2];
    for (i, p) in v.iter().enumerate() {
        let (right, bottom) = (p.pos.x == max_x, p.pos.y == max_y);
        if !(right || p.pos.x == min_x) || !(bottom || p.pos.y == min_y) || p.color != v[0].color {
            return None;
        }
        if *u[right as usize].get_or_insert(p.uv.x) != p.uv.x
            || *t[bottom as usize].get_or_insert(p.uv.y) != p.uv.y
        {
            return None;
        }
        corners[i / 3] |= 1 << (right as u8 | (bottom as u8) << 1);
    }
    // Each triangle leaves out one corner; opposite ones make them the two halves.
    let missing = corners.map(|c| !c & 0xF);
    if missing.iter().any(|m| m.count_ones() != 1)
        || missing[0].trailing_zeros() ^ missing[1].trailing_zeros() != 3
    {
        return None;
    }
    Some(Quad {
        min: (min_x * ppp, min_y * ppp),
        max: (max_x * ppp, max_y * ppp),
        uv_min: (u[0]?, t[0]?),
        uv_max: (u[1]?, t[1]?),
        color: v[0].color.to_array(),
    })
}

/// First pixel whose centre is at or past `x`.
fn pixel_edge(x: f32) -> i32 {
    (x - 0.5).ceil() as i32
}

/// Draws a rectangle into `buf`, whose first row is row `top` of the frame. It covers the pixels
/// whose centres are inside it.
fn rectangle(buf: &mut [u32], stride: usize, top: i32, clip: &Clip, tex: &Texture, q: &Quad) {
    let x0 = pixel_edge(q.min.0).max(clip.x0);
    let x1 = pixel_edge(q.max.0).min(clip.x1);
    let y0 = pixel_edge(q.min.1).max(clip.y0);
    let y1 = pixel_edge(q.max.1).min(clip.y1);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let rows = (y0..y1).map(|y| {
        let row = (y - top) as usize * stride;
        row + x0 as usize..row + x1 as usize
    });
    let du = (q.uv_max.0 - q.uv_min.0) / (q.max.0 - q.min.0);
    let dv = (q.uv_max.1 - q.uv_min.1) / (q.max.1 - q.min.1);
    let u0 = q.uv_min.0 + (x0 as f32 + 0.5 - q.min.0) * du;
    let v0 = q.uv_min.1 + (y0 as f32 + 0.5 - q.min.1) * dv;
    if du == 0.0 && dv == 0.0 {
        let color = multiply(q.color, tex.sample(u0, v0));
        if color == [0, 0, 0, 0] {
            return;
        }
        for r in rows {
            cover(&mut buf[r], color);
        }
        return;
    }

    // Drawn at its own size (text): one texel per pixel, starting on a texel centre, where
    // sampling returns the texels unchanged, so they are read directly.
    let (tx, ty) = (u0 * tex.width as f32 - 0.5, v0 * tex.height as f32 - 0.5);
    let one_to_one = |start: f32, step: f32| {
        (step - 1.0).abs() < 1e-3 && (start - start.round()).abs() < 1e-3 && start.round() >= 0.0
    };
    let (cols, lines) = ((x1 - x0) as usize, (y1 - y0) as usize);
    if one_to_one(tx, du * tex.width as f32)
        && one_to_one(ty, dv * tex.height as f32)
        && tx.round() as usize + cols <= tex.width
        && ty.round() as usize + lines <= tex.height
    {
        let (tx, ty) = (tx.round() as usize, ty.round() as usize);
        for (i, r) in rows.enumerate() {
            let texels = &tex.pixels[(ty + i) * tex.width + tx..][..cols];
            for (px, &texel) in buf[r].iter_mut().zip(texels) {
                let src = multiply(q.color, texel);
                if src != [0, 0, 0, 0] {
                    blend(px, src);
                }
            }
        }
        return;
    }

    let mut v = v0;
    for r in rows {
        let mut u = u0;
        for px in &mut buf[r] {
            let src = multiply(q.color, tex.sample(u, v));
            if src != [0, 0, 0, 0] {
                blend(px, src);
            }
            u += du;
        }
        v += dv;
    }
}

/// Covers `pixels` with one colour.
fn cover(pixels: &mut [u32], color: [u8; 4]) {
    if color[3] == 255 {
        pixels.fill(u32::from_be_bytes([0, color[0], color[1], color[2]]));
        return;
    }
    for px in pixels {
        blend(px, color);
    }
}

/// Twice the signed area of (a, b, p): which side of the edge a -> b the point p is on.
fn edge(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

/// Whether pixel centres exactly on the edge a -> b belong to this triangle. The rule gives an
/// edge shared by two triangles to exactly one of them, so it isn't blended twice.
fn owns_edge(a: (f32, f32), b: (f32, f32)) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    dy > 0.0 || (dy == 0.0 && dx < 0.0)
}

fn multiply(c: [u8; 4], t: [u8; 4]) -> [u8; 4] {
    std::array::from_fn(|i| ((c[i] as u32 * t[i] as u32 + 127) / 255) as u8)
}

/// Premultiplied "over": src + dst * (1 - src alpha), in gamma space like egui_glow.
fn blend(dst: &mut u32, src: [u8; 4]) {
    let [r, g, b, a] = src;
    if a == 255 {
        *dst = u32::from_be_bytes([0, r, g, b]);
        return;
    }
    let keep = 255 - a as u32;
    let [_, dr, dg, db] = dst.to_be_bytes();
    let mix = |s: u8, d: u8| (s as u32 + (d as u32 * keep + 127) / 255).min(255) as u8;
    *dst = u32::from_be_bytes([0, mix(r, dr), mix(g, dg), mix(b, db)]);
}

/// Draws a triangle into `buf`, whose first row is row `top` of the frame.
fn triangle(
    buf: &mut [u32],
    stride: usize,
    top: i32,
    clip: &Clip,
    tex: &Texture,
    ppp: f32,
    v: [&Vertex; 3],
) {
    let mut v = v;
    let pos = |v: &Vertex| (v.pos.x * ppp, v.pos.y * ppp);
    let mut area = edge(pos(v[0]), pos(v[1]), pos(v[2]));
    if area == 0.0 {
        return;
    }
    // One winding for every triangle, so the edge rule is the same for neighbours.
    if area < 0.0 {
        v.swap(1, 2);
        area = -area;
    }
    let p = v.map(pos);
    let min_x = p.iter().map(|q| q.0).fold(f32::MAX, f32::min);
    let max_x = p.iter().map(|q| q.0).fold(f32::MIN, f32::max);
    let min_y = p.iter().map(|q| q.1).fold(f32::MAX, f32::min);
    let max_y = p.iter().map(|q| q.1).fold(f32::MIN, f32::max);
    let x0 = (min_x.floor() as i32).max(clip.x0);
    let x1 = (max_x.ceil() as i32 + 1).min(clip.x1);
    let y0 = (min_y.floor() as i32).max(clip.y0);
    let y1 = (max_y.ceil() as i32 + 1).min(clip.y1);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    // Edge i is opposite vertex i; its function is vertex i's weight times twice the area.
    let edges = [(p[1], p[2]), (p[2], p[0]), (p[0], p[1])];
    let owns = edges.map(|(a, b)| owns_edge(a, b));
    let step_x = edges.map(|(a, b)| -(b.1 - a.1));

    let colors = v.map(|v| v.color.to_array());
    let uvs = v.map(|v| (v.uv.x, v.uv.y));
    // Background fills and plain shapes: one colour everywhere, only blending is left.
    // Text and images: one colour over a texture, so only the texture position varies.
    let one_color = colors[0] == colors[1] && colors[1] == colors[2];
    let flat = one_color && uvs[0] == uvs[1] && uvs[1] == uvs[2];
    let flat_color = multiply(colors[0], tex.sample(uvs[0].0, uvs[0].1));
    if flat && flat_color[3] == 0 {
        return;
    }

    let inside = |x: i32, py: f32| {
        let p = (x as f32 + 0.5, py);
        (0..3).all(|i| {
            let w = edge(edges[i].0, edges[i].1, p);
            w > 0.0 || (w == 0.0 && owns[i])
        })
    };
    // Weights, and with them colours and texture positions, change by a fixed step per pixel.
    let dl = step_x.map(|s| s / area);
    let du = uvs[0].0 * dl[0] + uvs[1].0 * dl[1] + uvs[2].0 * dl[2];
    let dt = uvs[0].1 * dl[0] + uvs[1].1 * dl[1] + uvs[2].1 * dl[2];

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let Some((start, end)) = span(&edges, &step_x, py, x0, x1) else {
            continue;
        };
        // The span comes from divisions; the exact test settles the pixels at its ends, so
        // neighbouring triangles still share their edge pixels without gaps or overlaps.
        let mut start = start;
        let mut end = end;
        while start > x0 && inside(start - 1, py) {
            start -= 1;
        }
        while start < end && !inside(start, py) {
            start += 1;
        }
        while end < x1 && inside(end, py) {
            end += 1;
        }
        while end > start && !inside(end - 1, py) {
            end -= 1;
        }
        if start >= end {
            continue;
        }
        let row = (y - top) as usize * stride;
        let pixels = &mut buf[row + start as usize..row + end as usize];
        if flat {
            cover(pixels, flat_color);
            continue;
        }
        let first = (start as f32 + 0.5, py);
        let mut l = edges.map(|(a, b)| edge(a, b, first) / area);
        let mut u = uvs[0].0 * l[0] + uvs[1].0 * l[1] + uvs[2].0 * l[2];
        let mut t = uvs[0].1 * l[0] + uvs[1].1 * l[1] + uvs[2].1 * l[2];
        for px in pixels {
            let color = if one_color {
                colors[0]
            } else {
                std::array::from_fn(|i| {
                    (colors[0][i] as f32 * l[0]
                        + colors[1][i] as f32 * l[1]
                        + colors[2][i] as f32 * l[2]
                        + 0.5) as u8
                })
            };
            let src = multiply(color, tex.sample(u, t));
            if src != [0, 0, 0, 0] {
                blend(px, src);
            }
            u += du;
            t += dt;
            for i in 0..3 {
                l[i] += dl[i];
            }
        }
    }
}

/// Columns [start, end) of the row at pixel-centre height `py` that lie inside all three edges,
/// within [x0, x1). Each edge function is linear in x, so each one bounds the row on one side.
fn span(
    edges: &[((f32, f32), (f32, f32)); 3],
    step_x: &[f32; 3],
    py: f32,
    x0: i32,
    x1: i32,
) -> Option<(i32, i32)> {
    let (mut lo, mut hi) = (x0 as f32, x1 as f32);
    for i in 0..3 {
        let (a, b) = edges[i];
        // Value of the edge function at pixel centre x + 0.5 is w0 + step * x.
        let w0 = edge(a, b, (0.5, py));
        let step = step_x[i];
        if step == 0.0 {
            if w0 < 0.0 {
                return None;
            }
            continue;
        }
        let cross = -w0 / step;
        if step > 0.0 {
            lo = lo.max(cross.floor());
        } else {
            hi = hi.min(cross.ceil() + 1.0);
        }
    }
    let (start, end) = (lo.max(x0 as f32) as i32, hi.min(x1 as f32) as i32);
    (start < end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::{Mesh, Pos2, Rect};
    use egui::{Color32, TextureOptions};

    fn whole(width: usize, height: usize) -> Area {
        Area {
            x0: 0,
            y0: 0,
            x1: width,
            y1: height,
        }
    }

    fn white_texture(p: &mut Painter) {
        let img = egui::ColorImage::new([1, 1], vec![Color32::WHITE]);
        p.set_textures(&[(
            TextureId::default(),
            ImageDelta::full(img, TextureOptions::NEAREST),
        )]);
    }

    fn quad(x0: f32, y0: f32, x1: f32, y1: f32, color: Color32) -> ClippedPrimitive {
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)), color);
        ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(mesh),
        }
    }

    #[test]
    fn opaque_rect_covers_exactly_its_pixels() {
        let mut p = Painter::default();
        white_texture(&mut p);
        let mut buf = vec![0u32; 8 * 8];
        p.paint(&mut buf, 8, 1.0, &[quad(2.0, 2.0, 5.0, 4.0, Color32::from_rgb(255, 0, 0))], [0, 0, 0], whole(8, 8));
        let red: Vec<(usize, usize)> = (0..64)
            .filter(|&i| buf[i] == 0x00FF0000)
            .map(|i| (i % 8, i / 8))
            .collect();
        let want: Vec<(usize, usize)> = (2..4).flat_map(|y| (2..5).map(move |x| (x, y))).collect();
        assert_eq!(red, want);
    }

    #[test]
    fn half_transparent_rect_blends_once_across_the_diagonal() {
        let mut p = Painter::default();
        white_texture(&mut p);
        let mut buf = vec![0u32; 4 * 4];
        let half_white = Color32::from_white_alpha(128);
        p.paint(&mut buf, 4, 1.0, &[quad(0.0, 0.0, 4.0, 4.0, half_white)], [0, 0, 0], whole(4, 4));
        // Every pixel gets the colour once; a pixel blended twice on the shared edge would be brighter.
        assert!(buf.iter().all(|&c| c == buf[0]), "{buf:x?}");
    }

    #[test]
    fn clip_rect_limits_drawing() {
        let mut p = Painter::default();
        white_texture(&mut p);
        let mut buf = vec![0u32; 8 * 8];
        let mut prim = quad(0.0, 0.0, 8.0, 8.0, Color32::from_rgb(0, 0, 255));
        prim.clip_rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(3.0, 8.0));
        p.paint(&mut buf, 8, 1.0, &[prim], [0, 0, 0], whole(8, 8));
        assert!((0..64).all(|i| (buf[i] == 0x0000FF) == (i % 8 < 3)));
    }

    #[test]
    fn rectangle_matches_the_same_shape_drawn_as_triangles() {
        let mut p = Painter::default();
        white_texture(&mut p);
        let color = Color32::from_white_alpha(128);
        let (x0, y0, x1, y1) = (1.3, 1.7, 6.2, 5.4);
        // Four triangles around the centre: not a pair, so drawn as triangles.
        let mut fan = Mesh::default();
        for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1), ((x0 + x1) / 2.0, (y0 + y1) / 2.0)] {
            fan.colored_vertex(Pos2::new(x, y), color);
        }
        fan.indices = vec![0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4];
        let fan = ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(fan),
        };
        let mut as_rect = vec![0u32; 8 * 8];
        let mut as_tris = vec![0u32; 8 * 8];
        p.paint(&mut as_rect, 8, 1.0, &[quad(x0, y0, x1, y1, color)], [0, 0, 0], whole(8, 8));
        p.paint(&mut as_tris, 8, 1.0, &[fan], [0, 0, 0], whole(8, 8));
        assert_eq!(as_rect, as_tris);
        assert!(as_rect.iter().any(|&c| c != 0));
    }

    #[test]
    fn text_sized_texture_is_copied_texel_for_texel() {
        let mut p = Painter::default();
        let texels: Vec<Color32> = (0..16u8).map(|i| Color32::from_gray(i * 16)).collect();
        let img = egui::ColorImage::new([4, 4], texels.clone());
        p.set_textures(&[(
            TextureId::default(),
            ImageDelta::full(img, TextureOptions::LINEAR),
        )]);
        let mut mesh = Mesh::default();
        mesh.add_rect_with_uv(
            Rect::from_min_max(Pos2::new(2.0, 1.0), Pos2::new(6.0, 5.0)),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        let prim = ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(mesh),
        };
        let mut buf = vec![0u32; 8 * 8];
        p.paint(&mut buf, 8, 1.0, &[prim], [0, 0, 0], whole(8, 8));
        for (i, t) in texels.iter().enumerate() {
            let [r, g, b, _] = t.to_array();
            assert_eq!(buf[(1 + i / 4) * 8 + 2 + i % 4], u32::from_be_bytes([0, r, g, b]));
        }
    }

    #[test]
    fn painting_an_area_leaves_the_rest_alone() {
        let mut p = Painter::default();
        white_texture(&mut p);
        let scene = [
            quad(0.0, 0.0, 8.0, 8.0, Color32::from_rgb(0, 0, 255)),
            quad(1.5, 1.5, 6.5, 6.5, Color32::from_white_alpha(128)),
        ];
        let mut full = vec![0u32; 8 * 8];
        p.paint(&mut full, 8, 1.0, &scene, [0, 0, 0], whole(8, 8));
        let old = 0x00AB_CDEF;
        let mut part = vec![old; 8 * 8];
        let area = Area {
            x0: 2,
            y0: 1,
            x1: 6,
            y1: 5,
        };
        p.paint(&mut part, 8, 1.0, &scene, [0, 0, 0], area);
        for (i, (&got, &want)) in part.iter().zip(&full).enumerate() {
            let (x, y) = (i % 8, i / 8);
            let inside = (area.x0..area.x1).contains(&x) && (area.y0..area.y1).contains(&y);
            assert_eq!(got, if inside { want } else { old }, "pixel {x},{y}");
        }
    }

    /// Frame time of a maximized window full of log text, the densest thing the launcher draws.
    /// Run with: cargo test --release paint_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn paint_speed() {
        let (w, h) = (1920, 1080);
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions().unwrap());
        let line = "[12:34:56] [Render thread/INFO]: Loaded 1234 advancements and 567 recipes \
                    from the data packs of world New World (took 42 ms), reloading resources";
        let frame = || {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for _ in 0..80 {
                        ui.monospace(line);
                    }
                });
            })
        };
        let mut p = Painter::default();
        // The first frame fills the font atlas.
        p.set_textures(&frame().textures_delta.set);
        let out = frame();
        p.set_textures(&out.textures_delta.set);
        let primitives = ctx.tessellate(out.shapes, out.pixels_per_point);
        let mut buf = vec![0u32; w * h];
        let runs = 50;
        let t = std::time::Instant::now();
        for _ in 0..runs {
            p.paint(&mut buf, w, out.pixels_per_point, &primitives, [0, 0, 0], whole(w, h));
        }
        println!(
            "{w}x{h} of log text: {:.2} ms per frame",
            t.elapsed().as_secs_f64() * 1e3 / runs as f64
        );
    }
}
