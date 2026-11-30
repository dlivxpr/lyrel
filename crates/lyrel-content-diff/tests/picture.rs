use image::{ImageFormat, Rgba, RgbaImage};
use lyrel_content_diff::non_text::{ContentDiff, ContentNotice, compare_non_text};
use lyrel_content_diff::picture::{
    Picture, PictureError, PictureInput, PictureMagnitude, RasterFormat, compare_picture,
    compare_rasters,
};

fn encode(image: &RgbaImage, format: ImageFormat) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

#[test]
fn png_and_bmp_recoding_leave_pixels_invisible() {
    let source = RgbaImage::from_pixel(5, 3, Rgba([255, 26, 100, 255]));
    let png = encode(&source, ImageFormat::Png);
    let bmp = encode(&source, ImageFormat::Bmp);
    let picture = compare_rasters(&png, &bmp).unwrap().unwrap();
    assert_eq!(picture.before().unwrap().format(), RasterFormat::Png);
    assert_eq!(picture.after().unwrap().format(), RasterFormat::Bmp);
    assert_eq!(picture.magnitude(), PictureMagnitude::Invisible);
    assert_eq!(picture.stats().compared, 15);
    assert_eq!(picture.stats().visible, 0);
    assert!(picture.regions().is_empty());
}

#[test]
fn pixels_and_connected_regions_follow_comparison_coordinates() {
    let old = RgbaImage::from_pixel(10, 8, Rgba([40, 40, 40, 255]));
    let mut new = old.clone();
    new.put_pixel(1, 1, Rgba([41, 42, 43, 255]));
    new.put_pixel(3, 3, Rgba([200, 200, 200, 255]));
    for y in 5..7 {
        for x in 7..10 {
            new.put_pixel(x, y, Rgba([190, 192, 194, 255]));
        }
    }
    let picture = compare_rasters(
        &encode(&old, ImageFormat::Png),
        &encode(&new, ImageFormat::Png),
    )
    .unwrap()
    .unwrap();
    assert_eq!(picture.stats().changed, 8);
    assert_eq!(picture.stats().visible, 7);
    assert_eq!(picture.stats().region_count, 2);
    let boxes: Vec<_> = picture
        .regions()
        .iter()
        .map(|region| {
            (
                region.x,
                region.y,
                region.width,
                region.height,
                region.pixels,
            )
        })
        .collect();
    assert_eq!(boxes, [(7, 5, 3, 2, 6), (3, 3, 1, 1, 1)]);
    assert_eq!(picture.magnitude(), PictureMagnitude::Edited);
    assert_eq!(picture.heatmap().len(), 80);
    assert!(picture.heatmap()[11] > 0);
    assert!(picture.heatmap()[33] > picture.heatmap()[11]);
    assert_eq!(
        picture,
        serde_json::from_slice::<Picture>(&serde_json::to_vec(&picture).unwrap()).unwrap()
    );
}

#[test]
fn equivalent_proportions_are_downscaled_and_large_edges_are_capped() {
    let pattern = |scale: u32| {
        RgbaImage::from_fn(8 * scale, 6 * scale, |x, _| {
            if x < 4 * scale {
                Rgba([101, 32, 72, 255])
            } else {
                Rgba([39, 155, 76, 255])
            }
        })
    };
    let bigger = encode(&pattern(2), ImageFormat::Png);
    let smaller = encode(&pattern(1), ImageFormat::Png);
    let picture = compare_rasters(&bigger, &smaller).unwrap().unwrap();
    assert_eq!(picture.dimensions(), (8, 6));
    assert_eq!(picture.before().unwrap().original_dimensions(), (16, 12));
    assert_eq!(picture.magnitude(), PictureMagnitude::Invisible);

    let wide = RgbaImage::from_pixel(5000, 100, Rgba([240, 20, 30, 255]));
    let picture = compare_rasters(&encode(&wide, ImageFormat::Png), b"")
        .unwrap()
        .unwrap();
    assert_eq!(picture.dimensions(), (4096, 82));
    assert_eq!(picture.before().unwrap().original_dimensions(), (5000, 100));
    assert!(picture.after().is_none());
    assert!(picture.heatmap().is_empty());
}

#[test]
fn aspect_mismatch_preserves_shape_with_transparent_padding() {
    let old = RgbaImage::from_pixel(8, 4, Rgba([240, 20, 30, 255]));
    let new = RgbaImage::from_pixel(4, 4, Rgba([240, 20, 30, 255]));
    let picture = compare_picture(
        Some(PictureInput::new(RasterFormat::Pdf, old)),
        Some(PictureInput::new(RasterFormat::Pdf, new)),
    )
    .unwrap();
    assert_eq!(picture.dimensions(), (4, 4));
    assert_eq!(picture.stats().visible, 8);
    assert_eq!(picture.before().unwrap().rgba()[3], 0);
    assert_eq!(picture.before().unwrap().rgba()[19], 255);
}

