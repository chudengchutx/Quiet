//! Native GPUI renderer for Mermaid diagrams (`fdl_core::mermaid::Scene`).
//! Draws shapes, curves, arrowheads, and crisp Retina text directly with GPUI
//! primitives using the active `Theme` tokens (light & dark mode aware).

use crate::theme::{self, Theme, craft};
use fdl_core::mermaid::{self, Primitive, Role, Scene, TextAlign};
use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

thread_local! {
    static SCENE_CACHE: RefCell<HashMap<u64, Rc<Scene>>> = RefCell::new(HashMap::new());
}

fn role_color(r: Role) -> Hsla {
    match r {
        Role::NodeBg => Theme::bg_body(),
        Role::NodeBorder => Theme::code_chip_border(),
        Role::AccentBg => Theme::primary_fill_1(),
        Role::AccentBorder => Theme::primary_500(),
        Role::SubgraphBg => Theme::bg_overlay(),
        Role::SubgraphBorder => theme::c(craft::N350),
        Role::Edge => Theme::text_caption(),
        Role::LabelBg => Theme::code_bg(),
        Role::Text => Theme::text(),
        Role::MutedText => Theme::text_caption(),
        Role::Series(i) => {
            const NAMES: [&str; 7] = ["blue", "green", "orange", "red", "purple", "indigo", "gray"];
            theme::text_color(NAMES[(i as usize) % NAMES.len()]).unwrap_or_else(Theme::primary_500)
        }
        Role::Custom(hex) => theme::c(hex),
    }
}

fn diagram_font(bold: bool) -> Font {
    Font {
        family: SharedString::from(theme::UI_FONT),
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(vec!["PingFang SC".into(), "Apple Color Emoji".into()])),
        weight: if bold { FontWeight::SEMIBOLD } else { FontWeight::NORMAL },
        style: FontStyle::Normal,
    }
}

fn cached_scene(src: &str, window: &mut Window) -> Option<Rc<Scene>> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    src.hash(&mut h);
    let key = h.finish();
    if let Some(hit) = SCENE_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(hit);
    }
    let diag = mermaid::parse(src)?;
    let ts = window.text_system().clone();
    let measure = |text: &str, size: f32, bold: bool| -> (f32, f32) {
        let f = diagram_font(bold);
        let run = TextRun { len: text.len(), font: f, color: gpui::black(), background_color: None, underline: None, strikethrough: None };
        let shaped = ts.shape_line(SharedString::from(text.to_string()), px(size), &[run], None);
        let h = f32::from(shaped.ascent + shaped.descent).max((size * 1.42).round());
        (f32::from(shaped.width).ceil(), h)
    };
    let scene = Rc::new(mermaid::layout(&diag, &measure));
    SCENE_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        if m.len() >= 128 {
            m.clear();
        }
        m.insert(key, scene.clone());
    });
    Some(scene)
}

pub struct MermaidEl {
    src: String,
    max_w: f32,
}

pub fn diagram(src: impl Into<String>, max_w: f32) -> MermaidEl {
    MermaidEl { src: src.into(), max_w: max_w.max(160.) }
}

impl IntoElement for MermaidEl {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for MermaidEl {
    type RequestLayoutState = Option<Rc<Scene>>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Self::RequestLayoutState) {
        let scene = cached_scene(&self.src, window);
        let (w, h) = match &scene {
            Some(sc) => {
                let scale = (self.max_w / sc.width).clamp(0.35, 1.0);
                (sc.width * scale, sc.height * scale)
            }
            None => (120., 40.),
        };
        let mut st = Style::default();
        st.size.width = relative(1.0).into();
        st.size.height = px(h.ceil()).into();
        st.min_size.width = px(w.min(self.max_w)).into();
        (window.request_layout(st, [], cx), scene)
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut Self::RequestLayoutState, _: &mut Window, _: &mut App) {}

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, scene: &mut Self::RequestLayoutState, _: &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        let Some(sc) = scene.as_ref() else { return };
        let avail_w = f32::from(bounds.size.width).max(1.);
        let avail_h = f32::from(bounds.size.height).max(1.);
        let scale = (avail_w / sc.width).min(avail_h / sc.height).clamp(0.25, 1.0);
        let ox = f32::from(bounds.left()) + ((avail_w - sc.width * scale) / 2.).max(0.);
        let oy = f32::from(bounds.top()) + ((avail_h - sc.height * scale) / 2.).max(0.);
        let pt = |x: f32, y: f32| point(px(ox + x * scale), px(oy + y * scale));

