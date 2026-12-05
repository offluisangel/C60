use std::{borrow::Cow, collections::VecDeque, path::PathBuf};

use c60::{library::Track, session::Queue};
use eframe::egui::{
    self, CursorIcon, Id, Key, Modifiers, PointerButton, Popup, Rect, Response, ScrollArea, Sense,
    Ui, pos2, vec2,
};

use super::{
    ACCENT, TEXT_PRIMARY, TRACK_ROW_HEIGHT, TRACK_ROW_ICON_SIZE, cover_art::Thumbnails,
    row_metadata, row_subtitle, track_name, transport_style,
};

const GRAB_WIDTH: f32 = 22.0;
const GRAB_HEIGHT: f32 = 34.0;
const SCROLL_EDGE: f32 = 32.0;
const SCROLL_SPEED: f32 = 620.0;
const INDICATOR_HEIGHT: f32 = 3.0;

#[derive(Default)]
pub(super) struct QueueRows {
    rows: Vec<(u64, PathBuf)>,
    next_id: u64,
    dragging: Option<u64>,
    page_focus: Option<u64>,
    selection: Option<usize>,
    reveal_selection: bool,
}

enum Action {
    Move {
        from: usize,
        to: usize,
        reveal: bool,
    },
    Remove(usize),
}

impl QueueRows {
    fn push(&mut self, path: PathBuf) {
        self.rows.push((self.next_id, path));
        self.next_id += 1;
    }

    fn sync(&mut self, pending: &VecDeque<PathBuf>) {
        if !self.rows.iter().map(|(_, path)| path).eq(pending) {
            self.cancel_drag();
            self.rows.clear();
            for path in pending {
                self.push(path.clone());
            }
        }
    }

    pub(super) fn enqueue(&mut self, queue: &mut Queue, path: PathBuf) {
        self.sync(queue.upcoming());
        self.cancel_drag();
        self.push(path.clone());
        queue.enqueue(path);
    }

    pub(super) fn advance(&mut self, queue: &mut Queue) {
        self.sync(queue.upcoming());
        if queue.next_track().is_some() {
            self.rows.remove(0);
            self.cancel_drag();
        }
    }

    fn cancel_drag(&mut self) {
        self.dragging = None;
    }

    pub(super) fn hide(&mut self) {
        self.cancel_drag();
        self.page_focus = None;
    }

