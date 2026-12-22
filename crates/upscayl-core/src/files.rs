use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::metadata::Orientation;
use image::{
    DynamicImage, GenericImageView, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits,
    Rgb, RgbImage, RgbaImage,
};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use walkdir::WalkDir;
use zune_jpeg::{
    JpegDecoder, JpegScale,
    zune_core::{colorspace::ColorSpace, options::DecoderOptions},
};

#[cfg(target_os = "macos")]
mod apple;

pub const EXTENSIONS: &[&str] = &[
    "png",
    "jpg",
    "jpeg",
    "jfif",
    "webp",
    "tif",
    "tiff",
    "bmp",
    "gif",
    #[cfg(target_os = "macos")]
    "heic",
    #[cfg(target_os = "macos")]
    "heif",
    #[cfg(target_os = "macos")]
    "avif",
];
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PIXELS: u64 = 100_000_000;
const MAX_EDGE: u32 = u16::MAX as u32;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Png,
    Jpeg,
    Webp,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    pub fn validate_size(self, width: u32, height: u32) -> Result<()> {
        validate_size(width, height)?;
        ensure!(
            self != Self::Webp || width.max(height) <= 16_383,
            "WebP supports up to 16,383 pixels per side. Choose PNG or JPEG for this size."
        );
        Ok(())
    }
}

pub fn validate_size(width: u32, height: u32) -> Result<()> {
    ensure!(width > 0 && height > 0, "Image dimensions must be positive");
    ensure!(
        width.max(height) <= MAX_EDGE && u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "{width} × {height} exceeds the limit of 100 megapixels or 65,535 pixels per side"
    );
    Ok(())
}

pub fn inputs(paths: &[PathBuf], recursive: bool) -> Result<Vec<PathBuf>> {
    Ok(scan(paths, recursive)?.0)
}

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        })
}

pub fn scan(paths: &[PathBuf], recursive: bool) -> Result<(Vec<PathBuf>, bool)> {
    let mut seen = HashSet::new();
    let mut roots = HashSet::new();
    let mut files = Vec::new();
    let mut add = |file: PathBuf| {
        if paths.len() == 1 || seen.insert(file.clone()) {
            files.push(file);
        }
    };
    for path in paths {
        let root = path
            .canonicalize()
            .with_context(|| format!("Cannot locate {}", path.display()))?;
        let info = root.metadata()?;
        if !info.is_dir() {
            if info.is_file() && supported(path) {
                add(root);
            }
            continue;
        }
        if !roots.insert(root.clone()) {
            continue;
        }
        let mut walk = WalkDir::new(root).sort_by_file_name();
        if !recursive {
            walk = walk.max_depth(1);
        }
        for entry in walk.min_depth(1) {
            let entry = entry?;
            if entry.file_type().is_file() && supported(entry.path()) {
                add(entry.into_path());
            }
        }
    }
    ensure!(!files.is_empty(), "No supported images found");
    Ok((files, !roots.is_empty()))
}

static UNINTERRUPTED: AtomicBool = AtomicBool::new(false);

struct Input<'a> {
    file: File,
    cancel: &'a AtomicBool,
}

impl Read for Input<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        check_cancel(self.cancel)?;
        self.file.read(bytes)
    }
}

impl Seek for Input<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        check_cancel(self.cancel)?;
        self.file.seek(position)
    }
}

enum Decoder<'a, D> {
    Jpeg(Box<JpegDecoder<BufReader<Input<'a>>>>),
    #[cfg(target_os = "macos")]
    Apple(apple::Photo),
    Other(D),
}

