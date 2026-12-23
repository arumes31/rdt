//! Draws a label as black and white dots. The preview, every printer language and a Windows printer queue get
//! the same picture, so what the editor shows is what comes out.

use std::sync::LazyLock;

use super::{code128, qr, Align, Item, Kind, Template};

/// Letters of IBM Plex Sans Condensed (SIL Open Font License), made by `scripts/label-font.ps1`.
const REGULAR: &[u8] = include_bytes!("../../assets/fonts/label-400.bin");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/label-600.bin");
/// Size the letters were drawn at, and where each begins in its picture.
const FONT_SIZE: f32 = 72.0;
const PAD: f32 = 4.0;

pub(super) struct Picture {
    pub width: usize,
    pub height: usize,
    /// One row after the other, eight dots in a byte, the left one in the highest bit. 1 is black.
    pub bits: Vec<u8>,
}

impl Picture {
    pub fn new(width: usize, height: usize) -> Self {
        Picture {
            width,
            height,
            bits: vec![0; width.div_ceil(8) * height],
        }
    }

    pub fn row_bytes(&self) -> usize {
        self.width.div_ceil(8)
    }

    pub fn get(&self, x: usize, y: usize) -> bool {
        self.bits[y * self.row_bytes() + x / 8] >> (7 - x % 8) & 1 != 0
    }

    /// Dots outside the picture are left out.
    pub fn set(&mut self, x: i32, y: i32) {
        if (0..self.width as i32).contains(&x) && (0..self.height as i32).contains(&y) {
            let (x, y) = (x as usize, y as usize);
            let row = self.row_bytes();
            self.bits[y * row + x / 8] |= 0x80 >> (x % 8);
        }
    }

    fn fill(&mut self, x: i32, y: i32, width: i32, height: i32) {
        for y in y.max(0)..(y + height).min(self.height as i32) {
            for x in x.max(0)..(x + width).min(self.width as i32) {
                self.set(x, y);
            }
        }
    }

    /// A quarter turn to the right.
    pub fn turned(&self) -> Picture {
        let mut out = Picture::new(self.height, self.width);
        for y in 0..self.height {
            for x in 0..self.width {
                if self.get(x, y) {
                    out.set((self.height - 1 - y) as i32, x as i32);
                }
            }
        }
        out
    }

    /// A Windows bitmap with one bit per dot, which browsers and Windows show without help.
    pub fn bitmap(&self, dots_per_inch: u32) -> Vec<u8> {
        let row = self.width.div_ceil(32) * 4;
        let size = 62 + row * self.height;
        let per_metre = (f64::from(dots_per_inch) / 0.0254).round() as u32;
        let mut out = Vec::with_capacity(size);
        out.extend(b"BM");
        for value in [size as u32, 0, 62, 40, self.width as u32, self.height as u32] {
            out.extend(value.to_le_bytes());
        }
        out.extend([1, 0, 1, 0]); // Planes, bits per dot.
        for value in [0, (row * self.height) as u32, per_metre, per_metre, 2, 2] {
            out.extend(value.to_le_bytes());
        }
        out.extend([255, 255, 255, 0, 0, 0, 0, 0]); // 0 is white, 1 is black.
        for y in (0..self.height).rev() {
            let from = y * self.row_bytes();
            out.extend(&self.bits[from..from + self.row_bytes()]);
            out.resize(out.len() + row - self.row_bytes(), 0);
        }
        out
    }
}

struct Letter {
    advance: f32,
    width: usize,
    at: usize,
}

struct Font {
    height: usize,
    baseline: f32,
    letters: std::collections::HashMap<char, Letter>,
    pictures: &'static [u8],
}

impl Font {
    fn read(bytes: &'static [u8]) -> Self {
        let short = |at: usize| usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
        let count = short(6);
        let letters = (0..count).map(|i| {
            let at = 8 + i * 10;
            let letter = Letter {
                advance: short(at + 2) as f32,
                width: short(at + 4),
                at: short(at + 6) | short(at + 8) << 16,
            };
            (char::from_u32(short(at) as u32).unwrap_or(' '), letter)
        });
        Font {
            height: usize::from(bytes[4]),
            baseline: f32::from(bytes[5]),
            letters: letters.collect(),
            pictures: &bytes[8 + count * 10..],
        }
    }

    /// A letter the font does not have shows as a question mark.
    fn letter(&self, c: char) -> &Letter {
        self.letters.get(&c).unwrap_or_else(|| &self.letters[&'?'])
    }

    fn width(&self, text: &str) -> f32 {
        text.chars().map(|c| self.letter(c).advance).sum()
    }