    pub(super) fn select(&mut self, index: Option<usize>, reveal: bool) {
        self.selection = index;
        self.reveal_selection = reveal;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        queue_tab: Id,
        queue: &mut Queue,
        tracks: &[Track],
        thumbnails: &mut Thumbnails,
        subtitle_color: egui::Color32,
    ) {
        self.sync(queue.upcoming());
        let count = self.rows.len();
        let popup_was_open = Popup::is_any_open(ui.ctx());
        let keyboard_allowed = !popup_was_open
            && ui.input(|input| input.focused)
            && ui.memory(|memory| memory.allows_interaction(ui.layer_id()));
        let page_focus = self.page_focus.take().filter(|_| keyboard_allowed);
        if count == 0 {
            ui.label("No upcoming tracks.");
            return;
        }
        let was_dragging = self.dragging.is_some();
        let primary = PointerButton::Primary;
        let (press, release, pointer, cancelled, dt) = ui.input(|input| {
            let held = input.pointer.button_down(primary);
            let press = if held && input.pointer.button_pressed(primary) {
                input.pointer.press_origin()
            } else {
                None
            };
            let release = input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } => Some(*pos),
                _ => None,
            });
            let pointer = input.pointer.latest_pos();
            let cancelled = !input.focused
                || input.key_pressed(Key::Escape)
                || (release.is_none() && (!held || pointer.is_none()));
            (
                press,
                release,
                pointer,
                cancelled,
                input.stable_dt.min(0.05),
            )
        });
        if cancelled {
            self.cancel_drag();
        }

        let spacing = ui.spacing().item_spacing.y;
        let pitch = TRACK_ROW_HEIGHT + spacing;
        let mut action = None;
        let mut focused_row = None;
        let mut focused_handle = None;
        let scroll = ScrollArea::vertical()
            .id_salt("queue")
            .auto_shrink([false, false])
            .animated(false)
            .show_rows(ui, TRACK_ROW_HEIGHT, count, |ui, rows| {
                let origin = ui.cursor().min;
                let width = ui.available_width();
                let clip = ui.clip_rect();
                let visible = || {
                    super::thumbnail_rows(
                        rows.clone(),
                        origin.y,
                        TRACK_ROW_HEIGHT,
                        spacing,
                        clip.y_range(),
                    )
                };
                thumbnails.update(
                    ui.ctx(),
                    visible().map(|index| self.rows[index].1.as_path()),
                );
                ui.set_min_width(width);
                for index in visible() {
                    let (id, path) = &self.rows[index];
                    let top = origin.y + (index - rows.start) as f32 * pitch;
                    let rect =
                        Rect::from_min_size(pos2(origin.x, top), vec2(width, TRACK_ROW_HEIGHT));
                    if self.selection == Some(index) {
                        let gutter = ui.spacing().scroll.bar_inner_margin;
                        let mut outline = rect;
                        outline.max.x = (outline.max.x - gutter).max(outline.min.x);
                        super::paint_list_cursor(ui, outline);
                    }
                    let mut row = ui.new_child(
                        egui::UiBuilder::new()
                            .id(("queue-row", id))
                            .max_rect(rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    row.add_space(4.0);
                    let (_, handle) =
                        row.allocate_exact_size(vec2(GRAB_WIDTH, GRAB_HEIGHT), Sense::drag());
                    if page_focus == Some(*id) {
                        handle.request_focus();
                    }
                    if handle.has_focus() {
                        focused_row = Some(index);
                        focused_handle = Some((index, handle.id));
                    }
                    if !cancelled
                        && handle.drag_started_by(primary)
                        && press.is_some_and(|pos| handle.interact_rect.contains(pos))
                    {
                        self.dragging = Some(*id);
                    }

                    thumbnails.show(&mut row, path, TRACK_ROW_ICON_SIZE);
                    let (title, subtitle) = tracks
                        .binary_search_by(|track| track.path.cmp(path))
                        .map(|found| &tracks[found])
                        .map_or_else(
                            |_| (Cow::Owned(track_name(path)), ""),
                            |track| (Cow::Borrowed(track.title.as_str()), row_subtitle(track)),
                        );
                    paint_handle(&row, handle, self.dragging == Some(*id), &title);
                    let gutter = row.spacing().scroll.bar_inner_margin;
                    let remove_width = TRACK_ROW_ICON_SIZE + row.spacing().item_spacing.x;
                    let metadata_width = (row.available_width() - remove_width - gutter).max(0.0);
                    row_metadata(
                        &mut row,
                        metadata_width,
                        &title,
                        subtitle,
                        TEXT_PRIMARY,
                        subtitle_color,
                    );
                    let remove = transport_style::button(
                        &mut row,
                        transport_style::Icon::RemoveFromQueue,
                        TRACK_ROW_ICON_SIZE,
                        true,
                    );
                    row.ctx().accesskit_node_builder(remove.id, |node| {
                        node.set_description(title.as_ref())
                    });
                    if remove.has_focus() {
                        focused_row = Some(index);
                    }
                    if remove.clicked()
                        && (!remove.clicked_by(primary)
                            || remove
                                .interact_pointer_pos()
                                .is_some_and(|pos| remove.interact_rect.contains(pos)))
                    {
                        action = Some(Action::Remove(index));
                    }
                }
                origin.y - rows.start as f32 * pitch
            });
        let top = scroll.inner;
        let viewport = scroll.inner_rect.intersect(ui.clip_rect());
        let end_offset = (scroll.content_size.y - scroll.inner_rect.height()).max(0.0);
        let mut scroll_offset = scroll.state.offset.y;

        if action.is_none()
            && let Some(id) = self.dragging
        {
            if let Some(pos) = release.or(pointer).filter(|pos| viewport.contains(*pos))
                && let Some(from) = self.rows.iter().position(|(row_id, _)| *row_id == id)
            {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                let gap = (((pos.y - top + spacing / 2.0) / pitch).round() as usize).min(count);
                let to = gap - usize::from(gap > from);
                if release.is_some() {
                    action = Some(Action::Move {
                        from,
                        to,
                        reveal: false,
                    });
                } else {
                    if to != from && viewport.height() >= INDICATOR_HEIGHT {
                        let y = (top + gap as f32 * pitch - spacing / 2.0).clamp(
                            viewport.top() + INDICATOR_HEIGHT / 2.0,
                            viewport.bottom() - INDICATOR_HEIGHT / 2.0,
                        );
                        let line = Rect::from_center_size(
                            pos2(viewport.center().x, y),
                            vec2((viewport.width() - 12.0).max(0.0), INDICATOR_HEIGHT),
                        );
                        ui.painter()
                            .with_clip_rect(viewport)
                            .rect_filled(line, 1, ACCENT);
                    }
                    let edge = SCROLL_EDGE.min(viewport.height() / 2.0);
                    let top_pressure = (edge - (pos.y - viewport.top())).max(0.0);
                    let bottom_pressure = (edge - (viewport.bottom() - pos.y)).max(0.0);
                    if edge > 0.0 {
                        scroll_offset +=
                            (bottom_pressure - top_pressure) / edge * SCROLL_SPEED * dt;
                    }
                }
            }
            if release.is_some() {
                self.cancel_drag();
                ui.ctx().request_repaint();
            }
        }
        let keyboard_allowed = keyboard_allowed
            && !was_dragging
            && self.dragging.is_none()
            && !Popup::is_any_open(ui.ctx());
        if action.is_none()
            && keyboard_allowed
            && let Some((from, handle)) = focused_handle
            && ui.memory(|memory| memory.has_focus(handle))
        {
            let (up, down) = ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::NONE, Key::ArrowUp),
                    input.consume_key(Modifiers::NONE, Key::ArrowDown),
                )
            });
            if up || down {
                // Keep egui's spatial arrow navigation from moving focus off the handle.
                ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            }
            let to = match (up, down) {
                (true, false) => from.checked_sub(1),
                (false, true) => (from + 1 < count).then_some(from + 1),
                _ => None,
            };
            if let Some(to) = to {
                action = Some(Action::Move {
                    from,
                    to,
                    reveal: true,
                });
            }
        }

        if let Some(action) = action {
            self.cancel_drag();
            match action {
                Action::Remove(index) => {
                    if queue.remove_upcoming(index).is_some() {
                        self.rows.remove(index);
                    }
                }
                Action::Move { from, to, reveal } => {
                    if queue.move_upcoming(from, to) {
                        let row = self.rows.remove(from);
                        self.rows.insert(to, row);
                        if reveal {
                            scroll_offset = reveal_row(scroll_offset, to, pitch, viewport.height());
                        }
                    }
                }
            }
            ui.ctx().request_repaint();
        } else if keyboard_allowed
            && (focused_row.is_some() || ui.memory(|memory| memory.has_focus(queue_tab)))
        {
            // Page keys belong to the active Queue tab or a row control.
            let (up, down) = ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::NONE, Key::PageUp),
                    input.consume_key(Modifiers::NONE, Key::PageDown),
                )
            });
            if up != down {
                let page = ((viewport.height() / pitch).floor() as usize).max(1);
                let first_visible = ((viewport.top() - top) / pitch).ceil() as usize;
                let from = focused_row.unwrap_or(first_visible).min(count - 1);
                let to = if down {
                    from.saturating_add(page).min(count - 1)
                } else {
                    from.saturating_sub(page)
                };
                scroll_offset += (to as f32 - from as f32) * pitch;
                scroll_offset = reveal_row(scroll_offset, to, pitch, viewport.height());
                self.page_focus = Some(self.rows[to].0);
                ui.ctx().request_repaint();
            }
        }
        if self.reveal_selection
            && let Some(index) = self.selection
        {
            scroll_offset = reveal_row(scroll_offset, index, pitch, viewport.height());
        }
        scroll_offset = scroll_offset.clamp(0.0, end_offset);
        if scroll_offset != scroll.state.offset.y {
            let mut state = scroll.state;
            state.offset.y = scroll_offset;
            state.store(ui.ctx(), scroll.id);
            ui.ctx().request_repaint();
        }
    }
}