        for item in &sc.items {
            match item {
                Primitive::RoundRect { x, y, w, h, r, fill: fill_r, stroke, dashed } => {
                    let b = Bounds::new(pt(*x, *y), size(px(w * scale), px(h * scale)));
                    let rad = px((r * scale).min(w * scale / 2.).min(h * scale / 2.));
                    if !dashed {
                        let bg = fill_r.map(role_color).unwrap_or(transparent_black());
                        let (bw, bc) = stroke.map(|(c, sw)| (px(sw * scale), role_color(c))).unwrap_or((px(0.), transparent_black()));
                        window.paint_quad(quad(b, Corners::all(rad), bg, Edges::all(bw), bc, BorderStyle::Solid));
                    } else {
                        if let Some(fc) = fill_r {
                            window.paint_quad(quad(b, Corners::all(rad), role_color(*fc), Edges::all(px(0.)), transparent_black(), BorderStyle::Solid));
                        }
                        if let Some((sc_role, sw)) = stroke {
                            let mut pb = PathBuilder::stroke(px(sw * scale)).dash_array(&[px(5. * scale), px(4. * scale)]);
                            rounded_rect_path(&mut pb, ox + x * scale, oy + y * scale, w * scale, h * scale, f32::from(rad));
                            if let Ok(path) = pb.build() {
                                window.paint_path(path, role_color(*sc_role));
                            }
                        }
                    }
                }
                Primitive::Polygon { pts, fill: fill_r, stroke } => {
                    if pts.len() < 3 {
                        continue;
                    }
                    let mapped: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| pt(x, y)).collect();
                    if let Some(fc) = fill_r {
                        let mut pb = PathBuilder::fill();
                        pb.add_polygon(&mapped, true);
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, role_color(*fc));
                        }
                    }
                    if let Some((sc_role, sw)) = stroke {
                        let mut pb = PathBuilder::stroke(px(sw * scale));
                        pb.add_polygon(&mapped, true);
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, role_color(*sc_role));
                        }
                    }
                }
                Primitive::Circle { cx: ccx, cy: ccy, r, fill: fill_r, stroke } => {
                    let (gx, gy, gr) = (ox + ccx * scale, oy + ccy * scale, r * scale);
                    if let Some(fc) = fill_r {
                        let mut pb = PathBuilder::fill();
                        ellipse_path(&mut pb, gx, gy, gr, gr);
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, role_color(*fc));
                        }
                    }
                    if let Some((sc_role, sw)) = stroke {
                        let mut pb = PathBuilder::stroke(px(sw * scale));
                        ellipse_path(&mut pb, gx, gy, gr, gr);
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, role_color(*sc_role));
                        }
                    }
                }
                Primitive::Cylinder { x, y, w, h, fill: fill_r, stroke } => {
                    let (gx, gy, gw, gh) = (ox + x * scale, oy + y * scale, w * scale, h * scale);
                    let ry = (7.0 * scale).min(gh * 0.2);
                    let rx = gw / 2.;
                    let cx_p = gx + rx;
                    // Body
                    let mut body = PathBuilder::fill();
                    body.move_to(point(px(gx), px(gy + ry)));
                    body.line_to(point(px(gx), px(gy + gh - ry)));
                    half_ellipse_bottom(&mut body, cx_p, gy + gh - ry, rx, ry);
                    body.line_to(point(px(gx + gw), px(gy + ry)));
                    body.close();
                    if let Ok(p) = body.build() {
                        window.paint_path(p, role_color(*fill_r));
                    }
                    let mut body_st = PathBuilder::stroke(px(1.25 * scale));
                    body_st.move_to(point(px(gx), px(gy + ry)));
                    body_st.line_to(point(px(gx), px(gy + gh - ry)));
                    half_ellipse_bottom(&mut body_st, cx_p, gy + gh - ry, rx, ry);
                    body_st.line_to(point(px(gx + gw), px(gy + ry)));
                    if let Ok(p) = body_st.build() {
                        window.paint_path(p, role_color(*stroke));
                    }
                    // Top cap
                    let mut top = PathBuilder::fill();
                    ellipse_path(&mut top, cx_p, gy + ry, rx, ry);
                    if let Ok(p) = top.build() {
                        window.paint_path(p, role_color(*fill_r));
                    }
                    let mut top_st = PathBuilder::stroke(px(1.25 * scale));
                    ellipse_path(&mut top_st, cx_p, gy + ry, rx, ry);
                    if let Ok(p) = top_st.build() {
                        window.paint_path(p, role_color(*stroke));
                    }
                }
                Primitive::PieWedge { cx: ccx, cy: ccy, r, start_rad, end_rad, fill: fill_r } => {
                    let (gx, gy, gr) = (ox + ccx * scale, oy + ccy * scale, r * scale);
                    let sweep = (end_rad - start_rad).clamp(0., std::f32::consts::TAU);
                    if sweep >= std::f32::consts::TAU - 0.001 {
                        let mut pb = PathBuilder::fill();
                        ellipse_path(&mut pb, gx, gy, gr, gr);
                        if let Ok(p) = pb.build() {
                            window.paint_path(p, role_color(*fill_r));
                        }
                    } else if sweep > 0.001 {
                        let steps = ((sweep / 0.12).ceil() as usize).clamp(4, 64);
                        let mut pts = Vec::with_capacity(steps + 2);
                        pts.push(point(px(gx), px(gy)));
                        for k in 0..=steps {
                            let a = start_rad + sweep * (k as f32 / steps as f32);
                            pts.push(point(px(gx + gr * a.cos()), px(gy + gr * a.sin())));
                        }
                        let mut pb = PathBuilder::fill();
                        pb.add_polygon(&pts, true);
                        if let Ok(p) = pb.build() {
                            window.paint_path(p, role_color(*fill_r));
                        }
                        let mut st = PathBuilder::stroke(px(1.5 * scale));
                        st.add_polygon(&pts, true);
                        if let Ok(p) = st.build() {
                            window.paint_path(p, Theme::code_bg());
                        }
                    }
                }
                Primitive::Line { x1, y1, x2, y2, color, width, dashed } => {
                    let mut pb = PathBuilder::stroke(px(width * scale));
                    if *dashed {
                        pb = pb.dash_array(&[px(5. * scale), px(4. * scale)]);
                    }
                    pb.move_to(pt(*x1, *y1));
                    pb.line_to(pt(*x2, *y2));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, role_color(*color));
                    }
                }
                Primitive::Cubic { p0, c1, c2, p3, color, width, dashed } => {
                    let mut pb = PathBuilder::stroke(px(width * scale));
                    if *dashed {
                        pb = pb.dash_array(&[px(5. * scale), px(4. * scale)]);
                    }
                    pb.move_to(pt(p0.0, p0.1));
                    pb.cubic_bezier_to(pt(p3.0, p3.1), pt(c1.0, c1.1), pt(c2.0, c2.1));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, role_color(*color));
                    }
                }
                Primitive::Text { x, y, lines, size: fsize, bold, color, align } => {
                    let col = role_color(*color);
                    let font = diagram_font(*bold);
                    let px_size = (fsize * scale).max(8.);
                    let lh = (fsize * 1.42).round() * scale;
                    let start_y = oy + y * scale - (lines.len().saturating_sub(1) as f32) * lh / 2.;
                    for (i, line) in lines.iter().enumerate() {
                        if line.is_empty() {
                            continue;
                        }
                        let run = TextRun { len: line.len(), font: font.clone(), color: col, background_color: None, underline: None, strikethrough: None };
                        let shaped = window.text_system().shape_line(SharedString::from(line.clone()), px(px_size), &[run], None);
                        let line_h = shaped.ascent + shaped.descent;
                        let tx = match align {
                            TextAlign::Center => px(ox + x * scale) - shaped.width / 2.,
                            TextAlign::Left => px(ox + x * scale),
                        };
                        let ty = px(start_y + i as f32 * lh) - line_h / 2.;
                        let _ = shaped.paint(point(tx, ty), line_h, window, cx);
                    }
                }
            }
        }
    }
}

