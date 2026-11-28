use super::{Field, Mode, Rect};

#[test]
fn all_edits_stay_inside_frame_and_keep_positive_size() {
    assert!(Rect::full(0, 10).is_none());
    assert!(Rect::full(10, 0).is_none());
    for mode in [Mode::Relative, Mode::Absolute] {
        for width in [1, 2, 1920, u32::MAX] {
            let mut rect = Rect::full(width, 1080).unwrap();
            for field in Field::ALL {
                for value in [0, 1, 7, u32::MAX] {
                    rect.edit(field, value, mode);
                    assert!(rect.width > 0 && rect.height > 0);
                    assert!(rect.left + rect.width <= rect.frame_width);
                    assert!(rect.top + rect.height <= rect.frame_height);
                }
            }
        }
    }
}

#[test]
fn relative_preserves_opposite_margins_and_absolute_preserves_size() {
    let mut rect = Rect::full(1920, 1080).unwrap();
    rect.edit(Field::Right, 20, Mode::Relative);
    rect.edit(Field::Bottom, 40, Mode::Relative);
    rect.edit(Field::Left, 10, Mode::Relative);
    rect.edit(Field::Top, 30, Mode::Relative);
    assert_eq!(
        (rect.width, rect.height, rect.right(), rect.bottom()),
        (1890, 1010, 20, 40)
    );
    rect.edit(Field::Width, 100, Mode::Absolute);
    rect.edit(Field::Height, 200, Mode::Absolute);
    rect.edit(Field::Left, 20, Mode::Absolute);
    rect.edit(Field::Top, 50, Mode::Absolute);
    assert_eq!((rect.width, rect.height), (100, 200));
    let saved = rect;
    rect.edit(Field::Right, 0, Mode::Absolute);
    assert_eq!(rect, saved);
}

#[test]
fn modes_generate_equivalent_crop_calls() {
    let mut rect = Rect::full(1920, 1080).unwrap();
    rect.edit(Field::Top, 140, Mode::Relative);
    rect.edit(Field::Bottom, 140, Mode::Relative);
    assert_eq!(
        rect.snippet(Mode::Relative),
        "***CLIP*** = core.std.CropRel(***CLIP***, left=0, top=140, right=0, bottom=140)"
    );
    assert_eq!(
        rect.snippet(Mode::Absolute),
        "***CLIP*** = core.std.CropAbs(***CLIP***, left=0, top=140, width=1920, height=800)"
    );
}

#[test]
fn chroma_alignment_checks_offsets_and_retained_size() {
    let mut rect = Rect::full(8, 8).unwrap();
    assert!(rect.aligned((2, 2)));
    rect.edit(Field::Left, 1, Mode::Relative);
    assert!(!rect.aligned((2, 2)));
    rect.edit(Field::Left, 2, Mode::Relative);
    assert!(rect.aligned((2, 2)));
    rect.edit(Field::Right, 1, Mode::Relative);
    assert!(!rect.aligned((2, 2)));
    rect.edit(Field::Right, 2, Mode::Relative);
    assert!(rect.aligned((2, 4)));
    assert!(rect.aligned((1, 1)));
    assert!(!rect.aligned((0, 0)));
}

#[test]
fn cropped_upload_has_correct_bgra_pixels_and_preserves_export_source() {
    let pixels = image::RgbaImage::from_fn(4, 3, |x, y| image::Rgba([x as u8, y as u8, 10, 255]));
    let original = pixels.clone();
    let mut rect = Rect::full(4, 3).unwrap();
    rect.edit(Field::Left, 1, Mode::Absolute);
    rect.edit(Field::Top, 1, Mode::Absolute);
    rect.edit(Field::Width, 2, Mode::Absolute);
    rect.edit(Field::Height, 1, Mode::Absolute);
    let image = crate::preview::render_crop_image(&pixels, rect);
    assert_eq!(image.as_bytes(0).unwrap(), &[10, 1, 1, 255, 10, 1, 2, 255]);
    assert_eq!(pixels, original);
}
