/// An enum stored as text. `from_name` trims and ignores case. With a `default`, `or_default` is what
/// the settings use, since an unknown value must read as the default.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident, default $default:ident { $($body:tt)+ }) => {
        text_enum! { $(#[$meta])* $name { $($body)+ } }

        impl $name { pub fn or_default(text: &str) -> Self { Self::from_name(text).unwrap_or_default() } }

        impl Default for $name { fn default() -> Self { Self::$default } }
    };
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident = $text:literal $(| $alias:literal)*),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$doc])* $variant),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $text),+ } }

            pub fn from_name(text: &str) -> Option<Self> {
                let text = text.trim();
                $(if [$text $(, $alias)*].iter().any(|known| text.eq_ignore_ascii_case(known)) { return Some(Self::$variant); })+
                None
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }
    };
}
