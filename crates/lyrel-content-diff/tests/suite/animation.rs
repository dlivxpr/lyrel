use image::codecs::{gif::GifEncoder, webp::WebPEncoder};
use image::{Delay, ExtendedColorType, Frame, Rgba, RgbaImage};
use lyrel_content_diff::non_text::{ContentDiff, ContentNotice, compare_non_text};
use lyrel_content_diff::picture::animation::{Animation, FrameStatus, Truncation};

fn gif(frames: &[(RgbaImage, u32)]) -> Vec<u8> {
    use image::codecs::gif::Repeat;

    let mut bytes = Vec::new();
    let mut encoder = GifEncoder::new(&mut bytes);
    encoder.set_repeat(Repeat::Infinite).unwrap();
    for (image, delay) in frames {
        encoder
            .encode_frame(Frame::from_parts(
                image.clone(),
                0,
                0,
                Delay::from_numer_denom_ms(*delay, 1),
            ))
            .unwrap();
    }
    drop(encoder);
    bytes
}

fn chunk(bytes: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    bytes.extend(kind);
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(data);
    if !data.len().is_multiple_of(2) {
        bytes.push(0);
    }
}

fn webp(image: &RgbaImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    WebPEncoder::new_lossless(&mut bytes)
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    bytes
}

fn animated_webp(frames: &[(RgbaImage, u32)]) -> Vec<u8> {
    let canvas = |image: &RgbaImage, data: &mut Vec<u8>| {
        data.extend(&(image.width() - 1).to_le_bytes()[..3]);
        data.extend(&(image.height() - 1).to_le_bytes()[..3]);
    };
    let mut body = b"WEBP".to_vec();
    let mut header = vec![0x12, 0, 0, 0]; // Alpha and animation flags.
    canvas(&frames[0].0, &mut header);
    chunk(&mut body, b"VP8X", &header);
    chunk(&mut body, b"ANIM", &[0; 6]);
    for (image, delay) in frames {
        let mut frame = vec![0; 6]; // x and y offsets.
        canvas(image, &mut frame);
        frame.extend(&delay.to_le_bytes()[..3]);
        frame.push(0x02); // Replace the previous frame.
        frame.extend(&webp(image)[12..]);
        chunk(&mut body, b"ANMF", &frame);
    }
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((body.len() as u32).to_le_bytes());
    bytes.extend(body);
    bytes
}

fn animation(old: &[u8], new: &[u8]) -> Animation {
    let Some(ContentDiff::Animation(animation)) = compare_non_text(old, new) else {
        panic!("expected an animated picture diff");
    };
    *animation
}

fn solid(color: [u8; 4]) -> RgbaImage {
    RgbaImage::from_pixel(12, 10, Rgba(color))
}

