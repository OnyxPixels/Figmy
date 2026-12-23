//! Pixel sources live in the regular document image store, separately from the rendered PNG.
use crate::{Result, bad};
use base64::{Engine as _, engine::general_purpose::STANDARD};
pub mod adjust;
use figcraft_color::{BlendMode, PixelLayer, PixelLayers};
use figcraft_doc::Document;
use image::{GrayImage, ImageFormat, ImageReader, RgbaImage};
use serde_json::Value;
use std::io::Cursor;

const CMD: &str = "image.replace";

pub fn valid_stack((w, h): (u32, u32), count: usize, active: usize) -> bool {
    let area = u64::from(w) * u64::from(h);
    (1..=32).contains(&count) && active < count && w.max(h) <= 16384 && (1..=24_000_000).contains(&area) && area * count as u64 <= 64_000_000
}

pub fn decode_source(bytes: &[u8], size: (u32, u32)) -> Option<image::DynamicImage> {
    let reader = || ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    if reader().into_dimensions().ok()? != size {
        return None;
    }
    reader().decode().ok()
}

/// Composite the same straight-alpha tile in the editor and in the saved PNG.
pub fn overlay(dst: &mut RgbaImage, src: &RgbaImage, mask: Option<&GrayImage>, x: u32, y: u32, opacity: u8, blend: BlendMode) {
    if blend == BlendMode::Normal && opacity == 255 && mask.is_none() {
        image::imageops::overlay(dst, src, -i64::from(x), -i64::from(y));
        return;
    }
    use photocraft_color::BlendMode as M;
    let mode = match blend {
        BlendMode::PlusLighter => M::LinearDodge,
        BlendMode::PlusDarker => M::LinearBurn,
        BlendMode::PassThrough => M::Normal,
        _ => photocraft_color::blend::parse_blend(blend.label()).unwrap_or(M::Normal),
    };
    for (dx, dy, out) in dst.enumerate_pixels_mut() {
        let (sx, sy) = (x.saturating_add(dx), y.saturating_add(dy));
        let Some(pixel) = src.get_pixel_checked(sx, sy) else { continue };
        let coverage = mask.map_or(1., |m| m.get_pixel_checked(sx, sy).map_or(0., |p| f32::from(p[0]) / 255.));
        let rgb = photocraft_color::blend::composite_8bit(
            mode,
            out.0.map(|v| f32::from(v) / 255.),
            pixel.0.map(|v| f32::from(v) / 255.),
            coverage * f32::from(opacity) / 255.,
        );
        out.0 = rgb.map(|v| (v * 255.).round() as u8);
    }
}

fn bytes(v: &Value) -> Result<Vec<u8>> {
    let encoded = v.as_str().filter(|s| s.len() <= 150_000_000).ok_or_else(|| bad(CMD, "expected a base64 PNG"))?;
    STANDARD.decode(encoded).map_err(|_| bad(CMD, "invalid base64 layer"))
}

// Stage all inputs before changing the document. Never accept a caller-supplied composite.
pub fn prepare(v: &Value) -> Result<(Vec<u8>, PixelLayers, Vec<Vec<u8>>)> {
    let list = v["layers"].as_array().ok_or_else(|| bad(CMD, "missing pixel layers"))?;
    let active = v["active"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad(CMD, "invalid active layer"))?;
    let mut resources = Vec::new();
    let mut layers = Vec::new();
    let mut result = RgbaImage::new(0, 0);
    for (i, item) in list.iter().enumerate() {
        let raw = bytes(&item["data"])?;
        if i == 0 {
            let (w, h) = ImageReader::with_format(Cursor::new(&raw), ImageFormat::Png).into_dimensions().map_err(|_| bad(CMD, "invalid PNG"))?;
            if !valid_stack((w, h), list.len(), active) {
                return Err(bad(CMD, "invalid layer count, dimensions or active layer"));
            }
            result = RgbaImage::new(w, h);
        }
        let decode =
            |raw: &[u8]| decode_source(raw, result.dimensions()).ok_or_else(|| bad(CMD, "every layer and mask must be a PNG of the same size"));
        let mut src = decode(&raw)?.into_rgba8();
        let corrections = item
            .get("corrections")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| bad(CMD, "invalid layer corrections"))?
            .unwrap_or_default();
        if !adjust::valid(corrections) {
            return Err(bad(CMD, "invalid layer correction range"));
        }
        let correction_bytes = item.get("correctionMask").filter(|m| !m.is_null()).map(bytes).transpose()?;
        let correction_mask = correction_bytes.as_deref().map(decode).transpose()?.map(|m| m.into_luma8());
        let mask_bytes = item.get("mask").filter(|m| !m.is_null()).map(bytes).transpose()?;
        let mask = mask_bytes.as_deref().map(decode).transpose()?.map(|m| m.into_luma8());
        let visible = item["visible"].as_bool().ok_or_else(|| bad(CMD, "missing visibility"))?;
        let opacity = item
            .get("opacity")
            .map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()).ok_or_else(|| bad(CMD, "invalid opacity")))
            .transpose()?
            .unwrap_or(255);
        let locked = item.get("locked").map(|v| v.as_bool().ok_or_else(|| bad(CMD, "invalid lock"))).transpose()?.unwrap_or(false);
        let blend = item
            .get("blend")
            .map(|v| serde_json::from_value::<BlendMode>(v.clone()).map_err(|_| bad(CMD, "invalid blend mode")))
            .transpose()?
            .unwrap_or_default();
        if visible {
            adjust::apply_masked(&mut src, corrections, correction_mask.as_ref(), 0, 0, result.dimensions());
            overlay(&mut result, &src, mask.as_ref(), 0, 0, opacity, blend);
        }
        let name = item["name"].as_str().filter(|s| !s.trim().is_empty() && s.len() <= 512).ok_or_else(|| bad(CMD, "invalid layer name"))?;
        layers.push(PixelLayer {
            corrections,
            correction_mask: correction_bytes.as_deref().map(figcraft_format::image_hash),
            locked,
            opacity,
            blend,
            image: figcraft_format::image_hash(&raw),
            visible,
            name: name.into(),
            mask: mask_bytes.as_deref().map(figcraft_format::image_hash),
        });
        resources.push(raw);
        resources.extend(mask_bytes);
        resources.extend(correction_bytes);
    }
    if layers.is_empty() {
        return Err(bad(CMD, "empty pixel stack"));
    }
    let mut out = Cursor::new(Vec::new());
    let adjustments =
        v.get("adjustments").cloned().map(serde_json::from_value).transpose().map_err(|_| bad(CMD, "invalid adjustments"))?.unwrap_or_default();
    if !adjust::valid(adjustments) {
        return Err(bad(CMD, "adjustments outside supported ranges"));
    }
    adjust::apply(&mut result, adjustments, 0, 0);
    result.write_to(&mut out, ImageFormat::Png).map_err(|_| bad(CMD, "cannot render layer stack"))?;
    let composite = figcraft_format::image_hash(out.get_ref());
    Ok((out.into_inner(), PixelLayers { adjustments, composite, active, layers }, resources))
}

pub(super) fn store(doc: &mut Document, resources: Vec<Vec<u8>>, w: u32, h: u32) {
    for raw in resources {
        doc.images.entry(figcraft_format::image_hash(&raw)).or_insert_with(|| figcraft_doc::ImageData::new(std::sync::Arc::new(raw), w, h));
    }
}
