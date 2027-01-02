//! Artwork from the servers. A picture is asked for the first time a view needs it and arrives
//! later; the ones that were not on screen for longest make room when there are too many.

use bloom_images::{ImageCache, ImageError, ImageRequest, ImageResult, ImageSource, ImageTicket};
use rune::Pixels;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// What decoded pictures may take up before old ones go.
const BUDGET: usize = 192 << 20;
/// Frames a picture may be off screen before nobody waits for it any more.
const PATIENCE: u64 = 20;
/// How long after a failure a picture is asked for again. It doubles each time, up to the second.
const RETRY: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(5 * 60));
/// How wide a backdrop is asked for, and how large it is kept, to be blurred behind a page.
const SMALL: (u32, (u32, u32)) = (480, (160, 90));

#[derive(Clone, Copy, PartialEq, Eq)]
enum State { Unasked, Asked, Ready, Failed }

pub struct Picture {
    pub source: ImageSource,
    size: (u32, u32),
    state: Cell<State>,
    /// The frame that last drew it.
    seen: Cell<u64>,
    /// How often it failed in a row.
    failures: Cell<u32>,
    /// When a failed one may be asked for again. Never, when another try would end the same way.
    again: Cell<Option<Instant>>,
    image: OnceCell<(Pixels, (f32, f32))>,
    /// Shown when this one cannot be read.
    other: Option<Rc<Picture>>,
    small: OnceCell<Rc<Picture>>,
}

impl Picture {
    pub fn new(source: impl Into<ImageSource>, size: (u32, u32)) -> Rc<Self> { Self::or(source, size, None) }

    pub fn or(source: impl Into<ImageSource>, size: (u32, u32), other: Option<Rc<Self>>) -> Rc<Self> {
        Rc::new(Self { source: source.into(), size, state: Cell::new(State::Unasked), seen: Cell::new(0), failures: Cell::new(0), again: Cell::new(None), image: OnceCell::new(), other, small: OnceCell::new() })
    }

    /// The same picture, only as large as a blurred background needs.
    pub fn small(&self) -> &Rc<Self> {
        self.small.get_or_init(|| {
            let source: ImageSource = match &self.source { ImageSource::Artwork(art) => art.clone().with_width(SMALL.0 as i32).into(), url => url.clone() };
            Self::or(source, SMALL.1, self.other.as_ref().map(|other| other.small().clone()))
        })
    }

    /// The picture, once it is here.
    pub fn get(self: &Rc<Self>) -> Option<(&Pixels, (f32, f32))> {
        LOADER.with_borrow_mut(|loader| {
            let Some(loader) = loader else { return };
            self.seen.set(loader.frame);
            if self.state.get() == State::Unasked || self.is_due(Instant::now()) { loader.ask(self); }
        });
        // What stands in for it stays while it is tried again.
        if self.state.get() != State::Ready && self.failures.get() > 0 { return self.other.as_ref()?.get(); }
        self.image.get().filter(|_| self.state.get() == State::Ready).map(|(pixels, size)| (pixels, *size))
    }

    fn is_due(&self, now: Instant) -> bool { self.state.get() == State::Failed && self.again.get().is_some_and(|again| now >= again) }

    fn failed(&self, error: &ImageError, now: Instant) {
        self.state.set(State::Failed);
        let wait = RETRY.0.saturating_mul(1 << self.failures.get().min(10)).min(RETRY.1);
        self.failures.set(self.failures.get().saturating_add(1));
        self.again.set(may_pass(error).then(|| now + wait));
    }

    fn bytes(&self) -> usize { self.image.get().map_or(0, |(_, (w, h))| (*w * *h) as usize * 4) }
}

/// Whether the same request may work later: the server was away, busy, or did not know the viewer yet.
fn may_pass(error: &ImageError) -> bool {
    match error {
        ImageError::Http(status) => matches!(status, 401 | 403 | 408 | 425 | 429 | 500..),
        ImageError::Decode(_) | ImageError::DecodedTooLarge | ImageError::ResponseTooLarge | ImageError::RequestTooLarge => false,
        _ => true,
    }
}

