//! Artwork from the servers. A picture is asked for the first time a view needs it and arrives
//! later; the ones that were not on screen for longest make room when there are too many.

use bloom_images::{ImageCache, ImageRequest, ImageResult, ImageSource, ImageTicket};
use rune::Pixels;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// What decoded pictures may take up before old ones go.
const BUDGET: usize = 192 << 20;
/// Frames a picture may be off screen before nobody waits for it any more.
const PATIENCE: u64 = 20;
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
    image: OnceCell<(Pixels, (f32, f32))>,
    /// Shown when this one cannot be read.
    other: Option<Rc<Picture>>,
    small: OnceCell<Rc<Picture>>,
}

impl Picture {
    pub fn new(source: impl Into<ImageSource>, size: (u32, u32)) -> Rc<Self> { Self::or(source, size, None) }

    pub fn or(source: impl Into<ImageSource>, size: (u32, u32), other: Option<Rc<Self>>) -> Rc<Self> {
        Rc::new(Self { source: source.into(), size, state: Cell::new(State::Unasked), seen: Cell::new(0), image: OnceCell::new(), other, small: OnceCell::new() })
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
            if self.state.get() == State::Unasked { loader.ask(self); }
        });
        if self.state.get() == State::Failed { return self.other.as_ref()?.get(); }
        self.image.get().filter(|_| self.state.get() == State::Ready).map(|(pixels, size)| (pixels, *size))
    }

    fn bytes(&self) -> usize { self.image.get().map_or(0, |(_, (w, h))| (*w * *h) as usize * 4) }
}

struct Loader {
    cache: Arc<ImageCache>,
    arrived: Receiver<(u64, ImageResult)>,
    arrive: Sender<(u64, ImageResult)>,
    waiting: HashMap<u64, (Weak<Picture>, ImageTicket)>,
    asked: u64,
    ready: Vec<Weak<Picture>>,
    frame: u64,
}

thread_local! { static LOADER: RefCell<Option<Loader>> = const { RefCell::new(None) }; }

pub fn install(cache: Arc<ImageCache>) {
    let (arrive, arrived) = channel();
    LOADER.set(Some(Loader { cache, arrived, arrive, waiting: HashMap::new(), asked: 0, ready: Vec::new(), frame: 1 }));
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
            let Ok(image) = result else { picture.state.set(State::Failed); continue };
            let size = (image.width as f32, image.height as f32);
            let (width, height) = (image.width, image.height);
            let rgba = Arc::try_unwrap(image).map_or_else(|image| image.rgba.clone(), |image| image.rgba);
            match picture.image.get() {
                Some((pixels, _)) => pixels.set(width, height, rgba),
                None => { let _ = picture.image.set((Pixels::from_rgba(width, height, rgba), size)); }
            }
            picture.state.set(State::Ready);
            self.ready.push(Rc::downgrade(&picture));
            new = true;
        }
        // A picture nobody holds any more needs no answer.
        self.waiting.retain(|_, (picture, _)| picture.strong_count() > 0);
        if new { self.make_room(BUDGET); }
        new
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

    #[test]
    fn a_small_picture_is_asked_for_once() {
        let other = Picture::new(ImageSource::Url("https://a.test/2".into()), (1920, 1080));
        let picture = Picture::or(ImageSource::Url("https://a.test/1".into()), (1920, 1080), Some(other.clone()));
        let small = picture.small();
        assert!(Rc::ptr_eq(small, picture.small()) && small.size == SMALL.1);
        assert!(Rc::ptr_eq(small.other.as_ref().unwrap(), other.small()), "what stands in for it is small too");
    }
}
