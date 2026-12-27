//! osu!stable's osu!mania hit windows and what a hit in them counts.

/// ScoreV1 osu!mania hit windows in map ms (MAX, 300, 200, 100, 50, miss) without mods.
pub fn windows(od: f64) -> [f64; 6] {
    [16.0, 64.0 - 3.0 * od, 97.0 - 3.0 * od, 127.0 - 3.0 * od, 151.0 - 3.0 * od, 188.0 - 3.0 * od]
}

/// ScoreV2's own MAX window, the others are ScoreV1's.
pub fn max_window_v2(od: f64) -> f64 {
    if od <= 5.0 { 22.4 - 0.6 * od } else { 24.9 - 1.1 * od }
}

pub(crate) fn judge_of(err: f64, w: &[f64; 6]) -> u8 {
    let a = err.abs();
    (0..5).find(|&i| a <= w[i]).map(|i| i as u8).unwrap_or(5)
}

/// osu!stable long note result from the press error and release error (ScoreV1): the press alone and the press
/// plus release together must both fit a window, the combined one twice as wide. Letting go before the note's
/// end (outside the 50 window) gives a 50.
pub(crate) fn judge_long(head: f64, tail: f64, w: &[f64; 6]) -> u8 {
    let (h, sum) = (head.abs(), head.abs() + tail.abs());
    if tail < -w[4] {
        return 4;
    }
    let limits = [(w[0] * 1.2, w[0] * 2.4), (w[1] * 1.1, w[1] * 2.2), (w[2], w[2] * 2.0), (w[3], w[3] * 2.0)];
    limits.iter().position(|&(lh, ls)| h <= lh && sum <= ls).map(|i| i as u8).unwrap_or(4)
}
