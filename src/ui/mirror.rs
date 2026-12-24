//! The right-to-left interface: the whole window, mirrored.
//!
//! Every view lays itself out left to right and never knows better. In
//! Arabic, [`MirrorOutput`] flips the finished frame about the window's
//! vertical axis, and [`MirrorInput`] flips the pointer back before egui
//! reads it, so the chat list is on the right, our messages are on the left,
//! and a click still lands on what is drawn under it.
//!
//! Text and pictures are moved, never flipped. A picture turns nothing
//! around. A line of text is a stretch of the window that reads the same way
//! in both, so the pointer over one is moved with it instead
//! (`MirrorInput::unflip`): the letter under the pointer is the letter egui
//! finds. Whatever is drawn within a line (a caret, a colour emoji) moves
//! with it as well.
//!
//! What a view aligns by the direction of its text asks
//! [`bidi::trails`](crate::bidi::trails), which answers for the flip.

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use egui::epaint::text::PlacedRow;
use egui::epaint::{ClippedShape, Mesh, Shape, TextShape};
use egui::{Context, CursorIcon, Event, FullOutput, Key, Pos2, RawInput, Rect, Vec2, pos2, vec2};

thread_local! {
    // Views, plugins and text alignment all run on the thread that draws the
    // window; tests draw several windows, each on its own.
    static MIRRORED: Cell<bool> = const { Cell::new(false) };
}

/// Whether the interface on this thread reads right to left.
pub fn mirrored() -> bool {
    MIRRORED.get()
}

/// Turns the mirrored interface on or off, from the frame being laid out.
pub fn set(on: bool) {
    MIRRORED.set(on);
}

/// How far within a line's box something must stay to belong to the line. A
/// caret and an emoji reach a little past it.
const WITHIN: f32 = 3.0;

/// One line of text, where views think it is and where it is drawn.
#[derive(Clone, Copy, Debug)]
struct Line {
    laid: Rect,
    /// What to add to `laid` for where it is drawn.
    shift: f32,
    /// The clip it is drawn in, on screen.
    clip: Rect,
}

impl Line {
    fn drawn(&self) -> Rect {
        self.laid.translate(vec2(self.shift, 0.0))
    }
}

/// What was painted last, bottom to top, as the pointer needs it.
#[derive(Clone, Copy, Debug)]
enum Painted {
    Line(Line),
    /// A filled surface, on screen, which hides the lines under it.
    Surface(Rect),
}

#[derive(Debug, Default)]
struct Frame {
    painted: Vec<Painted>,
    /// The text fields under the pointer or holding the keyboard, on screen.
    fields: Vec<Rect>,
}

impl Frame {
    /// The topmost line under `pointer`.
    fn line_at(&self, pointer: Pos2) -> Option<Line> {
        for painted in self.painted.iter().rev() {
            match painted {
                Painted::Line(line)
                    if line.clip.contains(pointer) && line.drawn().contains(pointer) =>
                {
                    return Some(*line);
                }
                Painted::Surface(rect) if rect.contains(pointer) => return None,
                _ => {}
            }
        }
        None
    }

    /// The line of the field under `pointer` it is nearest to.
    fn beside(&self, pointer: Pos2) -> Option<Line> {
        let field = self.fields.iter().find(|field| field.contains(pointer))?;
        // The clip of a field's text may be no wider than the text.
        self.nearest(pointer, |line| {
            let middle = line.drawn().center();
            field.contains(middle) && line.clip.intersects(*field)
        })
    }

    /// The line nearest `pointer` among those `keep` accepts.
    fn nearest(&self, pointer: Pos2, keep: impl Fn(&Line) -> bool) -> Option<Line> {
        self.painted
            .iter()
            .filter_map(|painted| match painted {
                Painted::Line(line) if keep(line) => Some(*line),
                _ => None,
            })
            .min_by(|a, b| {
                let far = |line: &Line| line.drawn().distance_sq_to_pos(pointer);
                far(a).total_cmp(&far(b))
            })
    }
}

/// `x` on the other side of the window.
fn flip(axis: f32, x: f32) -> f32 {
    axis - x
}

