//! Fragment job descriptors: the FBD (Framebuffer Parameters plus render
//! target descriptors) for a single colour attachment.

use crate::genxml::{GenXml, Value};

/// Size of the Framebuffer Parameters section (64 B fields + 64 B padding).
pub const FBD_HEADER_WORDS: usize = 32;
/// Size of one RGB Render Target descriptor.
pub const RT_WORDS: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct RenderTarget {
    pub base: u64,
    pub row_stride: u32,
    pub surface_stride: u32,
}

/// Build the FBD image for one RGBA8 render target.
pub fn build_fbd(
    g: &GenXml,
    width: u32,
    height: u32,
    rt: &RenderTarget,
) -> Result<Vec<u32>, String> {
    let params = g.pack(
        "Framebuffer Parameters",
        &[
            ("Pre Frame 0", Value::Name("Never")),
            ("Pre Frame 1", Value::Name("Never")),
            ("Post Frame", Value::Name("Never")),
            ("Downscale geometry", Value::Name("None")),
            ("Internal layer index", Value::Num(0)),
            ("Frame argument", Value::Num(0)),
            ("Sample Locations", Value::Num(0)),
            ("Frame Shader DCDs", Value::Num(0)),
            ("Width", Value::Num(width as u64)),
            ("Height", Value::Num(height as u64)),
            ("Bound Min X", Value::Num(0)),
            ("Bound Min Y", Value::Num(0)),
            ("Bound Max X", Value::Num(width as u64 - 1)),
            ("Bound Max Y", Value::Num(height as u64 - 1)),
            ("Sample Count", Value::Num(1)),
            ("Sample Pattern", Value::Name("Single-sampled")),
            ("Tie-Break Rule", Value::Name("MINUS_180_IN_0_OUT")),
            ("Effective Tile Size", Value::Num(16)),
            ("First provoking vertex", Value::Num(0)),
            ("Point sprite coord origin max Y", Value::Num(1)),
            ("Blend suppress Inf", Value::Num(0)),
            ("Blend suppress NaN", Value::Num(0)),
            ("Blend suppress denorm", Value::Num(0)),
            ("Render Target Count", Value::Num(1)),
            ("Color Buffer Allocation", Value::Num(0)),
            ("S Clear", Value::Num(0)),
            ("S Write Enable", Value::Num(0)),
            ("S Preload Enable", Value::Num(0)),
            ("S Unload Enable", Value::Num(0)),
            ("Z Internal Format", Value::Name("D24")),
            ("Z Write Enable", Value::Num(0)),
            ("Z Preload Enable", Value::Num(0)),
            ("Z Unload Enable", Value::Num(0)),
            ("Has ZS CRC Extension", Value::Num(0)),
            ("Empty Tile Read Enable", Value::Num(0)),
            ("Empty Tile Write Enable", Value::Num(0)),
            ("CRC Read Enable", Value::Num(0)),
            ("CRC Write Enable", Value::Num(0)),
            ("Z Clear", Value::Num(0)),
            ("Tiler", Value::Num(0)),
        ],
    )?;

    let rt_words = g.pack(
        "RGB Render Target",
        &[
            ("Writeback Mode", Value::Name("Compat")),
            ("Internal Buffer Offset", Value::Num(0)),
            ("YUV Enable", Value::Num(0)),
            ("Dithered Clear", Value::Num(0)),
            ("Internal Format", Value::Name("R8G8B8A8")),
            ("Write Enable", Value::Num(1)),
            ("Writeback Format", Value::Name("R8G8B8A8")),
            ("Writeback Float Format", Value::Num(19)),
            ("Writeback Block Format", Value::Name("Linear")),
            ("Writeback MSAA", Value::Name("Single")),
            ("sRGB", Value::Num(0)),
            ("Dithering Enable", Value::Num(0)),
            ("Swizzle", Value::Num(0)),
            ("Downscale Mode", Value::Name("None")),
            ("Clean Tile Write Enable", Value::Num(0)),
            ("Writeback buffer.Base", Value::Num(rt.base)),
            ("Writeback buffer.Row Stride", Value::Num(rt.row_stride as u64)),
            ("Writeback buffer.Surface Stride", Value::Num(rt.surface_stride as u64)),
            ("Clear.Color 0", Value::Num(0)),
            ("Clear.Color 1", Value::Num(0)),
            ("Clear.Color 2", Value::Num(0)),
            ("Clear.Color 3", Value::Num(0)),
        ],
    )?;

    // The aggregate pads the parameters section to 128 bytes before the
    // render target descriptors.
    let mut words = params;
    words.resize(FBD_HEADER_WORDS, 0);
    words.extend(rt_words);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fbd_single_rgba8_target() {
        let g = GenXml::load();
        let rt = RenderTarget {
            base: 0x4000_0000,
            row_stride: 1280 * 4,
            surface_stride: 1280 * 720 * 4,
        };
        let words = build_fbd(&g, 1280, 720, &rt).unwrap();
        assert_eq!(words.len(), FBD_HEADER_WORDS + RT_WORDS);
        // Width/height are stored minus one at word 8.
        assert_eq!(words[8] & 0xffff, 1279);
        assert_eq!((words[8] >> 16) & 0xffff, 719);
        // Render target count is stored minus one at word 11 bits 19..22.
        assert_eq!((words[11] >> 19) & 0xf, 0);
        // The render target descriptor follows the header.
        let rt_words = &words[FBD_HEADER_WORDS..];
        assert_eq!(rt_words[8] as u64, rt.base);
        assert_eq!(rt_words[10], rt.row_stride);
        assert_eq!(rt_words[11], rt.surface_stride);
        // Write Enable is word 1 bit 0.
        assert_eq!(rt_words[1] & 1, 1);
    }
}