impl<D: ImageDecoder> Decoder<'_, D> {
    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Jpeg(jpeg) => {
                let (width, height) = jpeg.dimensions().unwrap_or_default();
                (width as u32, height as u32)
            }
            #[cfg(target_os = "macos")]
            Self::Apple(photo) => photo.size,
            Self::Other(decoder) => decoder.dimensions(),
        }
    }

    fn exif_metadata(&mut self) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Jpeg(jpeg) => Ok(jpeg.exif().cloned()),
            #[cfg(target_os = "macos")]
            Self::Apple(_) => Ok(None),
            Self::Other(decoder) => Ok(decoder.exif_metadata()?),
        }
    }

    fn icc_profile(&mut self) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Jpeg(jpeg) => Ok(jpeg.icc_profile()),
            #[cfg(target_os = "macos")]
            Self::Apple(_) => Ok(None),
            Self::Other(decoder) => Ok(decoder.icc_profile()?),
        }
    }

    fn orientation(&mut self) -> Result<Orientation> {
        if let Some(exif) = self.exif_metadata()? {
            let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(&exif);
            Ok(Orientation::from_exif_chunk(tiff).unwrap_or(Orientation::NoTransforms))
        } else if let Self::Other(decoder) = self {
            Ok(decoder.orientation()?)
        } else {
            Ok(Orientation::NoTransforms)
        }
    }

    #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
    fn can_thumbnail_jpeg(&mut self, edge: u32, bytes: u64) -> bool {
        let (width, height) = self.dimensions();
        let Self::Jpeg(jpeg) = self else {
            return false;
        };
        if edge >= width.max(height)
            || u64::from(width) * u64::from(height) < 2_000_000
            || !matches!(
                jpeg.input_colorspace(),
                Some(ColorSpace::RGB | ColorSpace::YCbCr)
            )
            || jpeg.icc_profile().is_some()
        {
            return false;
        }
        let Some(info) = jpeg.info() else {
            return false;
        };
        let baseline = zune_jpeg::ImageInfo::default().sof;
        if info.sof != baseline
            || info.pixel_density != 8
            || info.components != 3
            || !info.gain_map_info.is_empty()
            || info.multi_picture_information.is_some()
        {
            return false;
        }
        let reader = jpeg.inner_reader();
        let Ok(start) = reader.position() else {
            return false;
        };
        let Some(offset) = bytes.checked_sub(start + 2) else {
            return false;
        };
        matches!(reader.peek_at(offset as usize, 2), Ok([0xff, 0xd9]))
    }

    fn read(
        mut self,
        path: &Path,
        bytes: u64,
        max_edge: Option<u32>,
        cancel: &AtomicBool,
    ) -> Result<Preview> {
        let orientation = self.orientation()?;
        let size = oriented_size(self.dimensions(), orientation);
        let (width, height) = fit(self.dimensions(), max_edge);
        check_cancel(cancel)?;
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        if let Some(edge) = max_edge
            && self.can_thumbnail_jpeg(edge, bytes)
        {
            let target = oriented_size((width, height), orientation);
            let native = apple::jpeg_preview(path, size, orientation, target, cancel);
            check_cancel(cancel)?;
            if let Ok(image) = native {
                return Ok(Preview { image, size, bytes });
            }
        }
        let mut image = self
            .pixels(width, height)
            .with_context(|| format!("Cannot decode {}", path.display()))?;
        check_cancel(cancel)?;
        if image.dimensions() != (width, height) {
            image = if width.max(height) <= 128 {
                resample(&image, width, height, &thumbnail_options())?
            } else {
                resize(&image, width, height)?
            };
            check_cancel(cancel)?;
        }
        image.apply_orientation(orientation);
        Ok(Preview { image, size, bytes })
    }

    fn pixels(self, width: u32, height: u32) -> Result<DynamicImage> {
        match self {
            Self::Other(decoder) => Ok(DynamicImage::from_decoder(decoder)?),
            #[cfg(target_os = "macos")]
            Self::Apple(photo) => photo.pixels(width, height),
            Self::Jpeg(mut jpeg) => {
                for scale in [JpegScale::Eighth, JpegScale::Quarter, JpegScale::Half] {
                    if let Some((w, h)) = jpeg.scaled_dimensions(scale)
                        && w >= width as usize
                        && h >= height as usize
                    {
                        let mut rgb = RgbImage::new(w as u32, h as u32);
                        jpeg.decode_scaled_into(scale, &mut rgb)?;
                        return Ok(DynamicImage::ImageRgb8(rgb));
                    }
                }
                let (w, h) = jpeg.dimensions().context("Missing JPEG dimensions")?;
                let mut rgb = RgbImage::new(w as u32, h as u32);
                jpeg.decode_into(&mut rgb)?;
                Ok(DynamicImage::ImageRgb8(rgb))
            }
        }
    }
}

fn decoder(path: &Path) -> Result<Decoder<'static, impl ImageDecoder>> {
    Ok(open(path, &UNINTERRUPTED)?.0)
}

