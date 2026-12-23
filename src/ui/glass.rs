//! Frosted glass under a vibrant header: what egui has already drawn beneath
//! a rectangle is blurred in place, as macOS blurs content scrolling under a
//! toolbar. egui has no blur of its own, so this is an OpenGL paint callback
//! that runs just before the header is drawn over it.
//!
//! The region is copied twice: sharp at full size, and at half of it,
//! where separable Gaussian passes blur it lightly, as macOS does: the
//! letters under a toolbar stay faintly legible. The last pass
//! writes it back, blurred at the top and easing to sharp over the bottom
//! `fade`, so the messages do not stop at a line. Callers keep it within
//! the header, as macOS does.

use std::sync::{Arc, Mutex};

use eframe::egui_glow;
use eframe::glow::{self, HasContext};

/// How much smaller the blurred copy is than the region.
const DOWNSCALE: i32 = 2;
/// Horizontal and vertical passes over the small copy. Each widens the blur.
const PASSES: usize = 1;
/// How much more saturated the blur is than what it covers, as glass that
/// gathers the colours behind it.
const SATURATION: f32 = 1.3;

/// A paint callback that frosts `rect`, the bottom `fade` points easing from
/// blurred to sharp.
pub fn shape(rect: egui::Rect, fade: f32) -> egui::Shape {
    egui::Shape::Callback(egui::PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let fade = (fade * info.pixels_per_point).round() as i32;
            let gl = painter.gl();
            let mut glass = GLASS.lock().unwrap_or_else(|p| p.into_inner());
            // A window made anew has a new context; the old one took its
            // objects with it. A context that cannot frost is asked once.
            if is_stale(glass.as_ref().map(|(made_for, _)| made_for), gl) {
                // SAFETY: called on the painting thread with its context current.
                *glass = Some((Arc::clone(gl), unsafe { Glass::new(gl) }));
            }
            if let Some((_, Some(glass))) = glass.as_mut() {
                // SAFETY: as above.
                unsafe { glass.frost(gl, &info, fade) };
            }
        })),
    })
}

/// How far beyond its rectangle a liquid pane reads and draws: its rim bends
/// in what lies just outside it, and its shadow falls there.
const PAD: f32 = 24.0;
/// Target sets kept for panes of different sizes before the oldest goes.
const PANES: usize = 16;

/// A pane of liquid glass over `rect`: what egui has drawn beneath it is
/// lightly frosted, bent at the rounded rim as by a thick lens, split a
/// little into its colours there, tinted with `tint`, edged with a specular
/// highlight and lifted by a soft shadow of strength `shadow`. It cannot see
/// past the window: only what ZapFast itself drew shows through.
pub fn liquid(rect: egui::Rect, radius: f32, tint: egui::Color32, shadow: f32) -> egui::Shape {
    egui::Shape::Callback(egui::PaintCallback {
        rect: rect.expand(PAD),
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let gl = painter.gl();
            let mut glass = GLASS.lock().unwrap_or_else(|p| p.into_inner());
            if is_stale(glass.as_ref().map(|(made_for, _)| made_for), gl) {
                // SAFETY: called on the painting thread with its context current.
                *glass = Some((Arc::clone(gl), unsafe { Glass::new(gl) }));
            }
            if let Some((_, Some(glass))) = glass.as_mut() {
                let pane = Pane {
                    rect,
                    radius,
                    tint,
                    shadow,
                };
                // SAFETY: as above.
                unsafe { glass.lens(gl, &info, &pane) };
            }
        })),
    })
}

/// One pane of liquid glass, in points.
struct Pane {
    rect: egui::Rect,
    radius: f32,
    tint: egui::Color32,
    shadow: f32,
}

/// Whether objects made for `made_for` cannot be used with `context`. The
/// `Arc` is compared, not its address: holding it keeps a closed window's
/// context from being replaced at the same address, which reused its dead
/// framebuffers on a window reopened from the tray (#638).
fn is_stale<T>(made_for: Option<&Arc<T>>, context: &Arc<T>) -> bool {
    made_for.is_none_or(|made_for| !Arc::ptr_eq(made_for, context))
}

