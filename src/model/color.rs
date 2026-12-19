//! Turning a [`Color`] into RGB: the workbook theme (`xl/theme/theme1.xml`,
//! ECMA-376 Part 1 §20.1.6.2), tints (§18.8.19) and the legacy indexed
//! palette (§18.8.27).

use super::styles::{Color, Rgb};
use crate::xml::{Event, XmlReader, local_name};
use crate::{Limits, Result};

/// The default indexed palette (no `<colors>` override); 64 and 65 are the
/// system foreground and background and have no fixed value.
const INDEXED: [u32; 64] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, //
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, //
    0x800000, 0x008000, 0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, //
    0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, //
    0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, //
    0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99, //
    0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, //
    0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399, 0x333333, //
];

/// The Office theme of Excel 2013 to 2021, in style-sheet index order,
/// used when a workbook has no theme part.
pub(crate) const OFFICE_THEME: [u32; 12] = [
    0xFFFFFF, 0x000000, 0xE7E6E6, 0x44546A, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5,
    0x70AD47, 0x0563C1, 0x954F72,
];

/// Theme scheme slots in style-sheet index order: `theme="0"` is `lt1`
/// and `theme="1"` is `dk1` (and likewise for 2 and 3), the reverse of
/// their order in the theme part.
pub(crate) const SLOTS: [&str; 12] = [
    "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

fn rgb(v: u32) -> Rgb {
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// The theme's twelve scheme colors in style-sheet index order; `None` for
/// a slot the part does not give as `srgbClr` or `sysClr` with `lastClr`.
pub(crate) fn theme_colors(xml: &[u8], limits: &Limits) -> Result<[Option<Rgb>; 12]> {
    let mut out = [None; 12];
    let mut r = XmlReader::new(xml, limits);
    let mut in_scheme = false;
    let mut slot: Option<usize> = None;
    while let Some(ev) = r.next()? {
        match ev {
            Event::Start(t) | Event::Empty(t) => {
                let name = local_name(t.name);
                if name == b"clrScheme" {
                    in_scheme = true;
                } else if in_scheme && slot.is_none() {
                    slot = SLOTS.iter().position(|s| s.as_bytes() == name);
                } else if let Some(i) = slot {
                    let key: &[u8] = match name {
                        b"srgbClr" => b"val",
                        b"sysClr" => b"lastClr",
                        _ => continue,
                    };
                    for a in t.attrs() {
                        let (k, v) = a?;
                        if k == key && v.len() == 6 {
                            out[i] = u32::from_str_radix(&v, 16).ok().map(rgb);
                        }
                    }
                }
            }
            Event::End(t) => {
                let name = local_name(t);
                if name == b"clrScheme" {
                    break;
                }
                if slot.is_some_and(|i| SLOTS[i].as_bytes() == name) {
                    slot = None;
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// `c` as RGB, given the theme colors (`None`: the workbook has no theme,
/// so the Office theme applies). `None` for automatic and system colors.
pub(crate) fn resolve(c: Color, theme: Option<&[Option<Rgb>; 12]>) -> Option<Rgb> {
    match c {
        Color::Auto => None,
        Color::Rgb(c) => Some(c),
        Color::Indexed(i) => INDEXED.get(usize::from(i)).copied().map(rgb),
        Color::Theme { index, tint } => {
            let i = usize::from(index);
            let base = match theme {
                Some(t) => (*t.get(i)?)?,
                None => rgb(*OFFICE_THEME.get(i)?),
            };
            Some(apply_tint(base, tint))
        }
    }
}

/// Lightens (`tint` > 0) or darkens (`tint` < 0) a color in HLS space as
/// §18.8.19 describes. Excel's own rounding is not documented; results
/// match it within 2 per channel.
pub(crate) fn apply_tint(c: Rgb, tint: f64) -> Rgb {
    if tint == 0.0 || !tint.is_finite() {
        return c;
    }
    let tint = tint.clamp(-1.0, 1.0);
    let (h, l, s) = rgb_to_hls(c);
    let l = if tint < 0.0 {
        l * (1.0 + tint)
    } else {
        l * (1.0 - tint) + tint
    };
    hls_to_rgb(h, l.clamp(0.0, 1.0), s)
}

fn rgb_to_hls(Rgb(r, g, b): Rgb) -> (f64, f64, f64) {
    let (r, g, b) = (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, l, 0.0);
    }
    let d = max - min;
    let s = if l <= 0.5 {
        d / (max + min)
    } else {
        d / (2.0 - max - min)
    };
    let h = if max == r {
        (g - b) / d
    } else if max == g {
        2.0 + (b - r) / d
    } else {
        4.0 + (r - g) / d
    };
    ((h / 6.0).rem_euclid(1.0), l, s)
}

fn hls_to_rgb(h: f64, l: f64, s: f64) -> Rgb {
    let channel = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    if s == 0.0 {
        let v = channel(l);
        return Rgb(v, v, v);
    }
    let m2 = if l <= 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let m1 = 2.0 * l - m2;
    let hue = |h: f64| {
        let h = h.rem_euclid(1.0);
        if h < 1.0 / 6.0 {
            m1 + (m2 - m1) * h * 6.0
        } else if h < 0.5 {
            m2
        } else if h < 2.0 / 3.0 {
            m1 + (m2 - m1) * (2.0 / 3.0 - h) * 6.0
        } else {
            m1
        }
    };
    Rgb(
        channel(hue(h + 1.0 / 3.0)),
        channel(hue(h)),
        channel(hue(h - 1.0 / 3.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fill colors desktop Excel (Microsoft 365, 2026) showed for theme
    /// color `index` at each tint in a workbook with the Office theme,
    /// read back through COM (`Interior.Color`).
    const EXCEL: [(u8, [u32; 9]); 10] = [
        (
            0,
            [
                0xFFFFFF, 0xFFFFFF, 0xFFFFFF, 0xFFFFFF, 0xBFBFBF, 0x808080, 0xFFFFFF, 0xBFBFBF,
                0x1A1A1A,
            ],
        ),
        (
            1,
            [
                0x000000, 0x666666, 0x999999, 0xCCCCCC, 0x000000, 0x000000, 0xCCCCCC, 0x000000,
                0x000000,
            ],
        ),
        (
            2,
            [
                0xE7E6E6, 0xF0F0F0, 0xF4F4F4, 0xFAFAFA, 0xAEAAAA, 0x757171, 0xFAFAFA, 0xAEAAAA,
                0x161616,
            ],
        ),
        (
            3,
            [
                0x44546A, 0x8497B0, 0xACB9CA, 0xD6DCE4, 0x333F4F, 0x222B35, 0xD6DCE4, 0x333F4F,
                0x06090B,
            ],
        ),
        (
            4,
            [
                0x4472C4, 0x8EA9DB, 0xB4C6E7, 0xD9E1F2, 0x305496, 0x203764, 0xD9E1F2, 0x305496,
                0x060B13,
            ],
        ),
        (
            5,
            [
                0xED7D31, 0xF4B084, 0xF8CBAD, 0xFCE4D6, 0xC65911, 0x833C0C, 0xFCE4D6, 0xC65911,
                0x1A0C02,
            ],
        ),
        (
            6,
            [
                0xA5A5A5, 0xC9C9C9, 0xDBDBDB, 0xEDEDED, 0x7B7B7B, 0x525252, 0xEDEDED, 0x7B7B7B,
                0x101010,
            ],
        ),
        (
            7,
            [
                0xFFC000, 0xFFD966, 0xFFE699, 0xFFF2CC, 0xBF8F00, 0x806000, 0xFFF2CC, 0xBF8F00,
                0x1A1300,
            ],
        ),
        (
            8,
            [
                0x5B9BD5, 0x9BC2E6, 0xBDD7EE, 0xDDEBF7, 0x2F75B5, 0x1F4E78, 0xDDEBF7, 0x2F75B5,
                0x060F17,
            ],
        ),
        (
            9,
            [
                0x70AD47, 0xA9D08E, 0xC6E0B4, 0xE2EFDA, 0x548235, 0x375623, 0xE2EFDA, 0x548235,
                0x0B1106,
            ],
        ),
    ];
    const TINTS: [f64; 9] = [
        0.0,
        0.4,
        0.6,
        0.8,
        -0.25,
        -0.5,
        0.799981688894314,
        -0.249977111117893,
        -0.9,
    ];

    fn close(a: Rgb, b: Rgb) -> bool {
        let d = |x: u8, y: u8| x.abs_diff(y) <= 2;
        d(a.0, b.0) && d(a.1, b.1) && d(a.2, b.2)
    }

    #[test]
    fn tints_match_excel_within_two() {
        for (index, row) in EXCEL {
            for (tint, want) in TINTS.into_iter().zip(row) {
                let got = resolve(Color::Theme { index, tint }, None).unwrap();
                assert!(
                    close(got, rgb(want)),
                    "theme {index} tint {tint}: {got:?} vs {want:06X}"
                );
            }
        }
        // Tint 0 is the color itself.
        assert_eq!(apply_tint(Rgb(1, 2, 3), 0.0), Rgb(1, 2, 3));
    }

    #[test]
    fn reads_theme_part_in_style_order() {
        let xml = br#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:themeElements><a:clrScheme name="T">
            <a:dk1><a:sysClr val="windowText" lastClr="111111"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FEFEFE"/></a:lt1>
            <a:dk2><a:srgbClr val="222222"/></a:dk2><a:lt2><a:srgbClr val="EEEEEE"/></a:lt2>
            <a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2>
            <a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4>
            <a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6>
            <a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:prstClr val="red"/></a:folHlink>
            </a:clrScheme><a:fontScheme name="F"><a:majorFont><a:latin typeface="X"/></a:majorFont></a:fontScheme></a:themeElements></a:theme>"#;
        let t = theme_colors(xml, &Limits::default()).unwrap();
        assert_eq!(t[0], Some(Rgb(0xFE, 0xFE, 0xFE)));
        assert_eq!(t[1], Some(Rgb(0x11, 0x11, 0x11)));
        assert_eq!(t[2], Some(Rgb(0xEE, 0xEE, 0xEE)));
        assert_eq!(t[3], Some(Rgb(0x22, 0x22, 0x22)));
        assert_eq!(t[4], Some(Rgb(0x44, 0x72, 0xC4)));
        assert_eq!(t[11], None);
        assert_eq!(
            resolve(
                Color::Theme {
                    index: 11,
                    tint: 0.0
                },
                Some(&t)
            ),
            None
        );
        assert_eq!(
            resolve(
                Color::Theme {
                    index: 12,
                    tint: 0.0
                },
                Some(&t)
            ),
            None
        );
    }

    #[test]
    fn indexed_and_plain_colors() {
        assert_eq!(resolve(Color::Indexed(10), None), Some(Rgb(255, 0, 0)));
        assert_eq!(
            resolve(Color::Indexed(53), None),
            Some(Rgb(0xFF, 0x66, 0x00))
        );
        assert_eq!(resolve(Color::Indexed(64), None), None);
        assert_eq!(resolve(Color::Auto, None), None);
        assert_eq!(resolve(Color::Rgb(Rgb(1, 2, 3)), None), Some(Rgb(1, 2, 3)));
    }
}
