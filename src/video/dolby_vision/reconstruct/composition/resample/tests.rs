use super::*;

#[test]
fn annex_b_phases_edges_and_separate_rounding_match_golden_planes() {
    let input = [0, 870, 700, 343, 190, 71, 930, 29, 530];
    let luma = [
        [0, 476, 918, 922, 744, 701],
        [56, 413, 736, 716, 561, 524],
        [232, 303, 339, 263, 166, 146],
        [486, 296, 109, 77, 120, 132],
        [819, 395, 46, 157, 422, 481],
        [971, 440, 18, 195, 562, 643],
    ];
    let chroma = [
        [0, 452, 870, 872, 700, 658],
        [86, 409, 700, 683, 543, 510],
        [257, 322, 360, 304, 228, 212],
        [490, 316, 150, 134, 186, 199],
        [783, 392, 69, 171, 415, 470],
        [930, 430, 29, 190, 530, 605],
    ];
    let mut row = Vec::new();
    for (is_luma, expected) in [(true, luma), (false, chroma)] {
        for (y, expected_row) in expected.into_iter().enumerate() {
            vertical_row(&input, 3, 3, y, is_luma, &mut row);
            let actual: [u16; 6] = std::array::from_fn(|x| horizontal(&row, x).unwrap());
            assert_eq!(actual, expected_row, "luma={is_luma}, y={y}");
        }
    }
}

#[test]
fn annex_b_interior_ramps_distinguish_horizontal_and_vertical_phase() {
    const N: usize = 16;
    let vertical: Vec<_> = (0..N * N).map(|i| 240 + 16 * (i / N) as u16).collect();
    let horizontal_ramp: Vec<_> = (0..N * N).map(|i| 240 + 16 * (i % N) as u16).collect();
    let mut row = Vec::new();
    for luma in [false, true] {
        for y in 8..24 {
            vertical_row(&vertical, N, N, y, luma, &mut row);
            for x in 8..24 {
                assert_eq!(horizontal(&row, x).unwrap(), 236 + 8 * y as u16);
            }
            vertical_row(&horizontal_ramp, N, N, y, luma, &mut row);
            for x in 8..24 {
                assert_eq!(horizontal(&row, x).unwrap(), 240 + 8 * x as u16);
            }
        }
    }
}

#[test]
fn annex_b_interior_impulses_distinguish_kernel_shape_from_phase() {
    const N: usize = 16;
    let vertical: Vec<_> = (0..N * N)
        .map(|i| if i / N == 8 { 768 } else { 512 })
        .collect();
    let horizontal_impulse: Vec<_> = (0..N * N)
        .map(|i| if i % N == 8 { 768 } else { 512 })
        .collect();
    let mut row = Vec::new();
    for (luma, expected) in [
        (
            true,
            [
                0, 0, 0, 0, 0, -6, -18, 58, 222, 222, 58, -18, -6, 0, 0, 0, 0,
            ],
        ),
        (
            false,
            [0, 0, 0, 0, 0, 0, 0, 64, 192, 192, 64, 0, 0, 0, 0, 0, 0],
        ),
    ] {
        let actual: [i32; 17] = std::array::from_fn(|i| {
            vertical_row(&vertical, N, N, i + 8, luma, &mut row);
            i32::from(horizontal(&row, 12).unwrap()) - 512
        });
        assert_eq!(actual, expected);
    }
    vertical_row(&horizontal_impulse, N, N, 10, false, &mut row);
    let actual: [i32; 17] =
        std::array::from_fn(|i| i32::from(horizontal(&row, i + 8).unwrap()) - 512);
    assert_eq!(
        actual,
        [0, 1, 0, 6, 0, -33, 0, 154, 256, 154, 0, -33, 0, 6, 0, 1, 0]
    );
}

#[test]
fn every_constant_code_survives_even_on_single_sample_chroma() {
    let mut row = Vec::new();
    for code in 0..=1023 {
        for luma in [false, true] {
            for y in 0..2 {
                vertical_row(&[code], 1, 1, y, luma, &mut row);
                for x in 0..2 {
                    assert_eq!(horizontal(&row, x).unwrap(), code);
                }
            }
        }
    }
}

#[test]
fn extended_vertical_and_horizontal_codes_are_not_silently_saturated_to_ten_bits() {
    let mut row = Vec::new();
    vertical_row(&[1023, 0], 1, 2, 0, true, &mut row);
    assert_eq!(row, [1095]);
    assert!(horizontal(&row, 0).is_err());
    assert!(horizontal(&[1023, 0], 3).is_ok());
    assert!(horizontal(&[0, 1023], 3).is_err());
}

#[test]
fn optimized_filter_matches_scalar_taps_across_interior_edges_and_overshoots() {
    fn scalar(
        center: usize,
        extent: usize,
        first: i32,
        taps: &[i32],
        shift: u32,
        read: impl Fn(usize) -> u16,
    ) -> u16 {
        let sum: i32 = taps
            .iter()
            .enumerate()
            .map(|(i, tap)| {
                let x = (center as i32 + first + i as i32).clamp(0, extent as i32 - 1);
                tap * i32::from(read(x as usize))
            })
            .sum();
        (sum + (1 << (shift - 1)))
            .div_euclid(1 << shift)
            .clamp(0, 65535) as u16
    }

    let mut state = 91_u32;
    let mut row = Vec::new();
    let mut accepted = 0;
    let mut rejected = 0;
    for width in 1..=33 {
        for height in [1, 2, 3, 7, 13] {
            let input: Vec<_> = (0..width * height)
                .map(|_| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    (state >> 22) as u16
                })
                .collect();
            for luma in [false, true] {
                for y in 0..height * 2 {
                    let (first, taps, shift): (_, &[_], _) = match (luma, y % 2) {
                        (true, 0) => (-2, &[-3, 29, 111, -9], 7),
                        (true, _) => (-1, &[-9, 111, 29, -3], 7),
                        (false, 0) => (-1, &[64, 192], 8),
                        (false, _) => (0, &[192, 64], 8),
                    };
                    let expected: Vec<_> = (0..width)
                        .map(|x| {
                            scalar(y / 2, height, first, taps, shift, |i| input[i * width + x])
                        })
                        .collect();
                    vertical_row(&input, width, height, y, luma, &mut row);
                    assert_eq!(row, expected);
                    for x in 0..width * 2 {
                        let expected = if x % 2 == 0 {
                            expected[x / 2]
                        } else {
                            scalar(
                                x / 2,
                                width,
                                -3,
                                &[22, 94, -524, 2456, 2456, -524, 94, 22],
                                12,
                                |i| expected[i],
                            )
                        };
                        let actual = horizontal(&row, x);
                        if expected <= 1023 {
                            assert_eq!(actual.unwrap(), expected);
                            accepted += 1;
                        } else {
                            assert!(actual.is_err());
                            rejected += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(accepted + rejected, 116688);
    assert!(rejected > 0);
}
