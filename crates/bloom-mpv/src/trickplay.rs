//! Turns the server's seek preview sheets into one file of raw frames.
//!
//! The file holds BGRA frames back to back, so frame N starts at `N * width * height * 4`.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bloom_models::TrickplayTileInfo;
use bloom_rt::Generation;

const BYTES_PER_PIXEL: usize = 4;
/// Far above real sheets of 3200 by 1800; a broken one must not take all memory.
const MAX_SHEET_SIDE: u32 = 16384;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrickplayFrames { pub path: PathBuf, pub width: u32, pub height: u32, pub count: u32, pub interval_ms: u32 }

impl TrickplayFrames {
    /// Reads one frame as BGRA. `None` past the end or once the file is gone.
    pub fn read(&self, index: u32) -> Option<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        if index >= self.count { return None; }
        let mut frame = vec![0; self.width as usize * self.height as usize * BYTES_PER_PIXEL];
        let mut file = File::open(&self.path).ok()?;
        file.seek(SeekFrom::Start(u64::from(index) * frame.len() as u64)).ok()?;
        file.read_exact(&mut frame).ok()?;
        Some(frame)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TrickplayError {
    /// Cleared or replaced by another item in the meantime. Ignore the outcome.
    Superseded,
    Failed(String),
}

impl std::fmt::Display for TrickplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Superseded => f.write_str("trickplay was replaced"), Self::Failed(reason) => f.write_str(reason) }
    }
}

impl std::error::Error for TrickplayError {}

/// Holds the frames of the current item. Dropping it deletes them.
pub struct TrickplayProcessor { directory: Option<PathBuf>, generation: Generation, current: Mutex<Current> }

#[derive(Default)]
struct Current { item: Option<String>, path: Option<PathBuf>, frames: Option<TrickplayFrames> }

impl Default for TrickplayProcessor {
    fn default() -> Self { Self::new(crate::paths::cache_dir().map(|cache| cache.join("trickplay"))) }
}

impl TrickplayProcessor {
    pub fn new(directory: Option<PathBuf>) -> Self { Self { directory, generation: Generation::new(), current: Mutex::default() } }

    /// Fetches all sheets of an item and unpacks them. Blocks, so call it on an `Executor`.
    ///
    /// `download` gets a sheet's number and returns the encoded image. It should give up after about
    /// ten seconds; it is not called again once the work was superseded.
    pub fn process(
        &self, item: &str, info: &TrickplayTileInfo, download: impl Fn(u32) -> Result<Vec<u8>, String>,
    ) -> Result<TrickplayFrames, TrickplayError> {
        let failed = |reason: &str| TrickplayError::Failed(reason.to_owned());
        let layout = Layout::new(info).ok_or_else(|| failed("Invalid tile dimensions"))?;
        let (token, path) = {
            let mut current = self.current.lock().unwrap();
            self.forget(&mut current);
            let name = file_name(item).ok_or_else(|| failed("Invalid item id"))?;
            let path = self.directory.as_ref().ok_or_else(|| failed("No cache directory"))?.join(name);
            (current.item, current.path) = (Some(item.to_owned()), Some(path.clone()));
            (self.generation.begin(), path)
        };
        // The file is only named after the item once it is complete, so an outdated run for the
        // same item cannot touch it.
        let partial = path.with_extension(format!("{}.part", crate::process::random_hex()));
        let result = write_frames(&layout, &partial, &download, &|| token.is_current());
        let mut current = self.current.lock().unwrap();
        let result = if token.is_current() {
            result.and_then(|()| std::fs::rename(&partial, &path).map_err(|_| failed("Failed to create output file")))
        } else { Err(TrickplayError::Superseded) };
        if result.is_err() { let _ = std::fs::remove_file(&partial); }
        match result {
            Ok(()) => {
                let frames = TrickplayFrames {
                    path, width: layout.width, height: layout.height, count: layout.count, interval_ms: info.interval.max(0) as u32,
                };
                current.frames = Some(frames.clone());
                Ok(frames)
            }
            Err(error) => {
                if let TrickplayError::Failed(reason) = &error {
                    log::warn!("trickplay processing failed: {}", crate::redact::redact_network_text(reason));
                    *current = Current::default();
                }
                Err(error)
            }
        }
    }

    /// Deletes the frames and abandons running work.
    pub fn clear(&self) { self.forget(&mut self.current.lock().unwrap()); }

    pub fn frames(&self) -> Option<TrickplayFrames> { self.current.lock().unwrap().frames.clone() }

