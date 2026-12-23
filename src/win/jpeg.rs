//! WIC JPEG encoding and decoding (built into Windows, zero extra codecs).

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat32bppBGRA, IWICBitmapFrameEncode, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, IPropertyBag2, PROPBAG2,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_R4};
use windows::core::{GUID, PWSTR, w};

use crate::types::{Bgra, BuddyError, Result};
use crate::win::com::ComGuard;
use crate::win::frame::to_bgr24;

pub const DEFAULT_QUALITY: f32 = 0.7;

fn wic_err(what: &'static str) -> impl Fn(windows::core::Error) -> BuddyError {
    move |e| BuddyError::Capture(format!("jpeg {what}: {e}"))
}

/// Reusable WIC imaging factory for per-frame encoding on a COM-initialized thread.
pub(crate) struct WicJpegEncoder {
    factory: IWICImagingFactory,
}

impl WicJpegEncoder {
    pub fn new() -> Result<Self> {
        // SAFETY: caller thread must have COM initialized (e.g. via ComGuard).
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .map_err(wic_err("factory"))?;
        Ok(Self { factory })
    }

    pub fn encode(&self, bgra: &Bgra, quality: f32) -> Result<Vec<u8>> {
        let expected = (bgra.width as usize)
            .checked_mul(bgra.height as usize)
            .and_then(|px| px.checked_mul(4));
        if bgra.width == 0 || bgra.height == 0 || expected != Some(bgra.data.len()) {
            return Err(BuddyError::Capture("jpeg: invalid BGRA dimensions".into()));
        }
        let q = if quality.is_finite() {
            quality.clamp(0.0, 1.0)
        } else {
            DEFAULT_QUALITY
        };
        let (stride, rows) = to_bgr24(bgra);

        // SAFETY: all COM interfaces and buffers remain valid for the duration of each call.
        unsafe {
            let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).map_err(wic_err("stream"))?;
            let encoder = self
                .factory
                .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
                .map_err(wic_err("encoder"))?;
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .map_err(wic_err("encoder init"))?;

            let mut frame: Option<IWICBitmapFrameEncode> = None;
            let mut props: Option<IPropertyBag2> = None;
            encoder
                .CreateNewFrame(&mut frame, &mut props)
                .map_err(wic_err("create frame"))?;
            let frame = frame.ok_or_else(|| BuddyError::Capture("jpeg: missing frame".into()))?;

            if let Some(props) = &props {
                let name = w!("ImageQuality");
                let bag = PROPBAG2 {
                    pstrName: PWSTR(name.as_ptr() as *mut u16),
                    ..Default::default()
                };
                let value = VARIANT {
                    Anonymous: VARIANT_0 {
                        Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                            vt: VT_R4,
                            Anonymous: VARIANT_0_0_0 { fltVal: q },
                            ..Default::default()
                        }),
                    },
                };
                props.Write(1, &bag, &value).map_err(wic_err("quality"))?;
            }

            frame.Initialize(props.as_ref()).map_err(wic_err("frame init"))?;
            frame
                .SetSize(bgra.width, bgra.height)
                .map_err(wic_err("set size"))?;
            let mut format: GUID = GUID_WICPixelFormat24bppBGR;
            frame
                .SetPixelFormat(&mut format)
                .map_err(wic_err("set format"))?;
            if format != GUID_WICPixelFormat24bppBGR {
                return Err(BuddyError::Capture("jpeg: encoder refused 24bppBGR".into()));
            }
            frame
                .WritePixels(bgra.height, stride, &rows)
                .map_err(wic_err("write pixels"))?;
            frame.Commit().map_err(wic_err("frame commit"))?;
            encoder.Commit().map_err(wic_err("encoder commit"))?;

            let mut stat = STATSTG::default();
            stream.Stat(&mut stat, STATFLAG_NONAME).map_err(wic_err("stat"))?;
            let len = usize::try_from(stat.cbSize)
                .map_err(|_| BuddyError::Capture("jpeg: output exceeds usize".into()))?;
            let len_u32 = u32::try_from(len)
                .map_err(|_| BuddyError::Capture("jpeg: output exceeds u32".into()))?;
            stream
                .Seek(0, STREAM_SEEK_SET, None)
                .map_err(wic_err("seek"))?;
            let mut out = vec![0u8; len];
            let mut read = 0u32;
            stream
                .Read(out.as_mut_ptr().cast(), len_u32, Some(&mut read))
                .ok()
                .map_err(wic_err("read"))?;
            out.truncate(read as usize);

            if out.len() < 4 || out[..2] != [0xFF, 0xD8] {
                return Err(BuddyError::Capture("jpeg: encoder produced invalid SOI".into()));
            }
            Ok(out)
        }
    }

    pub fn decode(&self, bytes: &[u8]) -> Result<Bgra> {
        if bytes.len() < 4 || bytes[..2] != [0xFF, 0xD8] {
            return Err(BuddyError::Capture("jpeg: missing JPEG SOI marker".into()));
        }
        let len_u32 = u32::try_from(bytes.len())
            .map_err(|_| BuddyError::Capture("jpeg: input exceeds u32".into()))?;

        // SAFETY: all COM pointers and pixel output buffers are sized and valid.
        unsafe {
            let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).map_err(wic_err("stream"))?;
            let mut written = 0u32;
            stream
                .Write(bytes.as_ptr().cast(), len_u32, Some(&mut written))
                .ok()
                .map_err(wic_err("write"))?;
            if written != len_u32 {
                return Err(BuddyError::Capture("jpeg: truncated stream write".into()));
            }
            stream
                .Seek(0, STREAM_SEEK_SET, None)
                .map_err(wic_err("seek"))?;

            let decoder = self
                .factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .map_err(wic_err("decoder"))?;
            let frame = decoder.GetFrame(0).map_err(wic_err("get frame"))?;
            let converter = self
                .factory
                .CreateFormatConverter()
                .map_err(wic_err("converter"))?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(wic_err("converter init"))?;

            let mut w = 0u32;
            let mut h = 0u32;
            converter.GetSize(&mut w, &mut h).map_err(wic_err("get size"))?;
            let stride = w
                .checked_mul(4)
                .ok_or_else(|| BuddyError::Capture("jpeg: stride overflow".into()))?;
            let total = (stride as usize)
                .checked_mul(h as usize)
                .ok_or_else(|| BuddyError::Capture("jpeg: buffer overflow".into()))?;
            let mut data = vec![0u8; total];
            converter
                .CopyPixels(std::ptr::null(), stride, &mut data)
                .map_err(wic_err("copy pixels"))?;
            Ok(Bgra {
                width: w,
                height: h,
                data,
            })
        }
    }
}