#[test]
fn aligns_real_gif_and_webp_frames_by_pixels_and_reports_retiming() {
    let a = solid([30, 30, 30, 255]);
    let mut b = a.clone();
    b.put_pixel(3, 4, Rgba([250, 250, 250, 255]));
    let mut edited = b.clone();
    edited.put_pixel(5, 6, Rgba([230, 220, 230, 255]));
    let c = solid([255, 0, 0, 255]);
    let d = solid([0, 255, 0, 255]);
    let inserted = solid([0, 0, 255, 255]);
    let deleted = solid([90, 180, 200, 255]);
    let old = gif(&[
        (a.clone(), 30),
        (a.clone(), 30),
        (b, 40),
        (c.clone(), 50),
        (deleted, 60),
        (d.clone(), 70),
    ]);
    let new = animated_webp(&[
        (a.clone(), 80),
        (a, 30),
        (edited, 40),
        (c, 50),
        (d, 70),
        (inserted.clone(), 80),
        (inserted, 90),
    ]);
    let diff = animation(&old, &new);
    let before = diff.before().unwrap();
    let after = diff.after().unwrap();
    assert_eq!((before.frame_count(), before.duration_ms()), (6, 280));
    assert_eq!((after.frame_count(), after.duration_ms()), (7, 440));
    assert_eq!(diff.truncation(), None);
    assert_eq!(
        diff.runs()
            .iter()
            .map(|run| (run.status(), run.steps()))
            .collect::<Vec<_>>(),
        [
            (FrameStatus::Unchanged, 0..2),
            (FrameStatus::Changed, 2..3),
            (FrameStatus::Unchanged, 3..4),
            (FrameStatus::Deleted, 4..5),
            (FrameStatus::Unchanged, 5..6),
            (FrameStatus::Inserted, 6..8),
        ]
    );
    let steps = diff.steps();
    assert!(steps[0].is_retimed());
    assert!(!steps[1].is_retimed());
    assert_eq!(steps[0].before().unwrap().delay_ms(), Some(30));
    assert_eq!(steps[0].after().unwrap().delay_ms(), Some(80));
    assert_eq!(steps[2].picture().stats().changed, 1);
    let region = steps[2].picture().regions()[0];
    assert_eq!(
        (region.x, region.y, region.width, region.height),
        (5, 6, 1, 1)
    );
    assert!(steps[4].picture().after().is_none());
    assert!(steps[6].picture().before().is_none());
    assert_eq!(steps[4].picture().stats().changed, 120);
    assert_eq!(steps[6].picture().heatmap().len(), 120);
    let serialized = serde_json::to_vec(&diff).unwrap();
    assert_eq!(
        serde_json::from_slice::<Animation>(&serialized).unwrap(),
        diff
    );
}

#[test]
fn aligns_a_still_to_its_matching_animation_frame() {
    let a = solid([0, 0, 0, 255]);
    let b = solid([255, 255, 255, 255]);
    let diff = animation(&webp(&b), &gif(&[(a, 60), (b, 80)]));
    assert_eq!(diff.before().unwrap().frame_count(), 1);
    assert_eq!(diff.before().unwrap().duration_ms(), 0);
    assert!(matches!(diff.steps()[0].status(), FrameStatus::Inserted));
    assert!(matches!(diff.steps()[1].status(), FrameStatus::Unchanged));
    assert!(!diff.steps()[1].is_retimed());
}

#[test]
fn bounds_frames_and_pixel_bytes_with_a_distinct_truncation_notice() {
    let frame = RgbaImage::from_pixel(1, 1, Rgba([200, 0, 0, 255]));
    let mut frames = vec![(frame.clone(), 30); 300];
    assert_eq!(animation(&gif(&frames), b"").truncation(), None);
    frames.push((frame, 30));
    let diff = animation(&gif(&frames), b"");
    assert_eq!(diff.before().unwrap().frame_count(), 301);
    assert_eq!(diff.before().unwrap().duration_ms(), 9_030);
    assert_eq!(diff.steps().len(), 300);
    assert_eq!(diff.truncation(), Some(Truncation::FrameLimit));

    let canvas = RgbaImage::from_pixel(1024, 1024, Rgba([0, 0, 0, 255]));
    let frames = vec![(canvas, 30); 10];
    let encoded = animated_webp(&frames);
    let diff = animation(&encoded, b"");
    assert_eq!(diff.before().unwrap().frame_count(), 10);
    assert!(diff.steps().len() < 10);
    assert_eq!(diff.truncation(), Some(Truncation::PixelBudget));
}

#[test]
fn a_panicking_animated_webp_degrades_to_a_decode_notice() {
    // Crafted ANMF+ALPH+zero-VP8 input from image-rs/image-webp#182 (with the
    // canvas clamped to the decode edge): image-webp 0.2.4 panics decoding
    // it, and the comparison must surface a notice instead.
    let bytes = include_bytes!("../fixtures/anmf-alph-zero-vp8.webp");
    let Some(ContentDiff::Notice(ContentNotice::DecodeFailed)) = compare_non_text(bytes, bytes)
    else {
        panic!("a poisoned animation must degrade to a notice, not panic");
    };
}