fn flip_rect(axis: f32, rect: Rect) -> Rect {
    // `Rect::NOTHING` and `EVERYTHING` stay what they are.
    Rect::from_min_max(
        pos2(flip(axis, rect.max.x), rect.min.y),
        pos2(flip(axis, rect.min.x), rect.max.y),
    )
}

/// Where a view laid out what is drawn at `rect` in a window `width` wide,
/// for tests that measure a layout by what was painted.
#[cfg(test)]
pub(crate) fn laid_out(width: f32, rect: Rect) -> Rect {
    if mirrored() {
        flip_rect(width, rect)
    } else {
        rect
    }
}

/// The left and right edges of the window added up: what mirrors one point
/// into the other.
fn axis_of(ctx: &Context) -> f32 {
    let window = ctx.viewport_rect();
    window.min.x + window.max.x
}

/// The two plugins, sharing what the last frame drew. The first goes before
/// every plugin that reads the pointer, the second after every plugin that
/// paints.
pub fn plugins() -> (MirrorInput, MirrorOutput) {
    let frame = Arc::new(Mutex::new(Frame::default()));
    (
        MirrorInput {
            frame: Arc::clone(&frame),
            selecting: None,
            dragging: false,
        },
        MirrorOutput { frame },
    )
}

/// Turns the pointer from where it is on screen to where views laid out what
/// is there.
pub struct MirrorInput {
    frame: Arc<Mutex<Frame>>,
    /// The clip of the text a press began on: until it ends, the pointer
    /// belongs to that text, so a selection follows it past the line's end.
    selecting: Option<Rect>,
    /// Whether the button went down elsewhere: the pointer then never jumps
    /// along with a line it crosses.
    dragging: bool,
}

impl MirrorInput {
    fn unflip(&self, axis: f32, pointer: Pos2) -> Pos2 {
        let frame = self.frame.lock().unwrap_or_else(|p| p.into_inner());
        // Past a line's end is its end: beyond it may lie another widget.
        let over = |line: Line| {
            let drawn = line.drawn();
            let x = pointer.x.clamp(drawn.left(), drawn.right());
            pos2(x - line.shift, pointer.y)
        };
        if let Some(clip) = self.selecting
            && let Some(line) = frame.nearest(pointer, |line| line.clip == clip)
        {
            return over(line);
        }
        let line = if self.dragging {
            None
        } else {
            // Beside a line of a field, a click is for the nearer end.
            frame.line_at(pointer).or_else(|| frame.beside(pointer))
        };
        line.map_or_else(|| pos2(flip(axis, pointer.x), pointer.y), over)
    }

    fn press(&mut self, pointer: Pos2) {
        let frame = self.frame.lock().unwrap_or_else(|p| p.into_inner());
        self.selecting = frame
            .line_at(pointer)
            .map(|line| line.clip)
            .or_else(|| frame.beside(pointer).map(|line| line.clip));
        self.dragging = self.selecting.is_none();
    }

    fn release(&mut self) {
        self.selecting = None;
        self.dragging = false;
    }
}

impl egui::plugin::Plugin for MirrorInput {
    fn debug_name(&self) -> &'static str {
        "zapfast-mirror-input"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        if !mirrored() {
            self.release();
            return;
        }
        let axis = input
            .screen_rect
            .map_or_else(|| axis_of(ctx), |window| window.min.x + window.max.x);
        // In a field the arrows move the caret by what is drawn, and the
        // text is not flipped.
        let typing = ctx.text_edit_focused();
        for event in &mut input.events {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let primary = *button == egui::PointerButton::Primary;
                    if primary && *pressed {
                        self.press(*pos);
                    }
                    *pos = self.unflip(axis, *pos);
                    if primary && !*pressed {
                        self.release();
                    }
                }
                Event::PointerMoved(pos)
                | Event::Touch { pos, .. }
                | Event::MiddleClickPaste { pos, .. } => *pos = self.unflip(axis, *pos),
                Event::PointerGone => self.release(),
                Event::MouseMoved(delta) | Event::MouseWheel { delta, .. } => delta.x = -delta.x,
                Event::Key { key, modifiers, .. } if !typing && !modifiers.any() => {
                    *key = match *key {
                        Key::ArrowLeft => Key::ArrowRight,
                        Key::ArrowRight => Key::ArrowLeft,
                        other => other,
                    };
                }
                _ => {}
            }
        }
    }
}