fn rounded_rect_path(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let k = 0.5522848 * r;
    let p = |a: f32, b: f32| point(px(a), px(b));
    pb.move_to(p(x + r, y));
    pb.line_to(p(x + w - r, y));
    pb.cubic_bezier_to(p(x + w, y + r), p(x + w - r + k, y), p(x + w, y + r - k));
    pb.line_to(p(x + w, y + h - r));
    pb.cubic_bezier_to(p(x + w - r, y + h), p(x + w, y + h - r + k), p(x + w - r + k, y + h));
    pb.line_to(p(x + r, y + h));
    pb.cubic_bezier_to(p(x, y + h - r), p(x + r - k, y + h), p(x, y + h - r + k));
    pb.line_to(p(x, y + r));
    pb.cubic_bezier_to(p(x + r, y), p(x, y + r - k), p(x + r - k, y));
    pb.close();
}

fn ellipse_path(pb: &mut PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
    let kx = 0.5522848 * rx;
    let ky = 0.5522848 * ry;
    let p = |a: f32, b: f32| point(px(a), px(b));
    pb.move_to(p(cx, cy - ry));
    pb.cubic_bezier_to(p(cx + rx, cy), p(cx + kx, cy - ry), p(cx + rx, cy - ky));
    pb.cubic_bezier_to(p(cx, cy + ry), p(cx + rx, cy + ky), p(cx + kx, cy + ry));
    pb.cubic_bezier_to(p(cx - rx, cy), p(cx - kx, cy + ry), p(cx - rx, cy + ky));
    pb.cubic_bezier_to(p(cx, cy - ry), p(cx - rx, cy - ky), p(cx - kx, cy - ry));
    pb.close();
}

fn half_ellipse_bottom(pb: &mut PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
    let kx = 0.5522848 * rx;
    let ky = 0.5522848 * ry;
    let p = |a: f32, b: f32| point(px(a), px(b));
    pb.cubic_bezier_to(p(cx, cy + ry), p(cx - rx, cy + ky), p(cx - kx, cy + ry));
    pb.cubic_bezier_to(p(cx + rx, cy), p(cx + kx, cy + ry), p(cx + rx, cy + ky));
}
