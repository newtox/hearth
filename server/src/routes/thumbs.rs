use crate::{error::AppError, AppState};
use axum::{
    body::Body,
    extract::{Path, State},
    http::header,
    response::Response,
};
use image::{
    codecs::{gif::{GifDecoder, GifEncoder, Repeat}, webp::WebPDecoder},
    imageops::FilterType,
    AnimationDecoder, DynamicImage, Frame, Frames, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage,
};
use std::io::Cursor;
use tokio::sync::Semaphore;

const SIZES: [u32; 4] = [32, 64, 128, 256];
const MAX_FRAMES: usize = 400;
// 64 megapixels are 256 MB in memory, enough for photos from current phones.
const MAX_PIXELS: u64 = 64_000_000;
/// How many images are decoded at the same time, so many requests at once can't fill the memory.
static DECODING: Semaphore = Semaphore::const_new(2);

/// Runs work that decodes images on a blocking thread, at most two at a time.
pub async fn decode<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, AppError> {
    let _permit = DECODING.acquire().await.map_err(|e| AppError::Internal(e.to_string()))?;
    tokio::task::spawn_blocking(work).await.map_err(|e| AppError::Internal(e.to_string()))
}

/// The size the image gets when its shorter side is scaled down to `size`. Never scales up.
fn scaled(w: u32, h: u32, size: u32) -> (u32, u32) {
    let s = size as f64 / w.min(h).max(1) as f64;
    if s >= 1.0 {
        return (w, h);
    }
    (((w as f64) * s).round().max(1.0) as u32, ((h as f64) * s).round().max(1.0) as u32)
}

/// Scales the image down, see `scaled`.
fn resize(img: &RgbaImage, size: u32) -> RgbaImage {
    let (w, h) = scaled(img.width(), img.height(), size);
    if (w, h) == img.dimensions() {
        return img.clone();
    }
    image::imageops::resize(img, w, h, FilterType::Lanczos3)
}

/// Reads the canvas size from the image's header. `None` if it can't be read or is too large to work with.
fn canvas(decoder: &impl ImageDecoder) -> Option<()> {
    let (w, h) = decoder.dimensions();
    (w as u64 * h as u64 <= MAX_PIXELS).then_some(())
}

/// Builds an animated GIF from the changed frames. Works on one frame at a time, because a tiny file can
/// contain hundreds of huge ones. `None` for fewer than `min` or more than 400 frames, or if one can't be read.
fn animate(frames: Frames, min: usize, change: impl Fn(&RgbaImage) -> Option<RgbaImage>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut count = 0;
    {
        let mut enc = GifEncoder::new_with_speed(&mut out, 10);
        enc.set_repeat(Repeat::Infinite).ok()?;
        for frame in frames {
            let frame = frame.ok()?;
            count += 1;
            if count > MAX_FRAMES {
                return None;
            }
            enc.encode_frame(Frame::from_parts(change(frame.buffer())?, 0, 0, frame.delay())).ok()?;
        }
    }
    (count >= min).then_some(out)
}

/// Renders a thumbnail: animated GIFs and WebPs as a scaled GIF, everything else as PNG.
/// Returns the bytes and their MIME type, `None` if the image can't be read.
fn render(data: &[u8], ext: &str, size: u32) -> Option<(Vec<u8>, &'static str)> {
    let scale = |img: &RgbaImage| Some(resize(img, size));
    let animated = match ext {
        "gif" => GifDecoder::new(Cursor::new(data)).ok().and_then(|d| canvas(&d).and_then(|_| animate(d.into_frames(), 2, scale))),
        "webp" => WebPDecoder::new(Cursor::new(data)).ok().filter(|d| d.has_animation()).and_then(|d| canvas(&d).and_then(|_| animate(d.into_frames(), 2, scale))),
        _ => None,
    };
    if let Some(gif) = animated {
        return Some((gif, "image/gif"));
    }
    let mut decoder = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?.into_decoder().ok()?;
    canvas(&decoder)?;
    decoder.set_limits(Limits::default()).ok()?;
    let img = DynamicImage::from_decoder(decoder).ok()?;
    let small = resize(&img.to_rgba8(), size);
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(small).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).ok()?;
    Some((out, "image/png"))
}

pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub out_w: u32,
    pub out_h: u32,
}

impl Crop {
    /// Reads the crop rectangle (`x,y,w,h`) and the output size (`WxH`, 16 to 1200 pixels each).
    pub fn parse(rect: &str, out: &str) -> Option<Crop> {
        let n: Vec<u32> = rect.split(',').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
        let o: Vec<u32> = out.split('x').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
        let ([x, y, w, h], [out_w, out_h]) = (n.as_slice(), o.as_slice()) else {
            return None;
        };
        let ok = *w > 0 && *h > 0 && (16..=1200).contains(out_w) && (16..=1200).contains(out_h);
        ok.then_some(Crop { x: *x, y: *y, w: *w, h: *h, out_w: *out_w, out_h: *out_h })
    }

