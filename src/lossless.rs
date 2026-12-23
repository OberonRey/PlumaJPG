//! Lossless JPEG transcoding with mozjpeg (libjpeg's `jpegtran` approach): the DCT
//! coefficients are read and written back unchanged with optimal Huffman tables and, for
//! progressive output, mozjpeg's scan optimization. Unlike the `tzim` repack it also accepts
//! progressive inputs. Every marker (EXIF, ICC, XMP, comments) is copied as is.

use std::os::raw::{c_int, c_ulong};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::{mem, ptr, slice};

use mozjpeg_sys::*;

/// Rewrites `raw` without touching its coefficients. `None` if the file can't be read as a
/// JPEG or libjpeg reports an error.
pub fn transcode(raw: &[u8], progressive: bool) -> Option<Vec<u8>> {
    if raw.len() < 4 || raw[0] != 0xFF || raw[1] != 0xD8 {
        return None;
    }
    // libjpeg reports fatal errors through `error_exit`; ours panics and the panic is caught
    // here (mozjpeg-sys builds the C code with unwinding support).
    catch_unwind(AssertUnwindSafe(|| unsafe { transcode_unchecked(raw, progressive) }))
        .ok()
        .flatten()
}

unsafe extern "C-unwind" fn error_exit(_cinfo: &mut jpeg_common_struct) {
    std::panic::resume_unwind(Box::new("libjpeg error"));
}

unsafe extern "C-unwind" fn silent_message(_cinfo: &mut jpeg_common_struct, _level: c_int) {}

/// Frees libjpeg state even when an error unwinds out of the middle of the transcode.
struct Guard {
    src: *mut jpeg_decompress_struct,
    dst: *mut jpeg_compress_struct,
    out: *mut *mut u8,
}

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            if !self.dst.is_null() {
                jpeg_destroy_compress(&mut *self.dst);
            }
            if !self.src.is_null() {
                jpeg_destroy_decompress(&mut *self.src);
            }
            if !(*self.out).is_null() {
                libc::free((*self.out).cast());
                *self.out = ptr::null_mut();
            }
        }
    }
}

unsafe fn transcode_unchecked(raw: &[u8], progressive: bool) -> Option<Vec<u8>> {
    unsafe {
        let mut src_err: jpeg_error_mgr = mem::zeroed();
        let mut dst_err: jpeg_error_mgr = mem::zeroed();
        let mut src: jpeg_decompress_struct = mem::zeroed();
        let mut dst: jpeg_compress_struct = mem::zeroed();
        let mut out_buf: *mut u8 = ptr::null_mut();
        let mut out_size: c_ulong = 0;

        let err = jpeg_std_error(&mut src_err);
        err.error_exit = Some(error_exit);
        err.emit_message = Some(silent_message);
        src.common.err = err;
        let err = jpeg_std_error(&mut dst_err);
        err.error_exit = Some(error_exit);
        err.emit_message = Some(silent_message);
        dst.common.err = err;

        let mut guard = Guard {
            src: ptr::null_mut(),
            dst: ptr::null_mut(),
            out: &mut out_buf,
        };
        jpeg_create_decompress(&mut src);
        guard.src = &mut src;
        jpeg_create_compress(&mut dst);
        guard.dst = &mut dst;

        jpeg_mem_src(&mut src, raw.as_ptr(), raw.len() as c_ulong);
        jpeg_save_markers(&mut src, jpeg_marker::COM as c_int, 0xFFFF);
        for n in 0..16 {
            jpeg_save_markers(&mut src, jpeg_marker::APP0 as c_int + n, 0xFFFF);
        }
        jpeg_read_header(&mut src, 1);
        let coefficients = jpeg_read_coefficients(&mut src);
        if coefficients.is_null() {
            return None;
        }

        jpeg_copy_critical_parameters(&src, &mut dst);
        dst.optimize_coding = 1;
        if progressive {
            jpeg_c_set_bool_param(&mut dst, JBOOLEAN_OPTIMIZE_SCANS, 1);
            jpeg_simple_progression(&mut dst);
        } else {
            dst.num_scans = 0;
            dst.scan_info = ptr::null();
        }
        jpeg_mem_dest(&mut dst, &mut out_buf, &mut out_size);
        jpeg_write_coefficients(&mut dst, coefficients);

        // Copy the saved markers, except the JFIF / Adobe headers libjpeg already wrote.
        let mut marker = src.marker_list;
        while !marker.is_null() {
            let m = &*marker;
            let data = slice::from_raw_parts(m.data, m.data_length as usize);
            let is_jfif = m.marker == 0xE0 && data.starts_with(b"JFIF\0");
            let is_adobe = m.marker == 0xEE && data.starts_with(b"Adobe");
            let duplicate = (is_jfif && dst.write_JFIF_header != 0)
                || (is_adobe && dst.write_Adobe_marker != 0);
            if !duplicate {
                jpeg_write_marker(&mut dst, m.marker as c_int, m.data, m.data_length);
            }
            marker = m.next;
        }

        jpeg_finish_compress(&mut dst);
        jpeg_finish_decompress(&mut src);
        let bytes = slice::from_raw_parts(out_buf, out_size as usize).to_vec();
        drop(guard);
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageFormat;

    /// A progressive JPEG with standard (not optimized) Huffman tables and an EXIF segment.
    fn progressive_jpeg() -> Vec<u8> {
        let (w, h) = (640u16, 480u16);
        let rgb: Vec<u8> = (0..w as usize * h as usize)
            .flat_map(|i| {
                let (x, y) = (i % w as usize, i / w as usize);
                [(x * 3 % 256) as u8, (y * 5 % 256) as u8, ((x ^ y) % 256) as u8]
            })
            .collect();
        let mut out = Vec::new();
        let mut enc = jpeg_encoder::Encoder::new(&mut out, 88);
        enc.set_progressive(true);
        enc.set_optimized_huffman_tables(false);
        enc.add_app_segment(1, b"Exif\0\0MM\0*\0\0\0\x08\0\0".to_vec()).unwrap();
        enc.encode(&rgb, w, h, jpeg_encoder::ColorType::Rgb).unwrap();
        out
    }

    fn pixels(bytes: &[u8]) -> Vec<u8> {
        image::load_from_memory_with_format(bytes, ImageFormat::Jpeg)
            .unwrap()
            .into_rgb8()
            .into_raw()
    }

    #[test]
    fn progressive_input_shrinks_with_identical_pixels_and_metadata() {
        let original = progressive_jpeg();
        for progressive_output in [true, false] {
            let out = transcode(&original, progressive_output).expect("transcode");
            assert!(out.len() < original.len(), "{} vs {}", out.len(), original.len());
            assert_eq!(pixels(&out), pixels(&original));
            let exif = b"Exif\0\0MM\0*";
            assert!(out.windows(exif.len()).any(|w| w == exif), "EXIF kept");
        }
    }

    #[test]
    fn rejects_broken_files_without_crashing() {
        assert!(transcode(b"no es un jpeg", true).is_none());
        let mut cut = progressive_jpeg();
        cut.truncate(cut.len() / 3);
        // A truncated file may still decode partially; it just must not crash the process.
        let _ = transcode(&cut, true);
        assert!(transcode(&[0xFF, 0xD8, 0xFF, 0xDB, 0, 2, 0xFF, 0xD9], true).is_none());
    }
}
