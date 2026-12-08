#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::{
    collections::HashSet,
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

use eframe::egui::{self, Button, Context, ScrollArea};
mod cover_art;
mod queue_view;
mod transport_style;

#[cfg(target_os = "linux")]
use c60::mpris;
use c60::{
    audio::{Audio, CROSSFADE_DURATION, open_audio},
    backdrop::Backdrop,
    is_mp3,
    library::{Library, Track},
    session::Session,
};
use transport_style::Icon;

const APP_NAME: &str = "C60";
const APP_ID: &str = "c60";
const SESSION_APP_ID: &str = "mp3player";

fn player_viewport() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_app_id(APP_ID)
        .with_title(APP_NAME)
        .with_icon(eframe::icon_data::from_png_bytes(cover_art::ICON).expect("valid C60 icon"))
        .with_inner_size([760.0, 520.0])
        .with_fullscreen(false)
        .with_maximized(false)
        .with_maximize_button(false)
        .with_resizable(false)
}

fn startup_options(
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    alpha: bool,
) -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport: player_viewport().with_transparent(alpha),
        ..Default::default()
    };
    if cfg!(target_os = "linux")
        && [wayland_display, wayland_socket]
            .into_iter()
            .flatten()
            .any(|value| !value.is_empty())
    {
        options.vsync = false;
    }
    options
}

fn main() -> eframe::Result {
    let startup_track = std::env::args_os().nth(1).map(PathBuf::from);
    let session_path = directories::ProjectDirs::from("", "", SESSION_APP_ID)
        .map(|dirs| dirs.data_local_dir().join("session.json"));
    let backdrop = Backdrop::detect();
    eframe::run_native(
        APP_NAME,
        startup_options(
            std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
            std::env::var("WAYLAND_SOCKET").ok().as_deref(),
            backdrop.supports_alpha(),
        ),
        Box::new(move |creation| {
            install_display_font(&creation.egui_ctx);
            let mut player = Player::new(session_path, startup_track);
            player.backdrop = Some(backdrop);
            #[cfg(target_os = "linux")]
            let player = player.with_mpris(&creation.egui_ctx);
            Ok(Box::new(player))
        }),
    )
}

#[derive(Clone, Copy)]
enum TrackAction {
    Play,
    Queue,
}

#[derive(PartialEq)]
enum Page {
    Library,
    Queue,
}

#[derive(PartialEq)]
enum AboutDialog {
    Closed,
    Opening,
    Open,
    ReturningFocus,
}

#[derive(Default)]
struct ShuffleCycle {
    seen: HashSet<PathBuf>,
    order: RandomState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AdvanceMode {
    Immediate,
    Crossfade,
}

#[derive(Default)]
struct Glass {
    applied_request: Option<bool>,
    active: bool,
}

impl Glass {
    fn secondary_text_color(&self) -> egui::Color32 {
        if self.active { GLASS_MUTED } else { MUTED }
    }

    fn sync(&mut self, ctx: &Context, requested: bool, apply: impl FnOnce(bool) -> bool) {
        if self.applied_request == Some(requested) {
            return;
        }
        let active = apply(requested) && requested;
        self.applied_request = Some(requested);
        if self.active != active {
            self.active = active;
            ctx.request_repaint();
        }
    }
}

struct UpdateCheck {
    lookup: fn() -> Option<String>,
    pending: Option<Receiver<Option<String>>>,
    available: Option<String>,
}

impl Default for UpdateCheck {
    fn default() -> Self {
        Self {
            lookup: || c60::updates::check_for_newer_release(env!("CARGO_PKG_VERSION")),
            pending: None,
            available: None,
        }
    }
}

impl UpdateCheck {
    fn start(&mut self, ctx: &Context) {
        if self.pending.is_some() {
            return;
        }
        let (send, receive) = mpsc::channel();
        let lookup = self.lookup;
        let ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                let _ = send.send(lookup());
                ctx.request_repaint();
            });
        if worker.is_ok() {
            self.pending = Some(receive);
        }
    }

    fn poll(&mut self) {
        match self.pending.as_ref().map(Receiver::try_recv) {
            Some(Ok(available)) => self.available = available,
            Some(Err(mpsc::TryRecvError::Disconnected)) => {}
            _ => return,
        }
        self.pending = None;
    }
}

struct Player {
    updates: UpdateCheck,
    backdrop: Option<Backdrop>,
    glass: Glass,
    audio: Audio,
    artwork: cover_art::Artwork,
    thumbnails: cover_art::Thumbnails,
    loaded: bool,
    session: Session,
    session_path: Option<PathBuf>,
    library: Library,
    page: Page,
    library_cursor: Option<usize>,
    queue_cursor: Option<usize>,
    about: AboutDialog,
    query: String,
    results: Vec<(PathBuf, String, String)>,
    status: Option<String>,
    picker: Option<Receiver<Option<PathBuf>>>,
    clear_library_confirmation: Option<egui::Id>,
    failed_crossfade: Option<PathBuf>,
    playback_start: Duration,
    queue_rows: queue_view::QueueRows,
    volume: transport_style::Volume,
    preview_seek: Option<f64>,
    shuffle: Option<ShuffleCycle>,
    repeat_once: bool,
    #[cfg(target_os = "linux")]
    mpris: Option<mpris::Service>,
    #[cfg(target_os = "linux")]
    mpris_track_ids: RandomState,
}

impl Player {
    fn new(mut session_path: Option<PathBuf>, startup_track: Option<PathBuf>) -> Self {
        let mut status = None;
        let session = match session_path.as_deref().map(Session::load).transpose() {
            Ok(Some(session)) => session,
            Ok(None) => Session::default(),
            Err(error) => {
                status = Some(format!(
                    "Session could not be read; it will not be overwritten: {error}"
                ));
                session_path = None;
                Session::default()
            }
        };
        let library = Library::new(session.folders.clone());
        let mut player = Self {
            updates: UpdateCheck::default(),
            backdrop: None,
            glass: Glass::default(),
            audio: Audio::default(),
            artwork: cover_art::Artwork::default(),
            thumbnails: cover_art::Thumbnails::default(),
            loaded: false,
            session,
            session_path,
            library,
            page: Page::Library,
            library_cursor: None,
            queue_cursor: None,
            about: AboutDialog::Closed,
            query: String::new(),
            results: Vec::new(),
            status,
            picker: None,
            clear_library_confirmation: None,
            failed_crossfade: None,
            playback_start: Duration::ZERO,
            queue_rows: queue_view::QueueRows::default(),
            volume: transport_style::Volume::default(),
            preview_seek: None,
            shuffle: None,
            repeat_once: false,
            #[cfg(target_os = "linux")]
            mpris: None,
            #[cfg(target_os = "linux")]
            mpris_track_ids: RandomState::new(),
        };
        if let Some(path) = startup_track {
            player.open(path);
        }
        player
    }

    fn position(&self) -> Duration {
        if self.loaded {
            self.audio.position()
        } else {
            Duration::from_millis(self.session.position_ms)
        }
    }

    fn track_started(&mut self) {
        self.loaded = true;
        self.session.position_ms = 0;
        self.preview_seek = None;
        self.status = None;
        self.playback_start = self.audio.position();
        self.failed_crossfade = None;
    }

    fn activate(&mut self, path: &Path, position: Duration) -> bool {
        let is_current = self.session.queue.current() == Some(path);
        match self.audio.load(path, position, false) {
            Ok(()) => {
                if !is_current {
                    self.repeat_once = false;
                }
                self.track_started();
                true
            }
            Err(error) => {
                if is_current {
                    self.repeat_once = false;
                }
                self.status = Some(format!("{}: {error}", track_name(path)));
                false
            }
        }
    }

    fn start_next(&mut self, path: &Path, mode: AdvanceMode) -> bool {
        if mode == AdvanceMode::Immediate {
            return self.activate(path, Duration::ZERO);
        }
        if self.failed_crossfade.as_deref() == Some(path) {
            return false;
        }
        match self.audio.crossfade_to(path) {
            Ok(true) => {
                self.track_started();
                true
            }
            Ok(false) => false,
            Err(_) => {
                // Don't reopen a bad candidate on every frame. Let the usual
                // end-of-track path handle unreadable tracks and report errors.
                self.failed_crossfade = Some(path.to_path_buf());
                false
            }
        }
    }

    fn open(&mut self, path: PathBuf) {
        match std::path::absolute(path) {
            Ok(path) if self.activate(&path, Duration::ZERO) => self.session.queue.play_now(path),
            Ok(_) => {}
            Err(error) => self.status = Some(format!("Could not resolve file path: {error}")),
        }
    }

    fn can_play(&self) -> bool {
        self.session.queue.current().is_some() || !self.session.queue.upcoming().is_empty()
    }

    fn toggle_playback(&mut self) {
        if self.loaded {
            if self.audio.is_paused() {
                self.audio.play();
            } else {
                self.audio.pause();
            }
        } else if let Some(path) = self.session.queue.current().map(Path::to_path_buf) {
            self.activate(&path, self.position());
        } else {
            self.step(true);
        }
    }

    #[cfg(target_os = "linux")]
    fn with_mpris(mut self, ctx: &Context) -> Self {
        let ctx = ctx.clone();
        self.mpris = mpris::Service::start(move || ctx.request_repaint()).ok();
        self
    }

