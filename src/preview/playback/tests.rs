use super::Clock;
use crate::services::vapoursynth::OutputInfo;
use std::time::Duration;
fn info(num: u64, den: u64) -> OutputInfo {
    OutputInfo {
        index: 0,
        width: 1,
        height: 1,
        frames: 1000,
        fps_num: num,
        fps_den: den,
        format: String::new(),
    }
}
#[test]
fn catch_up_uses_rational_rate_waits_when_early_and_never_moves_backwards() {
    let clock = Clock::new(10, &info(30000, 1001));
    assert_eq!(clock.target_after(10, 100, Duration::ZERO), None);
    assert_eq!(
        clock.target_after(10, 100, Duration::from_millis(1000)),
        Some(39)
    );
    assert_eq!(
        clock.target_after(10, 100, Duration::from_millis(1001)),
        Some(40)
    );
    assert_eq!(
        clock.target_after(40, 100, Duration::from_millis(1000)),
        None
    );
    let clock = Clock::new(10, &info(60, 1));
    assert_eq!(clock.target_after(10, 100, Duration::from_millis(16)), None);
    assert_eq!(
        clock.target_after(10, 100, Duration::from_millis(17)),
        Some(11)
    );
}
#[test]
fn catch_up_clamps_to_last_frame_without_overflow() {
    let clock = Clock::new(4, &info(60, 1));
    assert_eq!(clock.target_after(4, 9, Duration::from_secs(10)), Some(9));
    assert_eq!(clock.target_after(9, 9, Duration::MAX), None);
    let clock = Clock::new(usize::MAX - 2, &info(u64::MAX, 1));
    assert_eq!(
        clock.target_after(usize::MAX - 2, usize::MAX - 1, Duration::MAX),
        Some(usize::MAX - 1)
    );
    let clock = Clock::new(0, &info(u64::MAX, u64::MAX - 1));
    assert_eq!(clock.target_after(0, 1000, Duration::MAX), Some(1000));
}
#[test]
fn catch_up_matches_existing_timer_rate_bounds_and_variable_fps_fallback() {
    for (num, den, expected) in [(0, 1, 1), (1, 2, 1), (0, 0, 24), (1000, 1, 240)] {
        let clock = Clock::new(0, &info(num, den));
        assert_eq!(
            clock.target_after(0, 1000, Duration::from_secs(1)),
            Some(expected)
        );
    }
}