    /// Whether this item's sheets are being fetched right now.
    pub fn is_processing(&self, item: &str) -> bool {
        let current = self.current.lock().unwrap();
        current.frames.is_none() && current.item.as_deref() == Some(item)
    }

    fn forget(&self, current: &mut Current) {
        self.generation.cancel();
        if let Some(path) = std::mem::take(current).path { let _ = std::fs::remove_file(path); }
    }
}

impl Drop for TrickplayProcessor {
    fn drop(&mut self) { self.clear(); }
}

/// Provider ids are opaque, so they must not lead out of the cache directory.
fn file_name(item: &str) -> Option<String> {
    let safe = !item.is_empty() && item.len() <= 200 && item.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
    if safe { return Some(format!("{item}.bin")); }
    use sha2::{Digest, Sha256};
    (!item.is_empty()).then(|| Sha256::digest(item.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>() + ".bin")
}

struct Layout { width: u32, height: u32, columns: u32, rows: u32, count: u32 }

impl Layout {
    fn new(info: &TrickplayTileInfo) -> Option<Self> {
        let positive = |value: i32| u32::try_from(value).ok().filter(|value| *value > 0);
        let layout = Self {
            width: positive(info.width)?, height: positive(info.height)?, columns: positive(info.tile_width)?, rows: positive(info.tile_height)?,
            count: positive(info.thumbnail_count)?,
        };
        let fits = |side: u32, times: u32| side.checked_mul(times).is_some_and(|total| total <= MAX_SHEET_SIDE);
        (fits(layout.width, layout.columns) && fits(layout.height, layout.rows)).then_some(layout)
    }

    fn sheets(&self) -> u32 { self.count.div_ceil(self.columns * self.rows) }
}

fn write_frames(
    layout: &Layout, path: &Path, download: &dyn Fn(u32) -> Result<Vec<u8>, String>, is_current: &dyn Fn() -> bool,
) -> Result<(), TrickplayError> {
    let failed = |reason: String| TrickplayError::Failed(reason);
    let create = || -> io::Result<File> {
        if let Some(directory) = path.parent() { std::fs::create_dir_all(directory)?; }
        File::create(path)
    };
    let mut out = BufWriter::new(create().map_err(|_| failed("Failed to create output file".into()))?);
    let mut left = layout.count;
    for number in 0..layout.sheets() {
        if !is_current() { return Err(TrickplayError::Superseded); }
        let bytes = download(number).map_err(|error| failed(format!("Failed to download tile {number}: {error}")))?;
        let sheet = decode(&bytes).ok_or_else(|| failed(format!("Failed to decode tile {number}")))?;
        let written = write_sheet(layout, &sheet, left, &mut out).map_err(|_| failed(format!("Failed to process tile {number}")))?;
        left -= written;
    }
    out.flush().map_err(|_| failed("Failed to write output file".into()))
}

/// RGBA pixels. The bytes say which format it is.
fn decode(bytes: &[u8]) -> Option<image::RgbaImage> {
    let mut reader = image::ImageReader::new(io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(MAX_SHEET_SIDE), Some(MAX_SHEET_SIDE));
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

/// Writes up to `left` thumbnails row by row and returns how many. The last sheet may be smaller
/// than the others; thumbnails outside it are blank, so later ones keep their place.
fn write_sheet(layout: &Layout, sheet: &image::RgbaImage, left: u32, out: &mut impl Write) -> io::Result<u32> {
    let row_bytes = layout.width as usize * BYTES_PER_PIXEL;
    let stride = sheet.width() as usize * BYTES_PER_PIXEL;
    let count = left.min(layout.columns * layout.rows);
    let mut row_buffer = vec![0; row_bytes];
    for thumbnail in 0..count {
        let (x, y) = (thumbnail % layout.columns * layout.width, thumbnail / layout.columns * layout.height);
        let inside = x + layout.width <= sheet.width() && y + layout.height <= sheet.height();
        if !inside { row_buffer.fill(0); }
        for row in 0..layout.height {
            if inside {
                let start = (y + row) as usize * stride + x as usize * BYTES_PER_PIXEL;
                row_buffer.copy_from_slice(&sheet.as_raw()[start..start + row_bytes]);
                for pixel in row_buffer.as_chunks_mut::<BYTES_PER_PIXEL>().0 { pixel.swap(0, 2); }
            }
            out.write_all(&row_buffer)?;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const INFO: TrickplayTileInfo =
        TrickplayTileInfo { width: 4, height: 2, tile_width: 2, tile_height: 2, thumbnail_count: 6, interval: 10_000, bandwidth: 0 };

    struct Fixture { processor: TrickplayProcessor, dir: PathBuf }

    impl Fixture {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bloom-trickplay-{}-{name}", std::process::id()));
            Self { processor: TrickplayProcessor::new(Some(dir.clone())), dir }
        }
        fn files(&self) -> usize { std::fs::read_dir(&self.dir).map_or(0, Iterator::count) }
    }

    impl Drop for Fixture {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); }
    }

    /// Every thumbnail has its own red level; green and blue are fixed.
    fn sheet(number: u32, width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(number * 4 + y / 2 * 2 + x / 4 + 1) as u8, 100, 200]));
        let mut bytes = io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn sheets_become_bgra_frames_in_order() {
        let fixture = Fixture::new("order");
        let frames = fixture.processor.process("item-1", &INFO, |number| Ok(sheet(number, 8, 4))).unwrap();
        assert_eq!((frames.width, frames.height, frames.count, frames.interval_ms), (4, 2, 6, 10_000));
        assert_eq!(frames.path, fixture.dir.join("item-1.bin"));
        assert_eq!(frames.path.metadata().unwrap().len(), 6 * 4 * 2 * 4);
        for index in 0..6 {
            assert_eq!(frames.read(index).unwrap(), [200, 100, index as u8 + 1, 255].repeat(8), "frame {index}");
        }
        assert!(frames.read(6).is_none());
        assert_eq!(fixture.processor.frames(), Some(frames.clone()));
        assert!(!fixture.processor.is_processing("item-1"));
        fixture.processor.clear();
        assert!(fixture.processor.frames().is_none() && !frames.path.exists() && frames.read(0).is_none());
    }

    #[test]
    fn a_short_last_sheet_leaves_blank_frames() {
        let fixture = Fixture::new("short");
        let frames = fixture.processor.process("a", &INFO, |number| Ok(if number == 0 { sheet(0, 8, 4) } else { sheet(1, 4, 2) })).unwrap();
        assert_eq!(frames.read(4).unwrap()[2], 5);
        assert_eq!(frames.read(5).unwrap(), [0; 32]);
    }

    #[test]
    fn failures_leave_nothing_behind() {
        let fixture = Fixture::new("failures");
        let process = |info: &TrickplayTileInfo, bytes: Result<Vec<u8>, String>| fixture.processor.process("a", info, |_| bytes.clone());
        let failed = |reason: &str| Err(TrickplayError::Failed(reason.into()));
        assert_eq!(process(&INFO, Err("timeout".into())), failed("Failed to download tile 0: timeout"));
        assert_eq!(process(&INFO, Ok(b"no image".to_vec())), failed("Failed to decode tile 0"));
        for bad in [TrickplayTileInfo { tile_width: 0, ..INFO }, TrickplayTileInfo { height: -1, ..INFO }, TrickplayTileInfo { width: i32::MAX, ..INFO }] {
            assert_eq!(process(&bad, Ok(sheet(0, 8, 4))), failed("Invalid tile dimensions"));
        }
        assert!(!fixture.processor.is_processing("a") && fixture.processor.frames().is_none());
        assert_eq!(fixture.files(), 0);
    }

    #[test]
    fn a_newer_item_wins() {
        let fixture = Fixture::new("newer");
        let calls = Cell::new(0);
        let result = fixture.processor.process("old", &INFO, |number| {
            calls.set(calls.get() + 1);
            assert!(fixture.processor.is_processing("old"));
            fixture.processor.process("new", &INFO, |number| Ok(sheet(number, 8, 4))).unwrap();
            Ok(sheet(number, 8, 4))
        });
        assert_eq!((result, calls.get()), (Err(TrickplayError::Superseded), 1));
        assert_eq!(fixture.processor.frames().unwrap().path, fixture.dir.join("new.bin"));
        assert_eq!(fixture.files(), 1);
    }

    #[test]
    fn ids_cannot_leave_the_cache_directory() {
        assert_eq!(file_name("b2f1-x_9").as_deref(), Some("b2f1-x_9.bin"));
        for id in ["../../etc/passwd", "a/b", "C:\\x", ".."] {
            let name = file_name(id).unwrap();
            assert_eq!(name.len(), 68, "{name}");
            assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.'));
        }
        assert!(file_name("").is_none());
    }
}
