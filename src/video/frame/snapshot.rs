//! Source snapshots, never the 8-bit display raster. PNG for bounded integer
//! sources; float TIFF when PNG would quantize or clip retained samples.
use super::*;
use crate::video::{ColorTag, SampleKind, SourceFamily};
use std::{io::Write, path::Path};

const MAX_ROW_BYTES: usize = 8 * 1024 * 1024;

/// Atomic export for an already rendered legacy/diagnostic image. No invented
/// color profile: these samples have no verified presentation declaration.
pub(crate) fn save_raster_snapshot(path: &Path, pixels: &image::RgbaImage) -> Result<()> {
    ensure_png(path)?;
    VideoFrame::pixel_count(pixels.width(), pixels.height())?;
    ensure!(
        pixels.width() as usize <= MAX_ROW_BYTES / 4,
        "Snapshot row exceeds 8 MiB limit"
    );
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent).context("Staging snapshot")?;
    let mut encoder = png::Encoder::new(staged.as_file_mut(), pixels.width(), pixels.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels.as_raw())?;
    writer.finish()?;
    staged.as_file().sync_all()?;
    staged
        .persist(path)
        .map_err(|e| e.error)
        .context("Replacing snapshot")?;
    Ok(())
}
fn ensure_png(path: &Path) -> Result<()> {
    ensure!(
        path.extension()
            .and_then(|v| v.to_str())
            .is_some_and(|v| v.eq_ignore_ascii_case("png")),
        "Preview image extension must be .png"
    );
    Ok(())
}

impl VideoFrame {
    pub(crate) fn save_preview_snapshot(
        &self,
        path: &Path,
        mode: crate::video::DisplayMode,
        native_headroom: Option<f64>,
        raster: &image::RgbaImage,
    ) -> Result<()> {
        ensure_png(path)?;
        ensure!(
            raster.dimensions() == self.dimensions(),
            "Preview image dimensions changed"
        );
        if let Some(rendered) = crate::video::display::snapshot_frame(self, mode, native_headroom)?
        {
            rendered.save_snapshot(path, self.dovi_fidelity().map(|f| f.snapshot_note()))
        } else {
            save_raster_snapshot(path, raster)
        }
    }
    fn float_snapshot(&self) -> bool {
        self.source.sample == SampleKind::Float
            || self.source.bits > 16
            || self
                .rgb()
                .as_flattened()
                .iter()
                .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
    }
    pub(crate) fn snapshot_extension(&self) -> &'static str {
        if self.float_snapshot() { "tiff" } else { "png" }
    }
    fn png_depth(&self) -> png::BitDepth {
        if self.source.bits > 8 || self.source.family == SourceFamily::Yuv {
            png::BitDepth::Sixteen
        } else {
            png::BitDepth::Eight
        }
    }
    /// `note` is embedded as the PNG description.
    /// Stage beside destination: encode/validation failure never truncates a
    /// pre-existing file. Save dialog owns explicit overwrite approval.
    pub(crate) fn save_snapshot(&self, path: &Path, note: Option<&str>) -> Result<()> {
        ensure!(
            !self.dovi_reconstructed(),
            "DV reconstruction is not an unprocessed source snapshot"
        );
        ensure!(
            self.source_export_available(),
            "Reset sample-affecting color overrides before saving an unprocessed source snapshot"
        );
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        ensure!(
            matches!(extension.as_str(), "png" | "tif" | "tiff"),
            "Snapshot extension must be .png or .tiff"
        );
        if extension == "png" {
            ensure!(
                self.snapshot_extension() == "png",
                "PNG would lose source float precision or clip samples; save as .tiff instead"
            );
        }
        let bytes_per_pixel = if extension != "png" {
            12
        } else if self.png_depth() == png::BitDepth::Sixteen {
            6
        } else {
            3
        };
        let row_bytes = (self.width as usize)
            .checked_mul(bytes_per_pixel)
            .context("Snapshot row overflow")?;
        ensure!(
            row_bytes <= MAX_ROW_BYTES,
            "Snapshot row exceeds 8 MiB limit"
        );
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(parent).context("Staging snapshot")?;
        if extension == "png" {
            self.encode_png(staged.as_file_mut(), note)?;
        } else {
            self.encode_tiff(staged.as_file_mut())?;
        }
        staged.as_file().sync_all().context("Syncing snapshot")?;
        staged
            .persist(path)
            .map_err(|error| error.error)
            .context("Replacing snapshot")?;
        Ok(())
    }
    fn cicp(&self) -> Option<[u8; 4]> {
        let color = self.source_color();
        if color.has_dolby_vision_metadata() {
            return None;
        }
        let (ColorTag::Value(primaries), ColorTag::Value(transfer)) =
            (color.primaries, color.transfer)
        else {
            return None;
        };
        if !matches!(primaries, 1 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 22)
            || !matches!(
                transfer,
                1 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 | 16 | 17 | 18
            )
        {
            return None;
        }
        // Retained RGB has already undergone source matrix/range conversion:
        // original YUV matrix and limited-range flags must NOT be copied here.
        Some([primaries as u8, transfer as u8, 0, 1])
    }
    fn encode_png(&self, output: &mut std::fs::File, note: Option<&str>) -> Result<()> {
        let depth = self.png_depth();
        let mut encoder = png::Encoder::new(output, self.width, self.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(depth);
        if let Some(note) = note {
            encoder.add_text_chunk("Description".into(), note.into())?;
        }
        let cicp = self.cicp();
        if cicp == Some([1, 13, 0, 1]) {
            encoder.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
        }
        let mut writer = encoder.write_header()?;
        if let Some(codes) = cicp {
            writer.write_chunk(png::chunk::cICP, &codes)?;
        }
        let mut stream = writer.stream_writer()?;
        let channels = if depth == png::BitDepth::Sixteen {
            6
        } else {
            3
        };
        let mut row = Vec::new();
        row.try_reserve_exact(self.width as usize * channels)
            .context("Allocating snapshot row")?;
        for pixels in self.rgb().chunks_exact(self.width as usize) {
            row.clear();
            for pixel in pixels {
                for &sample in pixel {
                    if depth == png::BitDepth::Sixteen {
                        row.extend_from_slice(
                            &((f64::from(sample) * 65535.).round() as u16).to_be_bytes(),
                        );
                    } else {
                        row.push((f64::from(sample) * 255.).round() as u8);
                    }
                }
            }
            stream.write_all(&row)?;
        }
        stream.finish()?;
        writer.finish()?;
        Ok(())
    }
    fn encode_tiff(&self, output: &mut std::fs::File) -> Result<()> {
        use tiff::{
            encoder::{TiffEncoder, colortype::RGB32Float},
            tags::Tag,
        };
        let mut encoder = TiffEncoder::new(output)?;
        let mut image = encoder.new_image::<RGB32Float>(self.width, self.height)?;
        let description = format!(
            "vside source snapshot; RGB float32; transfer={:?}; primaries={:?}; full-range normalization; no display mapping",
            self.source_color().transfer,
            self.source_color().primaries
        );
        image
            .encoder()
            .write_tag(Tag::ImageDescription, description.as_str())?;
        image.write_data(self.rgb().as_flattened())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
