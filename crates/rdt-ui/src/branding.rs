//! Name, colour and logo of the organisation, for the console and for the wizard and progress screen
//! of the engine (Branding.ps1). They live in the share, so every share has its own and media and
//! sites carry them: `Control\Branding.json` and `Control\BrandingLogo.png` or `.jpg`.

use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::share::{Error, Result, Share};
use crate::{blocking, ApiError, AppState, LOGO_PNG};

const FILE: &str = "Branding.json";
const LOGOS: [&str; 2] = ["BrandingLogo.png", "BrandingLogo.jpg"];
const MAX_NAME: usize = 40;
const MAX_LOGO: usize = 512 * 1024;
const SIDES: std::ops::RangeInclusive<u32> = 32..=1024;
/// WCAG AA for normal text.
const CONTRAST: f64 = 4.5;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Branding {
    /// Shown in place of "RDT". Empty for the default, like the others.
    pub name: String,
    /// `#rrggbb`
    pub accent: String,
    /// Name of the file in Control. Only the server sets it.
    pub logo: String,
}

// ----- colours ------------------------------------------------------------

type Rgb = [u8; 3];

const WHITE: Rgb = [255, 255, 255];
/// The page behind text in the dark console.
const DARK: Rgb = [0x20, 0x25, 0x29];

