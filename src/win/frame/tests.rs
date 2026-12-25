use super::*;

fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Bgra {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        data.extend_from_slice(&bgra);
    }
    Bgra {
        width: w,
        height: h,
        data,
    }
}

#[test]
fn fit_dimensions_preserves_aspect_and_never_upscales() {
    assert_eq!(fit_dimensions(1920, 1200, 1280), (1280, 800));
    assert_eq!(fit_dimensions(1200, 1920, 1280), (800, 1280));
    assert_eq!(fit_dimensions(3840, 2160, 1280), (1280, 720));
    assert_eq!(fit_dimensions(800, 600, 1280), (800, 600));
    assert_eq!(fit_dimensions(1280, 720, 1280), (1280, 720));
    assert_eq!(fit_dimensions(1, 3000, 1280), (1, 1280));
    assert_eq!(fit_dimensions(0, 100, 1280), (0, 0));
}

#[test]
fn resize_box_averages_and_matches_target_size() {
    let mut src = solid(4, 2, [0, 0, 0, 255]);
    src.data[0] = 200; // (0,0) blue=200
    let out = resize_bgra_box(&src, 2, 1);
    assert_eq!((out.width, out.height), (2, 1));
    assert_eq!(out.data[0], 50);
    assert_eq!(out.data[3], 255);

    let large = solid(1920, 1200, [10, 20, 30, 255]);
    let scaled = resize_bgra_box(&large, 1280, 800);
    assert_eq!((scaled.width, scaled.height), (1280, 800));
    assert_eq!(&scaled.data[..4], &[10, 20, 30, 255]);
}

#[test]
fn crop_and_rows_handle_bounds_and_pitch() {
    let mut pitched = vec![0u8; 2 * 16];
    pitched[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    pitched[16..24].copy_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16]);
    let unpacked = from_rows(2, 2, 16, &pitched).expect("unpack");
    assert_eq!(unpacked.data, (1..=16).collect::<Vec<u8>>());
    assert!(from_rows(2, 2, 4, &pitched).is_err());

    let cropped = crop_bgra(
        &unpacked,
        RectPx {
            x: 1,
            y: 1,
            w: 5,
            h: 5,
        },
    )
    .expect("clamped crop");
    assert_eq!((cropped.width, cropped.height), (1, 1));
    assert_eq!(cropped.data, vec![13, 14, 15, 16]);
    assert!(
        crop_bgra(
            &unpacked,
            RectPx {
                x: 10,
                y: 10,
                w: 2,
                h: 2
            }
        )
        .is_none()
    );
}

#[test]
fn patch_matches_checks_l1_threshold_and_budget() {
    let before = solid(20, 20, [100, 100, 100, 255]);
    let mut minor = before.clone();
    // L1 delta = 28 + 28 + 28 = 84 (not strictly > 84) -> matches.
    minor.data[0] = 128;
    minor.data[1] = 128;
    minor.data[2] = 128;
    let rect = RectPx {
        x: 0,
        y: 0,
        w: 20,
        h: 20,
    };
    assert!(patch_matches(&before, &minor, rect, 84));
    assert!(!region_changed(&before, &minor, rect));

    // 400 px -> limit = ceil(1.2) = 2; 3 pixels with L1 = 85 (> 84) must fail.
    let mut major = before.clone();
    for p in 0..3 {
        let i = p * 4;
        major.data[i] = 129;
        major.data[i + 1] = 128;
        major.data[i + 2] = 128;
    }
    assert!(!patch_matches(&before, &major, rect, 84));
    assert!(region_changed(&before, &major, rect));
}

#[test]
fn dedup_hash_distinguishes_dimensions() {
    let a = solid(2, 1, [0, 0, 0, 255]);
    let b = solid(1, 2, [0, 0, 0, 255]);
    assert_eq!(dedup_hash(&a).len(), 64);
    assert_ne!(dedup_hash(&a), dedup_hash(&b));
}