/// Flips the finished frame.
pub struct MirrorOutput {
    frame: Arc<Mutex<Frame>>,
}

impl egui::plugin::Plugin for MirrorOutput {
    fn debug_name(&self) -> &'static str {
        "zapfast-mirror-output"
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        let mut frame = self.frame.lock().unwrap_or_else(|p| p.into_inner());
        frame.painted.clear();
        frame.fields.clear();
        if !mirrored() {
            return;
        }
        let axis = axis_of(ctx);
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect_lines(axis, clipped.clip_rect, clipped, &clipped.shape, &mut lines);
        }
        for clipped in &mut output.shapes {
            flip_clipped(axis, clipped, &lines, &mut frame.painted);
        }
        let platform = &mut output.platform_output;
        if let Some(ime) = &mut platform.ime {
            let caret = ime.cursor_rect;
            ime.cursor_rect = line_around(&lines, None, caret).map_or_else(
                || flip_rect(axis, caret),
                |line| caret.translate(vec2(line.shift, 0.0)),
            );
            ime.rect = flip_rect(axis, ime.rect);
        }
        let mut near: Vec<_> =
            ctx.interaction_snapshot(|now| now.hovered.iter().copied().collect());
        near.extend(ctx.memory(|memory| memory.focused()));
        frame.fields = near
            .into_iter()
            .filter(|id| egui::TextEdit::load_state(ctx, *id).is_some())
            .filter_map(|id| ctx.read_response(id))
            .map(|field| flip_rect(axis, field.rect))
            .collect();
        platform.cursor_icon = flip_cursor(platform.cursor_icon);
        if let Some(update) = &mut platform.accesskit_update {
            let axis = f64::from(axis);
            for (_, node) in &mut update.nodes {
                if let Some(mut bounds) = node.bounds() {
                    (bounds.x0, bounds.x1) = (axis - bounds.x1, axis - bounds.x0);
                    node.set_bounds(bounds);
                }
            }
        }
        for viewport in output.viewport_output.values_mut() {
            for command in &mut viewport.commands {
                if let egui::ViewportCommand::BeginResize(direction) = command {
                    *direction = flip_resize(*direction);
                }
            }
        }
    }
}

/// Puts right-to-left text in reading order wherever a plain egui label drew
/// it, in any language. Goes before the emoji plugin, which paints pictures
/// where the glyphs are.
#[derive(Default)]
pub struct ReorderLabels {
    /// Each label egui laid out and the same in reading order, for as long as
    /// it stays on screen: egui hands out the same galley every frame.
    seen: std::collections::HashMap<usize, (Arc<egui::Galley>, Arc<egui::Galley>)>,
}

impl ReorderLabels {
    fn reorder(
        &self,
        shape: &mut Shape,
        field: Option<Rect>,
        used: &mut std::collections::HashMap<usize, (Arc<egui::Galley>, Arc<egui::Galley>)>,
    ) {
        match shape {
            Shape::Vec(shapes) => {
                for shape in shapes {
                    self.reorder(shape, field, used);
                }
            }
            // A field places its caret by the galley it laid out.
            Shape::Text(text)
                if !text.galley.job.text.is_ascii()
                    && field.is_none_or(|field| !field.contains(text.pos)) =>
            {
                let key = Arc::as_ptr(&text.galley) as usize;
                let (_, ordered) = used.entry(key).or_insert_with(|| {
                    self.seen.get(&key).cloned().unwrap_or_else(|| {
                        let laid = Arc::clone(&text.galley);
                        let ordered = fastframe_ui::bidi::reorder(Arc::clone(&laid));
                        (laid, ordered)
                    })
                });
                text.galley = Arc::clone(ordered);
            }
            _ => {}
        }
    }
}