/// The objects for the current context, kept with it, or nothing where it
/// cannot run them.
static GLASS: Mutex<Option<(Arc<glow::Context>, Option<Glass>)>> = Mutex::new(None);

/// One full-size and two small render targets, and the two programs.
struct Glass {
    blur: glow::Program,
    compose: glow::Program,
    vao: glow::VertexArray,
    sharp: Target,
    small: [Target; 2],
    liquid: glow::Program,
    panes: Vec<((i32, i32), [Target; 3])>,
}

struct Target {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    size: (i32, i32),
}

const VERTEX: &str = r"
out vec2 v_uv;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
";

/// Nine taps folded into five linear samples.
const BLUR: &str = r"
uniform sampler2D u_texture;
uniform vec2 u_step;
in vec2 v_uv;
out vec4 o_color;
void main() {
    vec2 near = u_step * 1.3846153846;
    vec2 far = u_step * 3.2307692308;
    o_color = texture(u_texture, v_uv) * 0.2270270270
        + (texture(u_texture, v_uv + near) + texture(u_texture, v_uv - near)) * 0.3162162162
        + (texture(u_texture, v_uv + far) + texture(u_texture, v_uv - far)) * 0.0702702703;
}
";

const COMPOSE: &str = r"
uniform sampler2D u_sharp;
uniform sampler2D u_blur;
uniform float u_fade;
uniform float u_saturation;
in vec2 v_uv;
out vec4 o_color;
void main() {
    vec4 blur = texture(u_blur, v_uv);
    float luma = dot(blur.rgb, vec3(0.2126, 0.7152, 0.0722));
    // Colours are premultiplied, so they stay within their alpha.
    blur.rgb = clamp(mix(vec3(luma), blur.rgb, u_saturation), 0.0, blur.a);
    float frost = u_fade > 0.0 ? smoothstep(0.0, u_fade, v_uv.y) : 1.0;
    o_color = mix(texture(u_sharp, v_uv), blur, frost);
}
";

/// Positions are in the captured region's pixels, y up. The output replaces
/// what was there, premultiplied, so outside the pane it is the sharp copy
/// under the shadow.
const LIQUID: &str = r"
uniform sampler2D u_sharp;
uniform sampler2D u_blur;
uniform vec2 u_size;
uniform vec4 u_rect;
uniform float u_radius;
uniform float u_scale;
uniform float u_shadow;
uniform vec4 u_tint;
in vec2 v_uv;
out vec4 o_color;

float outline(vec2 p) {
    vec2 q = abs(p) - u_rect.zw + u_radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u_radius;
}