pub(super) fn reveal_selection(
    ui: &Ui,
    scroll: &egui::scroll_area::ScrollAreaOutput<()>,
    index: usize,
) {
    let mut state = scroll.state;
    let height = scroll.inner_rect.height();
    let pitch = TRACK_ROW_HEIGHT + ui.spacing().item_spacing.y;
    let offset = reveal_row(state.offset.y, index, pitch, height)
        .clamp(0.0, (scroll.content_size.y - height).max(0.0));
    if offset != state.offset.y {
        state.offset.y = offset;
        state.store(ui.ctx(), scroll.id);
        ui.ctx().request_repaint();
    }
}

fn reveal_row(offset: f32, index: usize, pitch: f32, height: f32) -> f32 {
    let row_top = index as f32 * pitch;
    let row_bottom = row_top + TRACK_ROW_HEIGHT;
    if row_top < offset {
        row_top
    } else if row_bottom > offset + height {
        row_bottom - height
    } else {
        offset
    }
}

fn paint_handle(ui: &Ui, handle: Response, active: bool, title: &str) {
    let color = if active { ACCENT } else { TEXT_PRIMARY };
    for x in [-2.5, 2.5] {
        for y in [-5.0, 0.0, 5.0] {
            ui.painter()
                .circle_filled(handle.rect.center() + vec2(x, y), 1.4, color);
        }
    }
    handle.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Drag to reorder")
    });
    ui.ctx().accesskit_node_builder(handle.id, |node| {
        node.set_description(format!("{title}. Use Up or Down to move one place."));
    });
    if handle.has_focus() {
        ui.painter().rect_stroke(
            handle.rect.shrink(1.0),
            5,
            egui::Stroke::new(1.5_f32, TEXT_PRIMARY),
            egui::StrokeKind::Inside,
        );
    }
    handle.on_hover_cursor(CursorIcon::Grab);
}