impl egui::plugin::Plugin for ReorderLabels {
    fn debug_name(&self) -> &'static str {
        "zapfast-reorder-labels"
    }

    fn output_hook(&mut self, _ctx: &Context, output: &mut FullOutput) {
        let field = output.platform_output.ime.as_ref().map(|ime| ime.rect);
        let mut used = std::collections::HashMap::with_capacity(self.seen.len());
        for clipped in &mut output.shapes {
            self.reorder(&mut clipped.shape, field, &mut used);
        }
        self.seen = used;
    }
}

/// How far to move `laid` to put it on the other side of the window. A line
/// longer than its clip shows only a stretch of itself, and that stretch has
/// to stay the one the view scrolled to.
fn shift_of(axis: f32, laid: Rect, clip: Rect) -> f32 {
    let frame = if laid.width() > clip.width() {
        clip
    } else {
        laid
    };
    flip(axis, frame.max.x) - frame.min.x
}

/// The letters of one row, in its galley. A message's galley and rows are as
/// wide as the whole transcript, so a sweep can cross messages.
fn letters(row: &PlacedRow) -> Rect {
    let row_rect = row.rect();
    let (left, right) = row.glyphs.iter().fold(
        (f32::INFINITY, f32::NEG_INFINITY),
        |(left, right), glyph| (left.min(glyph.pos.x), right.max(glyph.max_x())),
    );
    if left > right {
        return row_rect;
    }
    Rect::from_x_y_ranges(row.pos.x + left..=row.pos.x + right, row_rect.y_range())
}

/// The letters of a whole text, where views think it is.
fn text_rect(text: &TextShape) -> Rect {
    text.galley
        .rows
        .iter()
        .filter(|row| !row.glyphs.is_empty())
        .map(letters)
        .reduce(Rect::union)
        .unwrap_or(text.galley.rect)
        .translate(text.pos.to_vec2())
}

fn collect_lines(
    axis: f32,
    clip: Rect,
    clipped: &ClippedShape,
    shape: &Shape,
    lines: &mut Vec<Line>,
) {
    match shape {
        Shape::Vec(shapes) => {
            for shape in shapes {
                collect_lines(axis, clip, clipped, shape, lines);
            }
        }
        Shape::Text(text) => {
            let own_clip = if is_identity(clipped) {
                clip
            } else {
                Rect::EVERYTHING
            };
            let shift = shift_of(axis, text_rect(text), own_clip);
            for row in &text.galley.rows {
                lines.push(Line {
                    laid: letters(row).translate(text.pos.to_vec2()),
                    shift,
                    clip,
                });
            }
        }
        _ => {}
    }
}

fn is_identity(clipped: &ClippedShape) -> bool {
    clipped.transform_after_tessellation == egui::emath::TSTransform::IDENTITY
}

/// The line `rect` is drawn within, such as a caret's.
fn line_around(lines: &[Line], clip: Option<Rect>, rect: Rect) -> Option<Line> {
    lines
        .iter()
        .rev()
        .find(|line| {
            clip.is_none_or(|clip| line.clip == clip)
                && line.laid.expand(WITHIN).contains_rect(rect)
        })
        .copied()
}

fn flip_clipped(axis: f32, clipped: &mut ClippedShape, lines: &[Line], painted: &mut Vec<Painted>) {
    let clip = clipped.clip_rect;
    let identity = is_identity(clipped);
    flip_shape(axis, clip, identity, &mut clipped.shape, lines, painted);
    clipped.clip_rect = flip_rect(axis, clip);
    // The shape is flipped in its own coordinates, so a popup scaling into
    // place grows from the mirrored corner.
    let transform = &mut clipped.transform_after_tessellation;
    if !identity {
        transform.translation.x = axis - transform.translation.x - transform.scaling * axis;
    }
}