void main() {
    vec2 px = v_uv * u_size;
    vec2 p = px - u_rect.xy;
    float d = outline(p);
    vec4 under = texture(u_sharp, v_uv);
    float fall = 1.0 - smoothstep(-4.0 * u_scale, 16.0 * u_scale, outline(p + vec2(0.0, 4.0 * u_scale)));
    float shade = u_shadow * fall;
    vec4 outside = vec4(under.rgb * (1.0 - shade), under.a + (1.0 - under.a) * shade);
    float cover = clamp(0.5 - d, 0.0, 1.0);
    if (cover <= 0.0) {
        o_color = outside;
        return;
    }
    vec2 e = vec2(1.0, 0.0);
    vec2 n = vec2(outline(p + e.xy) - outline(p - e.xy), outline(p + e.yx) - outline(p - e.yx));
    n = length(n) > 0.0001 ? normalize(n) : vec2(0.0, 1.0);
    float bevel = min(min(u_rect.z, u_rect.w), 20.0 * u_scale);
    float edge = clamp(1.0 + d / bevel, 0.0, 1.0);
    // The slope of a rounded bevel: flat in the middle, steep at the rim.
    float bend = 1.0 - sqrt(max(1.0 - edge * edge, 0.0));
    vec2 shift = n * bend * bevel * 1.15 - p * 0.04;
    // Sharper at the rim, where the bending should be seen.
    float frost = mix(0.85, 0.3, bend);
    vec3 glass = vec3(0.0);
    float alpha = 0.0;
    for (int i = 0; i < 3; i++) {
        vec2 uv = (px + shift * (1.0 + float(i - 1) * 0.14)) / u_size;
        vec4 seen = mix(texture(u_sharp, uv), texture(u_blur, uv), frost);
        glass[i] = seen[i];
        alpha += seen.a / 3.0;
    }
    float luma = dot(glass, vec3(0.2126, 0.7152, 0.0722));
    glass = clamp(mix(vec3(luma), glass, 1.5), 0.0, 1.0);
    glass = u_tint.rgb + glass * (1.0 - u_tint.a);
    alpha = u_tint.a + alpha * (1.0 - u_tint.a);
    // Light from the top left catches the rim there and, through the glass,
    // at the bottom right.
    float rim = 1.0 - smoothstep(0.0, 1.6 * u_scale, -d);
    float facing = abs(dot(n, normalize(vec2(-0.45, 0.9))));
    float shine = rim * (0.12 + 0.6 * facing * facing * facing) + bend * 0.07;
    // A faint sheen over the upper half.
    shine += 0.035 * smoothstep(-u_rect.w, u_rect.w, p.y);
    glass += shine * (1.0 - glass);
    alpha += shine * (1.0 - alpha);
    o_color = mix(outside, vec4(glass, alpha), cover);
}
";