struct Loader {
    cache: Arc<ImageCache>,
    arrived: Receiver<(u64, ImageResult)>,
    arrive: Sender<(u64, ImageResult)>,
    waiting: HashMap<u64, (Weak<Picture>, ImageTicket)>,
    asked: u64,
    ready: Vec<Weak<Picture>>,
    /// To be asked for again, if they are still on screen then.
    failed: Vec<Weak<Picture>>,
    frame: u64,
}

thread_local! { static LOADER: RefCell<Option<Loader>> = const { RefCell::new(None) }; }

pub fn install(cache: Arc<ImageCache>) {
    let (arrive, arrived) = channel();
    LOADER.set(Some(Loader { cache, arrived, arrive, waiting: HashMap::new(), asked: 0, ready: Vec::new(), failed: Vec::new(), frame: 1 }));
}

/// Call before every build of the window's view.
pub fn begin_frame() {
    LOADER.with_borrow_mut(|loader| if let Some(loader) = loader {
        loader.frame += 1;
        // What someone scrolled past must not hold up what is on screen now.
        let frame = loader.frame;
        loader.waiting.retain(|_, (picture, _)| {
            let Some(picture) = picture.upgrade() else { return false };
            let wanted = picture.seen.get() + PATIENCE >= frame;
            if !wanted { picture.state.set(State::Unasked); }
            wanted
        });
    });
}

pub fn is_loading() -> bool { LOADER.with_borrow(|loader| loader.as_ref().is_some_and(|loader| !loader.waiting.is_empty())) }

/// Gives back what is not on screen. It is read again when it is drawn again.
pub fn trim() { LOADER.with_borrow_mut(|loader| if let Some(loader) = loader { loader.make_room(0); }); }

/// How long until a failed picture on screen is worth another try. Nothing else may draw until then.
pub fn next_try() -> Option<Duration> { LOADER.with_borrow_mut(|loader| loader.as_mut()?.next_try(Instant::now())) }

/// Takes in what has arrived. True when there is something new to draw.
pub fn poll() -> bool { LOADER.with_borrow_mut(|loader| loader.as_mut().is_some_and(Loader::poll)) }

impl Loader {
    fn ask(&mut self, picture: &Rc<Picture>) {
        self.asked += 1;
        let (id, arrive) = (self.asked, self.arrive.clone());
        picture.state.set(State::Asked);
        let request = ImageRequest::new(picture.source.clone()).size(picture.size.0, picture.size.1);
        let ticket = self.cache.request_with(&request, move |result| { let _ = arrive.send((id, result)); super::WAKE.notify(); });
        self.waiting.insert(id, (Rc::downgrade(picture), ticket));
    }

    fn poll(&mut self) -> bool {
        let mut new = false;
        while let Ok((id, result)) = self.arrived.try_recv() {
            let Some(picture) = self.waiting.remove(&id).and_then(|(picture, _)| picture.upgrade()) else { continue };
            let image = match result {
                Ok(image) => image,
                Err(error) => {
                    picture.failed(&error, Instant::now());
                    self.failed.push(Rc::downgrade(&picture));
                    // What stands in for it has to be drawn, and only that asks for it.
                    new |= picture.other.is_some();
                    continue;
                }
            };
            let size = (image.width as f32, image.height as f32);
            let (width, height) = (image.width, image.height);
            let rgba = Arc::try_unwrap(image).map_or_else(|image| image.rgba.clone(), |image| image.rgba);
            match picture.image.get() {
                Some((pixels, _)) => pixels.set(width, height, rgba),
                None => { let _ = picture.image.set((Pixels::from_rgba(width, height, rgba), size)); }
            }
            picture.state.set(State::Ready);
            picture.failures.set(0);
            self.ready.push(Rc::downgrade(&picture));
            new = true;
        }
        // A picture nobody holds any more needs no answer.
        self.waiting.retain(|_, (picture, _)| picture.strong_count() > 0);
        if new { self.make_room(BUDGET); }
        new
    }

    fn next_try(&mut self, now: Instant) -> Option<Duration> {
        self.failed.retain(|picture| picture.upgrade().is_some_and(|picture| picture.state.get() == State::Failed && picture.again.get().is_some()));
        self.failed.iter().filter_map(Weak::upgrade).filter(|picture| picture.seen.get() + 1 >= self.frame).filter_map(|picture| picture.again.get()).min().map(|again| again.saturating_duration_since(now))
    }

