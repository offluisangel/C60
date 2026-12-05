use eframe::egui::{
    self, Button, Color32, Painter, Pos2, Rect, Response, RichText, Shape, Slider, Stroke,
    StrokeKind, Ui, pos2, vec2,
};

use super::{ACCENT, TAB_SELECTED, TEXT_PRIMARY, WARM_HOVER};

const BASE_SIZE: f32 = 48.0;
const TRACK: Color32 = Color32::from_rgb(98, 69, 56);
const INK: Color32 = Color32::from_rgb(36, 8, 3);
const FEEDBACK_SECONDS: f32 = 0.100;

#[derive(Clone, Copy)]
pub enum Icon {
    Shuffle,
    Previous,
    Play,
    Pause,
    Next,
    Repeat,
    PlayTrack,
    Enqueue,
    RemoveFromQueue,
    Options,
}

pub fn button(ui: &mut Ui, icon: Icon, size: f32, enabled: bool) -> Response {
    paint_button(ui, icon, size, enabled, None)
}

pub fn toggle(ui: &mut Ui, icon: Icon, size: f32, selected: bool) -> Response {
    paint_button(ui, icon, size, true, Some(selected))
}

fn feedback_amount(ctx: &egui::Context, id: egui::Id, active: bool, snap: bool) -> f32 {
    let target = if active { 1.0 } else { 0.0 };
    let duration = if snap || ctx.style().animation_time <= 0.0 {
        0.0
    } else {
        FEEDBACK_SECONDS
    };
    let amount = ctx.animate_value_with_time(id, target, duration);
    if duration == 0.0 { target } else { amount }
}