impl Glass {
    /// The programs and an empty vertex array, or nothing where the context
    /// cannot run them; the header then goes without the blur.
    unsafe fn new(gl: &glow::Context) -> Option<Self> {
        let version = egui_glow::ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            log::info!("frosted header unavailable: {version:?} shaders");
            return None;
        }
        let header = version.version_declaration();
        unsafe {
            let blur = program(gl, header, BLUR)?;
            let compose = program(gl, header, COMPOSE)?;
            let liquid = program(gl, header, LIQUID)?;
            let vao = gl.create_vertex_array().ok()?;
            Some(Self {
                liquid,
                panes: Vec::new(),
                blur,
                compose,
                vao,
                sharp: Target::new(gl)?,
                small: [Target::new(gl)?, Target::new(gl)?],
            })
        }
    }

    /// Draws `pane` over the bound framebuffer.
    unsafe fn lens(&mut self, gl: &glow::Context, info: &egui::PaintCallbackInfo, pane: &Pane) {
        let scale = info.pixels_per_point;
        let [screen_w, screen_h] = info.screen_size_px.map(|side| side as i32);
        // The pane in pixels, y up, and the region around it, kept on screen.
        let left = pane.rect.left() * scale;
        let right = pane.rect.right() * scale;
        let bottom = screen_h as f32 - pane.rect.bottom() * scale;
        let top = screen_h as f32 - pane.rect.top() * scale;
        let pad = PAD * scale;
        let x = ((left - pad).floor() as i32).max(0);
        let y = ((bottom - pad).floor() as i32).max(0);
        let w = ((right + pad).ceil() as i32).min(screen_w) - x;
        let h = ((top + pad).ceil() as i32).min(screen_h) - y;
        let clip = info.clip_rect_in_pixels();
        if w <= 0 || h <= 0 || clip.width_px <= 0 || clip.height_px <= 0 {
            return;
        }
        let small = ((w / DOWNSCALE).max(1), (h / DOWNSCALE).max(1));
        unsafe {
            // Asked first: sizing a new target binds its own framebuffer.
            let screen = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let found = self.panes.iter().position(|(size, _)| *size == (w, h));
            let index = match found {
                Some(index) => index,
                None => {
                    if self.panes.len() >= PANES {
                        let (_, old) = self.panes.remove(0);
                        for target in old {
                            target.delete(gl);
                        }
                    }
                    let (Some(mut sharp), Some(mut one), Some(mut two)) =
                        (Target::new(gl), Target::new(gl), Target::new(gl))
                    else {
                        return;
                    };
                    sharp.resize(gl, (w, h));
                    one.resize(gl, small);
                    two.resize(gl, small);
                    self.panes.push(((w, h), [sharp, one, two]));
                    self.panes.len() - 1
                }
            };
            let [sharp, one, two] = &self.panes[index].1;
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, screen);
            for (target, filter) in [(sharp, glow::NEAREST), (one, glow::LINEAR)] {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target.framebuffer));
                gl.blit_framebuffer(
                    x,
                    y,
                    x + w,
                    y + h,
                    0,
                    0,
                    target.size.0,
                    target.size.1,
                    glow::COLOR_BUFFER_BIT,
                    filter,
                );
            }
            gl.bind_vertex_array(Some(self.vao));
            gl.use_program(Some(self.blur));
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(gl.get_uniform_location(self.blur, "u_texture").as_ref(), 0);
            let step = gl.get_uniform_location(self.blur, "u_step");
            gl.viewport(0, 0, small.0, small.1);
            for _ in 0..PASSES {
                for (from, to, direction) in [(one, two, (1.0, 0.0)), (two, one, (0.0, 1.0))] {
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to.framebuffer));
                    gl.bind_texture(glow::TEXTURE_2D, Some(from.texture));
                    gl.uniform_2_f32(
                        step.as_ref(),
                        direction.0 / small.0 as f32,
                        direction.1 / small.1 as f32,
                    );
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
            gl.viewport(x, y, w, h);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(
                clip.left_px,
                clip.from_bottom_px,
                clip.width_px,
                clip.height_px,
            );
            gl.use_program(Some(self.liquid));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(sharp.texture));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(one.texture));
            let uniform = |name| gl.get_uniform_location(self.liquid, name);
            gl.uniform_1_i32(uniform("u_sharp").as_ref(), 0);
            gl.uniform_1_i32(uniform("u_blur").as_ref(), 1);
            gl.uniform_2_f32(uniform("u_size").as_ref(), w as f32, h as f32);
            let half = ((right - left) / 2.0, (top - bottom) / 2.0);
            gl.uniform_4_f32(
                uniform("u_rect").as_ref(),
                left + half.0 - x as f32,
                bottom + half.1 - y as f32,
                half.0,
                half.1,
            );
            gl.uniform_1_f32(
                uniform("u_radius").as_ref(),
                (pane.radius * scale).min(half.0.min(half.1)),
            );
            gl.uniform_1_f32(uniform("u_scale").as_ref(), scale);
            gl.uniform_1_f32(uniform("u_shadow").as_ref(), pane.shadow);
            let [r, g, b, a] = pane.tint.to_array().map(|part| f32::from(part) / 255.0);
            gl.uniform_4_f32(uniform("u_tint").as_ref(), r, g, b, a);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    /// Blurs the region of the bound framebuffer under `info`'s rectangle.
    unsafe fn frost(&mut self, gl: &glow::Context, info: &egui::PaintCallbackInfo, fade: i32) {
        let region = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        let (x, y, w, h) = (
            region.left_px,
            region.from_bottom_px,
            region.width_px,
            region.height_px,
        );
        if w <= 0 || h <= 0 {
            return;
        }
        let small = ((w / DOWNSCALE).max(1), (h / DOWNSCALE).max(1));
        unsafe {
            let screen = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            self.sharp.resize(gl, (w, h));
            for target in &mut self.small {
                target.resize(gl, small);
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            // The sharp copy, and the small one to blur.
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, screen);
            for (target, filter) in [(&self.sharp, glow::NEAREST), (&self.small[0], glow::LINEAR)] {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target.framebuffer));
                gl.blit_framebuffer(
                    x,
                    y,
                    x + w,
                    y + h,
                    0,
                    0,
                    target.size.0,
                    target.size.1,
                    glow::COLOR_BUFFER_BIT,
                    filter,
                );
            }
            gl.bind_vertex_array(Some(self.vao));
            gl.use_program(Some(self.blur));
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(gl.get_uniform_location(self.blur, "u_texture").as_ref(), 0);
            let step = gl.get_uniform_location(self.blur, "u_step");
            gl.viewport(0, 0, small.0, small.1);
            for _ in 0..PASSES {
                for (from, to, direction) in [(0, 1, (1.0, 0.0)), (1, 0, (0.0, 1.0))] {
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.small[to].framebuffer));
                    gl.bind_texture(glow::TEXTURE_2D, Some(self.small[from].texture));
                    gl.uniform_2_f32(
                        step.as_ref(),
                        direction.0 / small.0 as f32,
                        direction.1 / small.1 as f32,
                    );
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
            }
            // Back onto the screen, within the clip.
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
            gl.viewport(x, y, w, h);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(
                clip.left_px,
                clip.from_bottom_px,
                clip.width_px,
                clip.height_px,
            );
            gl.use_program(Some(self.compose));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.sharp.texture));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.small[0].texture));
            let uniform = |name| gl.get_uniform_location(self.compose, name);
            gl.uniform_1_i32(uniform("u_sharp").as_ref(), 0);
            gl.uniform_1_i32(uniform("u_blur").as_ref(), 1);
            gl.uniform_1_f32(uniform("u_fade").as_ref(), fade as f32 / h as f32);
            gl.uniform_1_f32(uniform("u_saturation").as_ref(), SATURATION);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            // egui restores the rest of its state after a callback.
        }
    }
}

