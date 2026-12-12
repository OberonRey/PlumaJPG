use image::DynamicImage;
use img_parts::{
    Bytes, ImageEXIF, ImageICC,
    jpeg::{Jpeg, JpegSegment, markers},
};

const XMP_PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// Extracted container metadata from a source JPEG image.
#[derive(Clone, Debug, Default)]
pub struct JpegMetadata {
    pub exif: Option<Bytes>,
    pub icc_profile: Option<Bytes>,
    pub xmp_segments: Vec<Bytes>,
    pub orientation: u16,
}

impl JpegMetadata {
    /// Extracts EXIF, ICC profile, XMP segments, and EXIF orientation from raw JPEG bytes.
    pub fn from_jpeg_bytes(raw: &[u8]) -> Self {
        let Ok(jpeg) = Jpeg::from_bytes(Bytes::copy_from_slice(raw)) else {
            return Self {
                orientation: 1,
                ..Default::default()
            };
        };

        let exif = jpeg.exif();
        let orientation = exif.as_deref().map(parse_exif_orientation).unwrap_or(1);
        let icc_profile = jpeg.icc_profile();
        let xmp_segments = jpeg
            .segments_by_marker(markers::APP1)
            .filter(|seg| seg.contents().starts_with(XMP_PREFIX))
            .map(|seg| seg.contents().clone())
            .collect();

        Self {
            exif,
            icc_profile,
            xmp_segments,
            orientation,
        }
    }

    /// Returns true if any metadata segments are present.
    pub fn is_empty(&self) -> bool {
        self.exif.is_none() && self.icc_profile.is_none() && self.xmp_segments.is_empty()
    }
}

/// Re-attaches preserved EXIF, ICC profile, and XMP segments to an encoded JPEG buffer.
pub fn attach_metadata(jpeg_bytes: Vec<u8>, meta: &JpegMetadata) -> Result<Vec<u8>, img_parts::Error> {
    if meta.is_empty() {
        return Ok(jpeg_bytes);
    }

    let mut jpeg = Jpeg::from_bytes(Bytes::from(jpeg_bytes))?;
    if let Some(exif) = &meta.exif {
        jpeg.set_exif(Some(exif.clone()));
    }
    if let Some(icc) = &meta.icc_profile {
        jpeg.set_icc_profile(Some(icc.clone()));
    }
    if !meta.xmp_segments.is_empty() {
        let insert_idx = jpeg
            .segments()
            .iter()
            .position(|seg| seg.has_entropy())
            .unwrap_or_else(|| jpeg.segments().len());
        for (offset, xmp) in meta.xmp_segments.iter().enumerate() {
            let segment = JpegSegment::new_with_contents(markers::APP1, xmp.clone());
            jpeg.segments_mut().insert(insert_idx + offset, segment);
        }
    }

    Ok(jpeg.encoder().bytes().to_vec())
}

/// Applies the EXIF orientation tag (1..=8) directly to pixel data.
///
/// Used when stripping metadata so photos taken in portrait/rotated mode remain upright.
pub fn apply_orientation(img: DynamicImage, orientation: u16) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Parses the TIFF IFD0 Orientation tag (`0x0112`) from raw EXIF payload bytes (without `Exif\0\0`).
fn parse_exif_orientation(exif: &[u8]) -> u16 {
    if exif.len() < 8 {
        return 1;
    }

    let little_endian = match &exif[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return 1,
    };

    let read_u16 = |offset: usize| -> Option<u16> {
        let bytes: [u8; 2] = exif.get(offset..offset + 2)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };

    let read_u32 = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = exif.get(offset..offset + 4)?.try_into().ok()?;
        Some(if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };

    if read_u16(2) != Some(42) {
        return 1;
    }

    let Some(ifd_offset) = read_u32(4).map(|v| v as usize) else {
        return 1;
    };
    let Some(entry_count) = read_u16(ifd_offset).map(|v| v as usize) else {
        return 1;
    };

    for idx in 0..entry_count {
        let entry_pos = ifd_offset + 2 + idx * 12;
        if read_u16(entry_pos) == Some(0x0112) {
            return read_u16(entry_pos + 8)
                .filter(|&val| (1..=8).contains(&val))
                .unwrap_or(1);
        }
    }

    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_little_endian_exif_orientation() {
        // Minimal TIFF header (II, 42, IFD0 at 8) + 1 entry (tag 0x0112, SHORT, count 1, value 6)
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&6u16.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());

        assert_eq!(parse_exif_orientation(&tiff), 6);
    }

    #[test]
    fn parses_big_endian_exif_orientation() {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"MM");
        tiff.extend_from_slice(&42u16.to_be_bytes());
        tiff.extend_from_slice(&8u32.to_be_bytes());
        tiff.extend_from_slice(&1u16.to_be_bytes());
        tiff.extend_from_slice(&0x0112u16.to_be_bytes());
        tiff.extend_from_slice(&3u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&8u16.to_be_bytes());
        tiff.extend_from_slice(&0u16.to_be_bytes());

        assert_eq!(parse_exif_orientation(&tiff), 8);
    }
}