    fn make_room(&mut self, budget: usize) {
        self.ready.retain(|picture| picture.strong_count() > 0);
        let mut all: Vec<Rc<Picture>> = self.ready.iter().filter_map(Weak::upgrade).collect();
        let mut used: usize = all.iter().map(|picture| picture.bytes()).sum();
        if used <= budget { return; }
        all.sort_by_key(|picture| picture.seen.get());
        for picture in all {
            if used <= budget || picture.seen.get() + 2 > self.frame { break; }
            used -= picture.bytes();
            if let Some((pixels, _)) = picture.image.get() { pixels.set(1, 1, vec![0; 4]); }
            picture.state.set(State::Unasked);
        }
        self.ready.retain(|picture| picture.upgrade().is_some_and(|picture| picture.state.get() == State::Ready));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloom_images::{CacheOptions, FetchLimits, ImageFetcher};
    use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};

    #[test]
    fn a_small_picture_is_asked_for_once() {
        let other = Picture::new(ImageSource::Url("https://a.test/2".into()), (1920, 1080));
        let picture = Picture::or(ImageSource::Url("https://a.test/1".into()), (1920, 1080), Some(other.clone()));
        let small = picture.small();
        assert!(Rc::ptr_eq(small, picture.small()) && small.size == SMALL.1);
        assert!(Rc::ptr_eq(small.other.as_ref().unwrap(), other.small()), "what stands in for it is small too");
    }

    /// A server that answers with `status`, or with a picture once that is 200.
    #[derive(Default)]
    struct Server { status: AtomicU16, asked: AtomicUsize }

    impl ImageFetcher for Server {
        fn fetch(&self, _: &ImageSource, _: FetchLimits, _: &bloom_http::CancelToken) -> Result<Vec<u8>, ImageError> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let status = self.status.load(Ordering::SeqCst);
            if status != 200 { return Err(ImageError::Http(status)); }
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(2, 2).write_to(&mut png, image::ImageFormat::Png).unwrap();
            Ok(png.into_inner())
        }
    }

    /// Draws `picture` until its request is answered.
    fn draw(picture: &Rc<Picture>) {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            begin_frame();
            let _ = picture.get();
            poll();
            if !is_loading() { return; }
            assert!(Instant::now() < end, "no answer");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn with_server(status: u16, name: &str, test: impl FnOnce(&Server, &Rc<Picture>)) {
        let dir = std::env::temp_dir().join(format!("bloom-pictures-{name}-{}", std::process::id()));
        let server = Arc::new(Server { status: AtomicU16::new(status), ..Server::default() });
        install(Arc::new(ImageCache::new(CacheOptions::new(&dir, 1 << 20), server.clone(), bloom_rt::Notifier::new())));
        test(&server, &Picture::new(ImageSource::Url("https://a.test/poster".into()), (100, 100)));
        LOADER.set(None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_picture_is_tried_again_after_the_server_was_away() {
        with_server(503, "away", |server, picture| {
            draw(picture);
            draw(picture);
            assert_eq!(server.asked.load(Ordering::SeqCst), 1, "not with every frame");
            let first = next_try().expect("someone has to draw it again");
            assert!(first <= RETRY.0 && first > RETRY.0 / 2);
            picture.again.set(Some(Instant::now()));
            draw(picture);
            assert!(next_try().unwrap() > RETRY.0, "the pauses get longer");
            server.status.store(200, Ordering::SeqCst);
            picture.again.set(Some(Instant::now()));
            draw(picture);
            assert!(picture.get().is_some() && next_try().is_none());
            assert_eq!(server.asked.load(Ordering::SeqCst), 3);
        });
    }

    #[test]
    fn a_picture_that_does_not_exist_is_not_asked_for_again() {
        with_server(404, "none", |server, picture| {
            draw(picture);
            draw(picture);
            assert_eq!((next_try(), server.asked.load(Ordering::SeqCst)), (None, 1));
        });
    }

    #[test]
    fn nobody_waits_for_a_failed_picture_that_is_off_screen() {
        with_server(503, "off", |_, picture| {
            draw(picture);
            for _ in 0..3 { begin_frame(); }
            assert_eq!(next_try(), None);
        });
    }
}