fn open<'a>(
    path: &Path,
    cancel: &'a AtomicBool,
) -> Result<(Decoder<'a, impl ImageDecoder + use<'a>>, u64)> {
    check_cancel(cancel)?;
    let info = path
        .metadata()
        .with_context(|| format!("Cannot access {}", path.display()))?;
    ensure!(info.is_file(), "{} is not a file", path.display());
    ensure!(info.len() <= MAX_BYTES, "Image file exceeds 512 MiB");
    #[cfg(target_os = "macos")]
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && ["heic", "heif", "avif"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s))
    {
        let photo =
            apple::Photo::open(path).with_context(|| format!("Cannot read {}", path.display()))?;
        return Ok((Decoder::Apple(photo), info.len()));
    }
    let file = Input {
        file: File::open(path)?,
        cancel,
    };
    let mut reader =
        ImageReader::new(BufReader::with_capacity(64 * 1024, file)).with_guessed_format()?;
    let decoder = if reader.format() == Some(ImageFormat::Jpeg) {
        let options = DecoderOptions::default()
            .jpeg_set_out_colorspace(ColorSpace::RGB)
            .set_max_width(MAX_EDGE as usize)
            .set_max_height(MAX_EDGE as usize)
            .set_strict_mode(false);
        let mut jpeg = Box::new(JpegDecoder::new_with_options(reader.into_inner(), options));
        jpeg.decode_headers()
            .with_context(|| format!("Cannot read {}", path.display()))?;
        jpeg.set_options(options);
        Decoder::Jpeg(jpeg)
    } else {
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_EDGE);
        limits.max_image_height = Some(MAX_EDGE);
        limits.max_alloc = Some(MAX_BYTES);
        reader.limits(limits);
        let decoder = reader
            .into_decoder()
            .with_context(|| format!("Cannot read {}", path.display()))?;
        ensure!(
            decoder.total_bytes() <= MAX_BYTES,
            "Decoded image exceeds 512 MiB"
        );
        Decoder::Other(decoder)
    };
    let (width, height) = decoder.dimensions();
    validate_size(width, height)?;
    Ok((decoder, info.len()))
}

pub fn inspect(path: &Path) -> Result<(u32, u32)> {
    let mut decoder = decoder(path)?;
    Ok(oriented_size(decoder.dimensions(), decoder.orientation()?))
}

fn oriented_size((width, height): (u32, u32), orientation: Orientation) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (height, width),
        _ => (width, height),
    }
}

#[cfg(any(target_os = "macos", test))]
fn unpack_bitmap(mut bitmap: RgbaImage) -> Result<DynamicImage> {
    let mut opaque = true;
    for pixel in bitmap.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha == 255 {
            continue;
        }
        opaque = false;
        for channel in &mut pixel[..3] {
            *channel = (u16::from(*channel) * 255 + alpha / 2)
                .checked_div(alpha)
                .unwrap_or(0)
                .min(255) as u8;
        }
    }
    if !opaque {
        return Ok(DynamicImage::ImageRgba8(bitmap));
    }
    let (width, height) = bitmap.dimensions();
    let mut bytes = bitmap.into_raw();
    let count = bytes.len() / 4;
    for i in 1..count {
        bytes.copy_within(i * 4..i * 4 + 3, i * 3);
    }
    bytes.truncate(count * 3);
    Ok(DynamicImage::ImageRgb8(
        RgbImage::from_raw(width, height, bytes).context("Invalid RGB bitmap")?,
    ))
}

pub fn decode(path: &Path) -> Result<DynamicImage> {
    Ok(read_image(path, None, &UNINTERRUPTED)?.image)
}

pub struct Preview {
    pub image: DynamicImage,
    pub size: (u32, u32),
    pub bytes: u64,
}

fn fit((w, h): (u32, u32), max_edge: Option<u32>) -> (u32, u32) {
    if let Some(edge) = max_edge.filter(|&edge| edge < w.max(h)) {
        let longest = u64::from(w.max(h));
        let scaled =
            |side: u32| ((u64::from(side) * u64::from(edge) + longest / 2) / longest).max(1) as u32;
        (scaled(w), scaled(h))
    } else {
        (w, h)
    }
}

fn read_image(path: &Path, max_edge: Option<u32>, cancel: &AtomicBool) -> Result<Preview> {
    let (decoder, bytes) = open(path, cancel)?;
    decoder.read(path, bytes, max_edge, cancel)
}

pub fn preview(path: &Path, max_edge: u32) -> Result<RgbaImage> {
    Ok(preview_with_info(path, max_edge, &UNINTERRUPTED)?
        .image
        .into_rgba8())
}

pub fn preview_with_info(path: &Path, max_edge: u32, cancel: &AtomicBool) -> Result<Preview> {
    ensure!(max_edge > 0, "Preview size must be positive");
    read_image(path, Some(max_edge), cancel)
}

pub fn thumbnail(image: &DynamicImage, max_edge: u32) -> Result<DynamicImage> {
    ensure!(max_edge > 0, "Thumbnail size must be positive");
    let (width, height) = fit(image.dimensions(), Some(max_edge));
    resample(image, width, height, &thumbnail_options())
}

fn thumbnail_options() -> ResizeOptions {
    ResizeOptions::new().resize_alg(ResizeAlg::SuperSampling(FilterType::Bilinear, 3))
}

pub fn resize(image: &DynamicImage, width: u32, height: u32) -> Result<DynamicImage> {
    resample(image, width, height, &ResizeOptions::new())
}

