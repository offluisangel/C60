use std::{
    collections::VecDeque,
    fs::File,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use c60::{
    AudioFormat,
    metadata::{MAX_TAG_SIZE, read_container_tags},
};
use eframe::egui::{self, ColorImage, Context, TextureHandle, TextureOptions, Ui};
use id3::frame::PictureType;
use image::{ImageFormat, ImageReader, imageops::FilterType};
use lofty::{file::TaggedFileExt, picture::PictureType as ContainerPictureType};

pub const ICON: &[u8] = include_bytes!("../assets/icono.png");
const COVER_SIZE: u32 = 256;
const COVER_FADE_TIME: f64 = 0.180;

fn read_cover(path: &Path) -> Option<ColorImage> {
    read_cover_at_size(path, COVER_SIZE)
}

fn read_cover_at_size(path: &Path, output_size: u32) -> Option<ColorImage> {
    match AudioFormat::from_path(path)? {
        AudioFormat::Mp3 => read_mp3_cover(path, output_size),
        AudioFormat::Flac | AudioFormat::Wav => {
            let file = read_container_tags(path, true)?;
            let pictures = || file.tags().iter().flat_map(|tag| tag.pictures());
            let front = |picture: &&lofty::picture::Picture| {
                picture.pic_type() == ContainerPictureType::CoverFront
            };
            pictures()
                .filter(front)
                .chain(pictures().filter(|picture| !front(picture)))
                .find_map(|picture| decode_at_size(picture.data(), output_size))
        }
    }
}

fn read_mp3_cover(path: &Path, output_size: u32) -> Option<ColorImage> {
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut header = [0; 10];
    file.read_exact(&mut header).ok()?;
    if &header[..3] != b"ID3" || header[6..].iter().any(|&byte| byte > 127) {
        return None;
    }
    let size = header[6..]
        .iter()
        .fold(0usize, |size, &byte| (size << 7) | usize::from(byte));
    if size == 0 || size > MAX_TAG_SIZE {
        return None;
    }
    let mut tag_bytes = Vec::with_capacity(header.len() + size);
    tag_bytes.extend(header);
    file.take(size as u64).read_to_end(&mut tag_bytes).ok()?;
    if tag_bytes.len() != header.len() + size {
        return None;
    }
    let tag = id3::Tag::read_from2(Cursor::new(tag_bytes)).ok()?;
    tag.pictures()
        .filter(|picture| picture.picture_type == PictureType::CoverFront)
        .chain(
            tag.pictures()
                .filter(|picture| picture.picture_type != PictureType::CoverFront),
        )
        .find_map(|picture| decode_at_size(&picture.data, output_size))
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    decode_at_size(bytes, COVER_SIZE)
}

fn decode_at_size(bytes: &[u8], output_size: u32) -> Option<ColorImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(reader.format()?, ImageFormat::Jpeg | ImageFormat::Png) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let (width, height) = (image.width(), image.height());
    let side = width.min(height);
    if side == 0 {
        return None;
    }
    let square =
        image::imageops::crop_imm(&image, (width - side) / 2, (height - side) / 2, side, side);
    let rgba = image::imageops::resize(&*square, output_size, output_size, FilterType::Triangle);
    Some(ColorImage::from_rgba_unmultiplied(
        [output_size as usize; 2],
        rgba.as_raw(),
    ))
}

type Revision = u64;
struct Worker {
    requests: Sender<(Revision, PathBuf)>,
    results: Receiver<(Revision, Option<ColorImage>)>,
}