fn paint_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    enabled: bool,
    selection: Option<bool>,
) -> Response {
    let scale = size / BASE_SIZE;
    let label = match icon {
        Icon::Shuffle => "Shuffle",
        Icon::Previous => "Previous",
        Icon::Play | Icon::PlayTrack => "Play",
        Icon::Pause => "Pause",
        Icon::Next => "Next",
        Icon::Repeat => "Repeat",
        Icon::Enqueue => "Add to queue",
        Icon::RemoveFromQueue => "Remove from queue",
        Icon::Options => "Options",
    };
    let text = RichText::new(label).size(1.0).color(Color32::TRANSPARENT);
    let button = match selection {
        Some(selected) => Button::selectable(selected, text),
        None => Button::new(text),
    };
    let response = ui.add_enabled(enabled, button.frame(false).min_size(vec2(size, size)));
    let primary = matches!(icon, Icon::Play | Icon::Pause);
    let has_press_motion = primary
        || matches!(
            icon,
            Icon::Shuffle
                | Icon::Previous
                | Icon::Next
                | Icon::Repeat
                | Icon::PlayTrack
                | Icon::Enqueue
                | Icon::RemoveFromQueue
        );
    let press_amount = has_press_motion.then(|| {
        let pressed = enabled && response.is_pointer_button_down_on();
        feedback_amount(
            ui.ctx(),
            response.id.with("transport press"),
            pressed,
            pressed || !enabled,
        )
    });
    let center = response.rect.center();
    let fill = if !enabled {
        WARM_HOVER
    } else if let Some(press_amount) = press_amount.filter(|_| primary) {
        let resting = if response.hovered() {
            ACCENT.lerp_to_gamma(Color32::WHITE, 0.16)
        } else {
            ACCENT
        };
        resting.lerp_to_gamma(ACCENT.lerp_to_gamma(INK, 0.13), press_amount)
    } else if selection == Some(true) {
        if response.hovered() || response.is_pointer_button_down_on() {
            Color32::from_rgb(77, 44, 32)
        } else {
            TAB_SELECTED
        }
    } else if response.hovered() || response.is_pointer_button_down_on() {
        TRACK
    } else {
        Color32::from_rgb(83, 57, 48)
    };
    let painter = ui.painter();
    let radius = if primary { 9 } else { 5 };
    let face = if primary {
        response.rect.shrink2(vec2(2.0, 4.0))
    } else {
        response.rect.shrink(size / 8.0)
    };
    let painted_face = match press_amount {
        Some(amount) if ui.ctx().style().animation_time > 0.0 => {
            Rect::from_center_size(center, face.size() * (1.0 - 0.04 * amount))
        }
        _ => face,
    };
    painter.rect_filled(painted_face, radius, fill);
    if response.has_focus() {
        painter.rect_stroke(
            face.expand(2.0),
            radius + 2,
            Stroke::new(1.5_f32, TEXT_PRIMARY),
            StrokeKind::Outside,
        );
    }
    let foreground = if !enabled {
        TEXT_PRIMARY.gamma_multiply(0.55)
    } else if primary {
        INK
    } else if matches!(icon, Icon::Shuffle | Icon::Repeat)
        && let Some(selected) = selection
    {
        let tint = feedback_amount(
            ui.ctx(),
            response.id.with("transport mode"),
            selected,
            false,
        );
        TEXT_PRIMARY.lerp_to_gamma(ACCENT, tint)
    } else if selection == Some(true) {
        ACCENT
    } else {
        TEXT_PRIMARY
    };
    match icon {
        Icon::Shuffle | Icon::Repeat => mode_arrows(
            painter,
            center,
            scale,
            matches!(icon, Icon::Shuffle),
            foreground,
        ),
        Icon::Pause => {
            for offset in [-4.0, 4.0] {
                painter.rect_filled(
                    Rect::from_center_size(
                        center + scale * vec2(offset, 0.0),
                        scale * vec2(4.5, 16.0),
                    ),
                    (2.0 * scale).round() as u8,
                    foreground,
                );
            }
        }
        Icon::Play => {
            let point = |x, y| center + scale * vec2(x, y);
            rounded_triangle(
                painter,
                [point(-5.5, -8.5), point(11.0, 0.0), point(-5.5, 8.5)],
                2.4 * scale,
                foreground,
            );
        }
        Icon::PlayTrack => triangle(
            painter,
            center + scale * vec2(1.0, 0.0),
            scale * 7.5,
            1.0,
            foreground,
        ),
        Icon::Enqueue => {
            let stroke = Stroke::new(1.5_f32, foreground);
            for y in [-5.0, 0.0, 5.0] {
                painter.line_segment(
                    [
                        center + scale * vec2(-9.0, y),
                        center + scale * vec2(0.0, y),
                    ],
                    stroke,
                );
            }
            painter.line_segment(
                [
                    center + scale * vec2(3.0, 3.0),
                    center + scale * vec2(11.0, 3.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    center + scale * vec2(7.0, -1.0),
                    center + scale * vec2(7.0, 7.0),
                ],
                stroke,
            );
        }
        Icon::RemoveFromQueue => {
            let stroke = Stroke::new(2.0 * scale, foreground);
            for direction in [-1.0, 1.0] {
                let diagonal = scale * vec2(7.0, 7.0 * direction);
                painter.line_segment([center - diagonal, center + diagonal], stroke);
            }
        }
        Icon::Options => {
            for offset in [-5.0, 0.0, 5.0] {
                painter.circle_filled(center + vec2(0.0, offset), 1.5, foreground);
            }
        }
        Icon::Previous | Icon::Next => {
            let direction = if matches!(icon, Icon::Next) {
                1.0
            } else {
                -1.0
            };
            let point = |x, y| center + scale * vec2(x * direction, y);
            rounded_triangle(
                painter,
                [
                    point(-9.0, -7.25 * direction),
                    point(3.0, 0.0),
                    point(-9.0, 7.25 * direction),
                ],
                1.85 * scale,
                foreground,
            );
            painter.rect_filled(
                Rect::from_center_size(point(7.5, 0.0), scale * vec2(3.0, 15.0)),
                2,
                foreground,
            );
        }
    }
    response
}

fn mode_arrows(painter: &Painter, center: Pos2, scale: f32, shuffle: bool, color: Color32) {
    let stroke = Stroke::new(2.25 * scale, color);
    let rounded_path = |points: Vec<Pos2>| {
        let caps = [points[0], points[points.len() - 1]];
        painter.add(Shape::line(points, stroke));
        for cap in caps {
            painter.circle_filled(cap, stroke.width / 2.0, color);
        }
    };
    for flip in [1.0_f32, -1.0] {
        let x_sign = if shuffle { 1.0 } else { flip };
        let point = |x: f32, y: f32| center + scale * vec2(x * x_sign, y * flip);
        let control_points = if shuffle {
            [
                point(-10.0, -6.0),
                point(-1.0, -6.0),
                point(-1.0, 6.0),
                point(9.5, 6.0),
            ]
        } else {
            [
                point(-9.5, 0.5),
                point(-9.5, -3.75),
                point(-7.25, -6.0),
                point(-3.0, -6.0),
            ]
        };
        let mut shaft = egui::epaint::CubicBezierShape::from_points_stroke(
            control_points,
            false,
            Color32::TRANSPARENT,
            stroke,
        )
        .flatten(Some(0.12 * scale));
        let y = if shuffle { 6.0 } else { -6.0 };
        if !shuffle {
            shaft.push(point(9.5, y));
        }
        rounded_path(shaft);
        rounded_path(vec![
            point(5.5, y - 4.0),
            point(9.5, y),
            point(5.5, y + 4.0),
        ]);
    }
    if !shuffle {
        let digit =
            [vec2(-1.7, -1.6), vec2(0.7, -3.0), vec2(0.7, 3.0)].map(|point| center + scale * point);
        let stroke = Stroke::new(1.65 * scale, color);
        painter.add(Shape::line(digit.to_vec(), stroke));
        for cap in [digit[0], digit[2]] {
            painter.circle_filled(cap, stroke.width / 2.0, color);
        }
    }
}

fn rounded_triangle(painter: &Painter, corners: [Pos2; 3], inset: f32, color: Color32) {
    let points = (0..3)
        .flat_map(|i| {
            let corner = corners[i];
            let before = corner + (corners[(i + 2) % 3] - corner).normalized() * inset;
            let after = corner + (corners[(i + 1) % 3] - corner).normalized() * inset;
            [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0]
                .map(|t| before.lerp(corner, t).lerp(corner.lerp(after, t), t))
        })
        .collect();
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

fn triangle(painter: &Painter, center: Pos2, radius: f32, direction: f32, color: Color32) {
    painter.add(Shape::convex_polygon(
        vec![
            center + vec2(-0.75 * radius * direction, -radius),
            center + vec2(radius * direction, 0.0),
            center + vec2(-0.75 * radius * direction, radius),
        ],
        color,
        Stroke::NONE,
    ));
}

pub fn seek_bar(ui: &mut Ui, seconds: &mut f64, end: f64, enabled: bool) -> Response {
    let response = ui
        .scope(|ui| {
            let visuals = ui.visuals_mut();
            for state in [
                &mut visuals.widgets.inactive,
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
            ] {
                state.bg_fill = Color32::TRANSPARENT;
                state.weak_bg_fill = Color32::TRANSPARENT;
                state.bg_stroke = Stroke::NONE;
                state.fg_stroke = Stroke::NONE;
            }
            ui.add_enabled(
                enabled,
                Slider::new(seconds, 0.0..=end)
                    .show_value(false)
                    .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.45 })
                    .text(RichText::new("Seek").size(1.0).color(Color32::TRANSPARENT)),
            )
        })
        .inner;
    let rect = response.rect.shrink2(vec2(6.0, 0.0));
    let y = rect.center().y;
    let fraction = if enabled && end.is_finite() && end > 0.0 {
        (*seconds / end).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let start = pos2(rect.left(), y);
    let end = pos2(rect.right(), y);
    let thumb = start.lerp(end, fraction);
    let painter = ui.painter();
    if thumb.x < end.x {
        painter.line_segment([thumb, end], Stroke::new(4.0_f32, TRACK));
    }
    if enabled {
        if thumb.x > start.x {
            painter.line_segment([start, thumb], Stroke::new(4.0_f32, ACCENT));
        }
        painter.rect_filled(Rect::from_center_size(thumb, vec2(10.0, 12.0)), 2, ACCENT);
    }
    if response.has_focus() {
        painter.rect_stroke(
            response.rect.shrink(1.0),
            5,
            Stroke::new(1.0_f32, TEXT_PRIMARY),
            StrokeKind::Inside,
        );
    }
    response
}

pub struct Volume {
    gain: f32,
    last_positive: f32,
}

impl Default for Volume {
    fn default() -> Self {
        Self {
            gain: 1.0,
            last_positive: 1.0,
        }
    }
}

impl Volume {
    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let before = self.gain;
        ui.horizontal(|ui| {
            let speaker = ui.allocate_response(vec2(28.0, 28.0), egui::Sense::click());
            if speaker.clicked() {
                self.gain = if self.gain > 0.0 {
                    0.0
                } else {
                    self.last_positive
                };
            }
            volume_slider(ui, &mut self.gain);
            if self.gain > 0.0 {
                self.last_positive = self.gain;
            }
            paint_speaker(ui, speaker, self.gain == 0.0);
        });
        self.gain != before
    }
}