fn parse(text: &str) -> Option<Rgb> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6 && hex.is_ascii())?;
    let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn luminance(color: Rgb) -> f64 {
    let [r, g, b] = color.map(|part| {
        let part = f64::from(part) / 255.0;
        if part <= 0.04045 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `share` of `to` in `from`.
fn mix(from: Rgb, to: Rgb, share: f64) -> Rgb {
    let part = |i: usize| (f64::from(from[i]) + (f64::from(to[i]) - f64::from(from[i])) * share).round() as u8;
    [part(0), part(1), part(2)]
}

/// The first shade on the way to `to` that can be read on `on`.
fn readable(color: Rgb, on: Rgb, to: Rgb) -> Rgb {
    (0..=100)
        .map(|step| mix(color, to, f64::from(step) / 100.0))
        .find(|shade| contrast(*shade, on) >= CONTRAST)
        .unwrap_or(to)
}

fn stylesheet(accent: Rgb) -> String {
    let black = [0, 0, 0];
    let light = readable(accent, DARK, WHITE);
    format!(
        ":root {{ --act: {act}; --act-bg: {act}; --act-hover: {hover}; --pick: {pick}; }}\n\
         @media (prefers-color-scheme: dark) {{\n  \
         :root {{ --act: {light}; --act-bg: {act}; --act-hover: {dark_hover}; --pick: {dark_pick}; }}\n}}\n",
        act = hex(accent),
        hover = hex(mix(accent, black, 0.2)),
        pick = hex(mix(WHITE, accent, 0.18)),
        light = hex(light),
        // White text stands on it.
        dark_hover = hex(readable(mix(accent, WHITE, 0.12), WHITE, accent)),
        dark_pick = hex(mix(DARK, accent, 0.4)),
    )
}

// ----- the logo -------------------------------------------------------------

/// Name of the file for a logo, by what is in it, and its size in pixels.
fn picture(data: &[u8]) -> Option<(&'static str, u32, u32)> {
    let number = |at: usize, len: usize| -> Option<u32> {
        Some(data.get(at..at + len)?.iter().fold(0, |n, b| n << 8 | u32::from(*b)))
    };
    if data.starts_with(b"\x89PNG\r\n\x1a\n") && data.get(12..16)? == b"IHDR" {
        return Some((LOGOS[0], number(16, 4)?, number(20, 4)?));
    }
    if !data.starts_with(&[0xff, 0xd8, 0xff]) {
        return None;
    }
    let mut at = 2;
    loop {
        if *data.get(at)? != 0xff {
            return None;
        }
        match *data.get(at + 1)? {
            0xff => at += 1,
            // The start of a frame has the size; C4, C8 and CC are tables with a similar number.
            0xc0..=0xcf if !matches!(data[at + 1], 0xc4 | 0xc8 | 0xcc) => {
                return Some((LOGOS[1], number(at + 7, 2)?, number(at + 5, 2)?));
            }
            0x01 | 0xd0..=0xd9 => at += 2,
            _ => at += 2 + number(at + 2, 2)?.max(2) as usize,
        }
    }
}

// ----- the share --------------------------------------------------------------

impl Share {
    fn branding_path(&self, file: &str) -> PathBuf {
        self.root().join("Control").join(file)
    }

    pub(crate) fn branding(&self) -> Result<Branding> {
        let text = match std::fs::read(self.branding_path(FILE)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Branding::default()),
            text => text?,
        };
        let branding: Branding = serde_json::from_slice(&text)
            .map_err(|e| Error::Xml(format!("Control/{FILE} cannot be read: {e}; correct or delete it")))?;
        // Written by hand, it could name any file and put anything into the style sheet.
        Ok(Branding {
            accent: parse(&branding.accent).map(hex).unwrap_or_default(),
            logo: LOGOS
                .iter()
                .find(|name| **name == branding.logo)
                .map_or_else(String::new, |name| name.to_string()),
            name: branding
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_NAME)
                .collect(),
        })
    }

    fn save_branding(&self, branding: &Branding, logo: Option<&[u8]>) -> Result<()> {
        let old = self.branding()?.logo;
        let text = serde_json::to_vec_pretty(branding).map_err(std::io::Error::other)?;
        let json = self.branding_path(FILE);
        let (old_path, new_path) = (self.branding_path(&old), self.branding_path(&branding.logo));
        let mut changes: Vec<(&std::path::Path, Option<&[u8]>)> = Vec::new();
        if logo.is_some() {
            changes.push((&new_path, logo));
        }
        if !old.is_empty() && old != branding.logo {
            changes.push((&old_path, None));
        }
        let empty = *branding == Branding::default();
        changes.push((&json, (!empty).then_some(text.as_slice())));
        self.write_control(&changes)
    }
}

fn check(branding: &Branding) -> Result<Branding> {
    let name = branding.name.trim().to_string();
    if name.chars().count() > MAX_NAME {
        return Err(Error::Invalid(format!(
            "the name can have {MAX_NAME} characters at most"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(Error::Invalid("the name has a character that cannot be shown".into()));
    }
    let accent = branding.accent.trim();
    if accent.is_empty() {
        return Ok(Branding {
            name,
            ..Branding::default()
        });
    }
    let color =
        parse(accent).ok_or_else(|| Error::Invalid("enter the colour as #rrggbb, for example #0f5ea8".into()))?;
    let ratio = contrast(color, WHITE);
    if ratio < CONTRAST {
        return Err(Error::Invalid(format!(
            "white text on {} is hard to read: the contrast is {ratio:.1}, and {CONTRAST} is needed. {} would do",
            hex(color),
            hex(readable(color, WHITE, [0, 0, 0]))
        )));
    }
    Ok(Branding {
        name,
        accent: hex(color),
        ..Branding::default()
    })
}

// ----- API ----------------------------------------------------------------------

/// Without a token: the sign-in shows them as well.
pub(crate) async fn public(State(state): State<AppState>) -> Response {
    let branding = blocking(move || Ok(state.share.branding().unwrap_or_default()))
        .await
        .unwrap_or_default();
    (
        [(header::CACHE_CONTROL, "no-cache")],
        Json(json!({ "name": branding.name })),
    )
        .into_response()
}

pub(crate) async fn css(State(state): State<AppState>) -> Response {
    let branding = blocking(move || Ok(state.share.branding().unwrap_or_default()))
        .await
        .unwrap_or_default();
    let body = parse(&branding.accent).map(stylesheet).unwrap_or_default();
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

pub(crate) async fn logo(State(state): State<AppState>) -> Response {
    let own = blocking(move || {
        let logo = state.share.branding()?.logo;
        if logo.is_empty() {
            return Ok(None);
        }
        let data = std::fs::read(state.share.branding_path(&logo)).map_err(Error::from)?;
        Ok(picture(&data).is_some().then_some((logo, data)))
    });
    match own.await {
        Ok(Some((name, data))) => {
            let kind = if name == LOGOS[0] { "image/png" } else { "image/jpeg" };
            (
                [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")],
                data,
            )
                .into_response()
        }
        // A broken file must not leave the console without a mark.
        _ => (
            [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-cache")],
            LOGO_PNG,
        )
            .into_response(),
    }
}

pub(crate) async fn get(State(state): State<AppState>) -> std::result::Result<Json<Value>, ApiError> {
    blocking(move || {
        let branding = state.share.branding()?;
        Ok(Json(json!({
            "name": branding.name,
            "accent": branding.accent,
            "logo": !branding.logo.is_empty(),
            "defaultAccent": "#0f5ea8",
        })))
    })
    .await
}

pub(crate) async fn put(
    State(state): State<AppState>,
    Json(input): Json<Branding>,
) -> std::result::Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let wanted = check(&input)?;
        let logo = state.share.branding()?.logo;
        state.share.save_branding(&Branding { logo, ..wanted }, None)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// The body is the picture itself.
pub(crate) async fn put_logo(State(state): State<AppState>, data: Bytes) -> std::result::Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        if data.len() > MAX_LOGO {
            return Err(Error::Invalid(format!("the logo can have {} KB at most", MAX_LOGO / 1024)).into());
        }
        let (name, width, height) = picture(&data).ok_or_else(|| {
            Error::Invalid(
                "the logo must be a PNG or JPEG picture; SVG is not accepted, because it can hold scripts".into(),
            )
        })?;
        if !SIDES.contains(&width) || !SIDES.contains(&height) {
            return Err(Error::Invalid(format!(
                "the logo is {width} x {height} pixels; each side must have {} to {}",
                SIDES.start(),
                SIDES.end()
            ))
            .into());
        }
        let branding = Branding {
            logo: name.into(),
            ..state.share.branding()?
        };
        state.share.save_branding(&branding, Some(&data))?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub(crate) async fn delete_logo(State(state): State<AppState>) -> std::result::Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let branding = Branding {
            logo: String::new(),
            ..state.share.branding()?
        };
        state.share.save_branding(&branding, None)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_that_hide_the_text_are_refused_with_one_that_works() {
        let with = |accent: &str| {
            check(&Branding {
                accent: accent.into(),
                ..Branding::default()
            })
        };
        assert_eq!(with(" #0F5EA8 ").unwrap().accent, "#0f5ea8");
        assert_eq!(with("").unwrap(), Branding::default());
        for bad in ["blue", "#12345", "#12345g", "#1234567", "#€12"] {
            assert!(with(bad).is_err(), "{bad}");
        }
        let error = with("#ffcc00").unwrap_err().to_string();
        let shade = error.rsplit('#').next().unwrap().split(' ').next().unwrap();
        assert!(with(&format!("#{shade}")).is_ok(), "{error}");
        assert!((contrast(WHITE, [0, 0, 0]) - 21.0).abs() < 0.01);
    }

    #[test]
    fn every_shade_can_be_read_in_both_themes() {
        for accent in ["#0f5ea8", "#000000", "#7a0019", "#006b3c", "#4b0082", "#767676"] {
            let color = check(&Branding {
                accent: accent.into(),
                ..Branding::default()
            })
            .unwrap();
            let css = stylesheet(parse(&color.accent).unwrap());
            let values: Vec<Rgb> = css
                .match_indices('#')
                .map(|(at, _)| parse(&css[at..at + 7]).unwrap())
                .collect();
            let [act, back, hover, pick, light, dark_back, dark_hover, dark_pick] = values[..] else {
                panic!("{css}")
            };
            for on_white in [act, back, hover, dark_back, dark_hover] {
                assert!(contrast(on_white, WHITE) >= CONTRAST, "{accent}: {css}");
            }
            assert!(contrast(light, DARK) >= CONTRAST, "{accent}: {css}");
            assert!(
                contrast([0x1a, 0x1e, 0x22], pick) >= CONTRAST && contrast([0xe6, 0xe9, 0xec], dark_pick) >= CONTRAST
            );
        }
    }

    #[test]
    fn a_logo_is_known_by_its_bytes() {
        let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..], &[0, 0, 0, 64, 0, 0, 1, 0]].concat();
        assert_eq!(picture(&png), Some((LOGOS[0], 64, 256)));
        assert_eq!(picture(LOGO_PNG).map(|p| p.0), Some(LOGOS[0]));
        let jpeg = [
            &[0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0][..],
            &[0xff, 0xc4, 0, 3, 0],
            &[0xff, 0xc2, 0, 11, 8, 0, 200, 1, 44, 3],
        ]
        .concat();
        assert_eq!(picture(&jpeg), Some((LOGOS[1], 300, 200)));
        for bad in [
            &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
            b"GIF89a",
            b"",
            b"\x89PNG",
            b"\xff\xd8\xff\xe0",
            &jpeg[..10],
        ] {
            assert_eq!(picture(bad), None);
        }
    }
}
