use super::{MAX_BYTES, oriented_size, unpack_bitmap, validate_size};
use anyhow::{Context, Result, ensure};
use image::{DynamicImage, RgbaImage, metadata::Orientation};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBlendMode, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyDepth, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight,
    kCGImagePropertyPixelWidth, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldAllowFloat,
    kCGImageSourceShouldCache, kCGImageSourceThumbnailMaxPixelSize,
};
use std::path::Path;

pub(super) struct Photo {
    source: CFRetained<CGImageSource>,
    index: usize,
    pub size: (u32, u32),
}

type Properties = CFDictionary<CFString, CFType>;

fn number(properties: &Properties, key: &CFString) -> Option<u32> {
    let value = properties.get(key)?;
    let value = value.downcast_ref::<CFNumber>()?.as_i64()?;
    u32::try_from(value).ok()
}

fn source(path: &Path) -> Result<CFRetained<CGImageSource>> {
    let url = CFURL::from_file_path(path).context("Invalid photo path")?;
    let options = Properties::from_slices(
        &[unsafe { kCGImageSourceShouldCache }],
        &[CFBoolean::new(false)],
    );
    unsafe { CGImageSource::with_url(&url, Some(options.as_opaque())) }
        .context("ImageIO cannot open this photo on this version of macOS")
}