fn flip_shape(
    axis: f32,
    clip: Rect,
    identity: bool,
    shape: &mut Shape,
    lines: &[Line],
    painted: &mut Vec<Painted>,
) {
    if let Shape::Vec(shapes) = shape {
        for shape in shapes {
            flip_shape(axis, clip, identity, shape, lines, painted);
        }
        return;
    }
    if let Shape::Text(text) = shape {
        let own_clip = if identity { clip } else { Rect::EVERYTHING };
        let shift = shift_of(axis, text_rect(text), own_clip);
        if identity {
            for row in &text.galley.rows {
                painted.push(Painted::Line(Line {
                    laid: letters(row).translate(text.pos.to_vec2()),
                    shift,
                    clip: flip_rect(axis, clip),
                }));
            }
        }
        text.pos.x += shift;
        return;
    }
    let bounds = shape.visual_bounding_rect();
    if (bounds.is_positive() || matches!(shape, Shape::LineSegment { .. }))
        && let Some(line) = line_around(lines, Some(clip), bounds)
    {
        shape.translate(vec2(line.shift, 0.0));
        return;
    }
    let x = |point: &mut Pos2| point.x = flip(axis, point.x);
    match shape {
        Shape::Circle(circle) => x(&mut circle.center),
        Shape::Ellipse(ellipse) => {
            x(&mut ellipse.center);
            ellipse.angle = -ellipse.angle;
        }
        Shape::LineSegment { points, .. } => points.iter_mut().for_each(x),
        Shape::Path(path) => path.points.iter_mut().for_each(x),
        Shape::QuadraticBezier(curve) => curve.points.iter_mut().for_each(x),
        Shape::CubicBezier(curve) => curve.points.iter_mut().for_each(x),
        Shape::Rect(rect) => {
            rect.rect = flip_rect(axis, rect.rect);
            let radius = &mut rect.corner_radius;
            std::mem::swap(&mut radius.nw, &mut radius.ne);
            std::mem::swap(&mut radius.sw, &mut radius.se);
            // A turned picture is still that picture, turned that way.
            if rect.brush.is_none() {
                rect.angle = -rect.angle;
            }
            if identity && rect.blur_width == 0.0 && (rect.fill.is_opaque() || rect.brush.is_some())
            {
                painted.push(Painted::Surface(rect.rect.intersect(flip_rect(axis, clip))));
            }
        }
        Shape::Mesh(mesh) => flip_mesh(axis, Arc::make_mut(mesh)),
        Shape::Callback(callback) => callback.rect = flip_rect(axis, callback.rect),
        Shape::Clear(rect) => *rect = flip_rect(axis, *rect),
        // Nothing here draws one; moving it keeps it whole.
        Shape::Band(_) => {
            let across = flip(axis, bounds.max.x) - bounds.min.x;
            shape.translate(vec2(across, 0.0));
        }
        Shape::Noop | Shape::Vec(_) | Shape::Text(_) => {}
    }
}

/// Flips a mesh. One with a texture is pictures, each moved as it is.
fn flip_mesh(axis: f32, mesh: &mut Mesh) {
    if mesh.texture_id == egui::TextureId::default() {
        for vertex in &mut mesh.vertices {
            vertex.pos.x = flip(axis, vertex.pos.x);
        }
        return;
    }
    let quads = mesh.vertices.len().is_multiple_of(4)
        && mesh.indices.len() * 4 == mesh.vertices.len() * 6
        && mesh
            .indices
            .chunks(6)
            .enumerate()
            .all(|(quad, corners)| corners.iter().all(|&at| at as usize / 4 == quad));
    let vertices = mesh.vertices.len().max(1);
    for picture in mesh.vertices.chunks_mut(if quads { 4 } else { vertices }) {
        let (left, right) = picture.iter().fold(
            (f32::INFINITY, f32::NEG_INFINITY),
            |(left, right), vertex| (left.min(vertex.pos.x), right.max(vertex.pos.x)),
        );
        let across = flip(axis, right) - left;
        for vertex in picture {
            vertex.pos += Vec2::new(across, 0.0);
        }
    }
}

