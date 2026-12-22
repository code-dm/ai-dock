//! 二维码图片：按内容判断真实类型，不看文件名和 Content-Type。

use std::io::Cursor;

use image::{ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};

use crate::error::{AppError, Result};
use crate::hex;

pub const MAX_BYTES: usize = 1024 * 1024;
const MAX_SIDE: u32 = 4096;

const TYPES: [(ImageFormat, &str, &str); 3] = [
    (ImageFormat::Png, "png", "image/png"),
    (ImageFormat::Jpeg, "jpg", "image/jpeg"),
    (ImageFormat::WebP, "webp", "image/webp"),
];

/// 检查图片并返回它的 id。完整解码一遍，排除只有文件头像图片的文件。
/// SVG 可以带脚本，不属于上面三种，会被拒绝。
pub fn check(bytes: &[u8]) -> Result<String> {
    let ext = image::guess_format(bytes)
        .ok()
        .and_then(|f| TYPES.iter().find(|t| t.0 == f))
        .ok_or_else(|| AppError::invalid("只支持 PNG、JPEG、WebP 图片"))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ext.0);
    reader.limits(limits);
    reader.decode().map_err(|_| {
        AppError::invalid(format!(
            "图片已损坏，或者尺寸超过 {MAX_SIDE}×{MAX_SIDE}，请换一张"
        ))
    })?;
    Ok(format!("{}.{}", hex(&Sha256::digest(bytes)), ext.1))
}

pub fn content_type(id: &str) -> Option<&'static str> {
    let (_, ext) = id.rsplit_once('.')?;
    TYPES.iter().find(|t| t.1 == ext).map(|t| t.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(format: ImageFormat, w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(w, h)
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn accepts_only_real_images() {
        for (format, ext, mime) in TYPES {
            let id = check(&encode(format, 8, 8)).unwrap();
            assert!(id.ends_with(ext));
            assert_eq!(content_type(&id), Some(mime));
        }
        assert!(check(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").is_err());
        assert!(check(b"<html><script>alert(1)</script></html>").is_err());
        assert!(check(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").is_err());
        assert!(check(b"").is_err());
        // 只有文件头是 PNG
        let png = encode(ImageFormat::Png, 64, 64);
        assert!(check(&png[..30]).is_err());
        assert!(check(&encode(ImageFormat::Png, MAX_SIDE + 1, 1)).is_err());
        assert_eq!(content_type("a.svg"), None);
    }
}