impl Photo {
    pub fn open(path: &Path) -> Result<Self> {
        let source = source(path)?;
        let kind = unsafe { source.r#type() }.context("Unknown image type")?;
        ensure!(
            matches!(
                kind.to_string().as_str(),
                "public.heic"
                    | "public.heif"
                    | "public.heics"
                    | "public.heifs"
                    | "public.avif"
                    | "public.avis"
            ),
            "Expected a HEIC, HEIF or AVIF photo"
        );
        Self::from_source(source)
    }

    fn from_source(source: CFRetained<CGImageSource>) -> Result<Self> {
        let count = unsafe { source.count() };
        ensure!(count > 0, "Photo contains no images");
        let index = unsafe { source.primary_image_index() };
        ensure!(index < count, "Invalid primary image index");
        let raw = unsafe { source.properties_at_index(index, None) }
            .context("Cannot read primary image properties")?;
        let properties = unsafe { raw.cast_unchecked::<CFString, CFType>() };
        let width = number(properties, unsafe { kCGImagePropertyPixelWidth })
            .context("Invalid photo width")?;
        let height = number(properties, unsafe { kCGImagePropertyPixelHeight })
            .context("Invalid photo height")?;
        validate_size(width, height)?;
        let depth = number(properties, unsafe { kCGImagePropertyDepth }).unwrap_or(8);
        ensure!((1..=16).contains(&depth), "Unsupported photo bit depth");
        ensure!(
            u64::from(width) * u64::from(height) * 4 * u64::from(depth.div_ceil(8)) <= MAX_BYTES,
            "Decoded image exceeds 512 MiB"
        );
        let orientation = number(properties, unsafe { kCGImagePropertyOrientation })
            .and_then(|value| u8::try_from(value).ok())
            .and_then(Orientation::from_exif)
            .unwrap_or(Orientation::NoTransforms);
        Ok(Self {
            source,
            index,
            size: oriented_size((width, height), orientation),
        })
    }

    pub fn pixels(self, width: u32, height: u32) -> Result<DynamicImage> {
        validate_size(width, height)?;
        let edge = CFNumber::new_i32(width.max(height) as i32);
        let options = Properties::from_slices(
            &unsafe {
                [
                    kCGImageSourceCreateThumbnailFromImageAlways,
                    kCGImageSourceCreateThumbnailWithTransform,
                    kCGImageSourceThumbnailMaxPixelSize,
                    kCGImageSourceShouldAllowFloat,
                    kCGImageSourceShouldCache,
                ]
            },
            &[
                CFBoolean::new(true),
                CFBoolean::new(true),
                &edge,
                CFBoolean::new(false),
                CFBoolean::new(false),
            ],
        );
        let image = unsafe {
            self.source
                .thumbnail_at_index(self.index, Some(options.as_opaque()))
        }
        .context("ImageIO could not decode the primary photo")?;
        let w = u32::try_from(CGImage::width(Some(&image)))?;
        let h = u32::try_from(CGImage::height(Some(&image)))?;
        validate_size(w, h)?;
        let tolerance = u32::from((width, height) != self.size);
        ensure!(
            w.abs_diff(width) <= tolerance && h.abs_diff(height) <= tolerance,
            "ImageIO returned unexpected photo dimensions"
        );
        ensure!(
            CGImage::bytes_per_row(Some(&image)) as u64 <= MAX_BYTES / u64::from(h),
            "Decoded image exceeds 512 MiB"
        );
        let bitmap = draw(&image, width, height)?;
        drop(image);
        drop(self);
        unpack_bitmap(bitmap)
    }
}

fn draw(image: &CGImage, width: u32, height: u32) -> Result<RgbaImage> {
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .context("Cannot create the sRGB color space")?;
    let mut pixels = RgbaImage::new(width, height);
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width as usize,
            height as usize,
            8,
            width as usize * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }
    .context("Cannot create an sRGB bitmap")?;
    let bounds = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(f64::from(width), f64::from(height)),
    );
    CGContext::set_blend_mode(Some(&context), CGBlendMode::Copy);
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    CGContext::draw_image(Some(&context), bounds, Some(image));
    CGContext::flush(Some(&context));
    drop(context);
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{Metadata, decode, inspect, preview, tests::orientation_tag};
    use image::{ImageEncoder, Rgb, RgbImage, Rgba, codecs::jpeg::JpegEncoder};
    use objc2_image_io::CGImageDestination;
    use std::fs::File;
    use tempfile::tempdir;

    fn stripes() -> RgbImage {
        RgbImage::from_fn(128, 64, |x, _| {
            if x < 64 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        })
    }

    #[test]
    fn image_io_applies_exif_once_to_full_photo_and_preview() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("rotated.jpg");
        let mut jpeg = JpegEncoder::new_with_quality(File::create(&path)?, 100);
        jpeg.set_exif_metadata(orientation_tag(6))?;
        DynamicImage::ImageRgb8(stripes()).write_with_encoder(jpeg)?;
        for (w, h) in [(64, 128), (16, 32)] {
            let photo = Photo::from_source(source(&path)?)?;
            assert_eq!(photo.size, (64, 128));
            let rgb = photo.pixels(w, h)?.into_rgb8();
            assert_eq!(rgb.dimensions(), (w, h));
            assert!(rgb.get_pixel(w / 2, h / 4)[0] > 200);
            assert!(rgb.get_pixel(w / 2, 3 * h / 4)[2] > 200);
        }
        Ok(())
    }

    #[test]
    fn image_io_returns_straight_alpha_with_correct_row_and_channel_order() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("alpha.png");
        let pixels = RgbaImage::from_fn(32, 16, |_, y| {
            if y < 8 {
                Rgba([255, 0, 0, 128])
            } else {
                Rgba([0, 255, 0, 255])
            }
        });
        pixels.save(&path)?;
        let photo = Photo::from_source(source(&path)?)?;
        let rgba = photo.pixels(32, 16)?.into_rgba8();
        assert_eq!(rgba.get_pixel(16, 4).0, [255, 0, 0, 128]);
        assert_eq!(rgba.get_pixel(16, 12).0, [0, 255, 0, 255]);
        Ok(())
    }

    #[test]
    fn imports_avif_on_systems_with_decode_support() -> Result<()> {
        const STRIPES: &[u8; 288] = b"\
            \x00\x00\x00\x18ftypavif\x00\x00\x00\x00mif1miaf\x00\x00\x00\xd2meta\x00\x00\
            \x00\x00\x00\x00\x00!hdlr\x00\x00\x00\x00\x00\x00\x00\x00pict\x00\x00\x00\
            \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x0epitm\x00\x00\x00\x00\
            \x00\x01\x00\x00\x00\x1eiloc\x00\x00\x00\x00D\x00\x00\x01\x00\x01\x00\x00\
            \x00\x01\x00\x00\x00\xf2\x00\x00\x00.\x00\x00\x00#iinf\x00\x00\x00\x00\x00\
            \x01\x00\x00\x00\x15infe\x02\x00\x00\x00\x00\x01\x00\x00av01\x00\x00\x00\x00\
            Viprp\x00\x00\x008ipco\x00\x00\x00\x14ispe\x00\x00\x00\x00\x00\x00\x00\x20\
            \x00\x00\x00\x10\x00\x00\x00\x0cav1C\x81\x1f\x0c\x00\x00\x00\x00\x10pixi\x00\
            \x00\x00\x00\x03\x08\x08\x08\x00\x00\x00\x16ipma\x00\x00\x00\x00\x00\x00\x00\
            \x01\x00\x01\x03\x01\x82\x03\x00\x00\x006mdat\x12\x00\x0a\x09\x1f\xd0\xff\
            \xe4\x10\x10\xd0i@2\x1fd.\x0b\x19\x11\x04`\x00\x10\x00\x08\x00\x00\x00\x00\
            \x00\x00\x00\x00\x01\xbd_\x01\x16\xbc\x8c\xf8K\x15\xc2\xe0";
        let formats = unsafe { CGImageSource::type_identifiers() };
        let formats = unsafe { formats.cast_unchecked::<CFString>() };
        if !formats.iter().any(|uti| uti.to_string() == "public.avif") {
            return Ok(());
        }
        let dir = tempdir()?;
        let path = dir.path().join("stripes.avif");
        std::fs::write(&path, STRIPES)?;
        assert_eq!(inspect(&path)?, (32, 16));
        let rgb = decode(&path)?.into_rgb8();
        assert!(rgb.get_pixel(8, 8)[0] > 200);
        assert!(rgb.get_pixel(24, 8)[0] < 50);
        assert_eq!(preview(&path, 16)?.dimensions(), (16, 8));
        Ok(())
    }

    #[test]
    fn imports_high_efficiency_photos_written_by_the_system() -> Result<()> {
        let dir = tempdir()?;
        let input = dir.path().join("stripes.png");
        stripes().save(&input)?;
        let source = source(&input)?;
        let formats = unsafe { CGImageDestination::type_identifiers() };
        let formats = unsafe { formats.cast_unchecked::<CFString>() };
        for (kind, extension) in [("public.heic", "HEIC"), ("public.avif", "avif")] {
            let Some(kind) = formats.iter().find(|uti| uti.to_string() == kind) else {
                continue;
            };
            let path = dir.path().join(format!("photo.{extension}"));
            let url = CFURL::from_file_path(&path).unwrap();
            let target = unsafe { CGImageDestination::with_url(&url, &kind, 1, None) }
                .context("ImageIO could not open its photo encoder")?;
            unsafe { target.add_image_from_source(&source, 0, None) };
            ensure!(
                unsafe { target.finalize() },
                "ImageIO could not encode the photo"
            );
            assert_eq!(inspect(&path)?, (128, 64));
            let pixels = decode(&path)?.into_rgb8();
            assert_eq!(pixels.dimensions(), (128, 64));
            assert!(pixels.get_pixel(32, 32)[0] > 200);
            assert!(pixels.get_pixel(96, 32)[2] > 200);
            assert_eq!(preview(&path, 32)?.dimensions(), (32, 16));
            let metadata = Metadata::read(&path)?;
            assert!(metadata.icc.is_none() && metadata.exif.is_none());
        }
        Ok(())
    }
}