fn flip_cursor(icon: CursorIcon) -> CursorIcon {
    use CursorIcon as C;
    match icon {
        C::ResizeEast => C::ResizeWest,
        C::ResizeWest => C::ResizeEast,
        C::ResizeNorthEast => C::ResizeNorthWest,
        C::ResizeNorthWest => C::ResizeNorthEast,
        C::ResizeSouthEast => C::ResizeSouthWest,
        C::ResizeSouthWest => C::ResizeSouthEast,
        C::ResizeNeSw => C::ResizeNwSe,
        C::ResizeNwSe => C::ResizeNeSw,
        other => other,
    }
}

fn flip_resize(direction: egui::ResizeDirection) -> egui::ResizeDirection {
    use egui::ResizeDirection as D;
    match direction {
        D::North => D::North,
        D::South => D::South,
        D::East => D::West,
        D::West => D::East,
        D::NorthEast => D::NorthWest,
        D::NorthWest => D::NorthEast,
        D::SouthEast => D::SouthWest,
        D::SouthWest => D::SouthEast,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, Id, PointerButton, Sense, Ui};

    const WINDOW: Rect = Rect {
        min: Pos2::ZERO,
        max: pos2(400.0, 200.0),
    };

    /// A window with the two plugins, in Arabic or not.
    fn window(on: bool) -> Context {
        let ctx = Context::default();
        let (input, output) = plugins();
        ctx.add_plugin(input);
        ctx.add_plugin(output);
        set(on);
        ctx
    }

    fn frame(ctx: &Context, events: Vec<Event>, mut draw: impl FnMut(&mut Ui)) -> FullOutput {
        let input = RawInput {
            screen_rect: Some(WINDOW),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| draw(ui));
        output.textures_delta.clear();
        output
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }

    /// The letters drawn for `wanted`, on screen.
    fn text_at(output: &FullOutput, wanted: &str) -> Rect {
        fn find(shape: &Shape, wanted: &str) -> Option<Rect> {
            match shape {
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, wanted)),
                Shape::Text(text) if text.galley.text() == wanted => Some(text_rect(text)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, wanted))
            .expect("the text is drawn")
    }

    fn paint_words(ui: &Ui, at: Pos2, text: &str) {
        let galley =
            ui.painter()
                .layout_no_wrap(text.to_owned(), egui::FontId::default(), Color32::WHITE);
        ui.painter().galley(at, galley, Color32::WHITE);
    }

    /// What was at the left is at the right, and is pressed there.
    #[test]
    fn a_click_lands_on_what_is_drawn_under_it() {
        for on in [false, true] {
            let ctx = window(on);
            let place = Rect::from_min_size(pos2(10.0, 10.0), vec2(120.0, 40.0));
            let mut clicks = 0;
            let mut draw = |ui: &mut Ui| {
                clicks += usize::from(
                    ui.interact(place, Id::unique("b"), Sense::click())
                        .clicked(),
                );
                ui.painter().rect_filled(place, 0.0, Color32::RED);
                paint_words(ui, pos2(20.0, 20.0), "Press");
            };
            frame(&ctx, Vec::new(), &mut draw);
            let shown = if on {
                Rect::from_min_size(pos2(270.0, 10.0), vec2(120.0, 40.0))
            } else {
                place
            };
            let output = frame(&ctx, Vec::new(), &mut draw);
            let words = text_at(&output, "Press");
            assert!(shown.contains_rect(words), "{words:?}");
            // On the plate, and on the words written over it.
            for at in [shown.right_bottom() - vec2(3.0, 3.0), words.center()] {
                frame(&ctx, vec![Event::PointerMoved(at)], &mut draw);
                frame(&ctx, vec![button(at, true)], &mut draw);
                frame(&ctx, vec![button(at, false)], &mut draw);
            }
            drop(draw);
            assert_eq!(clicks, 2, "mirrored: {on}");
        }
        set(false);
    }

    /// A press between two letters of a field puts the caret between them.
    #[test]
    fn the_caret_goes_between_the_letters_pressed() {
        let ctx = window(true);
        let mut text = String::from("Hello there");
        let id = Id::unique("field");
        let mut draw = |ui: &mut Ui| {
            ui.put(
                Rect::from_min_size(pos2(10.0, 10.0), vec2(200.0, 20.0)),
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .frame(egui::Frame::NONE),
            );
        };
        frame(&ctx, Vec::new(), &mut draw);
        let output = frame(&ctx, Vec::new(), &mut draw);
        let words = text_at(&output, "Hello there");
        assert!(words.right() > 380.0, "leads from the right: {words:?}");
        let caret = |ctx: &Context| {
            egui::TextEdit::load_state(ctx, id)
                .and_then(|state| state.cursor.char_range())
                .map(|range| range.primary.index.0)
        };
        for (at, wanted) in [
            (pos2(words.left() + 1.0, words.center().y), 0),
            (pos2(words.right() - 0.5, words.center().y), 11),
            // Beside the words, the nearer end.
            (pos2(words.left() - 40.0, words.center().y), 0),
        ] {
            frame(&ctx, vec![Event::PointerMoved(at)], &mut draw);
            frame(&ctx, vec![button(at, true)], &mut draw);
            frame(&ctx, vec![button(at, false)], &mut draw);
            assert_eq!(caret(&ctx), Some(wanted), "at {at:?}");
            // Long enough after for the next press not to be a double click.
            ctx.input_mut(|input| input.pointer = Default::default());
        }
        set(false);
    }

    /// A divider dragged across a line of text keeps moving smoothly.
    #[test]
    fn a_drag_does_not_jump_over_text_it_crosses() {
        let ctx = window(true);
        let mut seen = Vec::new();
        let mut draw = |ui: &mut Ui| {
            ui.interact(WINDOW, Id::unique("divider"), Sense::drag());
            paint_words(ui, pos2(100.0, 50.0), "Some words in the way");
            seen.extend(ui.input(|input| input.pointer.latest_pos()));
        };
        frame(&ctx, Vec::new(), &mut draw);
        let y = 58.0;
        frame(&ctx, vec![Event::PointerMoved(pos2(390.0, y))], &mut draw);
        frame(&ctx, vec![button(pos2(390.0, y), true)], &mut draw);
        for step in 1..30 {
            let x = 390.0 - 10.0 * step as f32;
            frame(&ctx, vec![Event::PointerMoved(pos2(x, y))], &mut draw);
        }
        drop(draw);
        for pair in seen.windows(2) {
            let step = pair[1].x - pair[0].x;
            assert!((0.0..=10.5).contains(&step), "{pair:?}");
        }
        set(false);
    }

    /// Pictures and what is written keep their own left and right; a
    /// gradient, which is only colour, does not.
    #[test]
    fn a_picture_is_moved_and_never_flipped() {
        let mut picture = Mesh::with_texture(egui::TextureId::User(7));
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        for left in [10.0, 60.0] {
            picture.add_rect_with_uv(
                Rect::from_min_size(pos2(left, 0.0), vec2(40.0, 40.0)),
                uv,
                Color32::WHITE,
            );
        }
        flip_mesh(400.0, &mut picture);
        for (quad, left) in picture.vertices.chunks(4).zip([350.0, 300.0]) {
            for vertex in quad {
                let wanted = left + if vertex.uv.x == 0.0 { 0.0 } else { 40.0 };
                assert_eq!(vertex.pos.x, wanted);
            }
        }
        let mut gradient = Mesh::default();
        gradient.colored_vertex(pos2(10.0, 0.0), Color32::RED);
        gradient.colored_vertex(pos2(50.0, 0.0), Color32::BLUE);
        flip_mesh(400.0, &mut gradient);
        assert_eq!(gradient.vertices[0].pos.x, 390.0);
        assert_eq!(gradient.vertices[1].pos.x, 350.0);
    }

    /// In English nothing is touched.
    #[test]
    fn a_left_to_right_window_is_left_alone() {
        let ctx = window(false);
        let mut draw = |ui: &mut Ui| paint_words(ui, pos2(20.0, 20.0), "Here");
        let output = frame(&ctx, Vec::new(), &mut draw);
        assert!((text_at(&output, "Here").left() - 20.0).abs() < 1.0);
        assert_eq!(flip_cursor(CursorIcon::ResizeEast), CursorIcon::ResizeWest);
    }
}
