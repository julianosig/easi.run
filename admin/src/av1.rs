//! A replay's video decoded into pictures (see `frames`), with rav1d: dav1d's AV1 decoder ported to Rust, built here
//! without its assembly and for eight-bit pictures alone, as the display records them. Its interface is dav1d's C one,
//! so this is the only place that calls it: one decoder on one thread, one frame of delay, pictures no larger than
//! [`MAX_PIXELS`].
//!
//! What it decodes was sealed by the admin from what the display sent, so a display taken over by a page could choose
//! those bytes: the decoder is memory-safe Rust but for the calls below and rav1d's own audited unsafe parts, and
//! refuses a picture over its bound.
//!
//! This module holds the admin's `unsafe` code: the calls into rav1d's C interface, each with the invariants stated
//! beside it, and the planes of a picture read in place.
#![allow(unsafe_code)]

use std::mem::MaybeUninit;
use std::ptr::NonNull;

use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dSettings};
use rav1d::include::dav1d::headers::DAV1D_PIXEL_LAYOUT_I420;
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib::{
    dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings, dav1d_get_picture, dav1d_open,
    dav1d_picture_unref, dav1d_send_data,
};
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix, yuv420_to_rgb};

/// The largest picture decoded, in pixels: a 4K screen's.
pub const MAX_PIXELS: u32 = 3840 * 2160;
/// What dav1d answers when it holds data or has no picture yet: `-EAGAIN`.
const AGAIN: i32 = -11;
/// How many turns one unit may take between giving data and taking pictures before it counts as broken.
const TURNS: usize = 64;

/// One decoder, for one stretch of video that starts at a whole picture.
pub struct Decoder {
    context: Option<Dav1dContext>,
}

impl Decoder {
    pub fn new() -> Option<Decoder> {
        let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
        // SAFETY: the settings are written whole before they are read.
        let mut settings = unsafe {
            dav1d_default_settings(NonNull::new(settings.as_mut_ptr())?);
            settings.assume_init()
        };
        settings.n_threads = 1;
        settings.max_frame_delay = 1;
        settings.frame_size_limit = MAX_PIXELS;
        // No logger: a unit that does not decode is answered as an error, not written to the admin's output.
        // SAFETY: a logger is a cookie and a callback, both nullable pointers, and none for either is all zeros.
        settings.logger = unsafe { std::mem::zeroed() };
        let mut context = None;
        // SAFETY: both pointers are to locals that outlive the call.
        let opened = unsafe { dav1d_open(Some(NonNull::from(&mut context)), Some(NonNull::from(&mut settings))) };
        (opened.0 == 0 && context.is_some()).then_some(Decoder { context })
    }

    /// Decodes one unit of the video (a `Video` message's payload): the last picture it shows, if one came out.
    pub fn decode(&mut self, unit: &[u8]) -> Result<Option<Picture>, i32> {
        if unit.is_empty() {
            return Ok(None);
        }
        let mut data = Dav1dData::default();
        // SAFETY: `data` is a local, and dav1d gives back `unit.len()` writable bytes or null.
        let buffer = unsafe { dav1d_data_create(Some(NonNull::from(&mut data)), unit.len()) };
        if buffer.is_null() {
            return Err(-12);
        }
        // SAFETY: `buffer` holds `unit.len()` bytes that nothing else reads yet.
        unsafe { std::ptr::copy_nonoverlapping(unit.as_ptr(), buffer, unit.len()) };
        let mut shown = None;
        let mut outcome = Err(AGAIN);
        for _ in 0..TURNS {
            // SAFETY: the context is open, and `data` is dav1d's own, as it created it.
            let sent = unsafe { dav1d_send_data(self.context, Some(NonNull::from(&mut data))) };
            if sent.0 < 0 && sent.0 != AGAIN {
                outcome = Err(sent.0);
                break;
            }
            let mut picture = Dav1dPicture::default();
            // SAFETY: the context is open, and `picture` a local it writes.
            let got = unsafe { dav1d_get_picture(self.context, Some(NonNull::from(&mut picture))) };
            if got.0 == 0 {
                shown = Some(Picture(picture));
            } else if got.0 != AGAIN {
                outcome = Err(got.0);
                break;
            }
            if data.sz == 0 {
                outcome = Ok(());
                break;
            }
        }
        if data.sz > 0 {
            // SAFETY: what dav1d did not take is still `data`'s, given back once.
            unsafe { dav1d_data_unref(Some(NonNull::from(&mut data))) };
        }
        outcome.map(|()| shown)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: the context is from `dav1d_open` and closed once.
        unsafe { dav1d_close(Some(NonNull::from(&mut self.context))) };
    }
}