#[test]
fn transparent_rgb_is_invisible_but_small_visibly_effective_deltas_are_counted() {
    let old = RgbaImage::from_pixel(3, 1, Rgba([28, 42, 52, 0]));
    let new = RgbaImage::from_pixel(3, 1, Rgba([1, 7, 24, 0]));
    let picture = compare_rasters(
        &encode(&old, ImageFormat::Png),
        &encode(&new, ImageFormat::Png),
    )
    .unwrap()
    .unwrap();
    assert_eq!(picture.magnitude(), PictureMagnitude::Invisible);
    assert_eq!(picture.stats().changed, 0);

    let a = RgbaImage::from_pixel(3, 1, Rgba([28, 42, 52, 255]));
    let b = RgbaImage::from_pixel(3, 1, Rgba([29, 41, 53, 255]));
    let picture = compare_rasters(&encode(&a, ImageFormat::Png), &encode(&b, ImageFormat::Png))
        .unwrap()
        .unwrap();
    assert_eq!(picture.stats().changed, 3);
    assert_eq!(picture.stats().visible, 0);
    assert_eq!(picture.magnitude(), PictureMagnitude::Imperceptible);
}

#[test]
fn malformed_and_oversized_rasters_are_bounded_separately_from_unknown_bytes() {
    let source = RgbaImage::from_pixel(2, 2, Rgba([255, 0, 10, 255]));
    let mut bmp = encode(&source, ImageFormat::Bmp);
    // A BMP header announcing a 10000×10000 allocation with only 4 supplied pixels.
    bmp[18..22].copy_from_slice(&10_000u32.to_le_bytes());
    bmp[22..26].copy_from_slice(&10_000u32.to_le_bytes());
    assert!(matches!(
        compare_rasters(&bmp, b""),
        Err(PictureError::OverBudget)
    ));

    let corrupt = b"\x89PNG\r\n\x1a\n";
    assert!(matches!(
        compare_non_text(corrupt, b""),
        Some(ContentDiff::Notice(ContentNotice::DecodeFailed))
    ));
    assert!(compare_non_text(b"not a picture", b"other text").is_none());
    assert!(matches!(
        compare_rasters(&encode(&source, ImageFormat::Png), b"text"),
        Err(PictureError::IncompatibleSides)
    ));
}

#[test]
fn jpeg_webp_ico_and_gif_are_decoded_from_real_bytes() {
    let source = RgbaImage::from_pixel(16, 16, Rgba([70, 20, 44, 255]));
    let rgb = image::DynamicImage::ImageRgba8(source.clone()).into_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&rgb)
        .unwrap();
    let gif = b"GIF89a\x01\0\x01\0\x80\0\0\x00\0\0\xff\xff\xff\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\x3b";
    for (bytes, format, size) in [
        (jpeg.as_slice(), RasterFormat::Jpeg, (16, 16)),
        (
            &encode(&source, ImageFormat::WebP),
            RasterFormat::WebP,
            (16, 16),
        ),
        (
            &encode(&source, ImageFormat::Ico),
            RasterFormat::Ico,
            (16, 16),
        ),
        (gif, RasterFormat::Gif, (1, 1)),
    ] {
        let picture = compare_rasters(b"", bytes).unwrap().unwrap();
        assert_eq!(picture.after().unwrap().format(), format);
        assert_eq!(picture.dimensions(), size);
    }
}

#[test]
fn tiff_reuses_first_page_decoding() {
    // A single grayscale strip at byte 122. This is a real TIFF IFD with no
    // following page, built without linking a second encoder into this crate.
    let mut tiff = b"II\x2a\0\x08\0\0\0\x09\0".to_vec();
    for (tag, kind, value) in [
        (256u16, 4u16, 1u32),
        (257, 4, 1),
        (258, 3, 8),
        (259, 3, 1),
        (262, 3, 1),
        (273, 4, 122),
        (277, 3, 1),
        (278, 4, 1),
        (279, 4, 1),
    ] {
        tiff.extend(tag.to_le_bytes());
        tiff.extend(kind.to_le_bytes());
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(value.to_le_bytes());
    }
    tiff.extend([0, 0, 0, 0, 128]);
    let picture = compare_rasters(&tiff, b"").unwrap().unwrap();
    assert_eq!(picture.before().unwrap().format(), RasterFormat::Tiff);
    assert_eq!(picture.before().unwrap().rgba(), &[128, 128, 128, 255]);
}