    /// Cuts the rectangle out of a frame and scales it down to fit the output size.
    /// `None` if the rectangle lies outside the image.
    fn apply(&self, img: &RgbaImage) -> Option<RgbaImage> {
        let (iw, ih) = img.dimensions();
        if self.x >= iw || self.y >= ih {
            return None;
        }
        let w = self.w.min(iw - self.x);
        let h = self.h.min(ih - self.y);
        let part = image::imageops::crop_imm(img, self.x, self.y, w, h).to_image();
        let scale = (self.out_w as f64 / w as f64).min(self.out_h as f64 / h as f64).min(1.0);
        let (tw, th) = (((w as f64) * scale).round().max(1.0) as u32, ((h as f64) * scale).round().max(1.0) as u32);
        Some(if (tw, th) == (w, h) { part } else { image::imageops::resize(&part, tw, th, FilterType::Lanczos3) })
    }
}

/// Crops every frame of an animated GIF, keeping the timing. `None` if it can't be read
/// or has more than 400 frames.
pub fn crop_gif(data: &[u8], crop: &Crop) -> Option<Vec<u8>> {
    let decoder = GifDecoder::new(Cursor::new(data)).ok()?;
    canvas(&decoder)?;
    animate(decoder.into_frames(), 1, |img| crop.apply(img))
}

/// A response with the image, cached forever, because thumbnails never change.
fn reply(bytes: Vec<u8>, mime: &'static str) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(bytes))
        .unwrap()
}

/// Serves a thumbnail of an upload in one of the sizes 32, 64, 128 or 256.
/// It's rendered on first request and then kept on disk.
pub async fn thumb(State(st): State<AppState>, Path((size, name)): Path<(u32, String)>) -> Result<Response, AppError> {
    let valid = SIZES.contains(&size) && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') && name.matches('.').count() == 1;
    let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    if !valid || !["png", "jpg", "gif", "webp"].contains(&ext.as_str()) {
        return Err(AppError::NotFound);
    }
    let dir = st.upload_dir.join("thumbs").join(size.to_string());
    for (suffix, mime) in [("gif", "image/gif"), ("png", "image/png")] {
        if let Ok(bytes) = tokio::fs::read(dir.join(format!("{name}.{suffix}"))).await {
            return Ok(reply(bytes, mime));
        }
    }
    let data = tokio::fs::read(st.upload_dir.join(&name)).await.map_err(|_| AppError::NotFound)?;
    let (bytes, mime) = decode(move || render(&data, &ext, size)).await?.ok_or(AppError::NotFound)?;
    let suffix = if mime == "image/gif" { "gif" } else { "png" };
    if tokio::fs::create_dir_all(&dir).await.is_ok() {
        let tmp = dir.join(format!("{name}.{suffix}.tmp"));
        if tokio::fs::write(&tmp, &bytes).await.is_ok() {
            let _ = tokio::fs::rename(&tmp, dir.join(format!("{name}.{suffix}"))).await;
        }
    }
    Ok(reply(bytes, mime))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gif(size: u32, frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = GifEncoder::new_with_speed(&mut out, 30);
        for i in 0..frames {
            enc.encode_frame(Frame::new(RgbaImage::from_pixel(size, size, image::Rgba([i as u8 * 40, 0, 0, 255])))).unwrap();
        }
        drop(enc);
        out
    }

    fn frames(data: &[u8]) -> Vec<Frame> {
        GifDecoder::new(Cursor::new(data)).unwrap().into_frames().collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn animated_gifs_stay_animated() {
        let (thumb, mime) = render(&gif(100, 3), "gif", 32).unwrap();
        assert_eq!((mime, frames(&thumb).len(), frames(&thumb)[0].buffer().dimensions()), ("image/gif", 3, (32, 32)));
        assert_eq!(render(&gif(100, 1), "gif", 32).unwrap().1, "image/png");
    }

    #[test]
    fn gifs_are_cropped() {
        let cut = crop_gif(&gif(100, 2), &Crop::parse("10,10,40,20", "20x16").unwrap()).unwrap();
        assert_eq!((frames(&cut).len(), frames(&cut)[0].buffer().dimensions()), (2, (20, 10)));
    }

    #[test]
    fn huge_canvases_are_refused() {
        let mut data = gif(16, 2);
        // Width and height in the GIF header.
        data[6..10].copy_from_slice(&[0xFF; 4]);
        assert!(render(&data, "gif", 32).is_none());
        assert!(crop_gif(&data, &Crop::parse("0,0,16,16", "16x16").unwrap()).is_none());
    }
}