fn paint_speaker(ui: &Ui, response: Response, muted: bool) {
    let label = if muted { "Unmute" } else { "Mute" };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let center = response.rect.center();
    let painter = ui.painter();
    if response.hovered() || response.is_pointer_button_down_on() {
        painter.rect_filled(response.rect.shrink(2.0), 4, TRACK);
    }
    if response.has_focus() {
        painter.rect_stroke(
            response.rect.shrink(1.0),
            5,
            Stroke::new(1.0_f32, TEXT_PRIMARY),
            StrokeKind::Inside,
        );
    }
    let at = |x, y| center + vec2(x, y);
    painter.rect_filled(
        Rect::from_min_max(at(-9.0, -3.0), at(-4.5, 3.0)),
        1,
        TEXT_PRIMARY,
    );
    painter.add(Shape::convex_polygon(
        vec![at(-5.0, -3.0), at(0.0, -7.0), at(0.0, 7.0), at(-5.0, 3.0)],
        TEXT_PRIMARY,
        Stroke::NONE,
    ));
    let stroke = Stroke::new(1.5_f32, TEXT_PRIMARY);
    if muted {
        for y in [-2.5, 2.5] {
            painter.line_segment([at(3.0, y), at(8.0, -y)], stroke);
        }
    } else {
        for (x, y, bend) in [(2.5, 3.0, 5.5), (5.5, 5.5, 11.0)] {
            painter.add(egui::epaint::QuadraticBezierShape::from_points_stroke(
                [at(x, -y), at(bend, 0.0), at(x, y)],
                false,
                Color32::TRANSPARENT,
                stroke,
            ));
        }
    }
}