fn resample(
    image: &DynamicImage,
    width: u32,
    height: u32,
    options: &ResizeOptions,
) -> Result<DynamicImage> {
    validate_size(width, height)?;
    validate_size(image.width(), image.height())?;
    let pixels = u64::from(width.max(image.width())) * u64::from(height.max(image.height()));
    ensure!(
        pixels * u64::from(image.color().bytes_per_pixel()) <= MAX_BYTES,
        "Resizing this image would require a buffer larger than 512 MiB"
    );
    let mut target = DynamicImage::new(width, height, image.color());
    target.set_color_space(image.color_space())?;
    Resizer::new().resize(image, &mut target, options)?;
    Ok(target)
}

#[derive(Default)]
struct Metadata {
    exif: Option<Vec<u8>>,
    icc: Option<Vec<u8>>,
}

impl Metadata {
    fn read(source: &Path) -> Result<Self> {
        let mut decoder = decoder(source)?;
        let mut exif = decoder.exif_metadata()?.filter(|data| !data.is_empty());
        if let Some(chunk) = &mut exif {
            if chunk.starts_with(b"Exif\0\0") {
                chunk.drain(..6);
            }
            let _ = Orientation::remove_from_exif_chunk(chunk);
        }
        let icc = decoder.icc_profile()?.filter(|data| !data.is_empty());
        Ok(Self { exif, icc })
    }

    fn apply<E: ImageEncoder>(self, mut encoder: E) -> Result<E> {
        if let Some(icc) = self.icc {
            encoder.set_icc_profile(icc)?;
        }
        if let Some(exif) = self.exif {
            encoder.set_exif_metadata(exif)?;
        }
        Ok(encoder)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SaveOptions {
    pub format: Format,
    pub quality: u8,
    pub metadata: bool,
    pub overwrite: bool,
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::other("Cancelled"))
    } else {
        Ok(())
    }
}

struct WebpStop<'a>(&'a AtomicBool);

impl webpx::Stop for WebpStop<'_> {
    fn check(&self) -> Result<(), webpx::StopReason> {
        check_cancel(self.0).map_err(|_| webpx::StopReason::Cancelled)
    }
}

struct Output<'a> {
    file: &'a File,
    cancel: &'a AtomicBool,
}

impl Write for Output<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        check_cancel(self.cancel)?;
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        check_cancel(self.cancel)?;
        self.file.flush()
    }
}

fn encode(
    image: &DynamicImage,
    writer: &mut impl Write,
    format: Format,
    quality: u8,
    metadata: Metadata,
    cancel: &AtomicBool,
) -> Result<()> {
    match format {
        Format::Png => image.write_with_encoder(metadata.apply(PngEncoder::new(writer))?)?,
        Format::Jpeg => {
            ensure!(
                metadata
                    .exif
                    .as_ref()
                    .is_none_or(|exif| exif.len() <= 65_527),
                "EXIF metadata is too large for JPEG. Choose PNG or turn off metadata copying."
            );
            let encoder = metadata.apply(JpegEncoder::new_with_quality(writer, quality))?;
            if image.color().has_alpha() {
                let flattened = RgbImage::from_fn(image.width(), image.height(), |x, y| {
                    let [r, g, b, a] = image.get_pixel(x, y).0;
                    Rgb([r, g, b]
                        .map(|c| 255 - ((u16::from(255 - c) * u16::from(a) + 127) / 255) as u8))
                });
                DynamicImage::ImageRgb8(flattened).write_with_encoder(encoder)?;
            } else {
                image.write_with_encoder(encoder)?;
            }
        }
        Format::Webp => {
            let (w, h) = image.dimensions();
            let converted;
            let mut encoder = match image {
                DynamicImage::ImageRgb8(rgb) => webpx::Encoder::new_rgb(rgb, w, h),
                DynamicImage::ImageRgba8(rgba) => webpx::Encoder::new_rgba(rgba, w, h),
                _ => {
                    converted = image.to_rgba8();
                    webpx::Encoder::new_rgba(&converted, w, h)
                }
            };
            if let Some(profile) = &metadata.icc {
                encoder = encoder.icc_profile(profile);
            }
            let mut bytes = encoder
                .quality(f32::from(quality))
                .lossless(quality == 100)
                .exact(true)
                .encode(WebpStop(cancel))?;
            if let Some(exif) = metadata.exif {
                bytes = webpx::embed_exif(&bytes, &exif)?;
            }
            writer.write_all(&bytes)?;
        }
    }
    Ok(())
}

pub fn save(
    image: &DynamicImage,
    source: &Path,
    destination: &Path,
    format: Format,
    quality: u8,
    metadata: bool,
    overwrite: bool,
) -> Result<PathBuf> {
    let options = SaveOptions {
        format,
        quality,
        metadata,
        overwrite,
    };
    save_cancellable(image, source, destination, options, &AtomicBool::new(false))
}

