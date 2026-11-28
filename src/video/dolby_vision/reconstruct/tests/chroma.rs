//! Direct-plane odd-size/boundary regressions, not a claim that VapourSynth
//! accepts every odd subsampled clip geometry. No external runtime required.
use super::*;
#[test]
fn all_chroma_locations_keep_odd_plane_edges_and_full_resolution_axes() {
    // Chroma ramp is 10*x + 100*y. Hand-computed interpolation samples at
    // (1,1), (3,3), (4,4); include the final partial chroma cell in a 5x5 frame.
    let cases = [
        ((0, 0), (5, 5), [[110., 330., 440.]; 6]),
        (
            (1, 0),
            (3, 5),
            [
                [105., 315., 420.],
                [102.5, 312.5, 417.5],
                [105., 315., 420.],
                [102.5, 312.5, 417.5],
                [105., 315., 420.],
                [102.5, 312.5, 417.5],
            ],
        ),
        (
            (1, 1),
            (3, 3),
            [
                [30., 140., 195.],
                [27.5, 137.5, 192.5],
                [55., 165., 220.],
                [52.5, 162.5, 217.5],
                [5., 115., 170.],
                [2.5, 112.5, 167.5],
            ],
        ),
    ];
    for (subsampling, (cw, ch), expected) in cases {
        for location in 0..6 {
            let chroma: Vec<u16> = (0..ch)
                .flat_map(|y| (0..cw).map(move |x| (10 * x + 100 * y) as u16))
                .collect();
            let planes = [
                (0..25).collect(),
                chroma.clone(),
                chroma.iter().map(|v| 800 - v).collect(),
            ];
            let original = Arc::new(
                OriginalCodes::new(
                    5,
                    5,
                    planes.clone(),
                    SourceFormat {
                        family: SourceFamily::Yuv,
                        sample: SampleKind::Integer,
                        bits: 10,
                        subsampling,
                    },
                    original((0, 0), 0).color,
                    location,
                    (7, 300),
                )
                .unwrap(),
            );
            for ((x, y), uv) in [(1, 1), (3, 3), (4, 4)]
                .into_iter()
                .zip(expected[usize::from(location)])
            {
                assert_eq!(
                    original.code(x, y),
                    [(y * 5 + x) as f64, uv, 800. - uv],
                    "{subsampling:?}, location {location}, ({x},{y})"
                );
            }
            assert_eq!(
                original.code(0, 0),
                [0., 0., 800.],
                "Outside top/left must clamp to first sample"
            );
            let frame = original.clone().reconstruct().unwrap();
            assert_eq!(frame.dimensions(), (5, 5));
            assert!(frame.rgb().as_flattened().iter().all(|v| v.is_finite()));
            assert_eq!(
                original.planes.each_ref().map(|p| p.as_ref()),
                planes.each_ref().map(|p| p.as_slice())
            );
            assert_eq!(
                present(&frame, DisplayMode::DoviCore, DisplayTarget::DisplayP3)
                    .unwrap()
                    .rgba
                    .len(),
                100
            );
        }
    }
}