    #[cfg(target_os = "linux")]
    fn drain_mpris(&mut self, ctx: &Context) {
        const COMMANDS_PER_FRAME: usize = 8;

        for _ in 0..COMMANDS_PER_FRAME {
            let Some(service) = &self.mpris else {
                return;
            };
            match service.try_recv() {
                Ok(command) => self.apply_mpris_command(command),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.mpris = None;
                    return;
                }
            }
        }
        ctx.request_repaint();
    }

    #[cfg(target_os = "linux")]
    fn apply_mpris_command(&mut self, command: mpris::Command) {
        use mpris::Command::*;

        let playing = self.loaded && !self.audio.is_paused();
        match command {
            Play if !playing && self.can_play() => self.toggle_playback(),
            Pause if playing => self.toggle_playback(),
            PlayPause if self.can_play() => self.toggle_playback(),
            Next if self.can_play_next() => {
                self.play_next_from_library(AdvanceMode::Immediate);
            }
            Previous if self.session.queue.has_previous() => {
                self.step(false);
            }
            _ => {}
        }
    }

    #[cfg(target_os = "linux")]
    fn mpris_snapshot(&self) -> mpris::Snapshot {
        let track = self.session.queue.current().and_then(|path| {
            path.file_name()?;
            let (title, artist) = self.track_labels(path);
            Some(mpris::Track {
                id: self.mpris_track_ids.hash_one(path),
                title,
                artists: if artist.is_empty() {
                    vec![]
                } else {
                    vec![artist]
                },
                duration: self.audio.duration(),
            })
        });
        mpris::Snapshot {
            playback_status: if !self.loaded {
                mpris::PlaybackStatus::Stopped
            } else if self.audio.is_paused() {
                mpris::PlaybackStatus::Paused
            } else {
                mpris::PlaybackStatus::Playing
            },
            position: track.as_ref().map_or(Duration::ZERO, |_| self.position()),
            track,
            can_play: self.can_play(),
            can_pause: self.loaded,
            can_go_next: self.can_play_next(),
            can_go_previous: self.session.queue.has_previous(),
        }
    }

    fn step(&mut self, forward: bool) -> bool {
        if forward {
            return self.play_next_queued(AdvanceMode::Immediate);
        }
        let mut queue = self.session.queue.clone();
        if queue
            .previous_track()
            .is_some_and(|path| self.activate(path, Duration::ZERO))
        {
            self.session.queue = queue;
            true
        } else {
            false
        }
    }

    fn play_next_queued(&mut self, mode: AdvanceMode) -> bool {
        let Some(path) = self.session.queue.upcoming().front().cloned() else {
            return false;
        };
        if !self.start_next(&path, mode) {
            return false;
        }
        if mode == AdvanceMode::Crossfade {
            self.remember_current_for_shuffle();
        }
        self.queue_rows.advance(&mut self.session.queue);
        true
    }

    fn next_library_index(&self) -> usize {
        self.session
            .queue
            .current()
            .and_then(|current| {
                self.library
                    .tracks()
                    .iter()
                    .position(|track| track.path == current)
            })
            .map_or(0, |index| index + 1)
    }

    fn can_play_next(&self) -> bool {
        let tracks = self.library.tracks();
        let current = self.session.queue.current();
        if let Some(shuffle) = &self.shuffle {
            tracks.iter().any(|track| {
                Some(track.path.as_path()) != current && !shuffle.seen.contains(&track.path)
            })
        } else {
            self.next_library_index() < tracks.len()
        }
    }

    fn play_next_from_library(&mut self, mode: AdvanceMode) -> bool {
        let tracks = self.library.tracks();
        let count = tracks.len();
        let current = self.session.queue.current();
        if let Some(shuffle) = &self.shuffle {
            let mut indices = (0..count)
                .filter(|&index| {
                    let path = &tracks[index].path;
                    Some(path.as_path()) != current && !shuffle.seen.contains(path)
                })
                .collect::<Vec<_>>();
            indices.sort_unstable_by_key(|&index| shuffle.order.hash_one(&tracks[index].path));
            self.play_library_indices(indices.into_iter(), mode)
        } else {
            let start = self.next_library_index();
            self.play_library_indices(start..count, mode)
        }
    }

    fn remember_current_for_shuffle(&mut self) {
        if let Some(shuffle) = &mut self.shuffle
            && let Some(path) = self.session.queue.current()
        {
            shuffle.seen.insert(path.to_path_buf());
        }
    }

    fn advance_after_track(&mut self, mode: AdvanceMode) -> bool {
        if self.repeat_once {
            if mode == AdvanceMode::Crossfade {
                return false;
            }
            self.repeat_once = false;
            if let Some(path) = self.session.queue.current().map(Path::to_path_buf)
                && self.activate(&path, Duration::ZERO)
            {
                return true;
            }
        }
        if mode == AdvanceMode::Immediate {
            self.remember_current_for_shuffle();
        }
        if self.session.queue.upcoming().is_empty() {
            self.play_next_from_library(mode)
        } else {
            self.play_next_queued(mode)
        }
    }

    fn play_library_indices(
        &mut self,
        indices: impl Iterator<Item = usize>,
        mode: AdvanceMode,
    ) -> bool {
        if mode == AdvanceMode::Immediate {
            self.remember_current_for_shuffle();
        }
        let mut first_error = None;
        let mut skipped_only_mp3 = true;
        for (skipped, index) in indices.enumerate() {
            let path = self.library.tracks()[index].path.clone();
            if self.start_next(&path, mode) {
                if mode == AdvanceMode::Crossfade {
                    self.remember_current_for_shuffle();
                }
                if self.session.queue.current() != Some(path.as_path()) {
                    self.session.queue.play_now(path);
                }
                if let Some(error) = first_error {
                    let kind = if skipped_only_mp3 { "MP3" } else { "audio" };
                    self.status = Some(format!(
                        "Skipped {skipped} unreadable {kind} file(s).\n{error}"
                    ));
                }
                self.remember_current_for_shuffle();
                return true;
            }
            if mode == AdvanceMode::Crossfade || open_audio(&path).is_ok() {
                return false;
            }
            skipped_only_mp3 &= is_mp3(&path);
            if let Some(shuffle) = &mut self.shuffle {
                shuffle.seen.insert(path);
            }
            if first_error.is_none() {
                first_error = self.status.clone();
            }
        }
        false
    }

    fn pick_folder(&mut self, ctx: &Context) {
        if self.picker.is_some() {
            return;
        }
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let result = std::thread::Builder::new()
            .name("file-picker".into())
            .spawn(move || {
                let _ = send.send(rfd::FileDialog::new().pick_folder());
                ctx.request_repaint();
            });
        match result {
            Ok(_) => self.picker = Some(receive),
            Err(error) => self.status = Some(format!("Could not open a file dialog: {error}")),
        }
    }

    fn apply_picker(&mut self) {
        let Some(receiver) = &self.picker else {
            return;
        };
        let result = match receiver.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            other => other,
        };
        self.picker = None;
        match result {
            Ok(Some(path)) if !self.session.folders.contains(&path) => {
                self.session.folders.push(path);
                self.library.set_folders(self.session.folders.clone());
            }
            Err(_) => self.status = Some("The file dialog closed unexpectedly.".into()),
            _ => {}
        }
    }

    fn options_menu(&mut self, ui: &mut egui::Ui) {
        let button = transport_style::button(ui, Icon::Options, 28.0, true);
        if self.about == AboutDialog::ReturningFocus {
            // egui keeps the previous modal's input barrier for one more pass.
            if ui.memory(|memory| memory.allows_interaction(ui.layer_id())) {
                button.request_focus();
                self.about = AboutDialog::Closed;
            }
            ui.ctx().request_repaint();
        }
        let frame = egui::Frame::popup(ui.style()).fill(CONTROL_SURFACE);
        egui::Popup::menu(&button).frame(frame).show(|ui| {
            warm_button_style(ui);
            ui.checkbox(&mut self.session.crossfade, "Crossfade (8 s)");
            ui.checkbox(&mut self.session.frosted_glass, "Frosted glass");
            if self.session.frosted_glass && !self.glass.active {
                ui.label("Frosted glass is unavailable for this window.");
            }
            let can_clear = !self.session.folders.is_empty() && self.picker.is_none();
            if ui
                .add_enabled(can_clear, Button::new("Clear library…"))
                .clicked()
            {
                self.clear_library_confirmation = Some(button.id);
                ui.close();
            }
            if ui.button("About").clicked() {
                self.about = AboutDialog::Opening;
                ui.close();
            }
        });
    }

    fn show_about(&mut self, ctx: &Context) {
        let just_opened = match self.about {
            AboutDialog::Opening => true,
            AboutDialog::Open => false,
            AboutDialog::Closed | AboutDialog::ReturningFocus => return,
        };
        self.about = AboutDialog::Open;
        let frame = egui::Frame::new()
            .fill(CONTROL_SURFACE)
            .corner_radius(7)
            .inner_margin(18);
        let dialog = egui::Modal::new(egui::Id::new("about"))
            .frame(frame)
            .show(ctx, |ui| {
                const WIDTH: f32 = 272.0;
                ui.set_width(WIDTH);
                warm_style(ui);
                warm_button_style(ui);
                let visuals = ui.visuals_mut();
                visuals.hyperlink_color = TEXT_PRIMARY;
                visuals.widgets.noninteractive.bg_stroke =
                    egui::Stroke::new(1.0_f32, visuals.widgets.inactive.bg_fill);
                visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
                visuals.widgets.active.expansion = 0.0;
                let spacing = ui.spacing_mut();
                spacing.item_spacing = egui::vec2(12.0, 7.0);
                spacing.interact_size.y = 26.0;
                spacing.button_padding = egui::vec2(10.0, 4.0);

                centered_row(ui, WIDTH, 46.0, |ui| {
                    self.artwork.show_logo(ui, 46.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.heading(
                            egui::RichText::new(APP_NAME)
                                .size(28.0)
                                .family(display_font())
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            egui::RichText::new(concat!("Version ", env!("CARGO_PKG_VERSION")))
                                .small()
                                .color(MUTED),
                        );
                    });
                });
                ui.label(
                    egui::RichText::new("A local player for MP3, FLAC, and WAV.").color(MUTED),
                );
                ui.separator();
                if ui
                    .add_enabled(
                        self.updates.pending.is_none(),
                        Button::new("Check for updates").corner_radius(5),
                    )
                    .clicked()
                {
                    self.updates.start(ui.ctx());
                }
                // Reserve room so a result arriving mid-click cannot move Close.
                let result_height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
                ui.allocate_ui_with_layout(
                    egui::vec2(WIDTH, result_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_height(result_height);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if let Some(version) = &self.updates.available {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("{APP_NAME} {version} available"))
                                        .color(MUTED),
                                )
                                .truncate(),
                            );
                            if ui
                                .link(egui::RichText::new("View download").underline())
                                .clicked()
                            {
                                ui.ctx()
                                    .open_url(egui::OpenUrl::new_tab(c60::updates::DOWNLOADS_URL));
                            }
                        }
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let close = ui.add(Button::new("Close").corner_radius(5));
                    if just_opened {
                        close.request_focus();
                    }
                    close.clicked()
                })
                .inner
            });
        if dialog.inner || dialog.should_close() {
            self.about = AboutDialog::ReturningFocus;
            ctx.request_repaint();
        }
    }

    fn confirm_clear_library(&mut self, ctx: &Context) {
        let Some(trigger) = self.clear_library_confirmation else {
            return;
        };
        let frame = egui::Frame::new()
            .fill(CONTROL_SURFACE)
            .corner_radius(7)
            .inner_margin(18);
        let dialog = egui::Modal::new(egui::Id::new("clear-library"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(288.0);
                warm_style(ui);
                warm_button_style(ui);
                let visuals = ui.visuals_mut();
                visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
                visuals.widgets.active.expansion = 0.0;
                let spacing = ui.spacing_mut();
                spacing.item_spacing = egui::vec2(8.0, 7.0);
                spacing.interact_size.y = 26.0;
                spacing.button_padding = egui::vec2(10.0, 4.0);

                ui.heading(egui::RichText::new("Clear the library?").color(TEXT_PRIMARY));
                ui.label(format!("Imported folders will be removed from {APP_NAME}."));
                ui.label(
                    egui::RichText::new(
                        "Your files, queue, and current track will stay as they are.",
                    )
                    .color(MUTED),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let cancel = ui.add(Button::new("Cancel").corner_radius(5));
                    let clear = ui.add(Button::new("Clear library").corner_radius(5));
                    (cancel.clicked(), clear.clicked())
                })
                .inner
            });
        let (cancel, clear) = dialog.inner;
        if clear {
            self.session.folders.clear();
            self.library.clear();
            self.results.clear();
            self.query.clear();
        }
        if clear || cancel || dialog.should_close() {
            self.clear_library_confirmation = None;
            ctx.memory_mut(|memory| memory.request_focus(trigger));
        }
    }

    fn track_labels(&self, path: &Path) -> (String, String) {
        self.library
            .tracks()
            .iter()
            .find(|track| track.path == path)
            .map_or_else(
                || (track_name(path), String::new()),
                |track| (track.title.clone(), track.artist.clone()),
            )
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let (title, artist) = self.session.queue.current().map_or_else(
            || ("No track selected".into(), String::new()),
            |path| self.track_labels(path),
        );
        let side = (ui.available_height() - 258.0)
            .clamp(96.0, 208.0)
            .min(ui.available_width());
        ui.vertical_centered(|ui| self.artwork.show(ui, self.session.queue.current(), side));
        ui.add_space(12.0);
        ui.add(track_label(
            egui::RichText::new(&title)
                .size(31.0)
                .family(display_font())
                .color(TEXT_PRIMARY),
        ));
        if !artist.is_empty() {
            ui.add(track_label(
                egui::RichText::new(&artist)
                    .size(17.0)
                    .color(self.glass.secondary_text_color()),
            ));
        } else {
            ui.add_space(21.0);
        }
        ui.add_space(5.0);

        let position = self.position();
        let duration = self.audio.duration();
        let end = duration.map_or(1.0, |value| value.as_secs_f64());
        let mut seconds = self.preview_seek.unwrap_or(position.as_secs_f64()).min(end);
        ui.spacing_mut().slider_width = (ui.available_width() - 12.0).max(80.0);
        let seek = transport_style::seek_bar(
            ui,
            &mut seconds,
            end,
            self.loaded && end > 0.0 && duration.is_some(),
        );
        let target = if seek.dragged() {
            self.preview_seek = Some(seconds);
            None
        } else if seek.drag_stopped() || seek.changed() {
            Some(self.preview_seek.take().unwrap_or(seconds))
        } else {
            None
        };
        if let Some(target) = target {
            match self.audio.seek(Duration::from_secs_f64(target)) {
                Ok(()) => {
                    self.playback_start = self.audio.position();
                    self.failed_crossfade = None;
                }
                Err(error) => self.status = Some(error),
            }
        }
        ui.horizontal(|ui| {
            let time = |value| {
                egui::RichText::new(value)
                    .size(13.0)
                    .color(self.glass.secondary_text_color())
            };
            ui.label(time(clock(Duration::from_secs_f64(seconds))));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(time(duration.map_or("--:--".into(), clock)));
            });
        });

        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            let primary = 68.0;
            let gap = 4.0;
            let side = ((ui.available_width() - primary - 4.0 * gap) / 4.0).clamp(28.0, 44.0);
            centered_row(ui, primary + 4.0 * (side + gap), primary, |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                if transport_style::toggle(ui, Icon::Shuffle, side, self.shuffle.is_some())
                    .clicked()
                {
                    self.shuffle = self.shuffle.is_none().then(ShuffleCycle::default);
                    self.remember_current_for_shuffle();
                }
                let previous = self.session.queue.has_previous();
                if transport_style::button(ui, Icon::Previous, side, previous).clicked() {
                    self.step(false);
                }
                let paused = !self.loaded || self.audio.is_paused();
                let icon = if paused { Icon::Play } else { Icon::Pause };
                if transport_style::button(ui, icon, primary, self.can_play()).clicked() {
                    self.toggle_playback();
                }
                if transport_style::button(ui, Icon::Next, side, self.can_play_next()).clicked() {
                    self.play_next_from_library(AdvanceMode::Immediate);
                }
                let repeat = transport_style::toggle(ui, Icon::Repeat, side, self.repeat_once);
                if repeat.clicked() && self.session.queue.current().is_some() {
                    self.repeat_once = !self.repeat_once;
                }
                ui.ctx().accesskit_node_builder(repeat.id, |node| {
                    node.set_toggled(if self.repeat_once {
                        egui::accesskit::Toggled::True
                    } else {
                        egui::accesskit::Toggled::False
                    });
                });
            });
        });
        ui.add_space(5.0);
        if self.volume.show(ui) {
            self.audio.set_volume(self.volume.gain());
        }
    }

    fn search(&mut self) {
        self.library_cursor = None;
        self.results = self
            .library
            .search(&self.query)
            .map(|track| {
                (
                    track.path.clone(),
                    track.title.clone(),
                    row_subtitle(track).to_owned(),
                )
            })
            .collect();
    }

    fn keyboard_shortcuts(&mut self, ui: &mut egui::Ui, active_tab: egui::Id) -> bool {
        use egui::{Key, Modifiers};

        let ctx = ui.ctx();
        if self.about != AboutDialog::Closed
            || self.clear_library_confirmation.is_some()
            || self.picker.is_some()
            || egui::Popup::is_any_open(ctx)
            || !ui.input(|input| input.focused)
            || !ui.memory(|memory| {
                memory.allows_interaction(ui.layer_id())
                    && memory.focused().is_none_or(|focused| focused == active_tab)
            })
        {
            return false;
        }
        let (space, left, right, up, down, enter) = ui.input_mut(|input| {
            let mut consume = |key, allow_repeat| {
                let mut pressed = false;
                input.events.retain(|event| {
                    if let egui::Event::Key {
                        key: event_key,
                        pressed: true,
                        repeat,
                        modifiers: Modifiers::NONE,
                        ..
                    } = event
                        && *event_key == key
                    {
                        pressed |= allow_repeat || !repeat;
                        return false;
                    }
                    true
                });
                pressed
            };
            (
                consume(Key::Space, false),
                consume(Key::ArrowLeft, false),
                consume(Key::ArrowRight, false),
                consume(Key::ArrowUp, true),
                consume(Key::ArrowDown, true),
                consume(Key::Enter, false),
            )
        });
        if left || right || up || down {
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        }
        if space && self.can_play() {
            self.toggle_playback();
        }
        if left && self.session.queue.has_previous() {
            self.step(false);
            self.queue_cursor = None;
        } else if right {
            if self.session.queue.upcoming().is_empty() {
                self.play_next_from_library(AdvanceMode::Immediate);
            } else {
                self.play_next_queued(AdvanceMode::Immediate);
            }
            self.queue_cursor = None;
        }

        let (cursor, count) = match self.page {
            Page::Library => (&mut self.library_cursor, self.results.len()),
            Page::Queue => (&mut self.queue_cursor, self.session.queue.upcoming().len()),
        };
        if count == 0 {
            *cursor = None;
            return false;
        }
        let moved = up != down;
        if moved {
            *cursor = Some(match *cursor {
                None => 0,
                Some(index) if down => (index + 1).min(count - 1),
                Some(index) => index.min(count - 1).saturating_sub(1),
            });
        }
        if enter && let Some(index) = *cursor {
            match self.page {
                Page::Library => {
                    if let Some((path, ..)) = self.results.get(index) {
                        self.open(path.clone());
                    }
                }
                Page::Queue => {
                    if let Some(path) = self.session.queue.upcoming().get(index).cloned()
                        && self.activate(&path, Duration::ZERO)
                    {
                        self.session.queue.remove_upcoming(index);
                        self.session.queue.play_now(path);
                        self.queue_cursor = None;
                    }
                }
            }
        }
        moved
    }

    fn library_page(&mut self, ui: &mut egui::Ui, reveal: bool) {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 120.0).max(70.0);
            if ui
                .add_sized(
                    [width, 34.0],
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Title, artist or album")
                        .vertical_align(egui::Align::Center)
                        .margin(egui::Margin::symmetric(10, 0)),
                )
                .changed()
            {
                self.search();
            }
            let add_folder = ui.scope(|ui| {
                warm_button_style(ui);
                ui.add_enabled(
                    self.picker.is_none(),
                    Button::new("Add folder…")
                        .min_size(egui::vec2(108.0, 34.0))
                        .corner_radius(5),
                )
            });
            if add_folder.inner.clicked() {
                self.pick_folder(ui.ctx());
            }
        });
        if let Some(warning) = self.library.warning() {
            ui.add(egui::Label::new(warning).truncate())
                .on_hover_text(warning);
        }
        if self.results.is_empty() {
            ui.add_space(12.0);
            ui.label(if self.session.folders.is_empty() {
                "Add a folder to search your collection."
            } else if self.query.is_empty() {
                "No supported audio files in the library yet."
            } else {
                "No matching tracks."
            });
        }
        ui.add_space(8.0);
        let mut choice = None;
        let row_height = TRACK_ROW_HEIGHT;
        let area = ScrollArea::vertical().id_salt("library");
        let scroll = area.show_rows(ui, row_height, self.results.len(), |ui, rows| {
            let visible = thumbnail_rows(
                rows.clone(),
                ui.cursor().min.y,
                row_height,
                ui.spacing().item_spacing.y,
                ui.clip_rect().y_range(),
            );
            self.thumbnails.update(
                ui.ctx(),
                visible.map(|index| self.results[index].0.as_path()),
            );
            for index in rows {
                let (path, title, subtitle) = &self.results[index];
                let active = self.session.queue.current() == Some(path.as_path());
                let width = ui.available_width();
                let gutter = ui.spacing().scroll.bar_inner_margin;
                if active || self.library_cursor == Some(index) {
                    let row = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::vec2((width - gutter).max(0.0), row_height),
                    );
                    if active {
                        ui.painter().rect_filled(row, 6, ACTIVE_ROW);
                    }
                    if self.library_cursor == Some(index) {
                        paint_list_cursor(ui, row);
                    }
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(width, row_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(width);
                        ui.add_space(8.0);
                        self.thumbnails.show(ui, path, TRACK_ROW_ICON_SIZE);
                        let metadata_width = (ui.available_width() - 88.0 - gutter).max(30.0);
                        row_metadata(
                            ui,
                            metadata_width,
                            title,
                            subtitle,
                            if active { ACCENT } else { TEXT_PRIMARY },
                            self.glass.secondary_text_color(),
                        );
                        if transport_style::button(ui, Icon::PlayTrack, TRACK_ROW_ICON_SIZE, true)
                            .clicked()
                        {
                            choice = Some((TrackAction::Play, path.clone()));
                        }
                        if transport_style::button(ui, Icon::Enqueue, TRACK_ROW_ICON_SIZE, true)
                            .clicked()
                        {
                            choice = Some((TrackAction::Queue, path.clone()));
                        }
                    },
                );
            }
        });
        if reveal && let Some(index) = self.library_cursor {
            queue_view::reveal_selection(ui, &scroll, index);
        }
        match choice {
            Some((TrackAction::Play, path)) => self.open(path),
            Some((TrackAction::Queue, path)) => {
                self.queue_rows.enqueue(&mut self.session.queue, path);
            }
            _ => {}
        }
    }

    fn render(&mut self, ctx: &Context) {
        self.apply_picker();
        if self.library.refresh() {
            self.search();
        }
        if self.loaded
            && !self.audio.is_paused()
            && self.audio.finished()
            && !self.advance_after_track(AdvanceMode::Immediate)
        {
            self.audio.stop();
            self.loaded = false;
            self.session.position_ms = 0;
            self.preview_seek = None;
        }
        #[cfg(target_os = "linux")]
        self.drain_mpris(ctx);
        self.updates.poll();
        if self.loaded && !self.audio.is_paused() {
            ctx.request_repaint_after(Duration::from_millis(80));
        } else if !self.session.folders.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .fill(if self.glass.active {
                        WINDOW_BG.gamma_multiply_u8(GLASS_OPACITY)
                    } else {
                        WINDOW_BG
                    })
                    .inner_margin(16),
            )
            .show(ctx, |ui| {
                library_style(ui);
                let size = ui.available_size();
                let gap = 24.0;
                let right = (size.x * 0.43).clamp(246.0, 320.0);
                let left = (size.x - right - gap).max(140.0);
                let start = ui.cursor().min;
                ui.painter().vline(
                    start.x + left + gap / 2.0,
                    (start.y + 8.0)..=(start.y + size.y - 8.0),
                    egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(83, 57, 48)),
                );
                ui.spacing_mut().item_spacing.x = gap;
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(left, size.y),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(left);
                            ui.spacing_mut().item_spacing.x = 8.0;
                            centered_row(ui, left, 44.0, |ui| {
                                self.artwork.show_logo(ui, 29.0);
                                ui.heading(
                                    egui::RichText::new(APP_NAME)
                                        .size(30.0)
                                        .family(display_font())
                                        .color(TEXT_PRIMARY),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| self.options_menu(ui),
                                );
                            });
                            ui.add_space(7.0);
                            let (library_tab, queue_tab) = egui::Frame::new()
                                .fill(CONTROL_SURFACE)
                                .corner_radius(7)
                                .inner_margin(3)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        page_tab_style(ui);
                                        let library =
                                            page_tab(ui, self.page == Page::Library, "Library");
                                        let queue = page_tab(
                                            ui,
                                            self.page == Page::Queue,
                                            format!(
                                                "Queue ({})",
                                                self.session.queue.upcoming().len()
                                            ),
                                        );
                                        if library.clicked() {
                                            self.page = Page::Library;
                                        }
                                        if queue.clicked() {
                                            self.page = Page::Queue;
                                        }
                                        (library.id, queue.id)
                                    })
                                    .inner
                                })
                                .inner;
                            ui.add_space(9.0);
                            let active_tab = match self.page {
                                Page::Library => library_tab,
                                Page::Queue => queue_tab,
                            };
                            let reveal = self.keyboard_shortcuts(ui, active_tab);
                            match self.page {
                                Page::Library => {
                                    self.queue_rows.hide();
                                    self.library_page(ui, reveal);
                                }
                                Page::Queue => {
                                    self.queue_rows.select(self.queue_cursor, reveal);
                                    self.queue_rows.show(
                                        ui,
                                        queue_tab,
                                        &mut self.session.queue,
                                        self.library.tracks(),
                                        &mut self.thumbnails,
                                        self.glass.secondary_text_color(),
                                    );
                                }
                            }
                        },
                    );
                    ui.allocate_ui_with_layout(
                        egui::vec2(right, size.y),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            egui::Frame::new().inner_margin(12).show(ui, |ui| {
                                ui.set_width(right - 24.0);
                                ui.set_min_height(size.y - 24.0);
                                ui.spacing_mut().item_spacing.x = 8.0;
                                self.controls(ui);
                                if let Some(status) = &self.status {
                                    ui.add_space(12.0);
                                    ui.add(
                                        egui::Label::new(status.lines().next().unwrap_or_default())
                                            .truncate(),
                                    )
                                    .on_hover_text(status);
                                }
                            });
                        },
                    );
                });
            });
        self.confirm_clear_library(ctx);
        self.show_about(ctx);
        if self.session.crossfade
            && self.loaded
            && self.preview_seek.is_none()
            && !self.audio.is_paused()
            && !self.audio.finished()
        {
            let position = self.audio.position();
            if position > self.playback_start
                && self.audio.duration().is_some_and(|duration| {
                    let remaining = duration.saturating_sub(position);
                    !remaining.is_zero() && remaining <= CROSSFADE_DURATION
                })
                && self.advance_after_track(AdvanceMode::Crossfade)
            {
                ctx.request_repaint();
            }
        }
    }
}

