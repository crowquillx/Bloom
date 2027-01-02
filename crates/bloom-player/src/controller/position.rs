//! Seconds, by the clock they are counted on. A title in several parts has one of its own over
//! all of them, each part's file has another, and a server stream's in mpv may be a third: that
//! one stays a plain number, next to the calls that need it.

macro_rules! position {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
        pub(crate) struct $name(pub f64);

        impl $name {
            pub fn from_ms(milliseconds: i64) -> Self { Self(milliseconds as f64 / 1000.0) }
            pub fn ms(self) -> i64 { (self.0 * 1000.0).round() as i64 }
            /// Later by so many seconds, or earlier, but never before the beginning.
            pub fn moved(self, seconds: f64) -> Self { Self((self.0 + seconds).max(0.0)) }
        }
    };
}

position! {
    /// Within the title, over all its parts. What the viewer sees.
    TitlePosition
}
position! {
    /// Within the file of one part. What servers are told.
    PartPosition
}