fn volume_slider(ui: &mut Ui, gain: &mut f32) {
    let width = ui.available_width();
    if width <= 0.0 {
        return;
    }
    let radius = 5.5_f32.min(width / 4.0);
    ui.spacing_mut().slider_width = width;
    ui.spacing_mut().interact_size.y = ui.spacing().interact_size.y.max(24.0);
    let height = ui
        .text_style_height(&egui::TextStyle::Body)
        .max(ui.spacing().interact_size.y);
    let widgets = &mut ui.visuals_mut().widgets;
    for style in [
        &mut widgets.inactive,
        &mut widgets.active,
        &mut widgets.hovered,
    ] {
        style.bg_fill = Color32::TRANSPARENT;
        style.fg_stroke = Stroke::NONE;
    }
    let response = ui.add(
        Slider::new(gain, 0.0..=1.0)
            .show_value(false)
            .trailing_fill(false)
            .handle_shape(egui::style::HandleShape::Rect {
                aspect_ratio: 2.5 * radius / height,
            }),
    );
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label("Volume"));

    let rect = response.rect;
    let y = rect.center().y;
    let rail = Rect::from_min_max(pos2(rect.left(), y - 2.0), pos2(rect.right(), y + 2.0));
    let x = egui::lerp(rail.x_range().shrink(radius), *gain);
    let painter = ui.painter();
    painter.rect_filled(rail, 2, TRACK);
    if *gain > 0.0 {
        let mut filled = rail;
        filled.max.x = x + radius;
        painter.rect_filled(filled, 2, TRACK.lerp_to_gamma(TEXT_PRIMARY, 0.65));
    }
    painter.rect_filled(
        Rect::from_center_size(pos2(x, y), vec2(2.0 * radius, 11.0)),
        2,
        TEXT_PRIMARY,
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            5,
            Stroke::new(1.0_f32, TEXT_PRIMARY),
            StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;

    #[test]
    fn active_transport_modes_use_orange_icons_without_a_separate_marker() {
        for icon in [Icon::Shuffle, Icon::Repeat] {
            for (selected, color) in [(false, TEXT_PRIMARY), (true, ACCENT)] {
                let ctx = egui::Context::default();
                let frame = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        toggle(ui, icon, 40.0, selected);
                    });
                });
                assert!(frame.shapes.iter().any(|shape| matches!(&shape.shape,
                    Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(color)
                )));
                assert!(
                    !frame.shapes.iter().any(|shape| matches!(&shape.shape,
                        Shape::Rect(rect) if rect.fill == ACCENT
                    )),
                    "a mode must not paint a separate orange marker"
                );
            }
        }
    }

    #[test]
    fn repeat_once_has_a_centered_one_inside_the_arrows() {
        for icon in [Icon::Shuffle, Icon::Repeat] {
            let ctx = egui::Context::default();
            let (response, frame) =
                transport_frame(&ctx, 0.0, vec![], |ui| toggle(ui, icon, 40.0, false));
            let center = response.rect.center();
            let has_digit = frame.shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Path(path)
                    if path.points.len() == 3
                        && path.stroke.color == egui::epaint::ColorMode::Solid(TEXT_PRIMARY)
                        && path.points.iter().all(|p| p.distance(center) < 4.0))
            });
            assert_eq!(has_digit, matches!(icon, Icon::Repeat));
        }
    }

    #[test]
    fn control_polish_modes_have_smooth_shafts_and_round_caps() {
        for icon in [Icon::Shuffle, Icon::Repeat] {
            let ctx = egui::Context::default();
            let (_, frame) = transport_frame(&ctx, 0.0, vec![], |ui| toggle(ui, icon, 40.0, false));
            assert_eq!(
                frame
                    .shapes
                    .iter()
                    .filter(|shape| matches!(&shape.shape,
                        Shape::Path(path) if path.points.len() > 4
                            && path.stroke.color == egui::epaint::ColorMode::Solid(TEXT_PRIMARY)
                    ))
                    .count(),
                2,
                "each mode paints two curved arrow shafts"
            );
            assert!(
                frame.shapes.iter().any(|shape| matches!(&shape.shape,
                    Shape::Circle(cap) if cap.fill == TEXT_PRIMARY && (0.8..=1.2).contains(&cap.radius)
                )),
                "mode strokes have rounded terminals"
            );
        }
    }

    #[test]
    fn control_polish_play_and_skip_have_soft_corners_without_changing_row_play() {
        let outline = |icon, size, color, rounded| {
            let ctx = egui::Context::default();
            let (response, frame) =
                transport_frame(&ctx, 0.0, vec![], |ui| button(ui, icon, size, true));
            let path = frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Path(path) if path.fill == color && path.closed => Some(path),
                    _ => None,
                })
                .expect("painted triangle");
            assert_eq!(path.points.len() > 3, rounded, "triangle corner treatment");
            let origin = -response.rect.center().to_vec2();
            let triangle = Rect::from_points(&path.points).translate(origin);
            let bar = frame.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Rect(bar) if bar.fill == color => {
                    assert!(bar.corner_radius.nw > 0, "skip bar has round caps");
                    Some(bar.rect.translate(origin))
                }
                _ => None,
            });
            (triangle, bar)
        };
        outline(Icon::Play, 68.0, INK, true);
        outline(Icon::PlayTrack, 34.0, TEXT_PRIMARY, false);
        let (next, next_bar) = outline(Icon::Next, 40.0, TEXT_PRIMARY, true);
        let (previous, previous_bar) = outline(Icon::Previous, 40.0, TEXT_PRIMARY, true);
        let (next_bar, previous_bar) = (next_bar.unwrap(), previous_bar.unwrap());
        assert!(next.right() < next_bar.left() && previous_bar.right() < previous.left());
        for (right, left) in [(next, previous), (next_bar, previous_bar)] {
            assert!((right.left() + left.right()).abs() < 0.01);
            assert!((right.right() + left.left()).abs() < 0.01);
            assert!((right.height() - left.height()).abs() < 0.01);
        }
    }

    #[test]
    fn control_polish_pause_bars_have_rounded_caps_and_even_spacing() {
        let ctx = egui::Context::default();
        let (response, frame) =
            transport_frame(&ctx, 0.0, vec![], |ui| button(ui, Icon::Pause, 48.0, true));
        let bars: Vec<_> = frame
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(bar) if bar.fill == INK => Some(bar),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].rect.size(), bars[1].rect.size());
        assert!(
            bars.iter()
                .all(|bar| bar.rect.width() > 4.0 && bar.corner_radius.nw >= 2)
        );
        assert!(bars[0].rect.right() < bars[1].rect.left());
        assert_eq!(
            bars[0].rect.union(bars[1].rect).center(),
            response.rect.center()
        );
    }

    fn transport_frame(
        ctx: &egui::Context,
        time: f64,
        events: Vec<egui::Event>,
        mut draw: impl FnMut(&mut Ui) -> Response,
    ) -> (Response, egui::FullOutput) {
        let mut response = None;
        let frame = ctx.run(
            egui::RawInput {
                time: Some(time),
                predicted_dt: 1.0 / 120.0,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    response = Some(draw(ui));
                });
            },
        );
        (response.unwrap(), frame)
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn primary_face(frame: &egui::FullOutput, rect: Rect) -> &egui::epaint::RectShape {
        frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Rect(shape)
                    if shape.rect.center() == rect.center() && shape.corner_radius.nw == 9 =>
                {
                    Some(shape)
                }
                _ => None,
            })
            .expect("expected the Play/Pause button face")
    }

    fn primary_fill(frame: &egui::FullOutput, rect: Rect) -> Color32 {
        primary_face(frame, rect).fill
    }

    fn mode_tint(frame: &egui::FullOutput, icon: Icon) -> Color32 {
        let mut strokes = frame.shapes.iter().filter_map(|shape| match &shape.shape {
            Shape::Path(path) => match path.stroke.color {
                egui::epaint::ColorMode::Solid(color) => Some(color),
                _ => None,
            },
            _ => None,
        });
        let tint = strokes.next().expect("expected a mode icon stroke");
        let additional_strokes = if matches!(icon, Icon::Repeat) { 4 } else { 3 };
        assert!(
            strokes.eq(std::iter::repeat_n(tint, additional_strokes)),
            "all icon strokes share the tint"
        );
        tint
    }

    #[test]
    fn play_pause_darkens_on_press_and_returns_in_100_ms_without_morphing() {
        let ctx = egui::Context::default();
        let draw = |time, icon, events| {
            transport_frame(&ctx, time, events, |ui| button(ui, icon, 48.0, true))
        };
        let (idle, frame) = draw(0.0, Icon::Play, vec![]);
        let rect = idle.rect;
        let pos = rect.center();
        assert_eq!(primary_fill(&frame, rect), ACCENT);
        assert!(frame.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::Path(path) if path.fill == INK && path.closed
        )));

        let (_, frame) = draw(0.010, Icon::Play, vec![egui::Event::PointerMoved(pos)]);
        let hover = ACCENT.lerp_to_gamma(Color32::WHITE, 0.16);
        let pressed = ACCENT.lerp_to_gamma(INK, 0.13);
        assert_eq!(primary_fill(&frame, rect), hover);

        let (down, frame) = draw(0.020, Icon::Play, vec![pointer_button(pos, true)]);
        assert!(down.is_pointer_button_down_on());
        assert!(!down.clicked());
        assert_eq!(down.rect, rect);
        assert_eq!(primary_fill(&frame, rect), pressed);
        let resting_size = rect.shrink2(vec2(2.0, 4.0)).size();
        let pressed_size = primary_face(&frame, rect).rect.size();
        assert!((pressed_size - resting_size * 0.96).length() < 0.01);
        let (held, frame) = draw(0.230, Icon::Play, vec![]);
        assert!(!held.clicked());
        assert_eq!(primary_fill(&frame, rect), pressed);

        let (up, frame) = draw(0.240, Icon::Play, vec![pointer_button(pos, false)]);
        assert!(up.clicked());
        assert!(!up.is_pointer_button_down_on());
        assert_eq!(
            primary_fill(&frame, rect),
            pressed,
            "release starts from the pressed fill"
        );

        let (pause, frame) = draw(0.250, Icon::Pause, vec![]);
        assert_eq!((pause.id, pause.rect), (idle.id, rect));
        assert!(!pause.clicked());
        assert_eq!(
            frame
                .shapes
                .iter()
                .filter(|shape| matches!(&shape.shape,
                    Shape::Rect(bar) if bar.fill == INK
                ))
                .count(),
            2,
            "both pause bars are drawn immediately while the face is still animating"
        );
        assert!(!frame.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::Path(path) if path.fill == INK
        )));
        let early = primary_fill(&frame, rect);
        let (_, frame) = draw(0.290, Icon::Pause, vec![]);
        let halfway = primary_fill(&frame, rect);
        assert!(pressed.r() < early.r() && early.r() < halfway.r() && halfway.r() < hover.r());
        let releasing_width = primary_face(&frame, rect).rect.width();
        assert!(pressed_size.x < releasing_width && releasing_width < resting_size.x);
        let (_, frame) = draw(0.340, Icon::Pause, vec![]);
        assert_eq!(primary_fill(&frame, rect), hover);
        assert_eq!(primary_face(&frame, rect).rect.size(), resting_size);
        let (outside, frame) = draw(
            0.350,
            Icon::Pause,
            vec![egui::Event::PointerMoved(pos + vec2(0.0, rect.height()))],
        );
        assert!(!outside.hovered());
        assert_eq!(primary_fill(&frame, rect), ACCENT);
    }

    #[test]
    fn secondary_transport_buttons_use_the_same_press_motion() {
        assert_press_motion([Icon::Shuffle, Icon::Previous, Icon::Next, Icon::Repeat]);
    }

    #[test]
    fn list_buttons_use_the_same_press_motion() {
        assert_press_motion([Icon::PlayTrack, Icon::Enqueue, Icon::RemoveFromQueue]);
    }

    fn assert_press_motion(icons: impl IntoIterator<Item = Icon>) {
        for icon in icons {
            for reduced_motion in [false, true] {
                let ctx = egui::Context::default();
                if reduced_motion {
                    ctx.style_mut(|style| style.animation_time = 0.0);
                }
                let draw = |time, events| {
                    transport_frame(&ctx, time, events, |ui| match icon {
                        Icon::Shuffle | Icon::Repeat => toggle(ui, icon, 40.0, false),
                        _ => button(ui, icon, 40.0, true),
                    })
                };
                let (idle, _) = draw(0.0, vec![]);
                let pos = idle.rect.center();
                let painted_width = |frame: &egui::FullOutput| {
                    frame
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            Shape::Rect(face)
                                if face.rect.center() == pos && face.corner_radius.nw == 5 =>
                            {
                                Some(face.rect.width())
                            }
                            _ => None,
                        })
                        .expect("expected a secondary transport button face")
                };
                let resting = idle.rect.shrink(5.0).width();
                let (down, frame) = draw(
                    0.010,
                    vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
                );
                assert!(down.is_pointer_button_down_on());
                assert_eq!(down.rect, idle.rect);
                let pressed = painted_width(&frame);
                let scale = if reduced_motion { 1.0 } else { 0.96 };
                assert!((pressed - resting * scale).abs() < 0.01);
                let (up, _) = draw(0.020, vec![pointer_button(pos, false)]);
                assert!(up.clicked());
                let mid = painted_width(&draw(0.070, vec![]).1);
                if reduced_motion {
                    assert_eq!(mid, resting);
                } else {
                    assert!(pressed < mid && mid < resting);
                }
                assert_eq!(painted_width(&draw(0.121, vec![]).1), resting);
            }
        }
    }

    #[test]
    fn transport_modes_tint_smoothly_in_both_directions() {
        for icon in [Icon::Shuffle, Icon::Repeat] {
            let ctx = egui::Context::default();
            let draw = |time, selected| {
                transport_frame(&ctx, time, vec![], |ui| toggle(ui, icon, 40.0, selected)).1
            };
            assert_eq!(mode_tint(&draw(0.0, false), icon), TEXT_PRIMARY);
            assert_eq!(
                mode_tint(&draw(0.010, true), icon),
                TEXT_PRIMARY,
                "selection should not snap"
            );
            let early = mode_tint(&draw(0.035, true), icon);
            let late = mode_tint(&draw(0.085, true), icon);
            assert!(TEXT_PRIMARY.g() > early.g() && early.g() > late.g() && late.g() > ACCENT.g());
            assert_eq!(mode_tint(&draw(0.111, true), icon), ACCENT);

            assert_eq!(mode_tint(&draw(0.120, false), icon), ACCENT);
            let early = mode_tint(&draw(0.145, false), icon);
            let late = mode_tint(&draw(0.195, false), icon);
            assert!(TEXT_PRIMARY.g() > late.g() && late.g() > early.g() && early.g() > ACCENT.g());
            assert_eq!(mode_tint(&draw(0.221, false), icon), TEXT_PRIMARY);
        }
    }

    #[test]
    fn nonpositive_animation_time_snaps_transport_feedback() {
        for animation_time in [0.0, -0.1] {
            let ctx = egui::Context::default();
            ctx.style_mut(|style| style.animation_time = animation_time);
            let draw = |time, events| {
                transport_frame(&ctx, time, events, |ui| button(ui, Icon::Play, 48.0, true))
            };
            let (idle, _) = draw(0.0, vec![]);
            let rect = idle.rect;
            let pos = rect.center();
            let (_, down) = draw(
                0.010,
                vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
            );
            assert_eq!(primary_fill(&down, rect), ACCENT.lerp_to_gamma(INK, 0.13));
            assert_eq!(primary_face(&down, rect).rect, rect.shrink2(vec2(2.0, 4.0)));
            let (up, frame) = draw(0.020, vec![pointer_button(pos, false)]);
            assert!(up.clicked());
            assert_eq!(
                primary_fill(&frame, rect),
                ACCENT.lerp_to_gamma(Color32::WHITE, 0.16)
            );

            for icon in [Icon::Shuffle, Icon::Repeat] {
                let ctx = egui::Context::default();
                ctx.style_mut(|style| style.animation_time = animation_time);
                for (time, selected, tint) in [
                    (0.0, false, TEXT_PRIMARY),
                    (0.01, true, ACCENT),
                    (0.02, false, TEXT_PRIMARY),
                ] {
                    let (_, frame) =
                        transport_frame(&ctx, time, vec![], |ui| toggle(ui, icon, 40.0, selected));
                    assert_eq!(mode_tint(&frame, icon), tint);
                }
            }
        }
    }

    fn volume_frame(
        ctx: &egui::Context,
        volume: &mut Volume,
        width: f32,
        events: Vec<egui::Event>,
    ) -> (bool, egui::FullOutput) {
        let mut changed = false;
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 160.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    changed = volume.show(ui);
                });
            },
        );
        (changed, frame)
    }

    fn volume_control(frame: &egui::FullOutput, role: Role, label: &str) -> Rect {
        let bounds = frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.role() == role && node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing accessible {role:?} named {label}"))
            .1
            .bounds()
            .unwrap();
        Rect::from_min_max(
            pos2(bounds.x0 as f32, bounds.y0 as f32),
            pos2(bounds.x1 as f32, bounds.y1 as f32),
        )
    }

    fn click_volume(
        ctx: &egui::Context,
        volume: &mut Volume,
        width: f32,
        pos: Pos2,
    ) -> (bool, egui::FullOutput) {
        let events = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let (press, _) = volume_frame(ctx, volume, width, events(true));
        let (release, frame) = volume_frame(ctx, volume, width, events(false));
        assert!(
            !(press && release),
            "a click must not report a gain change twice"
        );
        (press || release, frame)
    }

    #[test]
    fn volume_button_mutes_and_restores_the_last_positive_gain() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut volume = Volume::default();
        let width = 320.0;
        let (changed, frame) = volume_frame(&ctx, &mut volume, width, vec![]);
        assert!(!changed);
        assert_eq!(volume.gain(), 1.0);

        let slider = volume_control(&frame, Role::Slider, "Volume");
        let button = volume_control(&frame, Role::Button, "Mute").center();
        let (changed, _) = click_volume(&ctx, &mut volume, width, slider.center());
        assert!(changed);
        let before_mute = volume.gain();
        assert!(before_mute > 0.0 && before_mute < 1.0);

        let (changed, muted) = click_volume(&ctx, &mut volume, width, button);
        assert!(changed, "clicking Mute must change the effective gain");
        assert_eq!(volume.gain(), 0.0);
        let muted_button = volume_control(&muted, Role::Button, "Unmute");
        assert_eq!(muted_button.center(), button);
        assert!(muted.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::LineSegment { points, .. } if points.iter().all(|point| muted_button.contains(*point))
        )), "muted speaker should draw a cross");
        assert!(!volume_frame(&ctx, &mut volume, width, vec![]).0);

        let (changed, unmuted) = click_volume(&ctx, &mut volume, width, button);
        assert!(changed);
        assert_eq!(volume.gain(), before_mute);
        assert_eq!(volume_control(&unmuted, Role::Button, "Mute"), muted_button);
        assert!(unmuted.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::QuadraticBezier(wave) if wave.points.iter().all(|point| muted_button.contains(*point))
        )), "unmuted speaker should draw sound waves");
    }

    #[test]
    fn volume_slider_from_zero_takes_effect_and_keeps_keyboard_control() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut volume = Volume::default();
        let width = 320.0;
        let (_, frame) = volume_frame(&ctx, &mut volume, width, vec![]);
        let button = volume_control(&frame, Role::Button, "Mute").center();
        let (_, muted) = click_volume(&ctx, &mut volume, width, button);
        assert_eq!(volume.gain(), 0.0);

        let slider = volume_control(&muted, Role::Slider, "Volume");
        let (changed, unmuted) = click_volume(&ctx, &mut volume, width, slider.center());
        assert!(changed);
        let before_key = volume.gain();
        assert!(before_key > 0.0 && before_key < 1.0);
        assert_eq!(
            volume_control(&unmuted, Role::Button, "Mute").center(),
            button
        );

        let keystroke = |key| {
            [true, false]
                .map(|pressed| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .to_vec()
        };
        // Like the seek slider, the volume slider is reached through keyboard focus.
        for _ in 0..2 {
            assert!(!volume_frame(&ctx, &mut volume, width, keystroke(egui::Key::Tab)).0);
        }
        assert!(volume_frame(&ctx, &mut volume, width, keystroke(egui::Key::ArrowRight)).0);
        let new_gain = volume.gain();
        assert!(new_gain > before_key);

        let _ = click_volume(
            &ctx,
            &mut volume,
            width,
            pos2(slider.left() + 1.0, slider.center().y),
        );
        assert_eq!(volume.gain(), 0.0);
        assert!(click_volume(&ctx, &mut volume, width, button).0);
        assert_eq!(volume.gain(), new_gain);
    }

    fn assert_volume_thumb_is_contained(at_minimum: bool) {
        for width in [180.0, 400.0] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut volume = Volume::default();
            let (_, mut frame) = volume_frame(&ctx, &mut volume, width, vec![]);
            if at_minimum {
                let slider = volume_control(&frame, Role::Slider, "Volume");
                let left = pos2(slider.left() + 1.0, slider.center().y);
                frame = click_volume(&ctx, &mut volume, width, left).1;
            }
            assert_eq!(volume.gain(), if at_minimum { 0.0 } else { 1.0 });
            let track = frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Rect(shape) if shape.fill == TRACK => Some(shape.rect),
                    _ => None,
                })
                .expect("expected the neutral volume rail");
            let thumb = frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Rect(thumb)
                        if thumb.fill == TEXT_PRIMARY && thumb.corner_radius.nw == 2 =>
                    {
                        Some(thumb)
                    }
                    _ => None,
                })
                .expect("expected the silver thumb");
            let left = thumb.rect.left();
            let right = thumb.rect.right();
            assert!(
                track.width() >= width - 60.0,
                "rail should follow panel width"
            );
            assert!(
                left >= track.left() && right <= track.right(),
                "thumb exceeds track: {thumb:?} vs {track:?}"
            );
            assert_eq!(thumb.rect.center().y, track.center().y);
            let gap = if at_minimum {
                left - track.left()
            } else {
                track.right() - right
            };
            assert!(gap <= 1.0, "thumb should reach its end of the track");
            assert!(
                !frame.shapes.iter().any(|shape| matches!(&shape.shape,
                    Shape::Text(text) if text.galley.job.text == "Volume"
                )),
                "Volume must not be painted as a text label"
            );
        }
    }

    #[test]
    fn volume_thumb_reaches_both_ends_without_leaving_the_rail() {
        for at_minimum in [true, false] {
            assert_volume_thumb_is_contained(at_minimum);
        }
    }

    #[test]
    fn elapsed_and_remaining_tracks_are_straight_and_do_not_overlap() {
        let ctx = egui::Context::default();
        let mut seconds = 48.0;
        let frame = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().slider_width = 250.0;
                seek_bar(ui, &mut seconds, 100.0, true);
            });
        });
        let line = |color| {
            frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::LineSegment { points, stroke } if stroke.color == color => Some(*points),
                    _ => None,
                })
                .expect("a straight segment for each part of the progress bar")
        };
        let [start, thumb] = line(ACCENT);
        let [remaining, end] = line(TRACK);
        assert_eq!(thumb, remaining);
        assert_eq!(start.y, end.y);
        assert!(start.x < thumb.x && thumb.x < end.x);
    }

    #[test]
    fn slider_keeps_pointer_and_keyboard_seeking() {
        let ctx = egui::Context::default();
        let draw = |value: &mut f64, events| {
            let mut rect = Rect::NOTHING;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().slider_width = 250.0;
                        rect = seek_bar(ui, value, 100.0, true).rect;
                    });
                },
            );
            rect
        };
        let mut seconds = 0.0;
        let rect = draw(&mut seconds, vec![]);
        let pos = pos2(rect.left() + 0.75 * rect.width(), rect.center().y);
        for pressed in [true, false] {
            draw(
                &mut seconds,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(
            (70.0..80.0).contains(&seconds),
            "unexpected seek position: {seconds}"
        );
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        draw(&mut seconds, vec![key(egui::Key::Tab)]);
        let before = seconds;
        draw(&mut seconds, vec![key(egui::Key::ArrowRight)]);
        assert!(seconds > before, "keyboard did not move the focused slider");
    }
}
