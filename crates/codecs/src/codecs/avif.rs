//! AVIF (feature `avif`), pure Rust (no nasm, no C).
//!
//! **Encode** with ravif and rav1e: 8-bit 4:4:4 YCbCr, colour tagged as sRGB (BT.709 primaries,
//! sRGB transfer), alpha as a second AV1 image when the picture has any transparency. Natively and
//! in the browser's threads build rav1e splits the frame into tiles encoded on the global rayon
//! pool, so the encode runs in parallel without starting a pool of its own.
//!
//! **Decode** with heifer. Sites hand AVIF out to browsers under a page's old name, so a whole
//! chapter of `.jpg` files may be AVIF. Samples come out in 8 bits whatever they were coded in (10
//! bits make a smaller file of an 8-bit page), except HDR, which opens as linear light like a HEIC.

use crate::Format;
use crate::error::CodecError;
use crate::fidelity::Plan;
use crate::image::{ChannelLayout, Image, Metadata, SampleType};
use crate::options::{EncodeOptions, Limits};

const F: Format = Format::Avif;

/// AV1's largest frame side.
const MAX_SIDE: u32 = 65_536;

fn err(e: &heifer::Error) -> CodecError {
    match e {
        heifer::Error::Unsupported(_) => CodecError::unsupported(F, e.to_string()),
        _ => CodecError::malformed(F, e),
    }
}

/// `f` of a file's bytes, its panics (the decoder is young) an error too.
fn guarded<T>(f: impl FnOnce() -> Result<T, heifer::Error>) -> Result<T, CodecError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r.map_err(|e| err(&e)),
        Err(_) => Err(CodecError::malformed(F, "the decoder failed on this file")),
    }
}

/// The size [`decode`] gives, from the container alone.
pub(crate) fn probe(bytes: &[u8], limits: &Limits) -> Result<(u32, u32), CodecError> {
    let info = guarded(|| heifer::read_info(bytes))?;
    limits.check(info.width, info.height, ChannelLayout::Rgba, SampleType::U8)?;
    Ok((info.width, info.height))
}

pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Image, CodecError> {
    use crate::cicp::Cicp;
    use heifer_isobmff::boxes::{ColorInfo, Property};

    let (w, h) = probe(bytes, limits)?;
    let file = guarded(|| Ok(heifer::HeifFile::parse(bytes)?))?;
    let id = file.primary_id;
    let nclx = file.item_properties(id).into_iter().flatten().find_map(|p| match p {
        Property::Color(ColorInfo::Nclx { primaries, transfer, matrix, full_range }) => {
            Some(Cicp { primaries: *primaries, transfer: *transfer, matrix: *matrix, full_range: *full_range })
        }
        _ => None,
    });
    let options = heifer::Options::new().with_max_pixels(limits.max_pixels).with_max_memory_bytes(limits.max_alloc);
    let hdr = nclx.filter(|c| c.is_hdr());
    let mut img = if hdr.is_some() {
        limits.check(w, h, ChannelLayout::Rgba, SampleType::F32)?;
        let d = guarded(|| heifer::decode_with_options(bytes, &options))?;
        let (max, top) = (u32::from(d.max_value()).max(1), u32::from(u16::MAX));
        let samples = d.data.iter().flat_map(|v| (((u32::from(*v) * top + max / 2) / max).min(top) as u16).to_ne_bytes()).collect();
        Image::from_raw(d.width, d.height, ChannelLayout::Rgba, SampleType::U16, samples)?
    } else {
        let d = guarded(|| heifer::decode_rgba8(bytes, &options))?;
        let (w, h, alpha) = (d.width, d.height, d.has_alpha);
        let (layout, samples) = if alpha { (ChannelLayout::Rgba, d.data) } else { (ChannelLayout::Rgb, d.into_rgb8()) };
        Image::from_raw(w, h, layout, SampleType::U8, samples)?
    };
    img.icc = file.icc_profile(id).ok().flatten().map(<[u8]>::to_vec);
    img.cicp = nclx;
    // The container's rotation is applied already; EXIF only repeats it.
    img.meta = Metadata {
        exif: file.exif(id).ok().flatten().map(|e| crate::orientation::upright_exif(&e).into_owned()),
        xmp: file.xmp(id).ok().flatten().and_then(|x| String::from_utf8(x).ok()).map(|x| crate::orientation::upright_xmp(&x).into_owned()),
        ..Default::default()
    };
    match hdr {
        Some(c) => crate::cicp::linearize(img, c),
        None => Ok(img),
    }
}

pub(crate) fn encode(src: &Image, plan: Plan, opts: &EncodeOptions) -> Result<Vec<u8>, CodecError> {
    let (w, h) = src.dimensions();
    if w > MAX_SIDE || h > MAX_SIDE {
        return Err(CodecError::encode(F, format!("AVIF holds at most {MAX_SIDE} pixels per side")));
    }
    let alpha = plan.layout.has_alpha();
    let target = if alpha { ChannelLayout::Rgba } else { ChannelLayout::Rgb };
    let img = src.converted(target, SampleType::U8);
    let quality = f32::from(opts.avif_quality.clamp(1, 100));
    let enc = ravif::Encoder::new()
        .with_quality(quality)
        .with_alpha_quality(quality)
        .with_speed(opts.avif_speed.clamp(1, 10))
        .with_bit_depth(ravif::BitDepth::Eight)
        .with_internal_color_model(ravif::ColorModel::YCbCr)
        .with_alpha_color_mode(ravif::AlphaColorMode::UnassociatedClean);
    let (wu, hu) = (w as usize, h as usize);
    let out = if alpha {
        let px: Vec<ravif::RGBA8> = img.data().as_chunks::<4>().0.iter().map(|&[r, g, b, a]| ravif::RGBA8::new(r, g, b, a)).collect();
        if px.len() != wu * hu {
            return Err(CodecError::InvalidImage("buffer size mismatch".into()));
        }
        enc.encode_rgba(ravif::Img::new(px.as_slice(), wu, hu))
    } else {
        let px: Vec<ravif::RGB8> = img.data().as_chunks::<3>().0.iter().map(|&[r, g, b]| ravif::RGB8::new(r, g, b)).collect();
        if px.len() != wu * hu {
            return Err(CodecError::InvalidImage("buffer size mismatch".into()));
        }
        enc.encode_rgb(ravif::Img::new(px.as_slice(), wu, hu))
    };
    out.map(|e| e.avif_file).map_err(|e| CodecError::encode(F, e))
}