pub fn save_cancellable(
    image: &DynamicImage,
    source: &Path,
    destination: &Path,
    options: SaveOptions,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    check_cancel(cancel)?;
    let SaveOptions {
        format,
        quality,
        metadata,
        overwrite,
    } = options;
    format.validate_size(image.width(), image.height())?;
    ensure!(
        (1..=100).contains(&quality),
        "Image quality must be between 1 and 100"
    );
    ensure!(
        !overwrite || source != destination,
        "Cannot replace the original image"
    );
    let parent = destination
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let metadata = if metadata {
        Metadata::read(source)?
    } else {
        Metadata::default()
    };
    fs::create_dir_all(parent).with_context(|| format!("Cannot create {}", parent.display()))?;
    let temp = NamedTempFile::new_in(parent)
        .with_context(|| format!("Cannot write to {}", parent.display()))?;
    {
        let mut writer = BufWriter::new(Output {
            file: temp.as_file(),
            cancel,
        });
        let encoded = encode(image, &mut writer, format, quality, metadata, cancel);
        check_cancel(cancel)?;
        encoded?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    persist(temp, source, destination, overwrite, cancel)
}

fn persist(
    mut temp: NamedTempFile,
    source: &Path,
    destination: &Path,
    overwrite: bool,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let stem = destination
        .file_stem()
        .context("Choose an output filename")?;
    if overwrite {
        match destination.symlink_metadata() {
            Ok(info) => {
                ensure!(info.is_file(), "Only regular files can be replaced");
                ensure!(
                    !same_file::is_same_file(source, destination)?,
                    "Cannot replace the original image"
                );
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        check_cancel(cancel)?;
        temp.persist(destination).map_err(|e| e.error)?;
        return Ok(destination.to_owned());
    }

    let mut path = destination.to_owned();
    let mut suffix = 2_u64;
    loop {
        check_cancel(cancel)?;
        match temp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => return Err(e.error.into()),
        }
        let mut name = stem.to_owned();
        name.push(format!(" ({suffix})"));
        if let Some(extension) = destination.extension() {
            name.push(".");
            name.push(extension);
        }
        path = destination.with_file_name(name);
        suffix += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use tempfile::tempdir;

    fn image() -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_fn(64, 32, |x, y| {
            Rgba([
                (x * 4) as u8,
                (y * 8) as u8,
                (x * y) as u8,
                (x * 3 + y * 2) as u8,
            ])
        }))
    }

    pub(super) fn orientation_tag(value: u8) -> Vec<u8> {
        vec![
            73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, value, 0, 0, 0, 0, 0, 0, 0,
        ]
    }

    #[test]
    fn native_photo_extensions_are_limited_to_macos() -> Result<()> {
        let dir = tempdir()?;
        for ext in ["HeIc", "HEIF", "avif"] {
            let file = dir.path().join(format!("photo.{ext}"));
            File::create(&file)?;
            let discovered = inputs(std::slice::from_ref(&file), false);
            assert_eq!(discovered.is_ok(), cfg!(target_os = "macos"));
            assert!(inspect(&file).is_err());
        }
        Ok(())
    }

    #[test]
    fn native_bitmap_preserves_opacity_and_unpremultiplies_translucent_pixels() -> Result<()> {
        let source = RgbaImage::from_fn(3, 5, |x, y| Rgba([x as u8, y as u8, 93, 255]));
        let opaque = unpack_bitmap(source.clone())?;
        assert!(opaque.as_rgb8().is_some());
        assert_eq!(opaque.to_rgba8(), source);

        let source =
            RgbaImage::from_raw(3, 1, vec![18, 20, 22, 0, 64, 128, 1, 128, 9, 8, 7, 255]).unwrap();
        let translucent = unpack_bitmap(source)?;
        assert_eq!(
            translucent.as_rgba8().unwrap().as_raw(),
            &[0, 0, 0, 0, 128, 255, 2, 128, 9, 8, 7, 255]
        );
        Ok(())
    }

    #[test]
    fn folder_inputs_are_ordered_filtered_and_deduplicated() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?;
        let nested = root.join("folder");
        fs::create_dir(&nested)?;
        let first = root.join("a.JFIF");
        let second = root.join("b.PnG");
        let third = nested.join("c.webp");
        for path in [&third, &second, &first] {
            File::create(path)?;
        }
        let unrelated = root.join("d.txt");
        File::create(&unrelated)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, nested.join("cycle"))?;
        assert!(!scan(std::slice::from_ref(&first), true)?.1);
        assert_eq!(
            scan(&[root.clone(), root.clone()], true)?,
            (vec![first.clone(), second.clone(), third.clone()], true)
        );
        #[cfg(unix)]
        assert_eq!(
            inputs(&[nested.join("cycle"), root.clone(), first.clone()], false)?,
            [first.clone(), second.clone()]
        );
        assert_eq!(
            inputs(&[root.clone(), second.clone()], false)?,
            [first.clone(), second.clone()]
        );
        assert_eq!(
            inputs(&[third.clone(), root], true)?,
            [third, first, second]
        );
        assert!(inputs(&[unrelated], true).is_err());
        Ok(())
    }

    #[test]
    fn cancelled_previews_stop_at_the_next_file_operation() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("source.png");
        image().save(&path)?;
        let cancel = AtomicBool::new(false);
        let mut reader = Input {
            file: File::open(&path)?,
            cancel: &cancel,
        };
        let mut header = [0; 8];
        reader.read_exact(&mut header)?;
        cancel.store(true, Ordering::Relaxed);
        assert!(reader.read_exact(&mut header).is_err());
        assert!(reader.rewind().is_err());
        assert!(preview_with_info(&path, 2560, &cancel).is_err());
        cancel.store(false, Ordering::Relaxed);
        let preview = preview_with_info(&path, 9, &cancel)?;
        assert_eq!(preview.size, image().dimensions());
        assert_eq!(preview.image.dimensions(), (9, 5));
        assert_eq!(preview.bytes, path.metadata()?.len());
        Ok(())
    }

    #[test]
    fn dimensions_and_previews_follow_all_exif_orientations() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("source.png");
        for value in 1..=8 {
            let mut encoder = PngEncoder::new(File::create(&path)?);
            encoder.set_exif_metadata(orientation_tag(value))?;
            let mut expected = image();
            expected.write_with_encoder(encoder)?;
            expected.apply_orientation(Orientation::from_exif(value).unwrap());
            assert_eq!(inspect(&path)?, expected.dimensions());
            assert_eq!(decode(&path)?, expected);
            assert_eq!(preview(&path, 128)?, expected.into_rgba8());
            let size = if value >= 5 { (8, 16) } else { (16, 8) };
            assert_eq!(preview(&path, 16)?.dimensions(), size);
            let info = preview_with_info(&path, 16, &UNINTERRUPTED)?;
            assert_eq!(info.size, inspect(&path)?);
            assert_eq!(info.image.dimensions(), size);
        }
        assert!(preview(&path, 0).is_err());
        assert!(thumbnail(&image(), 0).is_err());
        assert_eq!(preview(&path, 1)?.dimensions(), (1, 1));
        Ok(())
    }

    #[test]
    fn native_jpeg_candidate_requires_an_intact_baseline_rgb_thumbnail() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("photo.jpeg");
        let source = RgbImage::from_pixel(2048, 1024, Rgb([20, 125, 215]));
        let mut data = Vec::new();
        JpegEncoder::new(&mut data).encode_image(&source)?;
        fs::write(&path, &data)?;
        let (mut header, bytes) = open(&path, &UNINTERRUPTED)?;
        assert!(!header.can_thumbnail_jpeg(2048, bytes));
        assert!(!header.can_thumbnail_jpeg(2560, bytes));
        assert!(header.can_thumbnail_jpeg(1024, bytes));
        let pixels = header.pixels(1024, 512)?;
        assert_eq!(pixels.dimensions(), (1024, 512));

        let eligible = |data: &[u8]| -> Result<bool> {
            fs::write(&path, data)?;
            let (mut header, bytes) = open(&path, &UNINTERRUPTED)?;
            Ok(header.can_thumbnail_jpeg(1024, bytes))
        };
        assert!(!eligible(&data[..data.len() - 2])?);
        assert_eq!(preview(&path, 1024)?, pixels.into_rgba8());
        let sof = data.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        data[sof + 1] = 0xc1;
        assert!(!eligible(&data)?);
        data[sof + 1] = 0xc0;
        data[sof + 5..sof + 9].copy_from_slice(&[0x27, 0x10, 0x27, 0x11]);
        assert!(eligible(&data).is_err());
        assert!(preview(&path, 1024).is_err());

        data.clear();
        let mut jpeg = JpegEncoder::new(&mut data);
        jpeg.set_icc_profile(moxcms::ColorProfile::new_srgb().encode()?)?;
        jpeg.encode_image(&source)?;
        assert!(!eligible(&data)?);
        data.clear();
        JpegEncoder::new(&mut data).encode_image(&image::GrayImage::new(2048, 1024))?;
        assert!(!eligible(&data)?);
        data.clear();
        JpegEncoder::new(&mut data).encode_image(&RgbImage::new(1100, 550))?;
        assert!(!eligible(&data)?);
        Ok(())
    }

    #[test]
    fn reduced_jpeg_decoding_preserves_orientation_and_odd_aspect_ratios() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("vertical.jfif");
        let mut encoder = JpegEncoder::new_with_quality(File::create(&path)?, 100);
        encoder.set_exif_metadata(orientation_tag(8))?;
        let grayscale = image::GrayImage::from_fn(79, 45, |x, _| image::Luma([(x * 3) as u8]));
        DynamicImage::ImageLuma8(grayscale).write_with_encoder(encoder)?;
        assert_eq!(inspect(&path)?, (45, 79));
        for edge in [10, 20, 40, 75, 79, 100] {
            let preview = preview(&path, edge)?;
            let height = edge.min(79);
            assert_eq!(preview.dimensions(), ((45 * height + 39) / 79, height));
            let light = preview.get_pixel(0, 0).0;
            let dark = preview.get_pixel(0, height - 1).0;
            assert!(light[0] > 200 && dark[0] < 30);
            assert_eq!(light[0], light[1]);
            assert_eq!(light[1], light[2]);
        }
        let mut encoder = JpegEncoder::new(File::create(&path)?);
        encoder.set_exif_metadata(orientation_tag(6))?;
        image().write_with_encoder(encoder)?;
        assert_eq!(inspect(&path)?, (32, 64));
        for edge in [8, 16, 32, 64] {
            assert_eq!(preview(&path, edge)?.dimensions(), (edge / 2, edge));
        }
        Ok(())
    }

    #[test]
    fn reject_corrupt_and_oversized_images_before_resizing() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("large.png");
        fs::write(&path, b"\x89PNG\r\n\x1a\n")?;
        assert!(inspect(&path).is_err());
        assert!(decode(&path).is_err());
        let wide = DynamicImage::new_rgba8(65_536, 1);
        wide.save(&path)?;
        assert!(inspect(&path).is_err());
        assert!(resize(&wide, 256, 1).is_err());
        assert!(resize(&image(), u32::MAX, u32::MAX).is_err());
        assert!(resize(&image(), 0, 1).is_err());
        assert!(validate_size(10_000, 10_001).is_err());
        assert!(Format::Webp.validate_size(16_384, 1).is_err());
        Format::Webp.validate_size(16_383, 1)?;
        Format::Jpeg.validate_size(16_384, 1)?;
        Ok(())
    }

    #[test]
    fn read_other_input_formats_and_use_the_first_animation_frame() -> Result<()> {
        let dir = tempdir()?;
        let image = image();
        for extension in ["bmp", "tif", "tiff"] {
            let path = dir.path().join(format!("source.{extension}"));
            image.save(&path)?;
            assert_eq!(inspect(&path)?, image.dimensions());
            assert_eq!(decode(&path)?.dimensions(), image.dimensions());
            assert_eq!(preview(&path, 32)?.dimensions(), (32, 16));
        }
        let gif = dir.path().join("animation.gif");
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(File::create(&gif)?);
            for color in [Rgba([0, 255, 0, 255]), Rgba([255, 0, 0, 255])] {
                encoder.encode_frame(image::Frame::new(RgbaImage::from_pixel(8, 4, color)))?;
            }
        }
        assert_eq!(inspect(&gif)?, (8, 4));
        assert_eq!(decode(&gif)?.get_pixel(0, 0), Rgba([0, 255, 0, 255]));
        Ok(())
    }

    #[test]
    fn transparent_pixels_do_not_bleed_into_neighbors() -> Result<()> {
        let mut pixels = RgbaImage::new(2, 1);
        pixels.put_pixel(0, 0, Rgba([255, 0, 0, 0]));
        pixels.put_pixel(1, 0, Rgba([0, 0, 255, 255]));
        let image = DynamicImage::ImageRgba8(pixels);
        for size in [1, 3, 7] {
            let output = resize(&image, size, 1)?;
            let [r, g, b, a] = output.get_pixel(size / 2, 0).0;
            assert_eq!((r, g), (0, 0));
            assert!(b > 250 && (126..=129).contains(&a));
        }
        Ok(())
    }

    #[test]
    fn export_preserves_profiles_and_resets_orientation_only_when_requested() -> Result<()> {
        let dir = tempdir()?;
        let source = dir.path().join("source.png");
        let mut encoder = PngEncoder::new(File::create(&source)?);
        let profile = moxcms::ColorProfile::new_srgb().encode()?;
        encoder.set_icc_profile(profile.clone())?;
        encoder.set_exif_metadata(orientation_tag(6))?;
        image().write_with_encoder(encoder)?;
        let original = decode(&source)?;
        for format in [Format::Png, Format::Jpeg, Format::Webp] {
            let output = dir.path().join(format!("result.{}", format.extension()));
            save(&original, &source, &output, format, 100, true, false)?;
            assert_eq!(inspect(&output)?, original.dimensions());
            let mut with_metadata = decoder(&output)?;
            assert_eq!(with_metadata.icc_profile()?.as_ref(), Some(&profile));
            assert_eq!(with_metadata.exif_metadata()?, Some(orientation_tag(1)));
            drop(with_metadata);
            if format != Format::Jpeg {
                assert_eq!(decode(&output)?.into_rgba8(), original.to_rgba8());
            }
            save(&original, &source, &output, format, 100, false, true)?;
            let mut without_metadata = decoder(&output)?;
            assert_eq!(without_metadata.icc_profile()?, None);
            assert_eq!(without_metadata.exif_metadata()?, None);
        }
        Ok(())
    }

    #[test]
    fn lossy_quality_affects_encoding_and_jpeg_uses_a_white_background() -> Result<()> {
        let dir = tempdir()?;
        let source = dir.path().join("input.png");
        let image = image();
        image.save(&source)?;
        for format in [Format::Webp, Format::Jpeg] {
            let low = dir.path().join(format!("low.{}", format.extension()));
            let high = dir.path().join(format!("high.{}", format.extension()));
            save(&image, &source, &low, format, 10, false, false)?;
            save(&image, &source, &high, format, 95, false, false)?;
            assert!(high.metadata()?.len() > low.metadata()?.len());
            assert_eq!(inspect(&low)?, image.dimensions());
            if format == Format::Webp {
                let decoded = decode(&high)?.into_rgba8();
                for (x, y, pixel) in image.pixels() {
                    assert_eq!(decoded.get_pixel(x, y)[3], pixel[3]);
                }
            }
        }
        let blank = DynamicImage::new_rgba8(16, 16);
        let path = dir.path().join("white.jpg");
        save(&blank, &source, &path, Format::Jpeg, 100, false, false)?;
        assert!(decode(&path)?.as_bytes().iter().all(|&c| c >= 254));
        Ok(())
    }

    #[test]
    fn concurrent_writers_never_replace_an_existing_image() -> Result<()> {
        let dir = tempdir()?;
        let source = dir.path().join("original.png");
        let original = image();
        original.save(&source)?;
        let output = dir.path().join("exports").join("résultat.png");
        let writers = std::thread::scope(|scope| {
            let workers = (0..6)
                .map(|_| {
                    scope
                        .spawn(|| save(&original, &source, &output, Format::Png, 100, false, false))
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Result<HashSet<_>>>()
        })?;
        assert_eq!(writers.len(), 6);
        assert!(writers.contains(&output));
        assert!(writers.contains(&output.with_file_name("résultat (6).png")));
        for file in writers {
            assert_eq!(decode(&file)?, original);
        }
        Ok(())
    }

    #[test]
    fn overwrite_protects_sources_and_aliases() -> Result<()> {
        let dir = tempdir()?;
        let source = dir.path().join("input.png");
        let original = image();
        original.save(&source)?;
        let alias = dir.path().join("alias.png");
        fs::hard_link(&source, &alias)?;
        let replacement = DynamicImage::new_rgb8(10, 10);
        for path in [&source, &alias] {
            assert!(save(&replacement, &source, path, Format::Png, 95, false, true).is_err());
        }
        let new = save(
            &replacement,
            &source,
            &source,
            Format::Png,
            95,
            false,
            false,
        )?;
        assert_eq!(decode(&new)?, replacement);
        assert_eq!(decode(&source)?, original);
        assert_eq!(decode(&alias)?, original);
        Ok(())
    }

    #[test]
    fn encoding_failure_leaves_the_old_output_intact() -> Result<()> {
        let dir = tempdir()?;
        let source = dir.path().join("source.png");
        let mut encoder = PngEncoder::new(File::create(&source)?);
        let mut exif = orientation_tag(1);
        exif.resize(65_528, 0);
        encoder.set_exif_metadata(exif)?;
        let image = image();
        image.write_with_encoder(encoder)?;
        let path = dir.path().join("existing.jpg");
        image.save(&path)?;
        let original = fs::read(&path)?;
        assert!(save(&image, &source, &path, Format::Jpeg, 90, true, true).is_err());
        assert_eq!(fs::read(&path)?, original);
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn cancellation_before_and_after_encoding_does_not_publish_files() -> Result<()> {
        let dir = tempdir()?;
        let source = dir.path().join("source.png");
        let output = dir.path().join("existing.png");
        let image = image();
        image.save(&source)?;
        image.save(&output)?;
        let original = fs::read(&output)?;
        let cancel = AtomicBool::new(true);
        for overwrite in [true, false] {
            let options = SaveOptions {
                format: Format::Png,
                quality: 100,
                metadata: true,
                overwrite,
            };
            let error = save_cancellable(&image, &source, &output, options, &cancel).unwrap_err();
            assert_eq!(error.to_string(), "Cancelled");
            let staging = NamedTempFile::new_in(dir.path())?;
            let error = persist(staging, &source, &output, overwrite, &cancel).unwrap_err();
            assert_eq!(error.to_string(), "Cancelled");
        }
        assert_eq!(fs::read(&output)?, original);
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }
}
