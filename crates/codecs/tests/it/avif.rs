//! AVIF (feature `avif`): what is written is a valid AVIF still image, each box it needs found by
//! walking the ISO-BMFF tree, and comes back as it was; another encoder's file opens too.
#![cfg(feature = "avif")]

use crate::common::*;
use photocraft_codecs::*;

/// The payloads of the boxes of type `kind` directly inside `body`.
fn boxes<'a>(mut body: &'a [u8], kind: &[u8; 4]) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    while body.len() >= 8 {
        let size = u32::from_be_bytes(body[..4].try_into().unwrap()) as usize;
        assert!(size >= 8 && size <= body.len(), "box size {size} out of bounds");
        if &body[4..8] == kind {
            out.push(&body[8..size]);
        }
        body = &body[size..];
    }
    out
}

fn one<'a>(body: &'a [u8], kind: &[u8; 4]) -> &'a [u8] {
    let found = boxes(body, kind);
    assert_eq!(found.len(), 1, "one {} box", String::from_utf8_lossy(kind));
    found[0]
}

/// `meta` and `iprp` are full boxes or containers: `meta` carries 4 bytes of version and flags.
fn properties(file: &[u8]) -> &[u8] {
    let meta = one(file, b"meta");
    one(one(&meta[4..], b"iprp"), b"ipco")
}

fn rgba_page(w: u32, h: u32, alpha: bool) -> Image {
    let layout = if alpha { ChannelLayout::Rgba } else { ChannelLayout::Rgb };
    synth(w, h, layout, SampleType::U8, 11, 0.02)
}

#[test]
fn avif_is_a_still_avif_with_its_size_depth_and_srgb() {
    let img = rgba_page(67, 41, false);
    let bytes = encode(&img, Format::Avif, &EncodeOptions::default()).unwrap();
    assert_eq!(detect(&bytes), Some(Format::Avif));
    let ftyp = one(&bytes, b"ftyp");
    assert_eq!(&ftyp[..4], b"avif", "major brand");
    assert!(ftyp[8..].chunks(4).any(|b| b == b"mif1"), "compatible with HEIF still images");
    let ipco = properties(&bytes);
    let ispe = one(ipco, b"ispe");
    let (w, h) = (u32::from_be_bytes(ispe[4..8].try_into().unwrap()), u32::from_be_bytes(ispe[8..12].try_into().unwrap()));
    assert_eq!((w, h), (67, 41));
    let av1c = one(ipco, b"av1C");
    assert_eq!(av1c[0], 0x81, "av1C marker and version 1");
    assert_eq!(av1c[2] & 0x40, 0, "8 bits, not high bit depth");
    assert_eq!(av1c[2] & 0x0c, 0, "4:4:4 (no chroma subsampling)");
    // sRGB (BT.709 primaries, sRGB transfer, BT.601 matrix, full range) is what a reader assumes
    // without `colr`, so the encoder writes one only for anything else; the AV1 sequence header
    // carries the same colour description.
    for colr in boxes(ipco, b"colr") {
        assert_eq!(&colr[..4], b"nclx");
        let primaries = u16::from_be_bytes([colr[4], colr[5]]);
        let transfer = u16::from_be_bytes([colr[6], colr[7]]);
        assert_eq!((primaries, transfer), (1, 13), "BT.709 primaries, sRGB transfer");
    }
    let mdat = one(&bytes, b"mdat");
    assert!(mdat.len() > 16, "AV1 payload");
    assert!(boxes(ipco, b"auxC").is_empty(), "opaque: no alpha image");
}

#[test]
fn avif_keeps_transparency_as_an_alpha_image() {
    let mut img = rgba_page(32, 24, true);
    // Half the picture fully transparent.
    for (i, px) in img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if i % 32 < 16 {
            px[3] = 0;
        }
    }
    let bytes = encode(&img, Format::Avif, &EncodeOptions::default()).unwrap();
    let ipco = properties(&bytes);
    let aux = boxes(ipco, b"auxC");
    assert_eq!(aux.len(), 1, "an alpha auxiliary image");
    assert!(String::from_utf8_lossy(aux[0]).contains("urn:mpeg:mpegB:cicp:systems:auxiliary:alpha"));
}

#[test]
fn avif_quality_and_speed_change_the_file() {
    let img = rgba_page(96, 96, false);
    let at = |q: u8, s: u8| encode(&img, Format::Avif, &EncodeOptions { avif_quality: q, avif_speed: s, ..Default::default() }).unwrap().len();
    assert!(at(30, 6) < at(95, 6), "lower quality is smaller");
    // Out of range values are clamped, never a panic (ravif asserts 1..=100 and 1..=10).
    for (q, s) in [(0, 0), (255, 255), (1, 1)] {
        assert!(at(q, s) > 0);
    }
}

#[test]
fn avif_writes_gray_and_16_bit_as_8_bit_rgb() {
    for (layout, sample) in [(ChannelLayout::Gray, SampleType::U8), (ChannelLayout::Rgb, SampleType::U16), (ChannelLayout::GrayA, SampleType::F32)] {
        let img = synth(20, 12, layout, sample, 3, 0.0);
        let bytes = encode(&img, Format::Avif, &EncodeOptions::default()).unwrap_or_else(|e| panic!("{layout:?} {sample:?}: {e}"));
        assert_eq!(detect(&bytes), Some(Format::Avif), "{layout:?} {sample:?}");
    }
}

