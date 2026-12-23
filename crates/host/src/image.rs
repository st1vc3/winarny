//! Images between PNG, as they are sent, and what Windows' programs take.

use anyhow::{Context, Result, ensure};
use std::io::Cursor;

/// The most pixels an image may have: 200 MB of memory.
pub const MAX_PIXELS: u64 = 50_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Red, green, blue and opacity, from the top left.
    pub rgba: Vec<u8>,
}

impl Image {
    /// The bytes may be anything: they come from the agent.
    pub fn from_png(png: &[u8]) -> Result<Image> {
        let limits = png::Limits { bytes: 8 << 20 };
        let mut decoder = png::Decoder::new_with_limits(Cursor::new(png), limits);
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        let (width, height) = (reader.info().width, reader.info().height);
        ensure!(
            u64::from(width) * u64::from(height) <= MAX_PIXELS,
            "{width}x{height} is too large"
        );
        let mut data = vec![0; reader.output_buffer_size().context("too large")?];
        let frame = reader.next_frame(&mut data)?;
        data.truncate(frame.buffer_size());
        let rgba = match frame.color_type {
            png::ColorType::Rgba => data,
            png::ColorType::Rgb => {
                let (pixels, _) = data.as_chunks::<3>();
                pixels.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect()
            }
            png::ColorType::Grayscale => data.iter().flat_map(|&v| [v, v, v, 255]).collect(),
            png::ColorType::GrayscaleAlpha => {
                let (pixels, _) = data.as_chunks::<2>();
                pixels.iter().flat_map(|&[v, a]| [v, v, v, a]).collect()
            }
            png::ColorType::Indexed => anyhow::bail!("still has a palette"),
        };
        Ok(Image { width, height, rgba })
    }

    pub fn to_png(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.write_header()?.write_image_data(&self.rgba)?;
        Ok(out)
    }

    /// Windows' `CF_DIBV5`: a header of 124 bytes, then rows from the bottom.
    pub fn to_dib(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(124 + self.rgba.len());
        let mut put = |values: &[u32]| values.iter().for_each(|v| out.extend(v.to_le_bytes()));
        put(&[124, self.width, self.height]);
        put(&[1 | 32 << 16, 3, self.rgba.len() as u32]); // 32 bits, by masks
        put(&[2835, 2835, 0, 0]);
        put(&[0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000]);
        put(&[0x7352_4742]); // sRGB
        put(&[0; 12]);
        put(&[4, 0, 0, 0]); // as for photographs
        for row in self.rgba.rchunks_exact(self.width as usize * 4) {
            let (pixels, _) = row.as_chunks::<4>();
            out.extend(pixels.iter().flat_map(|&[r, g, b, a]| [b, g, r, a]));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Image {
        Image {
            width: 2,
            height: 2,
            rgba: (0..16).collect(),
        }
    }

    #[test]
    fn images_survive_png() {
        let png = sample().to_png().unwrap();
        assert_eq!(Image::from_png(&png).unwrap(), sample());
        for cut in 0..png.len() - 12 {
            assert!(Image::from_png(&png[..cut]).is_err(), "cut at {cut}");
        }
        for at in 0..png.len() {
            let mut changed = png.clone();
            changed[at] ^= 0x55;
            let _ = Image::from_png(&changed); // an error or not, but no panic
        }
    }

    #[test]
    fn other_kinds_of_png_are_read() {
        for (color, data, first) in [
            (png::ColorType::Rgb, vec![1, 2, 3, 4, 5, 6], [1, 2, 3, 255]),
            (png::ColorType::Grayscale, vec![7, 8], [7, 7, 7, 255]),
            (png::ColorType::GrayscaleAlpha, vec![7, 9, 8, 9], [7, 7, 7, 9]),
            (png::ColorType::Indexed, vec![1, 0], [4, 5, 6, 255]),
        ] {
            let mut out = Vec::new();
            let mut encoder = png::Encoder::new(&mut out, 2, 1);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_palette(vec![1, 2, 3, 4, 5, 6]);
            encoder.write_header().unwrap().write_image_data(&data).unwrap();
            assert_eq!(Image::from_png(&out).unwrap().rgba[..4], first, "{color:?}");
        }
    }

    #[test]
    fn a_huge_image_is_refused_before_it_takes_memory() {
        let mut out = Vec::new();
        let header = png::Encoder::new(&mut out, 100_000, 100_000).write_header();
        drop(header);
        assert!(Image::from_png(&out).is_err());
    }

    #[test]
    fn windows_gets_rows_from_the_bottom() {
        let dib = sample().to_dib();
        assert_eq!(dib.len(), 124 + 16);
        assert_eq!(dib[124..], [10, 9, 8, 11, 14, 13, 12, 15, 2, 1, 0, 3, 6, 5, 4, 7]);
    }
}