    fn ink(&self, letter: &Letter, x: i32, y: i32) -> f32 {
        if !(0..letter.width as i32).contains(&x) || !(0..self.height as i32).contains(&y) {
            return 0.0;
        }
        let byte = self.pictures[letter.at + y as usize * letter.width.div_ceil(8) + x as usize / 8];
        f32::from(byte >> (7 - x % 8) & 1)
    }

    /// How much of the place around (x, y) is black: an average when the letter gets smaller, a smooth edge
    /// when it gets larger.
    fn sample(&self, letter: &Letter, x: f32, y: f32, step: f32) -> f32 {
        let around = (step / 2.0).max(0.5);
        let (from_x, to_x, from_y, to_y) = (x - around, x + around, y - around, y + around);
        let mut sum = 0.0;
        for row in from_y.floor() as i32..to_y.ceil() as i32 {
            let high = (row as f32 + 1.0).min(to_y) - (row as f32).max(from_y);
            for column in from_x.floor() as i32..to_x.ceil() as i32 {
                let wide = (column as f32 + 1.0).min(to_x) - (column as f32).max(from_x);
                sum += high * wide * self.ink(letter, column, row);
            }
        }
        sum / (4.0 * around * around)
    }
}

static FONTS: LazyLock<[Font; 2]> = LazyLock::new(|| [Font::read(REGULAR), Font::read(BOLD)]);

/// Draws a line of text of `size` dots with its top at `y`. With a `width` a longer text gets smaller, down to
/// half, and is cut off then.
fn text(out: &mut Picture, item: &Item, value: &str, dots: f32) {
    let font = &FONTS[usize::from(item.bold)];
    let (x, y, width) = (item.x * dots, item.y * dots, item.width * dots);
    let mut scale = item.size * dots / FONT_SIZE;
    let natural = font.width(value) * scale;
    if width > 0.0 && natural > width {
        scale *= (width / natural).max(0.5);
    }
    let free = width - font.width(value) * scale;
    let mut pen = x + match item.align {
        Align::Center if width > 0.0 => free.max(0.0) / 2.0,
        Align::Right if width > 0.0 => free.max(0.0),
        _ => 0.0,
    };
    let end = if width > 0.0 { x + width } else { f32::MAX };
    // Smaller letters keep the line they stand on.
    let top = y + font.baseline * (item.size * dots / FONT_SIZE - scale);
    for c in value.chars() {
        let letter = font.letter(c);
        if pen + letter.advance * scale > end + 1.0 {
            break;
        }
        let left = pen - PAD * scale;
        let (across, down) = (letter.width as f32 * scale, font.height as f32 * scale);
        for row in top.floor() as i32..=(top + down).ceil() as i32 {
            for column in left.floor() as i32..=(left + across).ceil() as i32 {
                let (sx, sy) = ((column as f32 + 0.5 - left) / scale, (row as f32 + 0.5 - top) / scale);
                if font.sample(letter, sx, sy, 1.0 / scale) >= 0.5 {
                    out.set(column, row);
                }
            }
        }
        pen += letter.advance * scale;
    }
}

