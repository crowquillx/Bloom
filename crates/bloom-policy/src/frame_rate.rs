//! The frame rate a display is matched to. `bloom-mpv` decides which mode shows it.

use bloom_models::MediaSource;

/// A file's frame rate: the first one its video streams state, the real rate before the average.
pub fn frame_rate(source: &MediaSource) -> Option<f64> {
    source
        .video_streams()
        .flat_map(|stream| [stream.real_frame_rate, stream.average_frame_rate])
        .find(|rate| *rate > 0.0)
}

/// mpv's `--video-sync` and `--display-fps`, when the display now runs at the content's own rate.
/// Windows reports 23.976 Hz as 23, and mpv would pace to that. A display left at a multiple of
/// the rate needs neither.
pub fn display_sync_args(content: f64, display: f64, is_multiple: bool) -> Vec<String> {
    if is_multiple || (display - content).abs() >= 0.01 {
        return Vec::new();
    }
    let rate = format!("{content:.6}");
    let rate = rate.trim_end_matches('0').trim_end_matches('.');
    vec![
        "--video-sync=display-resample".into(),
        format!("--display-fps={rate}"),
    ]
}