/// Encode a packed BGRA image to JPEG using Windows Imaging Component (WIC).
pub fn encode_jpeg_wic(bgra: &Bgra, quality: f32) -> Result<Vec<u8>> {
    let _com = ComGuard::init_mta()?;
    WicJpegEncoder::new()?.encode(bgra, quality)
}

/// Decode JPEG bytes into packed BGRA pixels using WIC.
pub fn decode_jpeg_to_bgra(bytes: &[u8]) -> Result<Bgra> {
    let _com = ComGuard::init_mta()?;
    WicJpegEncoder::new()?.decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wic_jpeg_round_trip_and_soi_check() {
        let mut src = Bgra {
            width: 32,
            height: 24,
            data: vec![0u8; 32 * 24 * 4],
        };
        for px in src.data.chunks_exact_mut(4) {
            px[0] = 30;  // B
            px[1] = 120; // G
            px[2] = 220; // R
            px[3] = 255; // A
        }
        let encoded = encode_jpeg_wic(&src, 0.7).expect("encode jpeg");
        assert!(encoded.len() > 4);
        assert_eq!(&encoded[..2], &[0xFF, 0xD8]);

        let decoded = decode_jpeg_to_bgra(&encoded).expect("decode jpeg");
        assert_eq!((decoded.width, decoded.height), (32, 24));
        // Lossy JPEG check at center pixel.
        let i = ((12 * 32 + 16) * 4) as usize;
        assert!(decoded.data[i].abs_diff(30) < 12, "B={}", decoded.data[i]);
        assert!(decoded.data[i + 1].abs_diff(120) < 12, "G={}", decoded.data[i + 1]);
        assert!(decoded.data[i + 2].abs_diff(220) < 12, "R={}", decoded.data[i + 2]);
        assert!(decode_jpeg_to_bgra(b"not a jpeg").is_err());
    }
}