/// Draws the label. `value` fills in the names in braces. The second part says what could not be drawn.
pub(super) fn draw(template: &Template, dots_per_inch: u32, value: &dyn Fn(&str) -> String) -> (Picture, Vec<String>) {
    let dots = dots_per_inch as f32 / 25.4;
    let whole = |mm: f32| (mm * dots).round() as i32;
    let mut out = Picture::new(
        whole(template.width).max(1) as usize,
        whole(template.height).max(1) as usize,
    );
    let mut problems = Vec::new();
    for item in &template.items {
        let content = value(&item.text);
        let (x, y) = (whole(item.x), whole(item.y));
        match item.kind {
            Kind::Text => text(&mut out, item, &content, dots),
            Kind::Box => {
                let (width, height) = (whole(item.width).max(1), whole(item.height).max(1));
                let line = whole(item.size).max(1);
                if width <= 2 * line || height <= 2 * line {
                    out.fill(x, y, width, height);
                } else {
                    out.fill(x, y, width, line);
                    out.fill(x, y + height - line, width, line);
                    out.fill(x, y, line, height);
                    out.fill(x + width - line, y, line, height);
                }
            }
            // An empty code would be a picture of nothing that somebody tries to scan.
            Kind::Qr | Kind::Barcode if content.is_empty() => {
                problems.push("a code has no content and is left out".into())
            }
            Kind::Qr => match qr::encode(&content) {
                Some(code) => {
                    let module = whole(item.size) / code.size as i32;
                    if module < 2 {
                        problems.push(format!("the QR code '{content}' is too small to scan: make it larger"));
                    }
                    let module = module.max(1);
                    for (qx, qy) in (0..code.size).flat_map(|qy| (0..code.size).map(move |qx| (qx, qy))) {
                        if code.dark(qx, qy) {
                            out.fill(x + qx as i32 * module, y + qy as i32 * module, module, module);
                        }
                    }
                }
                None => problems.push(format!("'{content}' is too long for a QR code")),
            },
            Kind::Barcode => match code128::encode(&content) {
                Some(bars) => {
                    let module = whole(item.width) / bars.len() as i32;
                    if module < 2 {
                        problems.push(format!("the barcode '{content}' is too narrow to scan: make it wider"));
                    }
                    let module = module.max(1);
                    for (at, _) in bars.iter().enumerate().filter(|(_, bar)| **bar) {
                        out.fill(x + at as i32 * module, y, module, whole(item.height).max(1));
                    }
                }
                None => problems.push(format!(
                    "'{content}' cannot be a barcode: use letters, digits and signs without accents"
                )),
            },
        }
    }
    (out, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: Kind, text: &str) -> Item {
        Item {
            kind,
            text: text.into(),
            x: 1.0,
            y: 1.0,
            width: 0.0,
            height: 0.0,
            size: 5.0,
            bold: false,
            align: Align::Left,
        }
    }

    fn picture(items: Vec<Item>) -> (Picture, Vec<String>) {
        let template = Template {
            id: "a".into(),
            name: "A".into(),
            width: 40.0,
            height: 20.0,
            items,
        };
        draw(&template, 300, &|text| text.replace("{Name}", "PC-1"))
    }

    fn black(picture: &Picture) -> (usize, usize, usize) {
        let dots = (0..picture.height).flat_map(|y| (0..picture.width).map(move |x| (x, y)));
        let dots: Vec<_> = dots.filter(|(x, y)| picture.get(*x, *y)).collect();
        let min = dots.iter().map(|d| d.0).min().unwrap_or(0);
        let max = dots.iter().map(|d| d.0).max().unwrap_or(0);
        (dots.len(), min, max)
    }

    #[test]
    fn text_has_the_size_and_place_it_should_have() {
        let (left, _) = picture(vec![item(Kind::Text, "{Name}")]);
        assert_eq!((left.width, left.height), (472, 236));
        let (count, min, max) = black(&left);
        assert!(count > 500 && (10..18).contains(&min), "{count} {min} {max}");
        let right = Item {
            width: 38.0,
            align: Align::Right,
            ..item(Kind::Text, "{Name}")
        };
        let (_, _, max) = black(&picture(vec![right]).0);
        assert!((450..=462).contains(&max), "{max}");
        // Too long: smaller, then cut off, but never over the edge.
        let long = Item {
            width: 20.0,
            ..item(Kind::Text, &"W".repeat(60))
        };
        let (_, _, max) = black(&picture(vec![long]).0);
        assert!((200..=250).contains(&max), "{max}");
        let bold = Item {
            bold: true,
            ..item(Kind::Text, "{Name}")
        };
        assert!(black(&picture(vec![bold]).0).0 > count);
        assert!(
            black(&picture(vec![item(Kind::Text, "Äß€ \u{4e2d}")]).0).0 > 300,
            "an unknown letter is a question mark"
        );
    }

    #[test]
    fn codes_say_when_they_cannot_be_scanned() {
        let (code, problems) = picture(vec![Item {
            size: 15.0,
            ..item(Kind::Qr, "{Name}")
        }]);
        assert!(problems.is_empty() && black(&code).0 > 5000);
        let bars = Item {
            width: 30.0,
            height: 8.0,
            ..item(Kind::Barcode, "{Name}")
        };
        assert!(picture(vec![bars.clone()]).1.is_empty());
        for bad in [
            Item {
                size: 2.0,
                ..item(Kind::Qr, "text")
            },
            item(Kind::Qr, ""),
            item(Kind::Qr, &"x".repeat(300)),
            Item {
                width: 5.0,
                ..bars.clone()
            },
            Item {
                text: "Größe".into(),
                ..bars
            },
        ] {
            assert_eq!(picture(vec![bad.clone()]).1.len(), 1, "{}", bad.text);
        }
    }

    #[test]
    fn a_turned_picture_and_a_bitmap_keep_every_dot() {
        let mut small = Picture::new(9, 2);
        small.set(8, 0);
        small.set(0, 1);
        small.set(9, 0);
        let turned = small.turned();
        assert_eq!((turned.width, turned.height), (2, 9));
        assert!(turned.get(1, 8) && turned.get(0, 0) && black(&turned).0 == 2);
        let bitmap = small.bitmap(300);
        assert_eq!((bitmap.len(), &bitmap[..2]), (62 + 8, &b"BM"[..]));
        // The lowest row comes first.
        assert_eq!(&bitmap[62..], [0x80, 0, 0, 0, 0, 0x80, 0, 0]);
    }
}
