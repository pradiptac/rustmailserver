//! Readable text on any main colour, by the rules of WCAG 2.

use serde::Serialize;

/// Nearly black, as in the themes of the portals.
const BLACK: Rgb = Rgb([10, 10, 10]);
const WHITE: Rgb = Rgb([255, 255, 255]);
/// For text.
const TEXT: f64 = 4.5;
/// For the edge of a button or a mark against the page.
const SHAPE: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb([u8; 3]);

/// A colour with the text that can be read on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[schema(as = BrandTone)]
pub struct Tone {
    /// `#rrggbb`
    pub color: String,
    /// `#rrggbb`, nearly black or white. Contrast at least 4.5:1.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[schema(as = BrandColors)]
pub struct Colors {
    /// As chosen.
    pub color: String,
    /// Text on `color`.
    pub text_color: String,
    /// The same colour, made darker if needed: 3:1 against the page and grey areas.
    pub light: Tone,
    /// Made lighter if needed: 3:1 against the page, windows and grey areas of the dark theme.
    pub dark: Tone,
}

/// OKLab: lightness changes without changing how the hue looks.
#[derive(Clone, Copy)]
struct Lab {
    l: f64,
    a: f64,
    b: f64,
}

fn to_linear(value: u8) -> f64 {
    let value = f64::from(value) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

impl Lab {
    fn from_rgb(rgb: Rgb) -> Self {
        let [r, g, b] = rgb.0.map(to_linear);
        let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_994_5 * b).cbrt();
        let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
        let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
        Self {
            l: 0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
            a: 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
            b: 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
        }
    }

    fn linear(self) -> [f64; 3] {
        let l = (self.l + 0.396_337_777_4 * self.a + 0.215_803_757_3 * self.b).powi(3);
        let m = (self.l - 0.105_561_345_8 * self.a - 0.063_854_172_8 * self.b).powi(3);
        let s = (self.l - 0.089_484_177_5 * self.a - 1.291_485_548 * self.b).powi(3);
        [
            4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
            -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
            -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
        ]
    }

    /// With less colour where a screen cannot show it at this lightness.
    fn to_rgb(self) -> Rgb {
        let shown = |lab: Self| {
            lab.linear()
                .iter()
                .all(|value| (-0.000_1..=1.000_1).contains(value))
        };
        let scaled = |part: f64| Self {
            l: self.l,
            a: self.a * part,
            b: self.b * part,
        };
        let part = (0..=50)
            .map(|step| 1.0 - f64::from(step) / 50.0)
            .find(|part| shown(scaled(*part)))
            .unwrap_or(0.0);
        Rgb(scaled(part).linear().map(|value| {
            let value = value.clamp(0.0, 1.0);
            let value = if value <= 0.003_130_8 {
                value * 12.92
            } else {
                1.055 * value.powf(1.0 / 2.4) - 0.055
            };
            // In range: `value` is between 0 and 1.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let byte = (value * 255.0).round() as u8;
            byte
        }))
    }
}

fn oklch(l: f64, chroma: f64, degrees: f64) -> Rgb {
    let hue = degrees.to_radians();
    Lab {
        l,
        a: chroma * hue.cos(),
        b: chroma * hue.sin(),
    }
    .to_rgb()
}

/// `--muted` of the portals (styles.css): the grey areas. In the light theme everything
/// else is lighter and in the dark one darker, so a colour stands out there even more.
fn light_page() -> Rgb {
    oklch(0.962, 0.005, 230.0)
}
fn dark_page() -> Rgb {
    oklch(0.27, 0.016, 240.0)
}

impl Rgb {
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let part = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
        Some(Self([part(0)?, part(2)?, part(4)?]))
    }