impl eframe::App for Player {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.render(ctx);
        if let Some(backdrop) = &self.backdrop {
            self.glass
                .sync(ctx, self.session.frosted_glass, |requested| {
                    backdrop.apply(frame, requested)
                });
        }
        #[cfg(target_os = "linux")]
        if let Some(service) = &self.mpris {
            service.publish(self.mpris_snapshot());
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        if self.glass.active {
            [0.0; 4]
        } else {
            WINDOW_BG.to_normalized_gamma_f32()
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.session.position_ms = self.position().as_millis().min(u64::MAX.into()) as u64;
        if let Some(path) = &self.session_path
            && let Err(error) = self.session.save(path)
        {
            eprintln!("Could not save session: {error}");
        }
    }
}

const WINDOW_BG: egui::Color32 = egui::Color32::from_rgb(20, 12, 9);
const CONTROL_SURFACE: egui::Color32 = egui::Color32::from_rgb(55, 38, 33);
const ACTIVE_ROW: egui::Color32 = egui::Color32::from_rgb(43, 24, 19);
const MUTED: egui::Color32 = egui::Color32::from_rgb(209, 170, 160);
const GLASS_MUTED: egui::Color32 = egui::Color32::from_rgb(245, 223, 218);
const GLASS_OPACITY: u8 = 153;
const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(253, 237, 235);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(225, 93, 51); // Flame Pea 400
const TAB_SELECTED: egui::Color32 = egui::Color32::from_rgb(92, 34, 15); // Flame Pea 800
const WARM_HOVER: egui::Color32 = egui::Color32::from_rgb(73, 53, 45);
const TRACK_ROW_HEIGHT: f32 = 50.0;
const TRACK_ROW_ICON_SIZE: f32 = 34.0;

fn display_font() -> egui::FontFamily {
    egui::FontFamily::Name("Display".into())
}

fn install_display_font(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    let name = "Ubuntu Bold".to_owned();
    fonts.font_data.insert(
        name.clone(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/Ubuntu-Bold.ttf"
        ))),
    );
    let mut family = vec![name];
    family.extend(
        fonts.families[&egui::FontFamily::Proportional]
            .iter()
            .cloned(),
    );
    fonts.families.insert(display_font(), family);
    ctx.set_fonts(fonts);
}

fn warm_style(ui: &mut egui::Ui) {
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_fill = CONTROL_SURFACE;
    visuals.extreme_bg_color = ACTIVE_ROW;
    visuals.selection.bg_fill = WARM_HOVER;
    visuals.selection.stroke.color = TEXT_PRIMARY;
    *ui.visuals_mut() = visuals;
}

fn warm_button_style(ui: &mut egui::Ui) {
    let widgets = &mut ui.visuals_mut().widgets;
    for (state, fill) in [
        (&mut widgets.noninteractive, CONTROL_SURFACE),
        (&mut widgets.inactive, egui::Color32::from_rgb(83, 57, 48)),
        (&mut widgets.hovered, egui::Color32::from_rgb(98, 69, 56)),
        (&mut widgets.active, TAB_SELECTED),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.fg_stroke.color = TEXT_PRIMARY;
    }
}

fn page_tab_style(ui: &mut egui::Ui) {
    let visuals = ui.visuals_mut();
    visuals.override_text_color = None;
    visuals.selection.bg_fill = TAB_SELECTED;
    visuals.selection.stroke.color = TEXT_PRIMARY;

    let widgets = &mut visuals.widgets;
    widgets.inactive.fg_stroke.color = MUTED;
    widgets.hovered.fg_stroke.color = TEXT_PRIMARY;
    widgets.hovered.weak_bg_fill = WARM_HOVER;
    widgets.hovered.bg_stroke = egui::Stroke::NONE;
    widgets.hovered.expansion = 0.0;
    widgets.active.fg_stroke.color = TEXT_PRIMARY;
    widgets.active.weak_bg_fill = widgets.hovered.weak_bg_fill;
    widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    widgets.active.expansion = 0.0;
}

fn page_tab(
    ui: &mut egui::Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    let response = ui.add(
        Button::selectable(selected, text)
            .min_size(egui::vec2(96.0, 30.0))
            .corner_radius(5),
    );
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_toggled(if selected {
            egui::accesskit::Toggled::True
        } else {
            egui::accesskit::Toggled::False
        });
    });
    if selected {
        let center = egui::pos2(response.rect.center().x, response.rect.bottom() - 4.0);
        ui.painter().rect_filled(
            egui::Rect::from_center_size(center, egui::vec2(12.0, 2.0)),
            1,
            ACCENT,
        );
    }
    response
}

fn library_style(ui: &mut egui::Ui) {
    warm_style(ui);
    let widgets = &mut ui.visuals_mut().widgets;
    for state in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        state.corner_radius = egui::CornerRadius::same(5);
    }
    let spacing = ui.spacing_mut();
    spacing.interact_size.y = 23.0;
    spacing.scroll = egui::style::ScrollStyle::solid();
}

fn paint_list_cursor(ui: &egui::Ui, rect: egui::Rect) {
    ui.painter().rect_stroke(
        rect.shrink(1.0),
        6,
        egui::Stroke::new(1.5_f32, TEXT_PRIMARY),
        egui::StrokeKind::Inside,
    );
}

fn thumbnail_rows(
    rows: std::ops::Range<usize>,
    top: f32,
    row_height: f32,
    spacing: f32,
    clip: egui::Rangef,
) -> impl Iterator<Item = usize> {
    // show_rows includes an extra row below the viewport for painting/scrolling.
    // Thumbnails only need rows that actually intersect the painted area.
    rows.enumerate().filter_map(move |(offset, index)| {
        let row_top = top + offset as f32 * (row_height + spacing);
        (row_top < clip.max && row_top + row_height > clip.min).then_some(index)
    })
}

fn centered_row(ui: &mut egui::Ui, width: f32, height: f32, contents: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width.min(ui.available_width()), height),
        egui::Layout::left_to_right(egui::Align::Center),
        contents,
    );
}

fn row_subtitle(track: &Track) -> &str {
    if track.artist.is_empty() {
        &track.album
    } else {
        &track.artist
    }
}

fn row_metadata(
    ui: &mut egui::Ui,
    width: f32,
    title: &str,
    subtitle: &str,
    color: egui::Color32,
    subtitle_color: egui::Color32,
) {
    let height = if subtitle.is_empty() { 18.0 } else { 34.0 };
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(track_label(
                egui::RichText::new(title)
                    .size(15.5)
                    .family(display_font())
                    .color(color),
            ));
            if !subtitle.is_empty() {
                ui.add(track_label(
                    egui::RichText::new(subtitle)
                        .size(12.5)
                        .color(subtitle_color),
                ));
            }
        },
    );
}

fn track_label(text: impl Into<egui::WidgetText>) -> egui::Label {
    egui::Label::new(text)
        .truncate()
        .show_tooltip_when_elided(false)
}