impl Worker {
    fn spawn(ctx: Context) -> Option<Self> {
        let (requests, pending) = mpsc::channel::<(Revision, PathBuf)>();
        let (deliver, results) = mpsc::channel();
        std::thread::Builder::new()
            .name("audio-cover-reader".into())
            .spawn(move || {
                while let Ok(first) = pending.recv() {
                    // Skip selections that changed while the previous decode was in progress.
                    let (revision, path) = pending.try_iter().last().unwrap_or(first);
                    if deliver.send((revision, read_cover(&path))).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .ok()?;
        Some(Self { requests, results })
    }
}

struct CoverFade {
    from: Arc<ColorImage>,
    to: Arc<ColorImage>,
    started: f64,
}

#[derive(Default)]
pub struct Artwork {
    track: Option<PathBuf>,
    revision: Revision,
    worker: Option<Worker>,
    cover: Option<Arc<ColorImage>>,
    shown: Option<(Arc<ColorImage>, TextureHandle)>,
    fade: Option<CoverFade>,
    fade_logo: Option<Arc<ColorImage>>,
    icon: Option<TextureHandle>,
}

impl Artwork {
    fn update(&mut self, ctx: &Context, track: Option<&Path>) {
        if self.track.as_deref() != track {
            self.track = track.map(Path::to_path_buf);
            self.revision = self.revision.wrapping_add(1);
            if let Some(path) = &self.track {
                if self.worker.is_none() {
                    self.worker = Worker::spawn(ctx.clone());
                }
                if !self.worker.as_ref().is_some_and(|worker| {
                    worker.requests.send((self.revision, path.clone())).is_ok()
                }) {
                    self.resolve_cover(ctx, None);
                }
            } else {
                self.cover = None;
                self.fade = None;
            }
        }
        if let Some((_, image)) = self.worker.as_ref().and_then(|worker| {
            worker
                .results
                .try_iter()
                .filter(|(revision, _)| *revision == self.revision)
                .last()
        }) {
            self.resolve_cover(ctx, image);
        }
    }

    fn resolve_cover(&mut self, ctx: &Context, image: Option<ColorImage>) {
        if self.cover.as_deref() == image.as_ref() {
            return;
        }
        self.cover = image.map(Arc::new);
        self.fade = None;
        if ctx.style().animation_time > 0.0 {
            // Retarget from the pixels actually painted, not the previous
            // destination: an interrupted blend must not jump to either cover.
            let from = self.shown.as_ref().map(|(pixels, _)| pixels.clone());
            let to = self.cover.clone();
            self.fade = Some(CoverFade {
                from: from.unwrap_or_else(|| self.fade_logo()),
                to: to.unwrap_or_else(|| self.fade_logo()),
                started: ctx.input(|input| input.time),
            });
        }
    }

    fn fade_logo(&mut self) -> Arc<ColorImage> {
        self.fade_logo
            .get_or_insert_with(|| {
                let side = COVER_SIZE as usize;
                let inset = (side as f32 * (1.0 - 0.66) / 2.0).round() as usize;
                let logo_side = side - 2 * inset;
                let mut canvas = ColorImage::filled([side; 2], egui::Color32::TRANSPARENT);
                if let Some(logo) = decode_at_size(ICON, logo_side as u32) {
                    for (row, source) in logo.pixels.chunks_exact(logo_side).enumerate() {
                        let offset = (row + inset) * side + inset;
                        canvas.pixels[offset..offset + logo_side].copy_from_slice(source);
                    }
                }
                Arc::new(canvas)
            })
            .clone()
    }

    fn visible_pixels(&mut self, ctx: &Context) -> Option<Arc<ColorImage>> {
        let now = ctx.input(|input| input.time);
        if let Some(fade) = &self.fade
            && ctx.style().animation_time > 0.0
            && now < fade.started + COVER_FADE_TIME
        {
            ctx.request_repaint();
            if now <= fade.started {
                return self.shown.as_ref().map(|(pixels, _)| pixels.clone());
            }
            let progress = ((now - fade.started) / COVER_FADE_TIME) as f32;
            let pixels = fade
                .from
                .pixels
                .iter()
                .zip(&fade.to.pixels)
                .map(|(from, to)| from.lerp_to_gamma(*to, progress))
                .collect();
            return Some(Arc::new(ColorImage::new(fade.to.size, pixels)));
        }
        self.fade = None;
        self.cover.clone()
    }

    pub fn show_logo(&mut self, ui: &mut Ui, side: f32) {
        let size = egui::Vec2::splat(side);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if let Some(icon) = bundled_icon(ui.ctx(), &mut self.icon) {
            egui::Image::new((icon, size)).paint_at(ui, rect);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, track: Option<&Path>, side: f32) {
        self.update(ui.ctx(), track);
        let size = egui::Vec2::splat(side);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if let Some(pixels) = self.visible_pixels(ui.ctx()) {
            let (shown, texture) = self.shown.get_or_insert_with(|| {
                let texture = ui.ctx().load_texture(
                    "current-track-cover",
                    pixels.clone(),
                    TextureOptions::LINEAR,
                );
                (pixels.clone(), texture)
            });
            if !Arc::ptr_eq(shown, &pixels) {
                texture.set(pixels.clone(), TextureOptions::LINEAR);
                *shown = pixels;
            }
            egui::Image::new((texture.id(), size))
                .corner_radius(8)
                .paint_at(ui, rect);
        } else {
            self.shown = None;
            paint_fallback(ui, &mut self.icon, rect, size);
        }
    }
}

fn bundled_icon(ctx: &Context, icon: &mut Option<TextureHandle>) -> Option<egui::TextureId> {
    if icon.is_none() {
        *icon =
            decode(ICON).map(|pixels| ctx.load_texture("c60-logo", pixels, TextureOptions::LINEAR));
    }
    icon.as_ref().map(TextureHandle::id)
}

fn paint_fallback(ui: &Ui, icon: &mut Option<TextureHandle>, rect: egui::Rect, size: egui::Vec2) {
    if let Some(icon) = bundled_icon(ui.ctx(), icon) {
        let icon_size = size * 0.66;
        let icon_rect = egui::Rect::from_center_size(rect.center(), icon_size);
        egui::Image::new((icon, icon_size)).paint_at(ui, icon_rect);
    }
}

const THUMBNAIL_SIZE: u32 = 64;
const THUMBNAIL_LIMIT: usize = 96;
type ThumbnailResult = (PathBuf, Option<ColorImage>);

struct ThumbnailWorker {
    requests: mpsc::SyncSender<PathBuf>,
    results: Receiver<ThumbnailResult>,
}

impl ThumbnailWorker {
    fn spawn(ctx: Context) -> Option<Self> {
        let (requests, pending) = mpsc::sync_channel::<PathBuf>(1);
        let (deliver, results) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("audio-thumbnail-reader".into())
            .spawn(move || {
                while let Ok(path) = pending.recv() {
                    let pixels = read_cover_at_size(&path, THUMBNAIL_SIZE);
                    if deliver.send((path, pixels)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .ok()?;
        Some(Self { requests, results })
    }
}

#[derive(Default)]
pub struct Thumbnails {
    worker: Option<ThumbnailWorker>,
    pending: bool,
    // Oldest insertion first. Failed decodes share the same capacity as textures.
    cache: VecDeque<(PathBuf, Option<TextureHandle>)>,
    icon: Option<TextureHandle>,
}

impl Thumbnails {
    pub fn update<'a>(&mut self, ctx: &Context, paths: impl IntoIterator<Item = &'a Path>) {
        let completed = match self.worker.as_ref().filter(|_| self.pending) {
            Some(worker) => {
                let completed = match worker.results.try_recv() {
                    Ok(result) => Some(result),
                    Err(mpsc::TryRecvError::Empty) => return,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.worker = None;
                        None
                    }
                };
                self.pending = false;
                completed
            }
            None => None,
        };

        let visible: Vec<_> = paths.into_iter().take(THUMBNAIL_LIMIT).collect();
        if let Some((path, pixels)) = completed
            && visible.contains(&path.as_path())
        {
            if self.cache.len() == THUMBNAIL_LIMIT {
                let victim = self
                    .cache
                    .iter()
                    .position(|(cached, _)| !visible.contains(&cached.as_path()))
                    .expect("a full thumbnail cache has an offscreen entry for a visible miss");
                self.cache.remove(victim);
            }
            let texture = pixels
                .map(|pixels| ctx.load_texture("track-thumbnail", pixels, TextureOptions::LINEAR));
            self.cache.push_back((path, texture));
        }

        if let Some(path) = visible.into_iter().find(|path| self.cached(path).is_none()) {
            if self.worker.is_none() {
                self.worker = ThumbnailWorker::spawn(ctx.clone());
            }
            if let Some(worker) = &self.worker {
                if worker.requests.try_send(path.to_path_buf()).is_ok() {
                    self.pending = true;
                } else {
                    self.worker = None;
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, path: &Path, side: f32) {
        let size = egui::Vec2::splat(side);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if let Some(Some(texture)) = self.cached(path) {
            egui::Image::new((texture.id(), size))
                .corner_radius(3)
                .paint_at(ui, rect);
        } else {
            paint_fallback(ui, &mut self.icon, rect, size);
        }
    }

    fn cached(&self, path: &Path) -> Option<&Option<TextureHandle>> {
        self.cache
            .iter()
            .find(|(cached, _)| cached.as_path() == path)
            .map(|(_, texture)| texture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;
    use id3::{
        TagLike, Version,
        frame::{Picture, PictureType},
    };
    use std::{collections::HashMap, io::Cursor};

    const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/audio-test.mp3");

    fn picture(color: [u8; 3], kind: PictureType, jpeg: bool) -> Picture {
        let image = image::RgbImage::from_pixel(24, 24, image::Rgb(color));
        let mut bytes = Cursor::new(Vec::new());
        let format = if jpeg {
            image::ImageFormat::Jpeg
        } else {
            image::ImageFormat::Png
        };
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut bytes, format)
            .unwrap();
        Picture {
            mime_type: if jpeg { "image/jpeg" } else { "image/png" }.into(),
            picture_type: kind,
            description: String::new(),
            data: bytes.into_inner(),
        }
    }

    #[test]
    fn reads_native_flac_and_embedded_wav_covers() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            (
                "cover.flac",
                &include_bytes!("../tests/fixtures/audio-test.flac")[..],
            ),
            (
                "cover.wav",
                &include_bytes!("../tests/fixtures/audio-test.wav")[..],
            ),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let image = read_cover(&path).unwrap_or_else(|| panic!("missing cover in {name}"));
            assert_eq!(image.size, [256, 256]);
            assert!(image.pixels[0].r() > 220 && image.pixels[0].g() < 20);
        }
    }

    #[test]
    fn reads_embedded_jpeg_and_prefers_the_front_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("with-cover.mp3");
        std::fs::write(&path, SAMPLE).unwrap();
        let mut tag = id3::Tag::new();
        tag.add_frame(picture([0, 240, 0], PictureType::CoverBack, false));
        tag.add_frame(picture([240, 0, 0], PictureType::CoverFront, true));
        tag.write_to_path(&path, Version::Id3v24).unwrap();
        let image = read_cover(&path).expect("embedded front cover");
        assert_eq!(image.size, [256, 256]);
        assert!(image.pixels[0].r() > 220 && image.pixels[0].g() < 20);
    }

    #[test]
    fn reads_png_and_falls_back_for_missing_or_corrupt_art() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover-states.mp3");
        std::fs::write(&path, SAMPLE).unwrap();
        assert!(read_cover(&path).is_none());
        let mut tag = id3::Tag::new();
        let mut invalid = picture([0, 0, 200], PictureType::CoverFront, false);
        invalid.data.truncate(6);
        tag.add_frame(invalid);
        tag.write_to_path(&path, Version::Id3v24).unwrap();
        assert!(read_cover(&path).is_none());
        let mut tag = id3::Tag::new();
        tag.add_frame(picture([0, 0, 200], PictureType::CoverFront, false));
        tag.write_to_path(&path, Version::Id3v24).unwrap();
        assert_eq!(
            read_cover(&path).unwrap().pixels[0],
            egui::Color32::from_rgb(0, 0, 200)
        );
    }

    #[test]
    fn a_panorama_is_center_cropped_without_expanding_the_source() {
        let image = image::RgbImage::from_fn(4096, 8, |x, _| {
            if (2044..2052).contains(&x) {
                image::Rgb([25, 160, 50])
            } else {
                image::Rgb([200, 10, 40])
            }
        });
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let cover = decode(bytes.get_ref()).expect("valid wide cover");
        assert_eq!(cover.size, [256, 256]);
        assert!(
            cover
                .pixels
                .iter()
                .all(|p| *p == egui::Color32::from_rgb(25, 160, 50))
        );
    }

    #[test]
    fn an_old_worker_result_cannot_replace_the_selected_cover() {
        let ctx = Context::default();
        let (requests, pending) = mpsc::channel();
        let (deliver, results) = mpsc::channel();
        let mut artwork = Artwork {
            worker: Some(Worker { requests, results }),
            ..Default::default()
        };
        let first = Path::new("first.mp3");
        let second = Path::new("second.mp3");
        artwork.update(&ctx, Some(first));
        let (old, _) = pending.try_recv().unwrap();
        artwork.update(&ctx, Some(second));
        let (current, _) = pending.try_recv().unwrap();
        let image = decode(ICON).expect("the bundled app icon is valid PNG");
        deliver.send((old, Some(image.clone()))).unwrap();
        artwork.update(&ctx, Some(second));
        assert!(artwork.cover.is_none());
        deliver.send((current, Some(image.clone()))).unwrap();
        artwork.update(&ctx, Some(second));
        assert!(artwork.cover.is_some());
        artwork.update(&ctx, None);
        deliver.send((current, Some(image))).unwrap();
        artwork.update(&ctx, None);
        assert!(artwork.cover.is_none());
    }

    struct ArtworkUi {
        ctx: Context,
        artwork: Artwork,
        pending: Receiver<(Revision, PathBuf)>,
        deliver: Sender<(Revision, Option<ColorImage>)>,
        textures: HashMap<egui::TextureId, Arc<ColorImage>>,
    }

    impl ArtworkUi {
        fn new() -> Self {
            let (requests, pending) = mpsc::channel();
            let (deliver, results) = mpsc::channel();
            Self {
                ctx: Context::default(),
                artwork: Artwork {
                    worker: Some(Worker { requests, results }),
                    ..Default::default()
                },
                pending,
                deliver,
                textures: HashMap::new(),
            }
        }

        fn motion(&self, animation_time: f32) {
            self.ctx
                .style_mut(|style| style.animation_time = animation_time);
        }

        fn draw(&mut self, track: Option<&Path>, time: f64) -> [Color32; 2] {
            let mut rect = egui::Rect::NOTHING;
            let output = self.ctx.run(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        rect = egui::Rect::from_min_size(
                            ui.next_widget_position(),
                            egui::Vec2::splat(100.0),
                        );
                        self.artwork.show(ui, track, 100.0);
                    });
                },
            );
            for (id, delta) in output.textures_delta.set {
                assert!(delta.pos.is_none());
                let egui::ImageData::Color(pixels) = delta.image;
                self.textures.insert(id, pixels);
            }
            let meshes = self.ctx.tessellate(output.shapes, output.pixels_per_point);
            let mut images = meshes
                .iter()
                .filter_map(|clipped| match &clipped.primitive {
                    egui::epaint::Primitive::Mesh(mesh)
                        if mesh.texture_id != egui::TextureId::default() =>
                    {
                        Some(mesh)
                    }
                    _ => None,
                });
            let mesh = images.next().expect("artwork is drawn");
            assert!(images.next().is_none());
            let bounds = mesh.calc_bounds();
            let pixels = &self.textures[&mesh.texture_id];
            // Sample away from the rounded/antialiased edges: once outside the
            // inset logo footprint, and once where the logo has a solid mark.
            let samples = [egui::vec2(0.12, 0.5), egui::vec2(0.5, 0.35)].map(|uv| {
                let point = rect.min + uv * rect.size();
                if bounds.contains(point) {
                    let uv = (point - bounds.min) / bounds.size();
                    pixels[(
                        (uv.x * pixels.size[0] as f32) as usize,
                        (uv.y * pixels.size[1] as f32) as usize,
                    )]
                } else {
                    Color32::TRANSPARENT
                }
            });
            for id in output.textures_delta.free {
                self.textures.remove(&id);
            }
            samples
        }

        fn select(&mut self, track: &Path, time: f64) -> (Revision, [Color32; 2]) {
            let samples = self.draw(Some(track), time);
            let (revision, path) = self.pending.try_recv().expect("new cover requested");
            assert_eq!(path, track);
            (revision, samples)
        }

        fn resolve(&self, revision: Revision, color: Option<Color32>) {
            self.deliver
                .send((
                    revision,
                    color.map(|color| ColorImage::filled([COVER_SIZE as usize; 2], color)),
                ))
                .unwrap();
        }

        fn playing_red() -> Self {
            let mut ui = Self::new();
            let track = Path::new("red.mp3");
            ui.motion(0.0);
            let (revision, _) = ui.select(track, 0.0);
            ui.resolve(revision, Some(Color32::RED));
            assert_eq!(ui.draw(Some(track), 0.01), [Color32::RED; 2]);
            ui.motion(0.5); // Positive enables the dedicated 180 ms duration.
            ui
        }
    }

    #[test]
    fn playing_cover_retains_previous_until_resolved_and_fades_for_180_ms() {
        let mut ui = ArtworkUi::playing_red();
        let blue = Path::new("blue.mp3");
        let (revision, pending) = ui.select(blue, 0.5);
        assert_eq!(pending, [Color32::RED; 2]);
        assert_eq!(ui.draw(Some(blue), 0.9), [Color32::RED; 2]);
        ui.resolve(revision, Some(Color32::BLUE));
        assert_eq!(ui.draw(Some(blue), 1.0), [Color32::RED; 2]);
        assert_eq!(
            ui.draw(Some(blue), 1.09),
            [Color32::from_rgb(128, 0, 128); 2]
        );
        assert_ne!(ui.draw(Some(blue), 1.179), [Color32::BLUE; 2]);
        assert_eq!(ui.draw(Some(blue), 1.18), [Color32::BLUE; 2]);
    }

    #[test]
    fn playing_cover_retargets_from_the_visible_blend_and_ignores_stale_results() {
        let mut ui = ArtworkUi::playing_red();
        let blue = Path::new("blue.mp3");
        let (revision, _) = ui.select(blue, 0.5);
        ui.resolve(revision, Some(Color32::BLUE));
        ui.draw(Some(blue), 1.0);
        let blended = ui.draw(Some(blue), 1.09);
        assert_eq!(blended, [Color32::from_rgb(128, 0, 128); 2]);

        let skipped = Path::new("skipped.mp3");
        let (stale, pending) = ui.select(skipped, 1.09);
        assert_eq!(pending, blended);
        let green = Path::new("green.mp3");
        let (latest, pending) = ui.select(green, 1.09);
        assert_eq!(pending, blended);
        ui.resolve(stale, Some(Color32::YELLOW));
        let still_blending = ui.draw(Some(green), 1.10);
        assert_eq!(still_blending, [Color32::from_rgb(113, 0, 142); 2]);
        ui.resolve(latest, Some(Color32::GREEN));
        assert_eq!(ui.draw(Some(green), 1.10), still_blending);
        assert_eq!(
            ui.draw(Some(green), 1.19),
            [Color32::from_rgb(57, 128, 71); 2]
        );
        assert_eq!(ui.draw(Some(green), 1.28), [Color32::GREEN; 2]);
    }

    #[test]
    fn playing_cover_fades_to_the_logo_after_a_missing_cover_resolves() {
        let mut ui = ArtworkUi::playing_red();
        let missing = Path::new("missing.mp3");
        let (revision, pending) = ui.select(missing, 0.5);
        assert_eq!(pending, [Color32::RED; 2]);
        ui.resolve(revision, None);
        assert_eq!(ui.draw(Some(missing), 1.0), [Color32::RED; 2]);
        assert_eq!(
            ui.draw(Some(missing), 1.09)[0],
            Color32::from_rgba_premultiplied(128, 0, 0, 128)
        );
        let logo = ui.draw(Some(missing), 1.18);
        assert_eq!(logo[0], Color32::TRANSPARENT);
        assert_eq!(logo[1].a(), 255);
        assert_eq!(logo, ui.draw(None, 1.18));
    }

    #[test]
    fn playing_cover_snaps_when_reduced_motion_is_enabled() {
        let mut ui = ArtworkUi::playing_red();
        let blue = Path::new("blue.mp3");
        let (revision, _) = ui.select(blue, 0.5);
        ui.resolve(revision, Some(Color32::BLUE));
        ui.draw(Some(blue), 1.0);
        assert_eq!(
            ui.draw(Some(blue), 1.09),
            [Color32::from_rgb(128, 0, 128); 2]
        );
        ui.motion(-1.0);
        assert_eq!(ui.draw(Some(blue), 1.09), [Color32::BLUE; 2]);

        let green = Path::new("green.mp3");
        ui.motion(0.0);
        let (revision, pending) = ui.select(green, 1.10);
        assert_eq!(pending, [Color32::BLUE; 2]);
        ui.resolve(revision, Some(Color32::GREEN));
        assert_eq!(ui.draw(Some(green), 1.11), [Color32::GREEN; 2]);
    }

    fn controlled_thumbnails() -> (
        Thumbnails,
        Receiver<PathBuf>,
        mpsc::SyncSender<ThumbnailResult>,
    ) {
        let (requests, pending) = mpsc::sync_channel(1);
        let (deliver, results) = mpsc::sync_channel(1);
        let thumbnails = Thumbnails {
            worker: Some(ThumbnailWorker { requests, results }),
            ..Default::default()
        };
        (thumbnails, pending, deliver)
    }

    fn paint_thumbnail(ctx: &Context, thumbnails: &mut Thumbnails, path: &Path) -> egui::TextureId {
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| thumbnails.show(ui, path, 32.0));
        });
        ctx.tessellate(output.shapes, output.pixels_per_point)
            .iter()
            .find_map(|clipped| match &clipped.primitive {
                egui::epaint::Primitive::Mesh(mesh)
                    if mesh.texture_id != egui::TextureId::default() =>
                {
                    Some(mesh.texture_id)
                }
                _ => None,
            })
            .expect("thumbnail or fallback painted")
    }

