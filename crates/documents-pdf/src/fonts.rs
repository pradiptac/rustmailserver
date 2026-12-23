//! Noto Sans for the scripts of India, under the SIL Open Font License
//! (`fonts/OFL.txt`). From the Debian package `fonts-noto-core` 20201225-2, made
//! smaller with fonttools:
//!
//! ```text
//! pyftsubset <font> --unicodes='*' --layout-features='*' --no-hinting \
//!     --name-IDs='*' --notdef-outline
//! ```
//!
//! For `NotoSans` itself `--unicodes` is U+20-7E,U+A0-24F,U+300-36F,U+1E00-1EFF,
//! U+2000-206F,U+20A0-20BF,U+2116,U+2122,U+2190-2193,U+2212.

use std::sync::LazyLock;

use typst::{foundations::Bytes, text::Font};

macro_rules! fonts {
    ($($name:literal),*) => {
        [$(include_bytes!(concat!("../fonts/NotoSans", $name, "-Regular.ttf")) as &[u8],
           include_bytes!(concat!("../fonts/NotoSans", $name, "-Bold.ttf")) as &[u8]),*]
    };
}

static FILES: [&[u8]; 20] = fonts!(
    "",
    "Devanagari",
    "Bengali",
    "Gujarati",
    "Gurmukhi",
    "Kannada",
    "Malayalam",
    "Oriya",
    "Tamil",
    "Telugu"
);

static FONTS: LazyLock<Vec<Font>> = LazyLock::new(|| {
    FILES
        .iter()
        .filter_map(|file| Font::new(Bytes::new(*file), 0))
        .collect()
});

pub fn all() -> &'static [Font] {
    &FONTS
}