/// A decoded picture, held by dav1d until it is dropped.
pub struct Picture(Dav1dPicture);

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: the picture is from `dav1d_get_picture` and given back once.
        unsafe { dav1d_picture_unref(Some(NonNull::from(&mut self.0))) };
    }
}

impl Picture {
    /// Its width and height, in pixels.
    pub fn size(&self) -> (usize, usize) {
        (self.0.p.w.max(0) as usize, self.0.p.h.max(0) as usize)
    }

    /// Its pixels as RGB, top row first, as the display encoded them (BT.709, studio range); none for a picture of
    /// another kind than the display's (eight bits a sample, 4:2:0).
    pub fn rgb(&self) -> Option<Vec<u8>> {
        let (w, h) = self.size();
        let p = &self.0;
        if p.p.bpc != 8 || p.p.layout != DAV1D_PIXEL_LAYOUT_I420 || w == 0 || h == 0 {
            return None;
        }
        let (y_stride, uv_stride) = (usize::try_from(p.stride[0]).ok()?, usize::try_from(p.stride[1]).ok()?);
        if y_stride < w || uv_stride < w.div_ceil(2) {
            return None;
        }
        let planes = [p.data[0]?, p.data[1]?, p.data[2]?];
        let lengths = [y_stride * h, uv_stride * h.div_ceil(2), uv_stride * h.div_ceil(2)];
        // SAFETY: dav1d allocates each plane as its stride times the height rounded up to 128 rows, and keeps it while
        // the picture is held; nothing writes it then.
        let [y, u, v] =
            std::array::from_fn(|i| unsafe { std::slice::from_raw_parts(planes[i].as_ptr().cast::<u8>(), lengths[i]) });
        let image = YuvPlanarImage {
            y_plane: y,
            y_stride: y_stride as u32,
            u_plane: u,
            u_stride: uv_stride as u32,
            v_plane: v,
            v_stride: uv_stride as u32,
            width: w as u32,
            height: h as u32,
        };
        let mut rgb = vec![0u8; w * h * 3];
        yuv420_to_rgb(&image, &mut rgb, w as u32 * 3, YuvRange::Limited, YuvStandardMatrix::Bt709).ok()?;
        Some(rgb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A whole picture the display's recorder sent of a page split in four colors (bench/fixtures/frames.html), at
    /// half of a 1280x800 screen.
    const KEYFRAME: &[u8] = include_bytes!("../tests/data/keyframe.av1");

    #[test]
    fn a_whole_picture_decodes_to_the_colors_it_was_encoded_from() {
        let mut decoder = Decoder::new().unwrap();
        let picture = decoder.decode(KEYFRAME).unwrap().expect("a whole picture shows at once");
        let (w, h) = picture.size();
        assert_eq!((w, h), (640, 400));
        let rgb = picture.rgb().unwrap();
        let at = |x: usize, y: usize| {
            let i = (y * w + x) * 3;
            [rgb[i], rgb[i + 1], rgb[i + 2]]
        };
        let near = |got: [u8; 3], want: [u8; 3]| got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 24);
        // The page's quarters, under the browser's own top bar: red, green, blue, white.
        for (x, y, want) in [
            (160, 200, [220, 30, 30]),
            (480, 200, [30, 160, 60]),
            (160, 340, [40, 70, 220]),
            (480, 340, [250, 250, 250]),
        ] {
            assert!(near(at(x, y), want), "at ({x}, {y}): {:?}, not near {want:?}", at(x, y));
        }
    }

    #[test]
    fn what_is_not_a_picture_is_refused_and_the_decoder_goes_on() {
        let mut decoder = Decoder::new().unwrap();
        // A sequence header that ends in the middle, then bytes that are no unit at all: no picture, whatever dav1d
        // answers for them.
        for broken in [&[0x0a, 0x0b, 0x00, 0x00, 0x00][..], &[0xff; 64][..]] {
            assert!(!matches!(decoder.decode(broken), Ok(Some(_))));
        }
        assert!(decoder.decode(b"").unwrap().is_none());
        assert!(decoder.decode(KEYFRAME).unwrap().is_some(), "a whole picture after it still decodes");
    }
}