fn track_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn clock(time: Duration) -> String {
    format!("{}:{:02}", time.as_secs() / 60, time.as_secs() % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view_context() -> Context {
        let ctx = Context::default();
        install_display_font(&ctx);
        ctx
    }

    #[test]
    fn startup_options_keep_default_vsync_without_wayland() {
        assert_eq!(
            startup_options(None, None, false).vsync,
            eframe::NativeOptions::default().vsync
        );
    }

    #[test]
    fn startup_options_keep_default_vsync_with_empty_wayland_variables() {
        let default_vsync = eframe::NativeOptions::default().vsync;
        for (display, socket) in [(Some(""), None), (None, Some("")), (Some(""), Some(""))] {
            assert_eq!(startup_options(display, socket, false).vsync, default_vsync);
        }
    }

    #[test]
    fn startup_options_disable_vsync_only_on_linux_with_wayland_display() {
        let expected = !cfg!(target_os = "linux") && eframe::NativeOptions::default().vsync;
        for socket in [None, Some("")] {
            assert_eq!(
                startup_options(Some("wayland-0"), socket, false).vsync,
                expected
            );
        }
    }

    #[test]
    fn startup_options_disable_vsync_only_on_linux_with_wayland_socket() {
        let expected = !cfg!(target_os = "linux") && eframe::NativeOptions::default().vsync;
        for display in [None, Some("")] {
            assert_eq!(startup_options(display, Some("3"), false).vsync, expected);
        }
    }

    #[test]
    fn frosted_glass_native_capability_controls_viewport_alpha_not_vsync() {
        for (display, socket) in [(None, None), (Some("wayland-0"), None), (None, Some("3"))] {
            let opaque = startup_options(display, socket, false);
            let alpha = startup_options(display, socket, true);
            assert!(!opaque.viewport.transparent.unwrap_or(false));
            assert_eq!(alpha.viewport.transparent, Some(true));
            assert_eq!(alpha.vsync, opaque.vsync);
        }
    }

    #[test]
    fn main_viewport_is_a_compact_window() {
        let viewport = startup_options(None, None, false).viewport;
        assert_eq!(viewport.inner_size, Some(egui::vec2(760.0, 520.0)));
        assert_eq!(viewport.fullscreen, Some(false));
        assert_eq!(viewport.maximized, Some(false));
        assert_eq!(viewport.resizable, Some(false));
        assert_eq!(viewport.title.as_deref(), Some("C60"));
        assert_eq!(viewport.app_id.as_deref(), Some("c60"));
        let icon = viewport.icon.expect("a C60 window icon");
        assert_eq!((icon.width, icon.height), (256, 256));
        let label_pixel = (130 * icon.width as usize + 105) * 4;
        assert_eq!(
            &icon.rgba[label_pixel..label_pixel + 4],
            &[225, 93, 51, 255]
        );
        let record_pixel = (70 * icon.width as usize + 128) * 4;
        assert_eq!(
            &icon.rgba[record_pixel..record_pixel + 4],
            &[253, 237, 235, 255]
        );
        assert_eq!(&icon.rgba[(8 * 256 + 128) * 4..][..4], &[20, 12, 9, 255]);
    }

    fn player_frame(player: &mut Player, ctx: &Context, input: egui::RawInput) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 520.0),
                )),
                ..input
            },
            |ctx| player.render(ctx),
        )
    }

    fn painted_text(output: &egui::FullOutput) -> Vec<&egui::epaint::TextShape> {
        fn append<'a>(shape: &'a egui::epaint::Shape, text: &mut Vec<&'a egui::epaint::TextShape>) {
            match shape {
                egui::epaint::Shape::Text(shape) => text.push(shape),
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        append(shape, text);
                    }
                }
                _ => {}
            }
        }

        let mut text = Vec::new();
        for shape in &output.shapes {
            append(&shape.shape, &mut text);
        }
        text
    }

    fn frame(
        player: &mut Player,
        ctx: &Context,
        input: egui::RawInput,
    ) -> std::collections::BTreeMap<String, egui::Pos2> {
        painted_text(&player_frame(player, ctx, input))
            .into_iter()
            .map(|text| {
                (
                    text.galley.job.text.clone(),
                    text.visual_bounding_rect().center(),
                )
            })
            .collect()
    }

    #[test]
    fn hovering_track_title_and_controls_does_not_show_tooltips() {
        let track = "A long track title that cannot fit in the playback panel.mp3";
        let queued =
            "An upcoming track with a filename that cannot fit beside the queue buttons.mp3";
        let title = "The library row cannot fit this long track title at its normal column width";
        let artist = "A very long artist credit that cannot fit on one line in the library row";
        let mut tooltips = Vec::new();
        for (page, target, elided) in [
            (Page::Library, track, true),
            (Page::Library, title, true),
            (Page::Library, artist, true),
            (Page::Library, "Shuffle", false),
            (Page::Library, "Play", false),
            (Page::Library, "Options", false),
            (Page::Queue, queued, true),
        ] {
            let mut player = Player::new(None, None);
            player.session.queue.play_now(track.into());
            player.session.queue.enqueue(queued.into());
            player.results = vec![(queued.into(), title.into(), artist.into())];
            player.page = page;
            let ctx = view_context();
            let initial = player_frame(&mut player, &ctx, egui::RawInput::default());
            let text = painted_text(&initial);
            let label = text
                .iter()
                .find(|text| text.galley.text() == target)
                .unwrap_or_else(|| panic!("missing hover target {target}"));
            assert_eq!(label.galley.elided, elided, "elision of {target}");
            let position = label.visual_bounding_rect().center();

            // Move once, then hold the pointer still past the delay and popup sizing pass.
            let mut max_extra_labels = 0;
            for tick in 1..=12 {
                let hovered = player_frame(
                    &mut player,
                    &ctx,
                    egui::RawInput {
                        time: Some(f64::from(tick) / 10.0),
                        events: if tick == 1 {
                            vec![egui::Event::PointerMoved(position)]
                        } else {
                            Vec::new()
                        },
                        ..Default::default()
                    },
                );
                let extra_labels = painted_text(&hovered).len().saturating_sub(text.len());
                max_extra_labels = max_extra_labels.max(extra_labels);
            }
            if max_extra_labels > 0 {
                tooltips.push((target, max_extra_labels));
            }
        }
        assert!(
            tooltips.is_empty(),
            "extra labels painted on hover: {tooltips:?}"
        );
    }

    #[test]
    fn transport_is_ordered_around_a_rounded_square_play_pause_button() {
        let dir = tempfile::tempdir().unwrap();
        let track = copied_track(dir.path(), "now-playing.mp3");
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        player.open(track);
        let ctx = view_context();
        ctx.set_visuals(egui::Visuals::dark());
        let mut first = None;
        for paused in [true, false] {
            if paused {
                player.audio.pause();
            } else {
                player.audio.play();
            }
            let view = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 520.0),
                    )),
                    ..Default::default()
                },
                |ctx| player.render(ctx),
            );
            let button = view
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Rect(rect)
                        if rect.fill == ACCENT
                            && rect.rect.width() >= 60.0
                            && rect.rect.height() >= 56.0 =>
                    {
                        Some(rect)
                    }
                    _ => None,
                })
                .expect("the same rounded square button in both playback states");
            assert!((6..=10).contains(&button.corner_radius.nw));
            assert!((510.0..690.0).contains(&button.rect.center().x));
            assert!((200.0..480.0).contains(&button.rect.center().y));
            if let Some(previous) = first {
                assert_eq!(previous, button.rect);
            }
            first = Some(button.rect);
            let labels = frame(&mut player, &ctx, egui::RawInput::default());
            let order = [
                "Shuffle",
                "Previous",
                if paused { "Play" } else { "Pause" },
                "Next",
                "Repeat",
            ];
            for pair in order.windows(2) {
                assert!(labels[pair[0]].x < labels[pair[1]].x);
                assert!((labels[pair[0]].y - labels[pair[1]].y).abs() < 1.0);
            }
        }
    }

    #[test]
    fn palette_uses_warm_surfaces_and_keeps_the_original_accent() {
        let mut player = Player::new(None, None);
        let ctx = view_context();
        frame(&mut player, &ctx, egui::RawInput::default());
        player.results = vec![
            ("active.mp3".into(), "Active track".into(), "Artist".into()),
            ("other.mp3".into(), "Other track".into(), String::new()),
        ];
        player.session.queue.play_now("active.mp3".into());
        let view = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 520.0),
                )),
                ..Default::default()
            },
            |ctx| player.render(ctx),
        );
        let fill_count = |rgb: (u8, u8, u8)| {
            view.shapes
                .iter()
                .filter(|shape| {
                    matches!(&shape.shape, egui::epaint::Shape::Rect(rect)
                if rect.fill == egui::Color32::from_rgb(rgb.0, rgb.1, rgb.2))
                })
                .count()
        };
        assert!(fill_count((20, 12, 9)) >= 1, "dark warm window background");
        assert!(fill_count((55, 38, 33)) >= 1, "warmer tab group surface");
        assert!(view.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Rect(rect)
                if rect.fill == egui::Color32::from_rgb(43, 24, 19)
                    && rect.rect.width() > 300.0 && rect.corner_radius.nw <= 6)));
        assert!(view.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Text(text) if text.galley.job.text == APP_NAME
                && text.galley.job.sections.iter().all(|section| section.format.font_id.size <= 30.0))));
        assert_eq!(
            view.shapes
                .iter()
                .filter(|shape| {
                    matches!(&shape.shape, egui::epaint::Shape::Circle(circle)
                if circle.fill == egui::Color32::from_rgb(225, 93, 51) && circle.radius <= 4.0)
                })
                .count(),
            0
        );
        assert!(view.shapes.iter().any(|shape| {
            let egui::epaint::Shape::Text(text) = &shape.shape else {
                return false;
            };
            let color = text.override_text_color.or_else(|| {
                text.galley.job.sections.first().map(|section| {
                    let color = section.format.color;
                    if color == egui::Color32::PLACEHOLDER {
                        text.fallback_color
                    } else {
                        color
                    }
                })
            });
            text.galley.job.text == "Active track"
                && color == Some(egui::Color32::from_rgb(225, 93, 51))
        }));
    }

    #[test]
    fn library_scrollbar_is_outside_the_active_row_and_its_buttons() {
        let ctx = view_context();
        let mut player = Player::new(None, None);
        frame(&mut player, &ctx, egui::RawInput::default());
        player.results = (0..40)
            .map(|i| {
                (
                    format!("{i}.mp3").into(),
                    format!("Track {i}"),
                    String::new(),
                )
            })
            .collect();
        player.session.queue.play_now("0.mp3".into());
        for time in [0.1, 0.25, 0.5] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 520.0),
                    )),
                    events: vec![egui::Event::PointerMoved(egui::pos2(412.0, 240.0))],
                    ..Default::default()
                },
                |ctx| player.render(ctx),
            );
        }
        let output = ctx.run(
            egui::RawInput {
                time: Some(0.8),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 520.0),
                )),
                ..Default::default()
            },
            |ctx| player.render(ctx),
        );
        let rects = || {
            output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Rect(rect) => Some(rect),
                _ => None,
            })
        };
        let row = rects()
            .find(|r| r.fill == ACTIVE_ROW && r.rect.width() > 300.0 && r.rect.height() >= 48.0)
            .unwrap();
        let track = rects()
            .find(|r| {
                (2.0..=16.0).contains(&r.rect.width())
                    && r.rect.height() > 180.0
                    && (380.0..430.0).contains(&r.rect.left())
            })
            .expect("visible library scrollbar track");

        assert!(
            row.rect.right() + 3.0 <= track.rect.left(),
            "row {:?} overlaps scrollbar {:?}",
            row.rect,
            track.rect
        );
    }

    #[test]
    fn thumbnail_schedule_excludes_overscan_and_includes_visible_partial_rows() {
        let clip = egui::Rangef::new(162.0, 507.0);
        assert_eq!(
            thumbnail_rows(0..8, 162.0, 50.0, 3.0, clip).collect::<Vec<_>>(),
            (0..7).collect::<Vec<_>>()
        );
        assert_eq!(
            thumbnail_rows(10..15, 100.0, 50.0, 3.0, egui::Rangef::new(162.0, 260.0))
                .collect::<Vec<_>>(),
            vec![11, 12, 13]
        );
    }

    #[test]
    fn header_search_and_volume_keep_their_visual_alignment() {
        let ctx = view_context();
        ctx.enable_accesskit();
        let mut player = Player::new(None, None);
        let view = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 520.0),
                )),
                ..Default::default()
            },
            |ctx| player.render(ctx),
        );
        let text_center = |label| {
            view.shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) if text.galley.job.text == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("visible text")
        };
        assert!(view.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Text(text) if text.galley.job.text == APP_NAME
                && text.galley.job.sections.first().is_some_and(|s| s.format.font_id.size == 30.0))));
        let logo = view
            .shapes
            .iter()
            .find_map(|shape| {
                let textured = match &shape.shape {
                    egui::epaint::Shape::Mesh(mesh) => {
                        mesh.texture_id != egui::TextureId::default()
                    }
                    egui::epaint::Shape::Rect(rect) => {
                        rect.fill_texture_id() != egui::TextureId::default()
                    }
                    _ => false,
                };
                let rect = shape.shape.visual_bounding_rect();
                (textured && rect.left() < 30.0 && rect.right() < 60.0 && rect.center().y < 65.0)
                    .then_some(rect)
            })
            .expect("header logo");
        let search = view
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Rect(rect)
                    if rect.rect.left() < 25.0
                        && rect.rect.width() > 220.0
                        && (30.0..40.0).contains(&rect.rect.height())
                        && (110.0..170.0).contains(&rect.rect.center().y) =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("search field");
        let volume = view
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::Slider && node.label() == Some("Volume")
            })
            .and_then(|(_, node)| node.bounds())
            .expect("volume slider");
        let deltas = [
            (logo.center().y - text_center(APP_NAME).y).abs(),
            (search.center().y - text_center("Title, artist or album").y).abs(),
        ];
        assert!(
            deltas[0] <= 2.0 && deltas[1] <= 2.0 && volume.y1 <= 484.0,
            "logo/search offset {deltas:?}; volume bottom {}",
            volume.y1
        );
    }

    #[test]
    fn a_fine_divider_replaces_the_playback_card() {
        let ctx = view_context();
        let mut player = Player::new(None, None);
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 520.0),
                )),
                ..Default::default()
            },
            |ctx| player.render(ctx),
        );
        assert!(frame.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::LineSegment { points, stroke }
            if points[0].x == points[1].x && (388.0..441.0).contains(&points[0].x)
                && (points[1].y - points[0].y).abs() > 430.0 && stroke.width <= 1.0)));
        assert!(!frame.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Rect(rect) if rect.fill == CONTROL_SURFACE && rect.rect.height() > 380.0)));
    }

    #[test]
    fn control_polish_tabs_mark_selection_and_keep_keyboard_focus() {
        use egui::accesskit::{Role, Toggled};

        let ctx = view_context();
        ctx.enable_accesskit();
        let mut player = Player::new(None, None);
        let draw = |player: &mut Player, key: Option<egui::Key>| {
            player_frame(
                player,
                &ctx,
                egui::RawInput {
                    events: key
                        .into_iter()
                        .map(|key| egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        })
                        .collect(),
                    ..Default::default()
                },
            )
        };
        let tab = |output: &egui::FullOutput, label| {
            let update = output.platform_output.accesskit_update.as_ref().unwrap();
            let (id, node) = update
                .nodes
                .iter()
                .find(|(_, node)| node.role() == Role::Button && node.label() == Some(label))
                .expect("accessible page tab");
            let bounds = node.bounds().expect("page tab bounds");
            let rect = egui::Rect::from_min_max(
                egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
            );
            (*id == update.focus, node.toggled(), rect)
        };
        let mut output = draw(&mut player, None);
        for [selected, inactive] in [["Library", "Queue (0)"], ["Queue (0)", "Library"]] {
            let tab_text = |label| {
                painted_text(&output)
                    .into_iter()
                    .find(|text| text.galley.text() == label)
                    .expect("painted page tab label")
            };
            let rects = || {
                output.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Rect(rect) => Some(rect),
                    _ => None,
                })
            };
            let text = tab_text(selected);
            let face = rects()
                .find(|rect| {
                    rect.fill == egui::Color32::from_rgb(92, 34, 15)
                        && rect.rect.contains(text.visual_bounding_rect().center())
                })
                .expect("selected tab has a dark warm face");
            assert!(face.corner_radius.nw >= 4);
            assert_eq!(
                text.override_text_color.unwrap_or(text.fallback_color),
                TEXT_PRIMARY
            );
            let text = tab_text(inactive);
            assert_eq!(
                text.override_text_color.unwrap_or(text.fallback_color),
                MUTED
            );

            let (focused, toggled, selected_rect) = tab(&output, selected);
            let (_, inactive_toggled, inactive_rect) = tab(&output, inactive);
            assert_eq!(toggled, Some(Toggled::True));
            assert_eq!(inactive_toggled, Some(Toggled::False));
            let markers: Vec<_> = rects()
                .filter(|rect| {
                    rect.fill == ACCENT
                        && selected_rect.union(inactive_rect).contains_rect(rect.rect)
                })
                .collect();
            assert_eq!(markers.len(), 1);
            let marker = markers[0];
            assert!(marker.corner_radius.nw > 0 && marker.rect.height() <= 3.0);
            assert!((marker.rect.center().x - selected_rect.center().x).abs() < 1.0);
            assert!(marker.rect.top() > tab_text(selected).visual_bounding_rect().bottom());

            if selected == "Library" {
                for _ in 0..4 {
                    output = draw(&mut player, Some(egui::Key::Tab));
                    if tab(&output, inactive).0 {
                        break;
                    }
                }
                let (focused, toggled, rect) = tab(&output, inactive);
                assert!(focused, "Tab reaches the inactive Queue button");
                assert_eq!(toggled, Some(Toggled::False));
                assert!(
                    output.shapes.iter().any(|shape| matches!(&shape.shape,
                        egui::epaint::Shape::Rect(face) if face.stroke.color == TEXT_PRIMARY
                            && face.rect.contains(rect.center())
                            && face.rect.width() <= rect.width() + 1.0
                    )),
                    "keyboard focus has a separate neutral outline"
                );
                draw(&mut player, Some(egui::Key::Enter));
                output = draw(&mut player, None);
                assert!(
                    player.page == Page::Queue,
                    "Enter activates the focused tab"
                );
            } else {
                assert!(focused, "selection does not drop keyboard focus");
            }
        }
    }

    #[test]
    fn library_and_playback_controls_stay_in_separate_columns() {
        let ctx = view_context();
        let mut player = Player::new(None, None);
        player.session.queue.play_now("current.mp3".into());
        player.session.queue.enqueue("upcoming.mp3".into());
        for (page, expected) in [
            (Page::Library, "Add a folder to search your collection."),
            (Page::Queue, "upcoming.mp3"),
        ] {
            player.page = page;
            let rendered = frame(&mut player, &ctx, egui::RawInput::default());
            for label in [
                "current.mp3",
                APP_NAME,
                "Play",
                "Next",
                "Library",
                "Queue (1)",
                expected,
            ] {
                assert!(
                    rendered.contains_key(label),
                    "{label} missing from {rendered:?}"
                );
            }
            assert!(rendered[APP_NAME].y < rendered["Library"].y);
            assert!(rendered[expected].x < 410.0);
            assert!(rendered["current.mp3"].x > 430.0);
            assert!(rendered["Next"].x > 470.0);
            assert!(rendered["Next"].y > rendered["current.mp3"].y);
            assert!(!rendered.contains_key("Open MP3…"));
            assert!(!rendered.contains_key("Add MP3 to queue…"));
            if player.page == Page::Library {
                assert!(rendered.contains_key("Add folder…"));
            }
        }
    }

    fn copied_track(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, include_bytes!("../tests/fixtures/audio-test.mp3")).unwrap();
        path
    }

    #[test]
    fn dropping_an_mp3_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = copied_track(dir.path(), "dropped.mp3");
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let labels = frame(
            &mut player,
            &view_context(),
            egui::RawInput {
                dropped_files: vec![egui::DroppedFile {
                    path: Some(path),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        assert!(player.session.queue.current().is_none());
        assert!(player.session.queue.upcoming().is_empty());
        assert!(!player.loaded);
        assert!(!labels.contains_key("Or drop one MP3 here to play it."));
    }

    #[test]
    fn queue_refinement_matches_library_rows_and_shows_unindexed_filenames() {
        use id3::TagLike as _;

        let dir = tempfile::tempdir().unwrap();
        let paths = ["a.mp3", "b.mp3"].map(|name| copied_track(dir.path(), name));
        let mut tag = id3::Tag::new();
        tag.set_title("Indexed title");
        tag.set_artist("Indexed artist");
        tag.write_to_path(&paths[0], id3::Version::Id3v24).unwrap();
        let mut player = Player::new(None, None);
        player.library.set_folders(vec![dir.path().to_path_buf()]);
        let ctx = view_context();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let library = loop {
            let labels = frame(&mut player, &ctx, egui::RawInput::default());
            if labels.contains_key("b") {
                break labels;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "library did not index"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        for path in paths.into_iter().chain(["Outside library.mp3".into()]) {
            player.session.queue.enqueue(path);
        }
        click_button(&mut player, &ctx, "Queue (3)");
        let queue = frame(&mut player, &ctx, egui::RawInput::default());
        let title = *queue.get("Indexed title").expect("indexed title in queue");
        let artist = queue["Indexed artist"];
        assert!(
            title.x > library["Indexed title"].x,
            "leave room for the queue grab handle"
        );
        let library_title_y = library["Indexed title"].y;
        assert!((artist.y - title.y - (library["Indexed artist"].y - library_title_y)).abs() < 1.0);
        assert!((queue["b"].y - title.y - (library["b"].y - library_title_y)).abs() < 1.0);
        assert!(queue["Outside library.mp3"].y > queue["b"].y);
    }

    fn queue_text(output: &egui::FullOutput, label: &str) -> Vec<egui::Pos2> {
        let mut positions: Vec<_> = painted_text(output)
            .into_iter()
            .filter(|text| text.galley.text() == label)
            .map(|text| text.visual_bounding_rect().center())
            .collect();
        positions.sort_by(|a, b| a.y.total_cmp(&b.y));
        positions
    }

    struct QueueControl {
        id: egui::accesskit::NodeId,
        rect: egui::Rect,
    }

    fn queue_accesskit(output: &egui::FullOutput) -> &egui::accesskit::TreeUpdate {
        output.platform_output.accesskit_update.as_ref().unwrap()
    }

    fn queue_controls(output: &egui::FullOutput, label: &str) -> Vec<QueueControl> {
        let mut controls: Vec<_> = queue_accesskit(output)
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some(label))
            .map(|(id, node)| {
                let b = node.bounds().unwrap();
                QueueControl {
                    id: *id,
                    rect: egui::Rect::from_min_max(
                        egui::pos2(b.x0 as f32, b.y0 as f32),
                        egui::pos2(b.x1 as f32, b.y1 as f32),
                    ),
                }
            })
            .collect();
        controls.sort_by(|a, b| a.rect.top().total_cmp(&b.rect.top()));
        controls
    }

    fn queue_node_ids(output: &egui::FullOutput, label: &str) -> Vec<egui::accesskit::NodeId> {
        queue_controls(output, label)
            .into_iter()
            .map(|row| row.id)
            .collect()
    }

    fn queue_focus(output: &egui::FullOutput) -> egui::accesskit::NodeId {
        queue_accesskit(output).focus
    }

    fn queue_insertion(output: &egui::FullOutput) -> Option<(&egui::Rect, egui::Rect)> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Rect(line) if line.fill == ACCENT && line.rect.width() > 100.0 => {
                Some((&line.rect, shape.clip_rect))
            }
            _ => None,
        })
    }

    fn upcoming_is(player: &Player, order: &[&str]) {
        let actual: Vec<_> = player
            .session
            .queue
            .upcoming()
            .iter()
            .map(|path| track_name(path))
            .collect();
        assert_eq!(actual, order);
    }

    struct QueueUi {
        player: Player,
        ctx: Context,
        time: f64,
    }

    impl QueueUi {
        fn new(paths: &[&str]) -> Self {
            let mut player = Player::new(None, None);
            player.page = Page::Queue;
            player.session.queue.play_now("current.mp3".into());
            for path in paths {
                player.session.queue.enqueue((*path).into());
            }
            let ctx = view_context();
            ctx.enable_accesskit();
            Self {
                player,
                ctx,
                time: 0.0,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 1.0 / 30.0;
            player_frame(
                &mut self.player,
                &self.ctx,
                egui::RawInput {
                    time: Some(self.time),
                    events,
                    ..Default::default()
                },
            )
        }

        fn button(&mut self, pos: egui::Pos2, pressed: bool) -> egui::FullOutput {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ])
        }

        fn drag_from(
            &mut self,
            output: &egui::FullOutput,
            index: usize,
            target: egui::Pos2,
        ) -> egui::FullOutput {
            let controls = queue_controls(output, "Drag to reorder");
            let handle = controls
                .get(index)
                .expect("upcoming rows must expose grab handles");
            let grab = handle.rect.center();
            assert!(
                output.shapes.iter().any(|shape| matches!(
                    &shape.shape,
                    egui::Shape::Circle(dot)
                        if handle.rect.contains(dot.center) && dot.fill == TEXT_PRIMARY
                )),
                "idle handle must show a neutral grab glyph"
            );
            self.frame(vec![egui::Event::PointerMoved(grab)]);
            self.button(grab, true);
            self.frame(vec![egui::Event::PointerMoved(target)])
        }

        fn key(&mut self, key: egui::Key) -> egui::FullOutput {
            self.frame(
                [true, false]
                    .map(|pressed| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .to_vec(),
            )
        }

        fn focus(&mut self, target: egui::accesskit::NodeId) -> egui::FullOutput {
            for _ in 0..24 {
                let output = self.key(egui::Key::Tab);
                if queue_focus(&output) == target {
                    return output;
                }
            }
            panic!("Tab never reaches {target:?}");
        }
    }

    #[test]
    fn queue_drag_inserts_between_stationary_rows_and_keeps_duplicate_occurrence_ids() {
        let mut view = QueueUi::new(&["duplicate.mp3", "middle.mp3", "duplicate.mp3", "last.mp3"]);
        let before = view.frame(vec![]);
        let title = queue_text(&before, "last.mp3")[0];
        let destination = title - egui::vec2(0.0, 14.0);
        let moving = view.drag_from(&before, 0, destination);
        upcoming_is(
            &view.player,
            &["duplicate.mp3", "middle.mp3", "duplicate.mp3", "last.mp3"],
        );
        for label in ["duplicate.mp3", "middle.mp3", "last.mp3"] {
            assert_eq!(queue_text(&before, label), queue_text(&moving, label));
        }
        let (indicator, clip) = queue_insertion(&moving).expect("orange insertion marker");
        assert!(clip.contains_rect(*indicator));
        assert!(indicator.center().y > queue_text(&moving, "duplicate.mp3")[1].y);
        assert!(indicator.center().y < title.y);

        view.button(destination, false);
        upcoming_is(
            &view.player,
            &["middle.mp3", "duplicate.mp3", "duplicate.mp3", "last.mp3"],
        );
        let after = view.frame(vec![]);
        assert!(queue_insertion(&after).is_none());
        assert_eq!(queue_text(&after, "last.mp3"), [title]);
        assert_eq!(queue_text(&after, "Queue (4)").len(), 1);
        let original = queue_node_ids(&before, "Remove from queue");
        assert_eq!(
            queue_node_ids(&after, "Remove from queue"),
            [original[1], original[2], original[0], original[3]]
        );

        let front = queue_text(&after, "middle.mp3")[0] - egui::vec2(0.0, 12.0);
        view.drag_from(&after, 2, front);
        view.button(front, false);
        let after = view.frame(vec![]);
        upcoming_is(
            &view.player,
            &["duplicate.mp3", "middle.mp3", "duplicate.mp3", "last.mp3"],
        );
        assert_eq!(queue_node_ids(&after, "Remove from queue"), original);
        assert_eq!(
            view.player.session.queue.current(),
            Some(Path::new("current.mp3"))
        );
        // Remove still targets only the visible occurrence after a reorder.
        let buttons = queue_controls(&after, "Remove from queue");
        let first = buttons[0].rect.center();
        let other = buttons[2].rect.center();
        view.frame(vec![egui::Event::PointerMoved(first)]);
        view.button(first, true);
        view.button(other, false);
        let unchanged = view.frame(vec![]);
        assert_eq!(queue_node_ids(&unchanged, "Remove from queue"), original);

        view.button(other, true);
        view.button(other, false);
        let removed = view.frame(vec![]);
        assert_eq!(
            queue_node_ids(&removed, "Remove from queue"),
            [original[0], original[1], original[3]]
        );
        upcoming_is(&view.player, &["duplicate.mp3", "middle.mp3", "last.mp3"]);
        assert_eq!(queue_text(&removed, "Queue (3)").len(), 1);
    }

    #[test]
    fn queue_drag_cancel_and_outside_release_do_not_change_the_order_or_count() {
        for cancel in [Some(egui::Key::Escape), None] {
            let mut view = QueueUi::new(&["first.mp3", "second.mp3", "third.mp3"]);
            let before = view.frame(vec![]);
            let target = queue_text(&before, "third.mp3")[0] + egui::vec2(0.0, 14.0);
            let moving = view.drag_from(&before, 0, target);
            assert!(queue_insertion(&moving).is_some());
            let release = if let Some(key) = cancel {
                assert!(queue_insertion(&view.key(key)).is_none());
                target
            } else {
                let outside = egui::pos2(530.0, target.y);
                let output = view.frame(vec![egui::Event::PointerMoved(outside)]);
                assert!(queue_insertion(&output).is_none());
                outside
            };
            assert!(queue_insertion(&view.button(release, false)).is_none());
            let settled = view.frame(vec![]);
            upcoming_is(&view.player, &["first.mp3", "second.mp3", "third.mp3"]);
            assert_eq!(queue_text(&settled, "Queue (3)").len(), 1);
            assert_eq!(
                queue_node_ids(&settled, "Remove from queue"),
                queue_node_ids(&before, "Remove from queue")
            );
        }
    }

    #[test]
    fn queue_drag_cancels_if_upcoming_changes_before_release() {
        let mut view = QueueUi::new(&["first.mp3", "second.mp3", "third.mp3"]);
        let before = view.frame(vec![]);
        let target = queue_text(&before, "third.mp3")[0] + egui::vec2(0.0, 14.0);
        assert!(queue_insertion(&view.drag_from(&before, 0, target)).is_some());
        assert!(view.player.session.queue.move_upcoming(2, 1));
        assert!(queue_insertion(&view.button(target, false)).is_none());
        upcoming_is(&view.player, &["first.mp3", "third.mp3", "second.mp3"]);
        let after = view.frame(vec![]);
        assert_eq!(queue_text(&after, "Queue (3)").len(), 1);
        assert!(queue_text(&after, "third.mp3")[0].y < queue_text(&after, "second.mp3")[0].y);
    }

    #[test]
    fn queue_drag_cancels_when_playback_consumes_a_duplicate_head() {
        let dir = tempfile::tempdir().unwrap();
        let duplicate = copied_track(dir.path(), "duplicate.mp3");
        let mut view = QueueUi::new(&[]);
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        view.player.audio = Audio::with_mixer(mixer);
        for path in [duplicate.clone(), duplicate.clone(), "third.mp3".into()] {
            view.player.session.queue.enqueue(path);
        }
        let before = view.frame(vec![]);
        let target = queue_text(&before, "third.mp3")[0] + egui::vec2(0.0, 14.0);
        assert!(queue_insertion(&view.drag_from(&before, 1, target)).is_some());
        assert!(view.player.step(true));
        assert!(queue_insertion(&view.button(target, false)).is_none());
        let after = view.frame(vec![]);
        upcoming_is(&view.player, &["duplicate.mp3", "third.mp3"]);
        assert_eq!(
            view.player.session.queue.current(),
            Some(duplicate.as_path())
        );
        assert_eq!(queue_text(&after, "Queue (2)").len(), 1);
        assert_eq!(
            queue_node_ids(&after, "Remove from queue"),
            queue_node_ids(&before, "Remove from queue")[1..]
        );
    }

    #[test]
    fn queue_drag_scrolls_to_the_end_without_escaping_the_viewport() {
        let paths: Vec<_> = (0..20)
            .map(|index| format!("track-{index:02}.mp3"))
            .collect();
        let mut view = QueueUi::new(&paths.iter().map(String::as_str).collect::<Vec<_>>());
        let before = view.frame(vec![]);
        let (row, clip) = before
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "track-00.mp3" => {
                    Some((text.visual_bounding_rect().center(), shape.clip_rect))
                }
                _ => None,
            })
            .unwrap();
        let edge = egui::pos2(row.x, clip.bottom() - 9.0);
        view.drag_from(&before, 0, edge);
        let mut saw_indicator = false;
        for _ in 0..120 {
            let moving = view.frame(vec![]);
            if let Some((line, viewport)) = queue_insertion(&moving) {
                saw_indicator = true;
                assert!(viewport.contains_rect(*line) && clip.contains_rect(*line));
            }
        }
        assert!(saw_indicator);
        let moving = view.frame(vec![]);
        let last = queue_text(&moving, "track-19.mp3")[0];
        assert!(
            queue_text(&moving, "track-00.mp3").is_empty(),
            "the dragged row may be scrolled away"
        );
        assert!(last.y < edge.y);
        upcoming_is(
            &view.player,
            &paths.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        view.button(edge, false);
        let after = view.frame(vec![]);
        assert!(queue_insertion(&after).is_none());
        let mut expected: Vec<_> = paths[1..].iter().map(String::as_str).collect();
        expected.push(&paths[0]);
        upcoming_is(&view.player, &expected);
    }

    #[test]
    fn queue_rows_offer_only_the_grab_handle_and_remove() {
        use egui::accesskit::Action;

        let mut view = QueueUi::new(&["first.mp3", "second.mp3"]);
        let before = view.frame(vec![]);
        let handles = queue_controls(&before, "Drag to reorder");
        let removes = queue_controls(&before, "Remove from queue");
        assert_eq!(handles.len(), 2);
        assert_eq!(removes.len(), handles.len());
        for label in [
            "Reorder",
            "Play Next",
            "Move to End",
            "Move Up",
            "Move Down",
        ] {
            assert!(
                queue_text(&before, label).is_empty(),
                "must not paint {label}"
            );
            assert!(
                queue_controls(&before, label).is_empty(),
                "must not expose {label}"
            );
        }
        let nodes = &queue_accesskit(&before).nodes;
        for (index, (handle, remove)) in handles.iter().zip(&removes).enumerate() {
            let (_, node) = nodes.iter().find(|(id, _)| *id == handle.id).unwrap();
            let title = ["first.mp3", "second.mp3"][index];
            assert!(handle.rect.right() < queue_text(&before, title)[0].x);
            assert!(remove.rect.left() > queue_text(&before, title)[0].x);
            assert!(remove.rect.width() >= 34.0 && remove.rect.height() >= 34.0);
            assert!(node.supports_action(Action::Focus));
            assert!(!node.supports_action(Action::Click));
            assert!(node.has_popup().is_none());
            assert_eq!(
                node.description(),
                Some(format!("{title}. Use Up or Down to move one place.").as_str())
            );
        }
    }

    #[test]
    fn queue_focused_handle_moves_both_ways_and_keeps_occurrence_focus() {
        let paths = ["duplicate.mp3", "middle.mp3", "duplicate.mp3"];
        let mut view = QueueUi::new(&paths);
        let before = view.frame(vec![]);
        let grips = queue_controls(&before, "Drag to reorder");
        let grip = &grips[0];
        let focused = view.focus(grip.id);
        assert!(
            focused.shapes.iter().any(|shape| matches!(
                &shape.shape,
                egui::Shape::Rect(ring)
                    if ring.stroke.color == TEXT_PRIMARY && grip.rect.contains_rect(ring.rect)
            )),
            "the grab handle needs a visible keyboard focus ring"
        );

        for (key, indexes) in [
            (egui::Key::ArrowUp, [0, 1, 2]),
            (egui::Key::ArrowDown, [1, 0, 2]),
            (egui::Key::ArrowDown, [1, 2, 0]),
            (egui::Key::ArrowDown, [1, 2, 0]),
            (egui::Key::ArrowUp, [1, 0, 2]),
            (egui::Key::ArrowUp, [0, 1, 2]),
        ] {
            view.key(key);
            let after = view.frame(vec![]);
            upcoming_is(&view.player, &indexes.map(|index| paths[index]));
            assert_eq!(queue_focus(&after), grip.id);
            assert_eq!(
                queue_node_ids(&after, "Drag to reorder"),
                indexes.map(|index| grips[index].id)
            );
            assert_eq!(queue_text(&after, "Queue (3)").len(), 1);
        }

        let remove = queue_controls(&before, "Remove from queue")[0].id;
        assert_eq!(queue_focus(&view.key(egui::Key::Tab)), remove);
        view.key(egui::Key::ArrowDown);
        assert!(
            view.ctx
                .input(|input| input.key_pressed(egui::Key::ArrowDown))
        );
        upcoming_is(&view.player, &paths);

        view.focus(grip.id);
        let target = queue_text(&before, "middle.mp3")[0] + egui::vec2(0.0, 14.0);
        let dragging = view.drag_from(&before, 0, target);
        assert!(queue_insertion(&dragging).is_some());
        assert_eq!(queue_focus(&dragging), grip.id);
        assert!(queue_insertion(&view.key(egui::Key::ArrowDown)).is_some());
        assert!(
            view.ctx
                .input(|input| input.key_pressed(egui::Key::ArrowDown))
        );
        upcoming_is(&view.player, &paths);
        view.key(egui::Key::Escape);
        view.button(target, false);
        upcoming_is(&view.player, &paths);
        assert_eq!(
            view.player.session.queue.current(),
            Some(Path::new("current.mp3"))
        );
    }

    #[test]
    fn queue_page_keys_focus_offscreen_handles_and_tab_reaches_remove() {
        fn page_to(view: &mut QueueUi, key: egui::Key, title: &str) -> egui::FullOutput {
            let description = format!("{title}. Use Up or Down to move one place.");
            for _ in 0..30 {
                view.key(key);
                let output = view.frame(vec![]);
                let update = queue_accesskit(&output);
                if update.nodes.iter().any(|(id, node)| {
                    *id == update.focus
                        && node.label() == Some("Drag to reorder")
                        && node.description() == Some(description.as_str())
                }) {
                    return output;
                }
            }
            panic!("{key:?} never renders and focuses the handle for {title}");
        }

        let paths: Vec<_> = (0..30)
            .map(|index| format!("upcoming-{index:02}.mp3"))
            .collect();
        let mut order: Vec<_> = paths.iter().map(String::as_str).collect();
        let mut view = QueueUi::new(&order);
        view.player.page = Page::Library;
        let library = view.frame(vec![]);
        let queue_tab = queue_controls(&library, "Queue (30)")[0].id;
        view.focus(queue_tab);
        let still_library = view.key(egui::Key::PageDown);
        assert!(view.player.page == Page::Library);
        assert!(queue_controls(&still_library, "Drag to reorder").is_empty());
        view.key(egui::Key::Enter);
        let start = view.frame(vec![]);
        assert_eq!(queue_text(&start, &paths[0]).len(), 1);
        assert!(queue_text(&start, &paths[29]).is_empty());

        let bottom = page_to(&mut view, egui::Key::PageDown, &paths[29]);
        let last_grip = queue_focus(&bottom);
        assert_eq!(queue_text(&bottom, &paths[29]).len(), 1);
        assert!(queue_text(&bottom, &paths[0]).is_empty());
        upcoming_is(&view.player, &order);

        let options = queue_controls(&bottom, "Options")[0].rect.center();
        view.frame(vec![egui::Event::PointerMoved(options)]);
        view.button(options, true);
        view.button(options, false);
        let popup = view.frame(vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Focus,
                target: last_grip,
                data: None,
            },
        )]);
        assert_eq!(queue_focus(&popup), last_grip);
        assert!(!queue_controls(&popup, "Crossfade (8 s)").is_empty());
        let still_open = view.key(egui::Key::PageUp);
        assert!(!queue_controls(&still_open, "Crossfade (8 s)").is_empty());
        let still_bottom = view.frame(vec![]);
        assert_eq!(queue_focus(&still_bottom), last_grip);
        assert_eq!(queue_text(&still_bottom, &paths[29]).len(), 1);
        view.key(egui::Key::ArrowUp);
        upcoming_is(&view.player, &order);
        view.key(egui::Key::Escape);
        let closed = view.frame(vec![]);
        assert!(queue_controls(&closed, "Crossfade (8 s)").is_empty());

        view.focus(last_grip);
        view.key(egui::Key::ArrowUp);
        order.swap(28, 29);
        upcoming_is(&view.player, &order);
        assert_eq!(queue_focus(&view.frame(vec![])), last_grip);

        let top = page_to(&mut view, egui::Key::PageUp, &paths[0]);
        assert_eq!(queue_text(&top, &paths[0]).len(), 1);
        assert!(queue_text(&top, &paths[29]).is_empty());

        let bottom = page_to(&mut view, egui::Key::PageDown, &paths[28]);
        let last_remove = queue_node_ids(&bottom, "Remove from queue").pop().unwrap();
        assert_eq!(queue_focus(&view.key(egui::Key::Tab)), last_remove);
        view.key(egui::Key::Space);
        order.pop();
        upcoming_is(&view.player, &order);
        let after = view.frame(vec![]);
        assert_eq!(queue_text(&after, "Queue (29)").len(), 1);
        assert_eq!(
            view.player.session.queue.current(),
            Some(Path::new("current.mp3"))
        );
    }

    #[test]
    fn palette_tints_the_add_folder_button_and_options_controls() {
        let mut player = Player::new(None, None);
        player.session.folders.push("example".into());
        let ctx = view_context();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let add_folder = player_frame(&mut player, &ctx, egui::RawInput::default());
        click_button(&mut player, &ctx, "Options");
        let options = player_frame(
            &mut player,
            &ctx,
            egui::RawInput {
                time: Some(1.0),
                ..Default::default()
            },
        );
        let button_color = egui::Color32::from_rgb(83, 57, 48);
        for (frame, label, checkbox) in [
            (&add_folder, "Add folder…", false),
            (&options, "Crossfade (8 s)", true),
            (&options, "Clear library…", false),
        ] {
            let text = painted_text(frame)
                .into_iter()
                .find(|text| text.galley.job.text == label)
                .expect("control label is visible")
                .visual_bounding_rect();
            assert!(
                frame.shapes.iter().any(|shape| {
                    let egui::epaint::Shape::Rect(rect) = &shape.shape else {
                        return false;
                    };
                    let center = rect.rect.center();
                    rect.fill == button_color
                        && if checkbox {
                            (0.0..=20.0).contains(&(text.left() - center.x))
                                && (center.y - text.center().y).abs() < 5.0
                        } else {
                            rect.rect.contains(text.center())
                        }
                }),
                "expected a warm fill for {label}"
            );
        }
    }

    #[test]
    fn options_omit_reduce_motion_and_keep_crossfade_and_clear_library() {
        let mut player = Player::new(None, None);
        let ctx = view_context();
        ctx.enable_accesskit();
        click_button(&mut player, &ctx, "Options");
        let output = player_frame(&mut player, &ctx, egui::RawInput::default());
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let has_label = |label| nodes.iter().any(|(_, node)| node.label() == Some(label));
        assert!(has_label("Crossfade (8 s)"));
        assert!(has_label("Frosted glass"));
        assert!(has_label("Clear library…"));
        assert!(!has_label("Reduce motion"));
    }

    #[test]
    fn about_is_last_in_options_and_escape_returns_focus_to_the_cog() {
        let mut player = Player::new(None, None);
        let ctx = view_context();
        ctx.enable_accesskit();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let initial = player_frame(&mut player, &ctx, egui::RawInput::default());
        assert!(
            queue_node_ids(&initial, "About").is_empty(),
            "no header button"
        );
        let options = queue_node_ids(&initial, "Options")[0];

        click_button(&mut player, &ctx, "Options");
        let menu = frame(&mut player, &ctx, egui::RawInput::default());
        let [crossfade, glass, clear, about] = [
            "Crossfade (8 s)",
            "Frosted glass",
            "Clear library…",
            "About",
        ]
        .map(|label| menu[label].y);
        assert!(crossfade < glass && glass < clear && clear < about);

        click_button(&mut player, &ctx, "About");
        let dialog = player_frame(&mut player, &ctx, egui::RawInput::default());
        assert!(queue_node_ids(&dialog, "Crossfade (8 s)").is_empty());
        assert_eq!(queue_node_ids(&dialog, "Close"), [queue_focus(&dialog)]);
        shortcut(&mut player, &ctx, egui::Key::Escape);
        let dismissed = player_frame(&mut player, &ctx, egui::RawInput::default());
        assert!(queue_node_ids(&dismissed, "Close").is_empty());
        assert!(queue_node_ids(&dismissed, "About").is_empty());
        assert_eq!(queue_focus(&dismissed), options);
    }

    #[test]
    fn about_uses_the_apps_warm_palette_and_bundled_lockup() {
        let mut player = Player::new(None, None);
        let ctx = view_context();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        open_about(&mut player, &ctx);
        let output = player_frame(&mut player, &ctx, egui::RawInput::default());
        let text = painted_text(&output);
        let label = |name| {
            text.iter()
                .copied()
                .find(|text| text.galley.text() == name)
                .unwrap()
        };
        let close = label("Close").visual_bounding_rect().center();
        let check = label("Check for updates").visual_bounding_rect().center();
        let rects = || {
            output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) => Some(rect),
                _ => None,
            })
        };
        let panel = rects()
            .find(|rect| rect.fill == CONTROL_SURFACE && rect.rect.contains(close))
            .expect("opaque warm About panel");
        assert!((5..=9).contains(&panel.corner_radius.nw));
        let title = text
            .iter()
            .find(|text| text.galley.text() == APP_NAME && panel.rect.contains(text.pos))
            .expect("C60 modal wordmark");
        assert_eq!(
            title.galley.job.sections[0].format.font_id.family,
            display_font()
        );
        assert_eq!(title.galley.job.sections[0].format.color, TEXT_PRIMARY);
        let version = label(concat!("Version ", env!("CARGO_PKG_VERSION")));
        let description = label("A local player for MP3, FLAC, and WAV.");
        for muted in [version, description] {
            assert_eq!(muted.galley.job.sections[0].format.color, MUTED);
        }
        let header_logo = rects()
            .find(|rect| {
                rect.fill_texture_id() != egui::TextureId::default()
                    && rect.rect.left() < 30.0
                    && rect.rect.right() < 60.0
                    && rect.rect.center().y < 65.0
            })
            .expect("bundled header turntable");
        let dialog_logo = rects()
            .find(|rect| {
                rect.fill_texture_id() == header_logo.fill_texture_id()
                    && panel.rect.contains(rect.rect.center())
            })
            .expect("About turntable");
        assert!(dialog_logo.rect.width() > header_logo.rect.width());
        assert!(dialog_logo.rect.right() < title.pos.x);
        assert!(rects().any(|rect| {
            rect.rect.contains(check)
                && rect.fill == egui::Color32::from_rgb(83, 57, 48)
                && rect.corner_radius.nw == 5
        }));
        assert!(
            rects().any(|rect| rect.rect.contains(close) && rect.stroke.color == TEXT_PRIMARY),
            "focused Close has a warm outline"
        );
    }

    #[test]
    fn clear_library_confirmation_uses_the_apps_warm_dialog_style() {
        let folder = tempfile::tempdir().unwrap();
        let mut player = Player::new(None, None);
        player.session.folders.push(folder.path().to_owned());
        let ctx = view_context();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        click_button(&mut player, &ctx, "Options");
        click_button(&mut player, &ctx, "Clear library…");
        let output = player_frame(&mut player, &ctx, egui::RawInput::default());
        let text = painted_text(&output);
        let label = |name: &str| {
            text.iter()
                .copied()
                .find(|text| text.galley.text() == name)
                .unwrap_or_else(|| panic!("missing dialog label: {name}"))
        };
        let title = label("Clear the library?");
        let note = label("Your files, queue, and current track will stay as they are.");
        let [cancel, clear] =
            ["Cancel", "Clear library"].map(|name| label(name).visual_bounding_rect().center());
        assert!(cancel.x < clear.x);
        let rects = || {
            output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) => Some(rect),
                _ => None,
            })
        };
        let panel = rects()
            .find(|rect| {
                rect.rect.contains(cancel)
                    && rect.rect.contains(clear)
                    && rect.fill == CONTROL_SURFACE
                    && rect.corner_radius.nw == 7
            })
            .expect("opaque warm confirmation panel");
        assert!(panel.rect.contains(title.pos));
        assert_eq!(title.galley.job.sections[0].format.color, TEXT_PRIMARY);
        assert_eq!(note.galley.job.sections[0].format.color, MUTED);
        for action in [cancel, clear] {
            assert!(rects().any(|rect| rect.rect.contains(action)
                && rect.fill == egui::Color32::from_rgb(83, 57, 48)
                && rect.corner_radius.nw == 5));
        }
    }

    #[test]
    fn options_clear_only_the_imported_library_and_keep_playback() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir(&music).unwrap();
        let current = copied_track(&music, "current.mp3");
        let next = copied_track(&music, "next.mp3");
        let session_path = dir.path().join("session.json");
        let mut session = Session::default();
        session.folders.push(music.clone());
        session.queue.enqueue(next.clone());
        session.save(&session_path).unwrap();

        let mut player = Player::new(Some(session_path.clone()), None);
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        player.audio = Audio::with_mixer(mixer);
        player.open(current.clone());
        let queue = player.session.queue.clone();
        let ctx = view_context();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let labels = loop {
            let labels = frame(&mut player, &ctx, egui::RawInput::default());
            if player.results.len() == 2 {
                break labels;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "library did not index both tracks"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let view = player_frame(&mut player, &ctx, egui::RawInput::default());
        let options = labels["Options"];
        let dots: Vec<_> = view
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Circle(dot) if dot.center.distance(options) <= 10.0 => {
                    Some(dot.center)
                }
                _ => None,
            })
            .collect();
        let divider_x = view
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::LineSegment { points: [a, b], .. }
                    if a.x == b.x && b.y - a.y > 430.0 =>
                {
                    Some(a.x)
                }
                _ => None,
            })
            .expect("left panel divider");
        assert!(
            (12.0..40.0).contains(&(divider_x - options.x)),
            "Options should be at the far right of the left panel"
        );
        assert_eq!(dots.len(), 3);
        assert!(
            dots.windows(2)
                .all(|pair| pair[0].x == pair[1].x && pair[0].y != pair[1].y)
        );

        click_button(&mut player, &ctx, "Options");
        click_button(&mut player, &ctx, "Clear library…");
        click_button(&mut player, &ctx, "Cancel");
        assert_eq!(player.session.folders, [music]);
        assert_eq!(player.results.len(), 2);

        click_button(&mut player, &ctx, "Options");
        click_button(&mut player, &ctx, "Clear library…");
        click_button(&mut player, &ctx, "Clear library");
        assert!(player.session.folders.is_empty());
        assert!(player.results.is_empty());
        assert!(player.library.tracks().is_empty());
        assert_eq!(player.session.queue, queue);
        assert!(player.loaded && !player.audio.is_paused());
        assert!(current.is_file() && next.is_file());

        eframe::App::on_exit(&mut player, None);
        let reopened = Player::new(Some(session_path), None);
        assert!(reopened.session.folders.is_empty());
        assert_eq!(reopened.session.queue, queue);
    }

    fn open_about(player: &mut Player, ctx: &Context) {
        click_button(player, ctx, "Options");
        click_button(player, ctx, "About");
    }

    fn click_button(player: &mut Player, ctx: &Context, label: &str) {
        let position = frame(player, ctx, egui::RawInput::default())[label];
        click_position(player, ctx, position);
    }

    fn click_position(player: &mut Player, ctx: &Context, position: egui::Pos2) {
        for pressed in [true, false] {
            frame(
                player,
                ctx,
                egui::RawInput {
                    events: vec![
                        egui::Event::PointerMoved(position),
                        egui::Event::PointerButton {
                            pos: position,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
            );
        }
    }

    fn shortcut(player: &mut Player, ctx: &Context, key: egui::Key) {
        for pressed in [true, false] {
            player_frame(
                player,
                ctx,
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
            );
        }
    }

    #[test]
    fn keyboard_shortcuts_select_play_pause_and_change_tracks() {
        use egui::Key;
        let dir = tempfile::tempdir().unwrap();
        let first = copied_track(dir.path(), "first.mp3");
        let second = copied_track(dir.path(), "second.mp3");
        let third = copied_track(dir.path(), "third.mp3");
        let mut player = Player::new(None, None);
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        player.audio = Audio::with_mixer(mixer);
        player.results = [&first, &second]
            .into_iter()
            .map(|path| (path.clone(), track_name(path), String::new()))
            .collect();
        let ctx = view_context();
        shortcut(&mut player, &ctx, Key::ArrowDown);
        shortcut(&mut player, &ctx, Key::ArrowDown);
        assert!(player.session.queue.current().is_none());
        shortcut(&mut player, &ctx, Key::ArrowUp);
        shortcut(&mut player, &ctx, Key::Enter);
        assert_eq!(player.session.queue.current(), Some(first.as_path()));
        shortcut(&mut player, &ctx, Key::Space);
        assert!(player.audio.is_paused());
        shortcut(&mut player, &ctx, Key::Space);
        assert!(!player.audio.is_paused());
        player.session.queue.enqueue(second.clone());
        player.session.queue.enqueue(third.clone());
        shortcut(&mut player, &ctx, Key::ArrowRight);
        assert_eq!(player.session.queue.current(), Some(second.as_path()));
        shortcut(&mut player, &ctx, Key::ArrowLeft);
        assert_eq!(player.session.queue.current(), Some(first.as_path()));
        player.session.queue.enqueue(second.clone());
        player.page = Page::Queue;
        shortcut(&mut player, &ctx, Key::ArrowDown);
        shortcut(&mut player, &ctx, Key::ArrowDown);
        shortcut(&mut player, &ctx, Key::Enter);
        assert_eq!(player.session.queue.current(), Some(second.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&third));
    }

    #[test]
    fn modified_arrows_do_not_select_a_track() {
        let dir = tempfile::tempdir().unwrap();
        let track = copied_track(dir.path(), "first.mp3");
        let mut player = Player::new(None, None);
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        player.audio = Audio::with_mixer(mixer);
        player.results = vec![(track.clone(), "first".into(), String::new())];
        let ctx = view_context();
        let key = egui::Key::ArrowDown;
        for modifiers in [egui::Modifiers::SHIFT, egui::Modifiers::ALT] {
            for pressed in [true, false] {
                player_frame(
                    &mut player,
                    &ctx,
                    egui::RawInput {
                        modifiers,
                        events: vec![egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers,
                        }],
                        ..Default::default()
                    },
                );
            }
        }
        shortcut(&mut player, &ctx, egui::Key::Enter);
        assert!(player.session.queue.current().is_none());
        shortcut(&mut player, &ctx, key);
        shortcut(&mut player, &ctx, egui::Key::Enter);
        assert_eq!(player.session.queue.current(), Some(track.as_path()));
    }

    fn wait_for_update_check(player: &mut Player, ctx: &Context) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while player.updates.pending.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "update worker did not finish"
            );
            player_frame(player, ctx, egui::RawInput::default());
            std::thread::yield_now();
        }
    }

    #[test]
    fn manual_update_check_leaves_music_and_ui_alone_without_an_update() {
        let dir = tempfile::tempdir().unwrap();
        let track = copied_track(dir.path(), "current.mp3");
        let mut player = Player::new(None, None);
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        player.audio = Audio::with_mixer(mixer);
        player.open(track);
        player.session.queue.enqueue("next.mp3".into());
        let queue = player.session.queue.clone();
        player.updates.lookup = || None;
        let ctx = view_context();
        click_button(&mut player, &ctx, "Options");
        assert!(
            !frame(&mut player, &ctx, egui::RawInput::default()).contains_key("Check for updates")
        );
        shortcut(&mut player, &ctx, egui::Key::Escape);
        open_about(&mut player, &ctx);
        assert!(player.updates.pending.is_none());
        assert!(player.updates.available.is_none());
        click_button(&mut player, &ctx, "Check for updates");
        wait_for_update_check(&mut player, &ctx);
        let output = player_frame(&mut player, &ctx, egui::RawInput::default());
        assert!(
            painted_text(&output)
                .iter()
                .all(|text| text.galley.job.text != "View download")
        );
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .all(|command| !matches!(command, egui::OutputCommand::OpenUrl(_)))
        );
        assert!(player.loaded && !player.audio.is_paused());
        assert_eq!(player.session.queue, queue);
        assert_eq!(player.status, None);
    }

    #[test]
    fn manual_update_notice_waits_for_an_explicit_download_click() {
        let mut player = Player::new(None, None);
        player.updates.lookup = || Some("v1.2.3".into());
        let ctx = view_context();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        open_about(&mut player, &ctx);
        let close = frame(&mut player, &ctx, egui::RawInput::default())["Close"];
        click_button(&mut player, &ctx, "Check for updates");
        wait_for_update_check(&mut player, &ctx);
        // The release notice must not displace the existing Close target.
        assert_eq!(
            frame(&mut player, &ctx, egui::RawInput::default())["Close"],
            close
        );
        click_position(&mut player, &ctx, close);
        let hidden = frame(&mut player, &ctx, egui::RawInput::default());
        assert!(!hidden.contains_key("View download"));
        open_about(&mut player, &ctx);
        let visible = player_frame(&mut player, &ctx, egui::RawInput::default());
        let text = painted_text(&visible);
        assert!(
            text.iter()
                .any(|text| text.galley.job.text == "C60 v1.2.3 available")
        );
        assert!(
            visible
                .platform_output
                .commands
                .iter()
                .all(|command| !matches!(command, egui::OutputCommand::OpenUrl(_)))
        );
        let pos = text
            .iter()
            .find(|text| text.galley.job.text == "View download")
            .unwrap()
            .visual_bounding_rect()
            .center();
        for pressed in [true, false] {
            let clicked = player_frame(
                &mut player,
                &ctx,
                egui::RawInput {
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
            );
            let urls: Vec<_> = clicked
                .platform_output
                .commands
                .iter()
                .filter_map(|command| {
                    if let egui::OutputCommand::OpenUrl(url) = command {
                        Some(url.url.as_str())
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(
                urls,
                if pressed {
                    vec![]
                } else {
                    vec!["https://offluisangel.github.io/C60/"]
                }
            );
        }
    }

    #[test]
    fn speaker_icon_mutes_audio_and_restores_the_previous_gain() {
        let dir = tempfile::tempdir().unwrap();
        let track = copied_track(dir.path(), "audible.mp3");
        let (mixer, mut output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        player.open(track);
        let ctx = view_context();
        let peak = |output: &mut dyn Iterator<Item = f32>| {
            output.take(1024).map(f32::abs).fold(0.0, f32::max)
        };
        let _ = peak(&mut output);
        assert!(
            peak(&mut output) > 0.01,
            "fixture must produce audible samples"
        );

        ctx.enable_accesskit();
        let view = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 520.0),
                )),
                ..Default::default()
            },
            |ctx| player.render(ctx),
        );
        let button = view
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::Button && node.label() == Some("Mute")
            })
            .and_then(|(_, node)| node.bounds())
            .expect("accessible mute button");
        let center = egui::pos2(
            ((button.x0 + button.x1) / 2.0) as f32,
            ((button.y0 + button.y1) / 2.0) as f32,
        );
        click_position(&mut player, &ctx, center);
        assert_eq!(player.volume.gain(), 0.0);
        let _ = peak(&mut output);
        assert_eq!(peak(&mut output), 0.0);

        click_position(&mut player, &ctx, center);
        assert_eq!(player.volume.gain(), 1.0);
        let _ = peak(&mut output);
        assert!(peak(&mut output) > 0.01);
    }

    #[test]
    fn library_row_icons_keep_play_and_queue_actions_separate() {
        let dir = tempfile::tempdir().unwrap();
        let current = copied_track(dir.path(), "a.mp3");
        let selected = copied_track(dir.path(), "b.mp3");
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        player.open(current.clone());
        let ctx = view_context();
        frame(&mut player, &ctx, egui::RawInput::default());
        player.results = vec![(
            selected.clone(),
            "Selected title".into(),
            "Selected artist".into(),
        )];
        click_button(&mut player, &ctx, "Add to queue");
        assert_eq!(player.session.queue.current(), Some(current.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&selected));
        click_button(&mut player, &ctx, "Play");
        assert_eq!(player.session.queue.current(), Some(selected.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&selected));
    }

    fn index_mode_test_library(player: &mut Player, ctx: &Context, folder: &Path) {
        player.library.set_folders(vec![folder.to_path_buf()]);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while player.library.tracks().len() != 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "library did not index"
            );
            frame(player, ctx, egui::RawInput::default());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn shuffle_plays_each_library_track_once_without_reordering_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        index_mode_test_library(&mut player, &ctx, dir.path());
        player.open(a.clone());
        player.session.queue.enqueue(c.clone());
        click_button(&mut player, &ctx, "Shuffle");
        click_button(&mut player, &ctx, "Next");
        let first = player.session.queue.current().unwrap().to_path_buf();
        assert!(first == b || first == c);
        click_button(&mut player, &ctx, "Next");
        let second = if first == b { &c } else { &b };
        assert_eq!(player.session.queue.current(), Some(second.as_path()));
        click_button(&mut player, &ctx, "Next");
        assert_eq!(player.session.queue.current(), Some(second.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&c));
        click_button(&mut player, &ctx, "Previous");
        assert_eq!(player.session.queue.current(), Some(first.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&c));
    }

    fn finish_track(player: &mut Player, ctx: &Context, output: &mut impl Iterator<Item = f32>) {
        for _ in 0..262_144 {
            if player.audio.finished() {
                break;
            }
            output.next();
        }
        assert!(player.audio.finished(), "test track never finished");
        frame(player, ctx, egui::RawInput::default());
    }

    const CROSSFADE_RATE: usize = 48_000;
    // The fixture lasts about 400 ms; a short-to-short fade can start after half.
    const CROSSFADE_READY: usize = CROSSFADE_RATE / 4 + 55;

    fn crossfade_checkbox(
        player: &mut Player,
        ctx: &Context,
        checked: bool,
    ) -> egui::accesskit::NodeId {
        use egui::accesskit::{Action, Role, Toggled};

        // Let the popup settle after its initial sizing frame.
        player_frame(player, ctx, egui::RawInput::default());
        let output = player_frame(player, ctx, egui::RawInput::default());
        let update = output.platform_output.accesskit_update.unwrap();
        let (id, node) = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Crossfade (8 s)"))
            .unwrap_or_else(|| {
                panic!("Options contains no Crossfade (8 s) checkbox (expected checked={checked})")
            });
        assert_eq!(node.role(), Role::CheckBox);
        assert!(node.supports_action(Action::Click));
        assert_eq!(
            node.toggled(),
            Some(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
        );
        *id
    }

    fn toggle_crossfade(player: &mut Player, ctx: &Context, was_checked: bool) {
        ctx.enable_accesskit();
        click_button(player, ctx, "Options");
        let target = crossfade_checkbox(player, ctx, was_checked);
        player_frame(
            player,
            ctx,
            egui::RawInput {
                events: vec![egui::Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Click,
                        target,
                        data: None,
                    },
                )],
                ..Default::default()
            },
        );
        crossfade_checkbox(player, ctx, !was_checked);
        click_button(player, ctx, "Options");
    }

    fn frosted_glass_checkbox(
        player: &mut Player,
        ctx: &Context,
        checked: bool,
    ) -> egui::accesskit::NodeId {
        use egui::accesskit::{Action, Role, Toggled};

        player_frame(player, ctx, egui::RawInput::default());
        let output = player_frame(player, ctx, egui::RawInput::default());
        let update = output.platform_output.accesskit_update.unwrap();
        let mut matches = update
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some("Frosted glass"));
        let (id, node) = matches
            .next()
            .expect("Options contains a Frosted glass checkbox");
        assert!(matches.next().is_none());
        assert_eq!(node.role(), Role::CheckBox);
        assert!(node.supports_action(Action::Click));
        assert_eq!(
            node.toggled(),
            Some(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
        );
        *id
    }

    fn click_frosted_glass(player: &mut Player, ctx: &Context, checked: bool) {
        let target = frosted_glass_checkbox(player, ctx, checked);
        player_frame(
            player,
            ctx,
            egui::RawInput {
                events: vec![egui::Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Click,
                        target,
                        data: None,
                    },
                )],
                ..Default::default()
            },
        );
        frosted_glass_checkbox(player, ctx, !checked);
    }

    #[test]
    fn frosted_glass_checkbox_defaults_off_and_remembers_both_states() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let old = serde_json::json!({
            "folders": [],
            "queue": { "current": "current.mp3", "upcoming": ["next.mp3"], "previous": [] },
            "position_ms": 12_345,
            "crossfade": true
        });
        let old_bytes = old.to_string();
        std::fs::write(&path, &old_bytes).unwrap();

        let ctx = view_context();
        ctx.enable_accesskit();
        let mut player = Player::new(Some(path.clone()), None);
        click_button(&mut player, &ctx, "Options");
        click_frosted_glass(&mut player, &ctx, false);
        assert_eq!(std::fs::read(&path).unwrap(), old_bytes.as_bytes());
        assert!(!player.loaded);
        eframe::App::on_exit(&mut player, None);
        let read_json =
            || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
        let mut enabled = old.clone();
        enabled["frosted_glass"] = true.into();
        assert_eq!(read_json(), enabled);

        let ctx = view_context();
        ctx.enable_accesskit();
        let mut reopened = Player::new(Some(path.clone()), None);
        click_button(&mut reopened, &ctx, "Options");
        click_frosted_glass(&mut reopened, &ctx, true);
        assert_eq!(read_json(), enabled);
        assert!(!reopened.loaded);
        eframe::App::on_exit(&mut reopened, None);
        assert_eq!(read_json(), old);
    }

    #[test]
    fn frosted_glass_native_outcome_controls_the_canvas_and_clear() {
        let ctx = view_context();
        let mut player = Player::new(None, None);
        let mut calls = Vec::new();
        let opaque = WINDOW_BG.to_normalized_gamma_f32();
        let glass = egui::Color32::from_rgba_unmultiplied(20, 12, 9, 153);
        for (requested, accepted, expected_calls, expected_fill, expected_clear) in [
            (false, false, 1, WINDOW_BG, opaque),
            (false, false, 1, WINDOW_BG, opaque),
            (true, false, 2, WINDOW_BG, opaque),
            (true, true, 2, WINDOW_BG, opaque), // no automatic retry
            (false, false, 3, WINDOW_BG, opaque),
            (true, true, 4, glass, [0.0; 4]),
            (true, true, 4, glass, [0.0; 4]),
            (false, false, 5, WINDOW_BG, opaque),
        ] {
            player.glass.sync(&ctx, requested, |request| {
                calls.push(request);
                accepted
            });
            assert_eq!(calls, [false, true, false, true, false][..expected_calls]);
            assert_eq!(
                eframe::App::clear_color(&player, &ctx.style().visuals),
                expected_clear
            );
            let output = player_frame(&mut player, &ctx, egui::RawInput::default());
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.fill == expected_fill && rect.rect.width() >= 760.0)));
        }
    }

    #[test]
    fn frosted_glass_request_stays_opaque_headless_and_explains_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(
            &path,
            br#"{"folders":[],"queue":{"upcoming":[],"previous":[]},"position_ms":0,"frosted_glass":true}"#,
        )
        .unwrap();

        for (path, requested) in [(None, false), (Some(path), true)] {
            let ctx = view_context();
            ctx.enable_accesskit();
            let mut player = Player::new(path, None);
            assert_eq!(
                eframe::App::clear_color(&player, &ctx.style().visuals),
                WINDOW_BG.to_normalized_gamma_f32(),
                "headless windows must not ask Glow to clear to transparent",
            );
            click_button(&mut player, &ctx, "Options");
            frosted_glass_checkbox(&mut player, &ctx, requested);
            let output = player_frame(&mut player, &ctx, egui::RawInput::default());
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.fill == WINDOW_BG && rect.rect.width() >= 760.0)));
            assert_eq!(
                painted_text(&output).iter().any(|text| {
                    text.galley.job.text == "Frosted glass is unavailable for this window."
                }),
                requested
            );
        }
    }

    #[test]
    fn crossfade_options_checkbox_remembers_both_states_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("session.json");
        std::fs::write(
            &session,
            br#"{"folders":[],"queue":{"upcoming":[],"previous":[]},"position_ms":0}"#,
        )
        .unwrap();
        let ctx = view_context();
        let mut player = Player::new(Some(session.clone()), None);
        toggle_crossfade(&mut player, &ctx, false);
        eframe::App::on_exit(&mut player, None);

        let ctx = view_context();
        let mut reopened = Player::new(Some(session.clone()), None);
        assert!(!reopened.loaded);
        toggle_crossfade(&mut reopened, &ctx, true);
        eframe::App::on_exit(&mut reopened, None);

        let ctx = view_context();
        ctx.enable_accesskit();
        let mut reopened = Player::new(Some(session), None);
        assert!(!reopened.loaded);
        click_button(&mut reopened, &ctx, "Options");
        crossfade_checkbox(&mut reopened, &ctx, false);
    }

    #[test]
    fn crossfade_defers_the_queue_head_and_finishes_an_overlap_after_turning_off() {
        let library = tempfile::tempdir().unwrap();
        let queued = tempfile::tempdir().unwrap();
        let a = copied_track(library.path(), "a.mp3");
        // This longer library candidate would be ready before the short queue head.
        let longer = library.path().join("b.mp3");
        let bytes = include_bytes!("../tests/fixtures/audio-test.mp3");
        std::fs::write(&longer, bytes[192..].repeat(4)).unwrap();
        copied_track(library.path(), "c.mp3");
        let first = copied_track(queued.path(), "first.mp3");
        let second = copied_track(queued.path(), "second.mp3");
        let ctx = view_context();
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        index_mode_test_library(&mut player, &ctx, library.path());
        player.open(a.clone());
        player.session.queue.enqueue(first.clone());
        player.session.queue.enqueue(second.clone());
        let before = player.session.queue.clone();
        player.status = Some("keep until a track starts".into());

        // Compare the output while the UI toggles the setting to a mixer with
        // the same real overlap and no UI actions.
        let (reference_mixer, mut reference_output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut reference = Audio::with_mixer(reference_mixer);
        reference.load(&a, Duration::ZERO, false).unwrap();
        let early = CROSSFADE_RATE / 10;
        assert!(
            output
                .by_ref()
                .take(early)
                .eq(reference_output.by_ref().take(early))
        );
        frame(&mut player, &ctx, egui::RawInput::default());
        assert_eq!(player.session.queue, before);
        toggle_crossfade(&mut player, &ctx, false);
        assert_eq!(player.session.queue, before);
        assert_eq!(player.status.as_deref(), Some("keep until a track starts"));
        assert!(player.loaded && !player.audio.finished());

        let until_ready = CROSSFADE_READY - early;
        assert!(
            output
                .by_ref()
                .take(until_ready)
                .eq(reference_output.by_ref().take(until_ready))
        );
        assert!(!player.audio.finished());
        assert!(reference.crossfade_to(&first).unwrap());
        frame(&mut player, &ctx, egui::RawInput::default());
        let labels = frame(&mut player, &ctx, egui::RawInput::default());
        assert!(labels.contains_key("first.mp3"));
        assert_eq!(player.session.queue.current(), Some(first.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&second));
        assert!(player.loaded && !player.audio.finished());
        assert!(player.status.is_none());
        let mut history = player.session.queue.clone();
        assert_eq!(history.previous_track(), Some(a.as_path()));
        assert_eq!(history.previous_track(), None);

        toggle_crossfade(&mut player, &ctx, true);
        let past_outgoing_end = CROSSFADE_RATE / 4;
        assert!(
            output
                .by_ref()
                .take(past_outgoing_end)
                .eq(reference_output.by_ref().take(past_outgoing_end))
        );
        frame(&mut player, &ctx, egui::RawInput::default());
        assert_eq!(player.session.queue.current(), Some(first.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&second));
        assert!(!player.audio.finished());
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue.current(), Some(second.as_path()));
        assert!(player.session.queue.upcoming().is_empty());
        assert!(player.loaded && !player.audio.finished());
    }

    #[test]
    fn crossfade_waits_for_playback_after_immediate_transport_actions() {
        use egui::accesskit::{Action, ActionData, ActionRequest};

        let library = tempfile::tempdir().unwrap();
        let queued = tempfile::tempdir().unwrap();
        let [a, b, _] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(library.path(), name));
        let next = copied_track(queued.path(), "queued.mp3");
        let ctx = view_context();
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        index_mode_test_library(&mut player, &ctx, library.path());
        toggle_crossfade(&mut player, &ctx, false);
        player.session.queue.enqueue(next.clone());
        click_button(&mut player, &ctx, "Queue (1)");
        player.open(a.clone());
        assert_eq!(player.audio.position(), Duration::ZERO);
        click_button(&mut player, &ctx, "Next");
        assert_eq!(player.session.queue.current(), Some(b.as_path()));
        assert_eq!(player.audio.position(), Duration::ZERO);
        click_button(&mut player, &ctx, "Previous");
        assert_eq!(player.session.queue.current(), Some(a.as_path()));
        assert_eq!(player.audio.position(), Duration::ZERO);
        let before = player.session.queue.clone();
        assert_eq!(before.upcoming().front(), Some(&next));

        click_button(&mut player, &ctx, "Pause");
        let view = player_frame(&mut player, &ctx, egui::RawInput::default());
        let update = view.platform_output.accesskit_update.unwrap();
        let (target, _) = update
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.label() == Some("Seek") && node.supports_action(Action::SetValue)
            })
            .expect("Seek is an accessible slider");
        player_frame(
            &mut player,
            &ctx,
            egui::RawInput {
                events: vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::SetValue,
                    target,
                    data: Some(ActionData::NumericValue(0.250)),
                })],
                ..Default::default()
            },
        );
        assert_eq!(player.audio.position(), Duration::from_millis(250));
        assert!(player.audio.is_paused());
        assert!(output.by_ref().take(960).all(|sample| sample == 0.0));
        frame(&mut player, &ctx, egui::RawInput::default());
        assert_eq!(player.session.queue, before);
        assert_eq!(player.audio.position(), Duration::from_millis(250));

        click_button(&mut player, &ctx, "Play");
        assert!(!player.audio.is_paused());
        assert_eq!(player.session.queue, before);
        output.by_ref().take(960).for_each(drop);
        frame(&mut player, &ctx, egui::RawInput::default());
        assert_eq!(player.session.queue.current(), Some(next.as_path()));
        assert!(player.session.queue.upcoming().is_empty());
        assert!(player.loaded && !player.audio.finished());
    }

    #[test]
    fn queue_advances_through_mp3_flac_and_wav_and_reports_corrupt_audio() {
        let dir = tempfile::tempdir().unwrap();
        let mp3 = copied_track(dir.path(), "first.mp3");
        let flac = dir.path().join("next.flac");
        let corrupt = dir.path().join("corrupt.wav");
        let wav = dir.path().join("last.wav");
        std::fs::write(&flac, include_bytes!("../tests/fixtures/audio-test.flac")).unwrap();
        std::fs::write(&corrupt, b"invalid WAV contents").unwrap();
        std::fs::write(&wav, include_bytes!("../tests/fixtures/audio-test.wav")).unwrap();

        let ctx = view_context();
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        toggle_crossfade(&mut player, &ctx, false);
        player.open(mp3);
        for path in [&flac, &wav, &corrupt] {
            player.session.queue.enqueue(path.clone());
        }
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue.current(), Some(flac.as_path()));
        assert!(player.loaded && !player.audio.finished());
        assert!(player.status.is_none());
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue.current(), Some(wav.as_path()));
        assert!(player.loaded && !player.audio.finished());
        let before = player.session.queue.clone();
        assert_eq!(before.upcoming().front(), Some(&corrupt));
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue, before);
        assert!(
            player
                .status
                .as_deref()
                .is_some_and(|status| status.contains("corrupt.wav"))
        );
    }

    #[test]
    fn crossfade_does_not_skip_an_unreadable_next_track_before_eos() {
        let dir = tempfile::tempdir().unwrap();
        let [a, c] = ["a.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        let b = dir.path().join("b.mp3");
        std::fs::write(&b, b"invalid MP3 contents").unwrap();
        let error = c60::audio::open_mp3(&b).err().unwrap();
        let ctx = view_context();
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        index_mode_test_library(&mut player, &ctx, dir.path());
        toggle_crossfade(&mut player, &ctx, false);
        player.open(a);
        output.by_ref().take(CROSSFADE_READY).for_each(drop);
        assert!(!player.audio.finished());
        let before = player.session.queue.clone();
        let position = player.audio.position();
        frame(&mut player, &ctx, egui::RawInput::default());
        assert_eq!(player.session.queue, before);
        assert_eq!(player.audio.position(), position);
        assert!(player.loaded && !player.audio.finished());
        assert!(player.status.is_none());

        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue.current(), Some(c.as_path()));
        assert_eq!(
            player.status,
            Some(format!("Skipped 1 unreadable MP3 file(s).\nb.mp3: {error}"))
        );
        assert!(player.loaded && !player.audio.finished());
    }

    #[test]
    fn library_skips_unreadable_tracks_in_mixed_formats() {
        let dir = tempfile::tempdir().unwrap();
        let bad_mp3 = dir.path().join("a.mp3");
        let bad_flac = dir.path().join("b.flac");
        let wav = dir.path().join("c.wav");
        std::fs::write(&bad_mp3, b"invalid MP3 contents").unwrap();
        std::fs::write(&bad_flac, b"invalid FLAC contents").unwrap();
        std::fs::write(&wav, include_bytes!("../tests/fixtures/audio-test.wav")).unwrap();
        let error = c60::audio::open_mp3(&bad_mp3).err().unwrap();

        let ctx = view_context();
        let (mixer, _output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        index_mode_test_library(&mut player, &ctx, dir.path());
        click_button(&mut player, &ctx, "Next");

        assert_eq!(player.session.queue.current(), Some(wav.as_path()));
        assert!(player.session.queue.upcoming().is_empty());
        assert!(player.loaded && !player.audio.finished());
        assert_eq!(
            player.status,
            Some(format!(
                "Skipped 2 unreadable audio file(s).\na.mp3: {error}"
            ))
        );
    }

    fn assert_repeat_state(player: &mut Player, ctx: &Context, armed: bool) {
        use egui::accesskit::{Action, Role, Toggled};

        ctx.enable_accesskit();
        let output = player_frame(player, ctx, egui::RawInput::default());
        let update = output.platform_output.accesskit_update.unwrap();
        let (_, node) = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Repeat"))
            .expect("accessible Repeat control");
        assert_eq!(node.role(), Role::Button);
        assert!(node.supports_action(Action::Click));
        assert_eq!(
            node.toggled(),
            Some(if armed { Toggled::True } else { Toggled::False })
        );
    }

    #[test]
    fn repeat_once_defers_the_queue_crossfade_until_the_replay() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        index_mode_test_library(&mut player, &ctx, dir.path());
        toggle_crossfade(&mut player, &ctx, false);
        player.open(a.clone());
        player.session.queue.enqueue(c.clone());
        player.session.queue.enqueue(b.clone());
        let before = player.session.queue.clone();
        click_button(&mut player, &ctx, "Shuffle");
        click_button(&mut player, &ctx, "Repeat");

        output.by_ref().take(CROSSFADE_READY).for_each(drop);
        assert!(!player.audio.finished());
        let position = player.position();
        frame(&mut player, &ctx, egui::RawInput::default());
        assert_eq!(
            player.session.queue, before,
            "Repeat must defer the queue-head fade"
        );
        assert_eq!(
            player.position(),
            position,
            "the track must not crossfade into itself"
        );
        assert_repeat_state(&mut player, &ctx, true);

        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(
            player.session.queue, before,
            "replay must not change upcoming tracks or history"
        );
        assert_eq!(player.position(), Duration::ZERO);
        assert!(player.loaded && !player.audio.finished());
        assert_repeat_state(&mut player, &ctx, false);

        output.by_ref().take(CROSSFADE_READY).for_each(drop);
        assert!(!player.audio.finished());
        frame(&mut player, &ctx, egui::RawInput::default());
        let mut expected = before;
        assert_eq!(expected.next_track(), Some(c.as_path()));
        assert_eq!(player.session.queue, expected);
        assert_eq!(player.position(), Duration::ZERO);
        assert!(player.loaded && !player.audio.finished());
        assert_repeat_state(&mut player, &ctx, false);
    }

    #[test]
    fn repeat_once_resumes_library_selection_after_the_next_eos() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        for shuffle in [false, true] {
            let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
            let mut player = Player::new(None, None);
            player.audio = Audio::with_mixer(mixer);
            let ctx = view_context();
            index_mode_test_library(&mut player, &ctx, dir.path());
            player.open(a.clone());
            if shuffle {
                click_button(&mut player, &ctx, "Shuffle");
            }
            let before = player.session.queue.clone();
            click_button(&mut player, &ctx, "Repeat");
            finish_track(&mut player, &ctx, &mut output);
            assert_eq!(
                player.session.queue, before,
                "repeat takes precedence over library selection"
            );
            assert_eq!(player.position(), Duration::ZERO);
            assert_repeat_state(&mut player, &ctx, false);

            let mut remaining = HashSet::from([b.as_path(), c.as_path()]);
            for expected in [&b, &c] {
                finish_track(&mut player, &ctx, &mut output);
                let current = player.session.queue.current().unwrap();
                assert!(remaining.remove(current));
                if !shuffle {
                    assert_eq!(current, expected);
                }
                assert_eq!(player.position(), Duration::ZERO);
                assert!(player.session.queue.upcoming().is_empty());
            }
            assert!(remaining.is_empty());
            finish_track(&mut player, &ctx, &mut output);
            assert!(!player.loaded);
        }
    }

    #[test]
    fn repeat_once_preserves_library_crossfade_without_wrapping_at_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        for shuffle in [false, true] {
            let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
            let mut player = Player::new(None, None);
            player.audio = Audio::with_mixer(mixer);
            let ctx = view_context();
            index_mode_test_library(&mut player, &ctx, dir.path());
            toggle_crossfade(&mut player, &ctx, false);
            player.open(a.clone());
            if shuffle {
                click_button(&mut player, &ctx, "Shuffle");
            }
            let mut remaining = HashSet::from([b.as_path(), c.as_path()]);
            let mut last = a.as_path();
            for expected in [&b, &c] {
                output.by_ref().take(CROSSFADE_READY).for_each(drop);
                assert!(!player.audio.finished());
                frame(&mut player, &ctx, egui::RawInput::default());
                let current = player.session.queue.current().unwrap();
                assert!(remaining.remove(current));
                if !shuffle {
                    assert_eq!(current, expected);
                }
                assert_eq!(player.audio.position(), Duration::ZERO);
                last = if current == b { &b } else { &c };
            }
            assert!(remaining.is_empty());
            output.by_ref().take(CROSSFADE_READY).for_each(drop);
            frame(&mut player, &ctx, egui::RawInput::default());
            assert_eq!(player.session.queue.current(), Some(last));
            assert!(!player.audio.finished());
            let before = player.session.queue.clone();
            let position = player.position();
            click_button(&mut player, &ctx, "Repeat");
            assert_eq!(
                player.session.queue, before,
                "Repeat must not crossfade or wrap at the end"
            );
            assert_eq!(player.position(), position);
            finish_track(&mut player, &ctx, &mut output);
            assert_eq!(player.session.queue, before);
            assert_eq!(player.position(), Duration::ZERO);
            assert!(player.loaded && !player.audio.finished());
            assert_repeat_state(&mut player, &ctx, false);
            finish_track(&mut player, &ctx, &mut output);
            assert_eq!(player.session.queue, before);
            assert!(!player.loaded);
        }
    }

    #[test]
    fn playback_continues_in_library_order_when_the_queue_runs_out() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        let (mixer, mut output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        index_mode_test_library(&mut player, &ctx, dir.path());
        player.open(c.clone());
        player.session.queue.enqueue(a.clone());

        for expected in [&a, &b, &c] {
            finish_track(&mut player, &ctx, &mut output);
            assert_eq!(player.session.queue.current(), Some(expected.as_path()));
            assert!(player.session.queue.upcoming().is_empty());
            assert!(player.loaded && !player.audio.finished());
        }
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue.current(), Some(c.as_path()));
        assert!(!player.loaded);
    }

    #[test]
    fn repeat_once_manual_navigation_cancels_without_wrapping_or_consuming_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        index_mode_test_library(&mut player, &ctx, dir.path());
        player.open(b.clone());
        player.open(c.clone());
        player.session.queue.enqueue(a.clone());
        let mut expected = player.session.queue.clone();

        click_button(&mut player, &ctx, "Repeat");
        click_button(&mut player, &ctx, "Next");
        assert_eq!(player.session.queue, expected, "manual Next never wraps");
        assert_repeat_state(&mut player, &ctx, true);

        click_button(&mut player, &ctx, "Previous");
        assert_eq!(expected.previous_track(), Some(b.as_path()));
        assert_eq!(player.session.queue, expected);
        assert_repeat_state(&mut player, &ctx, false);

        click_button(&mut player, &ctx, "Repeat");
        click_button(&mut player, &ctx, "Next");
        expected.play_now(c);
        assert_eq!(player.session.queue, expected);
        assert_repeat_state(&mut player, &ctx, false);

        player.results = vec![(a.clone(), "First track".into(), String::new())];
        click_button(&mut player, &ctx, "Repeat");
        click_button(&mut player, &ctx, "Play");
        expected.play_now(a);
        assert_eq!(player.session.queue, expected);
        assert_repeat_state(&mut player, &ctx, false);
    }

    #[test]
    fn repeat_once_survives_pause_and_seek_but_is_not_saved() {
        use egui::accesskit::{Action, ActionData, ActionRequest};

        let dir = tempfile::tempdir().unwrap();
        let track = copied_track(dir.path(), "standalone.mp3");
        let session = dir.path().join("session.json");
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(Some(session.clone()), None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        ctx.enable_accesskit();
        player.open(track);
        let before = player.session.queue.clone();
        click_button(&mut player, &ctx, "Repeat");
        click_button(&mut player, &ctx, "Pause");
        let view = player_frame(&mut player, &ctx, egui::RawInput::default());
        let (target, _) = view
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.label() == Some("Seek") && node.supports_action(Action::SetValue)
            })
            .expect("accessible Seek slider");
        player_frame(
            &mut player,
            &ctx,
            egui::RawInput {
                events: vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::SetValue,
                    target,
                    data: Some(ActionData::NumericValue(0.250)),
                })],
                ..Default::default()
            },
        );
        assert!(player.audio.is_paused());
        assert_eq!(player.position(), Duration::from_millis(250));
        eframe::App::on_exit(&mut player, None);

        click_button(&mut player, &ctx, "Play");
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue, before);
        assert_eq!(player.position(), Duration::ZERO);
        assert!(player.loaded && !player.audio.finished());
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue, before);
        assert!(
            !player.loaded,
            "only one replay is allowed after pause and seek"
        );
        assert_repeat_state(&mut player, &ctx, false);

        let mut reopened = Player::new(Some(session), None);
        assert_eq!(reopened.session.queue, before);
        assert_eq!(reopened.position(), Duration::from_millis(250));
        assert_repeat_state(&mut reopened, &view_context(), false);
    }

    #[test]
    fn repeat_once_can_be_toggled_off() {
        let dir = tempfile::tempdir().unwrap();
        let track = copied_track(dir.path(), "standalone.mp3");
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        player.open(track);
        let before = player.session.queue.clone();
        assert_repeat_state(&mut player, &ctx, false);
        click_button(&mut player, &ctx, "Repeat");
        assert_repeat_state(&mut player, &ctx, true);
        click_button(&mut player, &ctx, "Repeat");
        assert_repeat_state(&mut player, &ctx, false);
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue, before);
        assert!(!player.loaded);
    }

    #[test]
    fn repeat_once_disarms_if_its_source_becomes_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let track = copied_track(dir.path(), "standalone.mp3");
        let (mixer, mut output) = rodio::mixer::mixer(1, CROSSFADE_RATE as u32);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        player.open(track.clone());
        let before = player.session.queue.clone();
        click_button(&mut player, &ctx, "Repeat");
        std::fs::write(&track, b"invalid MP3 contents").unwrap();
        let error = c60::audio::open_mp3(&track).err().unwrap();
        finish_track(&mut player, &ctx, &mut output);
        assert_eq!(player.session.queue, before);
        assert_eq!(player.status, Some(format!("standalone.mp3: {error}")));
        assert!(!player.loaded);
        assert_repeat_state(&mut player, &ctx, false);
    }

    #[test]
    fn next_skips_an_unreadable_track_and_keeps_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let first = copied_track(dir.path(), "a.mp3");
        std::fs::write(dir.path().join("b-corrupt.mp3"), b"invalid MP3 contents").unwrap();
        let last = copied_track(dir.path(), "c.mp3");
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        player.library.set_folders(vec![dir.path().to_path_buf()]);
        let ctx = view_context();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while player.library.tracks().len() != 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "library did not index the folder"
            );
            frame(&mut player, &ctx, egui::RawInput::default());
            std::thread::sleep(Duration::from_millis(10));
        }
        player.open(first.clone());
        player.session.queue.enqueue(first.clone());
        click_button(&mut player, &ctx, "Next");
        assert_eq!(player.session.queue.current(), Some(last.as_path()));
        assert_eq!(player.session.queue.upcoming().front(), Some(&first));
        assert!(!player.audio.is_paused());
    }

    #[test]
    fn long_error_stays_on_one_line_without_pushing_the_library_down() {
        let mut player = Player::new(None, None);
        let ctx = view_context();
        let before = frame(&mut player, &ctx, egui::RawInput::default());
        player.status = Some("Cannot decode this long MP3 filename. ".repeat(20));
        let after = frame(&mut player, &ctx, egui::RawInput::default());
        assert!(after["Library"].y - before["Library"].y < 26.0);
    }

    #[test]
    fn next_button_advances_in_library_order_without_consuming_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.mp3", "b.mp3", "c.mp3"] {
            copied_track(dir.path(), name);
        }
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let (send, receiver) = mpsc::channel();
        send.send(Some(dir.path().to_path_buf())).unwrap();
        player.picker = Some(receiver);
        let ctx = view_context();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while player.library.tracks().len() != 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "library did not index the folder"
            );
            frame(&mut player, &ctx, egui::RawInput::default());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(player.session.folders, [dir.path().to_path_buf()]);
        player.open(dir.path().join("a.mp3"));
        click_button(&mut player, &ctx, "Next");
        assert_eq!(
            player.session.queue.current(),
            Some(dir.path().join("b.mp3").as_path())
        );
        player.session.queue.enqueue(dir.path().join("a.mp3"));
        click_button(&mut player, &ctx, "Next");
        assert_eq!(
            player.session.queue.current(),
            Some(dir.path().join("c.mp3").as_path())
        );
        assert_eq!(
            player.session.queue.upcoming().front(),
            Some(&dir.path().join("a.mp3"))
        );
        click_button(&mut player, &ctx, "Next");
        assert_eq!(
            player.session.queue.current(),
            Some(dir.path().join("c.mp3").as_path())
        );
    }

    #[test]
    fn queue_keyboard_reorder_changes_next_occurrence_without_interrupting_audio() {
        let dir = tempfile::tempdir().unwrap();
        let [current, first, second] =
            ["current.mp3", "first.mp3", "second.mp3"].map(|name| copied_track(dir.path(), name));
        let (mixer, mut output) = rodio::mixer::mixer(2, 44_100);
        let mut view = QueueUi::new(&[]);
        view.player.audio = Audio::with_mixer(mixer);
        view.player.open(current.clone());
        view.player.session.queue.enqueue(first);
        view.player.session.queue.enqueue(second.clone());
        let before = view.frame(vec![]);
        view.focus(queue_controls(&before, "Drag to reorder")[1].id);
        view.key(egui::Key::ArrowUp);
        assert_eq!(view.player.session.queue.current(), Some(current.as_path()));
        assert!(!view.player.audio.is_paused());
        upcoming_is(&view.player, &["second.mp3", "first.mp3"]);
        let frame = view.frame(vec![]);
        assert_eq!(queue_text(&frame, "Queue (2)").len(), 1);

        finish_track(&mut view.player, &view.ctx, &mut output);
        assert_eq!(view.player.session.queue.current(), Some(second.as_path()));
        upcoming_is(&view.player, &["first.mp3"]);
        assert!(view.player.step(false));
        assert_eq!(view.player.session.queue.current(), Some(current.as_path()));
        upcoming_is(&view.player, &["first.mp3"]);
        view.player.toggle_playback();
        assert!(view.player.audio.is_paused());
        view.player.toggle_playback();
        assert!(!view.player.audio.is_paused());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mpris_next_and_previous_match_the_ui_without_consuming_the_queue() {
        use mpris::Command::{Next, Previous};

        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        let (mut ui, mut remote) = (Player::new(None, None), Player::new(None, None));
        let (ui_ctx, remote_ctx) = (view_context(), view_context());
        let (ui_mixer, _ui_output) = rodio::mixer::mixer(2, 44_100);
        let (remote_mixer, _remote_output) = rodio::mixer::mixer(2, 44_100);
        for (player, ctx, mixer) in [
            (&mut ui, &ui_ctx, ui_mixer),
            (&mut remote, &remote_ctx, remote_mixer),
        ] {
            player.audio = Audio::with_mixer(mixer);
            index_mode_test_library(player, ctx, dir.path());
            player.open(a.clone());
            player.session.queue.enqueue(c.clone());
            player.session.queue.enqueue(b.clone());
            player.session.crossfade = true;
        }
        for shuffle in [false, true] {
            if shuffle {
                ui.open(a.clone());
                remote.open(a.clone());
                click_button(&mut ui, &ui_ctx, "Shuffle");
                click_button(&mut remote, &remote_ctx, "Shuffle");
                // Compare both inputs with the same shuffle order.
                remote.shuffle.as_mut().unwrap().order = ui.shuffle.as_ref().unwrap().order.clone();
            }
            for (index, (command, button)) in [
                (Next, "Next"),
                (Next, "Next"),
                (Next, "Next"),
                (Previous, "Previous"),
            ]
            .into_iter()
            .enumerate()
            {
                click_button(&mut ui, &ui_ctx, button);
                remote.apply_mpris_command(command);
                assert_eq!(
                    remote.session.queue, ui.session.queue,
                    "{command:?}, shuffle={shuffle}"
                );
                assert!(remote.loaded && !remote.audio.is_paused());
                assert_eq!(remote.position(), Duration::ZERO);
                assert_eq!(remote.session.queue.upcoming(), &[c.clone(), b.clone()]);
                if !shuffle {
                    let expected = [&b, &c, &c, &b][index];
                    assert_eq!(remote.session.queue.current(), Some(expected.as_path()));
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mpris_play_and_pause_are_idempotent_and_play_pause_matches_the_ui() {
        use mpris::Command::{Pause, Play, PlayPause};

        let dir = tempfile::tempdir().unwrap();
        let current = copied_track(dir.path(), "current.mp3");
        let queued = copied_track(dir.path(), "queued.mp3");
        let (mut ui, mut remote) = (Player::new(None, None), Player::new(None, None));
        let (ui_mixer, _ui_output) = rodio::mixer::mixer(2, 44_100);
        let (remote_mixer, _remote_output) = rodio::mixer::mixer(2, 44_100);
        for (player, mixer) in [(&mut ui, ui_mixer), (&mut remote, remote_mixer)] {
            player.audio = Audio::with_mixer(mixer);
            player.session.queue.play_now(current.clone());
            player.session.queue.enqueue(queued.clone());
            player.session.position_ms = 100;
        }
        let before = remote.session.queue.clone();
        let ctx = view_context();
        remote.apply_mpris_command(Pause);
        assert!(!remote.loaded);
        assert_eq!(remote.position(), Duration::from_millis(100));
        assert_eq!(remote.session.queue, before);
        for (command, button, paused) in [
            (Play, Some("Play"), false),
            (Play, None, false),
            (Pause, Some("Pause"), true),
            (Pause, None, true),
            (PlayPause, Some("Play"), false),
            (PlayPause, Some("Pause"), true),
        ] {
            if let Some(button) = button {
                click_button(&mut ui, &ctx, button);
            }
            remote.apply_mpris_command(command);
            assert!(remote.loaded);
            assert_eq!(remote.audio.is_paused(), paused);
            assert_eq!(remote.audio.is_paused(), ui.audio.is_paused());
            assert_eq!(remote.position(), Duration::from_millis(100));
            assert_eq!(remote.session.queue, before);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mpris_connection_failure_leaves_restored_playback_available_without_autoplay_or_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let current = copied_track(dir.path(), "restored.mp3");
        let mut saved = Session::default();
        saved.queue.play_now(current);
        saved.position_ms = 100;
        saved.save(&path).unwrap();

        let mut player = Player::new(Some(path.clone()), None);
        assert!(
            player.mpris.is_none(),
            "headless construction must not start IPC"
        );
        let (mixer, _output) = rodio::mixer::mixer(2, 44_100);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        // No bus is started and no process-wide environment is changed.
        let address = format!("unix:path={}", dir.path().join("missing-bus").display());
        player.mpris = Some(mpris::Service::start_at_address(address, || {}).unwrap());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while player.mpris.is_some() {
            frame(&mut player, &ctx, egui::RawInput::default());
            assert!(
                std::time::Instant::now() < deadline,
                "failed MPRIS connection was not cleared"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!player.loaded);
        assert_eq!(player.session, saved);
        assert!(player.status.is_none());
        click_button(&mut player, &ctx, "Play");
        assert!(player.loaded && !player.audio.is_paused());
        assert_eq!(player.position(), Duration::from_millis(100));
        assert_eq!(player.session.queue, saved.queue);
        assert_eq!(Session::load(&path).unwrap(), saved);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mpris_snapshot_tracks_ui_metadata_capabilities_and_sample_position() {
        use id3::TagLike as _;
        use mpris::PlaybackStatus::{Paused, Playing, Stopped};

        let dir = tempfile::tempdir().unwrap();
        let [current, next, last] =
            ["a.mp3", "b.mp3", "c.mp3"].map(|name| copied_track(dir.path(), name));
        let outside = tempfile::tempdir().unwrap();
        let queued = copied_track(outside.path(), "queued.mp3");
        let mut tag = id3::Tag::new();
        tag.set_title("Indexed title");
        tag.set_artist("Indexed artist");
        tag.write_to_path(&current, id3::Version::Id3v24).unwrap();
        let (mixer, mut output) = rodio::mixer::mixer(2, 44_100);
        let mut player = Player::new(None, None);
        player.audio = Audio::with_mixer(mixer);
        let ctx = view_context();
        assert_eq!(player.mpris_snapshot(), mpris::Snapshot::default());

        player.open(current.clone());
        player.session.queue.enqueue(queued.clone());
        let before = player.mpris_snapshot();
        let fallback = before.track.unwrap();
        assert_eq!(fallback.title, "a.mp3");
        assert!(fallback.artists.is_empty());
        assert_eq!(fallback.duration, player.audio.duration());
        assert!(fallback.duration.is_some());
        assert_eq!(before.playback_status, Playing);
        assert!(before.can_play && before.can_pause);
        assert!(!before.can_go_next && !before.can_go_previous);

        index_mode_test_library(&mut player, &ctx, dir.path());
        let labels = frame(&mut player, &ctx, egui::RawInput::default());
        let _ = output.nth(4095);
        let after = player.mpris_snapshot();
        let indexed = after.track.unwrap();
        assert_eq!(indexed.id, fallback.id);
        assert_eq!(indexed.title, "Indexed title");
        assert_eq!(indexed.artists, ["Indexed artist"]);
        assert!(labels.contains_key(&indexed.title) && labels.contains_key(&indexed.artists[0]));
        assert_eq!(indexed.duration, fallback.duration);
        assert_eq!(after.position, player.position());
        assert!(after.position > before.position);
        assert!(after.can_go_next && !after.can_go_previous);

        player.apply_mpris_command(mpris::Command::Pause);
        let paused = player.mpris_snapshot();
        assert_eq!(paused.playback_status, Paused);
        assert_eq!(paused.track, Some(indexed));
        assert!(paused.can_play && paused.can_pause);
        player.apply_mpris_command(mpris::Command::Next);
        let advanced = player.mpris_snapshot();
        assert_ne!(advanced.track.unwrap().id, fallback.id);
        assert_eq!(advanced.playback_status, Playing);
        assert!(advanced.can_go_next && advanced.can_go_previous);
        assert_eq!(player.session.queue.current(), Some(next.as_path()));
        player.open(last.clone());
        assert!(!player.mpris_snapshot().can_go_next);
        assert_eq!(player.session.queue.upcoming(), &[queued]);

        let mut restored = Player::new(None, None);
        restored.session.queue.play_now(last);
        restored.session.position_ms = 100;
        let stopped = restored.mpris_snapshot();
        assert_eq!(stopped.playback_status, Stopped);
        assert_eq!(stopped.track.unwrap().title, "c.mp3");
        assert_eq!(stopped.position, Duration::from_millis(100));
        assert!(stopped.can_play && !stopped.can_pause);
    }

    #[test]
    fn reopening_restores_the_queue_and_position_without_starting_audio() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let mut session = Session::default();
        session.queue.play_now("current.mp3".into());
        session.queue.enqueue("next.mp3".into());
        session.position_ms = 17_543;
        session.save(&path).unwrap();

        let player = Player::new(Some(path), None);
        assert_eq!(player.session, session);
        assert!(!player.loaded);
        assert!(player.audio.is_paused());
        assert_eq!(player.position(), Duration::from_millis(17_543));
    }
}