impl Target {
    unsafe fn new(gl: &glow::Context) -> Option<Self> {
        unsafe {
            let texture = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (parameter, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            let framebuffer = gl.create_framebuffer().ok()?;
            Some(Self {
                texture,
                framebuffer,
                size: (0, 0),
            })
        }
    }

    /// Frees the texture and its framebuffer.
    unsafe fn delete(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_texture(self.texture);
        }
    }

    /// Gives the texture `size` pixels, when it has another size.
    unsafe fn resize(&mut self, gl: &glow::Context, size: (i32, i32)) {
        if self.size == size {
            return;
        }
        self.size = size;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                size.0,
                size.1,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.framebuffer));
            gl.framebuffer_texture_2d(
                glow::DRAW_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(self.texture),
                0,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }
}

/// Compiles and links the shared vertex shader with `fragment`.
unsafe fn program(gl: &glow::Context, header: &str, fragment: &str) -> Option<glow::Program> {
    unsafe {
        let program = gl.create_program().ok()?;
        let mut shaders = Vec::new();
        for (kind, source) in [
            (glow::VERTEX_SHADER, VERTEX),
            (glow::FRAGMENT_SHADER, fragment),
        ] {
            let shader = gl.create_shader(kind).ok()?;
            gl.shader_source(shader, &format!("{header}{source}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                log::warn!("frosted header shader: {}", gl.get_shader_info_log(shader));
                return None;
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        gl.link_program(program);
        for shader in shaders {
            gl.detach_shader(program, shader);
            gl.delete_shader(shader);
        }
        if !gl.get_program_link_status(program) {
            log::warn!(
                "frosted header program: {}",
                gl.get_program_info_log(program)
            );
            return None;
        }
        Some(program)
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    #[test]
    fn objects_stay_with_the_context_they_were_made_for() {
        let first = Arc::new(1);
        assert!(is_stale(None, &first));
        assert!(!is_stale(Some(&first), &first));
        assert!(!is_stale(Some(&first), &Arc::clone(&first)));
        // A new context, equal or not, is another one.
        assert!(is_stale(Some(&first), &Arc::new(1)));
    }
}