    pub fn hex(self) -> String {
        let [r, g, b] = self.0;
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    fn luminance(self) -> f64 {
        let [r, g, b] = self.0.map(to_linear);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The text to use on this colour, if any can be read.
    fn text(self) -> Option<Self> {
        let best = if self.contrast(BLACK) > self.contrast(WHITE) {
            BLACK
        } else {
            WHITE
        };
        (self.contrast(best) >= TEXT).then_some(best)
    }

    fn tone(self) -> Option<Tone> {
        self.text().map(|text| Tone {
            color: self.hex(),
            text: text.hex(),
        })
    }

    /// The nearest lightness, in the direction of `step`, that stands out from
    /// the page and carries text. The end of the scale always does.
    fn on_page(self, page: Self, step: f64) -> Option<Tone> {
        let good = |color: Self| {
            (color.contrast(page) >= SHAPE)
                .then(|| color.tone())
                .flatten()
        };
        let start = Lab::from_rgb(self);
        good(self).or_else(|| {
            (1..=200).find_map(|count| {
                let l = (start.l + step * f64::from(count)).clamp(0.0, 1.0);
                good(Lab { l, ..start }.to_rgb())
            })
        })
    }

    /// `None` if neither black nor white text can be read on it.
    pub fn colors(self) -> Option<Colors> {
        let own = self.tone()?;
        Some(Colors {
            color: own.color,
            text_color: own.text,
            light: self.on_page(light_page(), -0.005)?,
            dark: self.on_page(dark_page(), 0.005)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(text: &str) -> Rgb {
        Rgb::parse(text).unwrap()
    }

    #[test]
    fn reads_only_plain_hex_colours() {
        assert_eq!(rgb("#0F766e").hex(), "#0f766e");
        for text in [
            "", "#", "0f766e", "#0f7", "#0f766", "#0f766e0", "#0f766g", "#+f766e", "red",
            "#0f766e;", "#0f766é", "url(x)",
        ] {
            assert_eq!(Rgb::parse(text), None, "{text}");
        }
    }

    #[test]
    fn contrast_is_that_of_wcag() {
        // Values from the WebAIM contrast checker.
        for (a, b, expected) in [
            ("#ffffff", "#000000", 21.0),
            ("#777777", "#ffffff", 4.48),
            ("#0f766e", "#ffffff", 5.47),
            ("#ff0000", "#ffffff", 4.0),
        ] {
            let found = rgb(a).contrast(rgb(b));
            assert!((found - expected).abs() < 0.01, "{a} {b}: {found}");
        }
    }

    #[test]
    fn chooses_the_text() {
        let text = |color: &str| rgb(color).colors().map(|colors| colors.text_color);
        assert_eq!(text("#0f766e").as_deref(), Some("#ffffff"));
        assert_eq!(text("#facc15").as_deref(), Some("#0a0a0a"));
        assert_eq!(text("#ffffff").as_deref(), Some("#0a0a0a"));
        assert_eq!(text("#000000").as_deref(), Some("#ffffff"));
        // The narrow band in which neither can be read.
        assert_eq!(text("#777777"), None);
    }

    #[test]
    fn keeps_a_colour_that_already_fits() {
        let teal = rgb("#0f766e").colors().unwrap();
        assert_eq!(teal.light.color, "#0f766e");
        let yellow = rgb("#facc15").colors().unwrap();
        assert_eq!(yellow.dark.color, "#facc15");
        assert_ne!(yellow.light.color, "#facc15");
    }

    #[test]
    fn conversion_does_not_change_a_colour() {
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                for b in (0..=255).step_by(15) {
                    let color = Rgb([r, g, b]);
                    let back = Lab::from_rgb(color).to_rgb();
                    for (one, two) in color.0.iter().zip(back.0) {
                        assert!(one.abs_diff(two) <= 1, "{color:?} {back:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn everything_can_be_read_in_both_themes() {
        let (light, dark) = (light_page(), dark_page());
        let (mut all, mut refused) = (0, 0);
        for r in (0..=255).step_by(5) {
            for g in (0..=255).step_by(5) {
                for b in (0..=255).step_by(5) {
                    all += 1;
                    let color = Rgb([r, g, b]);
                    let Some(colors) = color.colors() else {
                        refused += 1;
                        // Refused only for the right reason.
                        assert!(color.contrast(WHITE) < TEXT && color.contrast(BLACK) < TEXT);
                        continue;
                    };
                    assert!(rgb(&colors.text_color).contrast(color) >= TEXT);
                    for (tone, page) in [
                        (&colors.light, WHITE),
                        (&colors.light, light),
                        (&colors.dark, dark),
                    ] {
                        let shown = rgb(&tone.color);
                        assert!(shown.contrast(rgb(&tone.text)) >= TEXT, "{colors:?}");
                        assert!(shown.contrast(page) >= SHAPE, "{colors:?}");
                    }
                }
            }
        }
        assert!(all > 100_000);
        assert!(refused * 50 < all, "{refused} of {all} refused");
    }
}