    #[test]
    fn header_and_missing_covers_use_the_turntable_icon() {
        let ctx = Context::default();
        let mut artwork = Artwork::default();
        let mut thumbnails = Thumbnails::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                artwork.show_logo(ui, 29.0);
                artwork.show(ui, None, 200.0);
                thumbnails.show(ui, Path::new("missing.mp3"), 32.0);
            });
        });
        let mut icon_textures = 0;
        for (_, delta) in output.textures_delta.set {
            let egui::ImageData::Color(image) = delta.image;
            if image.size == [256, 256] {
                assert_eq!(
                    image.pixels[70 * 256 + 128],
                    egui::Color32::from_rgb(253, 237, 235)
                );
                icon_textures += 1;
            }
        }
        assert_eq!(icon_textures, 2, "artwork and thumbnail icon textures");
    }

    #[test]
    fn thumbnails_paint_a_cover_or_fallback_and_cache_misses() {
        let ctx = Context::default();
        let (mut thumbnails, pending, deliver) = controlled_thumbnails();
        let cover = Path::new("cover.mp3");
        let missing = Path::new("missing.mp3");
        thumbnails.update(&ctx, [cover, missing]);
        let request = pending.try_recv().expect("first visible cover scheduled");
        assert_eq!(request, cover);
        let fallback = paint_thumbnail(&ctx, &mut thumbnails, cover);
        let pixels = ColorImage::filled([2, 2], egui::Color32::RED);
        deliver.try_send((request, Some(pixels))).unwrap();
        thumbnails.update(&ctx, [cover, missing]);
        let request = pending.try_recv().unwrap();
        assert_eq!(request, missing);
        deliver.try_send((request, None)).unwrap();
        thumbnails.update(&ctx, [cover, missing]);
        assert_ne!(paint_thumbnail(&ctx, &mut thumbnails, cover), fallback);
        assert_eq!(paint_thumbnail(&ctx, &mut thumbnails, missing), fallback);
        thumbnails.update(&ctx, [cover, missing]);
        assert_eq!(pending.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    #[test]
    fn thumbnails_keep_only_one_request_and_switch_to_the_latest_visible_rows() {
        let ctx = Context::default();
        let (mut thumbnails, pending, deliver) = controlled_thumbnails();
        let first = Path::new("first.mp3");
        let abandoned = Path::new("abandoned.mp3");
        let latest = Path::new("latest.mp3");
        thumbnails.update(&ctx, [first, abandoned]);
        let request = pending.try_recv().expect("first visible path scheduled");
        assert_eq!(request, first);
        thumbnails.update(&ctx, [first, abandoned]);
        thumbnails.update(&ctx, [latest]);
        assert_eq!(pending.try_recv(), Err(mpsc::TryRecvError::Empty));
        let pixels = ColorImage::filled([2, 2], egui::Color32::RED);
        deliver.try_send((request, Some(pixels))).unwrap();
        thumbnails.update(&ctx, [latest]);
        assert_eq!(pending.try_recv().unwrap(), latest);
        assert_eq!(
            paint_thumbnail(&ctx, &mut thumbnails, first),
            paint_thumbnail(&ctx, &mut thumbnails, latest)
        );
    }

    #[test]
    fn thumbnails_bound_visible_work_and_evict_offscreen_entries() {
        let ctx = Context::default();
        let (mut thumbnails, pending, deliver) = controlled_thumbnails();
        let paths: Vec<_> = (0..=THUMBNAIL_LIMIT)
            .map(|i| PathBuf::from(format!("{i}.mp3")))
            .collect();
        for expected in &paths[..THUMBNAIL_LIMIT] {
            thumbnails.update(&ctx, paths.iter().map(PathBuf::as_path));
            let request = pending.try_recv().expect("uncached visible path scheduled");
            assert_eq!(&request, expected);
            deliver.try_send((request, None)).unwrap();
        }
        thumbnails.update(&ctx, paths.iter().map(PathBuf::as_path));
        assert_eq!(pending.try_recv(), Err(mpsc::TryRecvError::Empty));

        let newest = paths[THUMBNAIL_LIMIT].as_path();
        thumbnails.update(&ctx, [paths[0].as_path(), newest]);
        let request = pending.try_recv().unwrap();
        assert_eq!(request, newest);
        deliver.try_send((request, None)).unwrap();
        thumbnails.update(&ctx, [paths[0].as_path(), newest]);
        assert_eq!(pending.try_recv(), Err(mpsc::TryRecvError::Empty));
        thumbnails.update(&ctx, [paths[1].as_path()]);
        assert_eq!(pending.try_recv().unwrap(), paths[1]);
    }

    #[test]
    fn thumbnail_worker_decodes_embedded_art_at_thumbnail_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("thumbnail.mp3");
        std::fs::write(&path, SAMPLE).unwrap();
        let mut tag = id3::Tag::new();
        tag.add_frame(picture([0, 0, 200], PictureType::CoverFront, false));
        tag.write_to_path(&path, Version::Id3v24).unwrap();
        let worker = ThumbnailWorker::spawn(Context::default()).expect("thumbnail worker starts");
        worker.requests.try_send(path.clone()).unwrap();
        let (result_path, pixels) = worker
            .results
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(result_path, path);
        let pixels = pixels.expect("embedded thumbnail");
        assert_eq!(pixels.size, [THUMBNAIL_SIZE as usize; 2]);
        assert_eq!(pixels.pixels[0], egui::Color32::from_rgb(0, 0, 200));
    }

    #[test]
    fn rejects_an_excessive_tag_size_before_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oversized-tag.mp3");
        std::fs::write(&path, [b'I', b'D', b'3', 4, 0, 0, 0x7f, 0x7f, 0x7f, 0x7f]).unwrap();
        assert!(read_cover(&path).is_none());
    }
}