/// 64 × 48 made by libaom, as sites do them: 10 bits, 4:2:0, limited range. White, black, mid grey
/// and red, a quarter each.
#[rustfmt::skip]
const QUARTERS: &[u8] = &[
    0x00, 0x00, 0x00, 0x20, 0x66, 0x74, 0x79, 0x70, 0x61, 0x76, 0x69, 0x66, 0x00, 0x00, 0x00, 0x00, 0x61, 0x76, 0x69, 0x66, 0x6d, 0x69, 0x66, 0x31, 0x6d, 0x69, 0x61, 0x66, 0x4d, 0x41, 0x31, 0x42,
    0x00, 0x00, 0x00, 0xf9, 0x6d, 0x65, 0x74, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2f, 0x68, 0x64, 0x6c, 0x72, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x70, 0x69, 0x63, 0x74,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x50, 0x69, 0x63, 0x74, 0x75, 0x72, 0x65, 0x48, 0x61, 0x6e, 0x64, 0x6c, 0x65, 0x72, 0x00, 0x00, 0x00, 0x00, 0x0e, 0x70,
    0x69, 0x74, 0x6d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x1e, 0x69, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x00, 0x00, 0x44, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x01, 0x21, 0x00, 0x00, 0x00, 0x37, 0x00, 0x00, 0x00, 0x28, 0x69, 0x69, 0x6e, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x1a, 0x69, 0x6e, 0x66, 0x65, 0x02, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x61, 0x76, 0x30, 0x31, 0x43, 0x6f, 0x6c, 0x6f, 0x72, 0x00, 0x00, 0x00, 0x00, 0x6a, 0x69, 0x70, 0x72, 0x70, 0x00, 0x00, 0x00, 0x4b, 0x69, 0x70, 0x63, 0x6f, 0x00,
    0x00, 0x00, 0x14, 0x69, 0x73, 0x70, 0x65, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x30, 0x00, 0x00, 0x00, 0x10, 0x70, 0x69, 0x78, 0x69, 0x00, 0x00, 0x00, 0x00, 0x03,
    0x0a, 0x0a, 0x0a, 0x00, 0x00, 0x00, 0x0c, 0x61, 0x76, 0x31, 0x43, 0x81, 0x00, 0x4c, 0x00, 0x00, 0x00, 0x00, 0x13, 0x63, 0x6f, 0x6c, 0x72, 0x6e, 0x63, 0x6c, 0x78, 0x00, 0x01, 0x00, 0x0d, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x17, 0x69, 0x70, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x04, 0x01, 0x02, 0x83, 0x04, 0x00, 0x00, 0x00, 0x3f, 0x6d, 0x64, 0x61,
    0x74, 0x0a, 0x09, 0x18, 0x15, 0x7f, 0xbd, 0xba, 0x02, 0x1a, 0x02, 0x08, 0x32, 0x2a, 0x44, 0x80, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0xd5, 0x08, 0x68, 0x18, 0xb8, 0xaa, 0x23, 0xee, 0x02, 0x4e,
    0x57, 0x92, 0xd7, 0x48, 0x17, 0x19, 0x2e, 0xd6, 0x02, 0xf2, 0xcf, 0x8c, 0x7f, 0x08, 0xf5, 0xbc, 0x8c, 0x26, 0xbb, 0x05, 0xae, 0x94, 0x3f, 0x1e,
];

#[test]
fn another_encoders_avif_opens_in_8_bits_with_its_colours() {
    let img = decode(QUARTERS).unwrap();
    assert_eq!((img.dimensions(), img.layout(), img.sample_type()), ((64, 48), ChannelLayout::Rgb, SampleType::U8));
    assert_eq!(probe_size(QUARTERS).unwrap(), (64, 48));
    for ((x, y), want) in [((16, 12), [255u8, 255, 255]), ((48, 12), [0, 0, 0]), ((16, 36), [128, 128, 128]), ((48, 36), [200, 30, 40])] {
        let got = &img.data()[(y * 64 + x) * 3..][..3];
        assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 4), "at {x}, {y}: {got:?}, not {want:?}");
    }
}

#[test]
fn avif_comes_back_as_it_was_written() {
    for alpha in [false, true] {
        let img = rgba_page(67, 41, alpha);
        let back = decode(&encode(&img, Format::Avif, &EncodeOptions { avif_quality: 95, ..Default::default() }).unwrap()).unwrap();
        assert_eq!((back.dimensions(), back.layout()), (img.dimensions(), img.layout()));
        let off = img.data().iter().zip(back.data()).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / img.data().len() as f64;
        assert!(off < 4.0, "alpha {alpha}: {off} levels off on average");
    }
}

/// A download cut short, or a byte gone wrong: an error or a picture, never a crash.
#[test]
fn a_broken_avif_never_panics() {
    for n in (0..QUARTERS.len()).step_by(5) {
        let _ = decode(&QUARTERS[..n]);
        let mut bytes = QUARTERS.to_vec();
        bytes[n] ^= 0x55;
        let _ = decode(&bytes);
    }
    assert!(decode(&QUARTERS[..QUARTERS.len() / 2]).is_err());
}
