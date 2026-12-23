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
    tiler: u64,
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
            ("Tiler", Value::Num(tiler)),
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

/// Build a Tiler Context for a fullscreen (no tiling) job.
pub fn build_tiler_context(
    g: &GenXml,
    polygon_list: u64,
    width: u32,
    height: u32,
    heap: u64,
    geometry_buffer: u64,
) -> Result<Vec<u32>, String> {
    let mut words = g.pack_with_zero_defaults(
        "Tiler Context",
        &[
            // The reference resets the polygon list to 0 before the run and
            // lets the tiler update words 0:1 itself.
            ("Polygon List", Value::Num(0)),
            ("Hierarchy Mask", Value::Num(0xfe)),
            ("Sample Pattern", Value::Name("Single-sampled")),
            ("Sample test disable", Value::Num(0)),
            ("First provoking vertex", Value::Num(0)),
            ("FB Width", Value::Num(width as u64)),
            ("FB Height", Value::Num(height as u64)),
            ("Layer offset", Value::Num(0)),
            ("Heap", Value::Num(heap)),
            ("Geometry buffer size", Value::Num(65536)),
            ("Geometry buffer", Value::Num(geometry_buffer)),
            ("Completed top", Value::Num(0)),
            ("Completed bottom", Value::Num(0)),
        ],
    )?;
    // Private state is firmware-managed: a live PanVK tiler context has
    // firmware values here (e.g. 0x5c at word 24), so the driver must
    // leave it zero.  An earlier capture mid-processing showed 1 and we
    // wrongly pre-set it.
    Ok(words)
}

/// Build a Buffer descriptor: type Buffer, size and a 64-bit GPU address.
/// This is the shape of the position/attribute buffers the vertex stage reads.
pub fn build_buffer_descriptor(
    g: &GenXml,
    address: u64,
    size: u32,
) -> Result<Vec<u32>, String> {
    g.pack_with_zero_defaults(
        "Buffer",
        &[
            ("Type", Value::Name("Buffer")),
            ("Size", Value::Num(size as u64)),
            ("Address", Value::Num(address)),
        ],
    )
}

/// Build a Resource descriptor: one entry of a shader resource table
/// (SRT).  Address is the 56-bit GPU VA of the resource, Size its length in
/// bytes, and Contains descriptors marks an entry that points at a further
/// descriptor array instead of raw data.  LEA_BUF indexes these entries.
pub fn build_resource_descriptor(
    g: &GenXml,
    address: u64,
    size: u64,
    contains_descriptors: bool,
) -> Result<Vec<u32>, String> {
    g.pack_with_zero_defaults(
        "Resource",
        &[
            ("Address", Value::Num(address)),
            ("Contains descriptors", Value::Num(contains_descriptors as u64)),
            ("Size", Value::Num(size)),
        ],
    )
}

/// Build an Attribute descriptor referencing a bound buffer.
pub fn build_attribute_descriptor(
    g: &GenXml,
    buffer_index: u32,
    offset: u32,
    stride: u32,
    format: u32,
) -> Result<Vec<u32>, String> {
    g.pack_with_zero_defaults(
        "Attribute",
        &[
            ("Format", Value::Num(format as u64)),
            ("Offset", Value::Num(offset as u64)),
            ("Buffer index", Value::Num(buffer_index as u64)),
            ("Stride", Value::Num(stride as u64)),
        ],
    )
}

/// Build a blend descriptor that just writes the source colour (opaque).
pub fn build_blend(g: &GenXml) -> Result<Vec<u32>, String> {
    g.pack_with_zero_defaults(
        "Blend",
        &[
            ("Load Destination", Value::Num(0)),
            ("Alpha To One", Value::Num(0)),
            ("Enable", Value::Num(1)),
            ("sRGB", Value::Num(0)),
            ("Round to FB precision", Value::Num(0)),
            ("Blend Constant", Value::Num(0)),
            ("Equation.RGB.A", Value::Name("Src")),
            ("Internal.Mode", Value::Name("Opaque")),
        ],
    )
}

/// Minimal complete fragment program from the reference driver dump:
///   mov r0, 1.0; mov r1, 0; mov r2, 0; mov r3, 1.0;
///   blend.slot1.v4.f32.end @r0:r1:r2:r3, u9, r60, target:0
/// The blend descriptor comes from FAU constant u9, the tile buffer
/// descriptor from r60 (set by the hardware).
pub const MINIMAL_BLEND_SHADER: [u32; 10] = [
    0x000000d0, 0x0091c000, 0x000000c0, 0x0091c100, 0x000000c0,
    0x0091c200, 0x000000d0, 0x4891c300, 0x723c0092, 0x787f4008,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_descriptor() {
        let g = GenXml::load();
        let words = build_blend(&g).unwrap();
        assert_eq!(words.len(), 4);
        assert_eq!(words[0] & (1 << 9), 1 << 9); // Enable
        assert_eq!(words[2] & 0x3, 1); // Internal.Mode = Opaque
        assert_eq!(words[1] & 0x3, 2); // Equation.RGB.A = Src
    }

    #[test]
    fn buffer_descriptor_roundtrip() {
        let g = GenXml::load();
        let words = build_buffer_descriptor(&g, 0x5fff000000, 0x100000).unwrap();
        let fields = g.unpack("Buffer", &words).unwrap();
        let get = |name: &str| fields.iter().find(|(n, _)| n == name).unwrap().1;
        assert_eq!(get("Type"), 9); // Descriptor Type::Buffer
        assert_eq!(get("Address"), 0x5fff000000);
        assert_eq!(get("Size"), 0x100000);
    }

    #[test]
    fn resource_descriptor_roundtrip() {
        let g = GenXml::load();
        let words =
            build_resource_descriptor(&g, 0x5fff000040, 0x1000, true).unwrap();
        let fields = g.unpack("Resource", &words).unwrap();
        let get = |name: &str| fields.iter().find(|(n, _)| n == name).unwrap().1;
        assert_eq!(get("Address"), 0x5fff000040);
        assert_eq!(get("Size"), 0x1000);
        assert_eq!(get("Contains descriptors"), 1);
    }

    #[test]
    fn attribute_descriptor_roundtrip() {
        let g = GenXml::load();
        let words =
            build_attribute_descriptor(&g, 13, 0x40, 16, 0x1234).unwrap();
        let fields = g.unpack("Attribute", &words).unwrap();
        let get = |name: &str| fields.iter().find(|(n, _)| n == name).unwrap().1;
        assert_eq!(get("Type"), 5); // Descriptor Type::Attribute
        assert_eq!(get("Buffer index"), 13);
        assert_eq!(get("Offset"), 0x40);
        assert_eq!(get("Stride"), 16);
        assert_eq!(get("Format"), 0x1234);
    }

    #[test]
    fn tiler_hierarchy_mask_matches_panvk() {
        // G610 has 7 tiler levels and 16x16 tiles; the 1 MiB heap leaves
        // 1 MiB - 64 bytes of bin budget.  The live PanVK tiler context at
        // 800x600 has mask 0xfe, and 256x256 selects the same mask.
        let budget = (1024 * 1024) - 64;
        assert_eq!(select_tiler_hierarchy_mask(800, 600, 7, 256, budget), 0xfe);
        assert_eq!(select_tiler_hierarchy_mask(256, 256, 7, 256, budget), 0xfe);
        // The bins fit easily in the chunk: OOM is not expected for either.
        assert_eq!(bins_pointer_size(256, 256, 256, 0xfe), 704);
        assert!(bins_pointer_size(800, 600, 256, 0xfe) < budget);
    }

    #[test]
    fn tiler_context_layout() {
        let g = GenXml::load();
        let words = build_tiler_context(&g, 0x1000, 256, 256, 0x6000_0000, 0x2000).unwrap();
        // Words 0:1 stay zero: the tiler updates the polygon list itself
        // (the reference resets it to 0 before the run).
        assert_eq!(words[0], 0);
        assert_eq!(words[1], 0);
        assert_eq!(words[3] & 0xffff, 255); // width - 1
        assert_eq!((words[3] >> 16) & 0xffff, 255); // height - 1
        assert_eq!(words[6], 0x6000_0000); // heap
        assert_eq!(words[8] & 0xfff, 16); // geometry buffer size >> 12
    }

    #[test]
    fn fbd_single_rgba8_target() {
        let g = GenXml::load();
        let rt = RenderTarget {
            base: 0x4000_0000,
            row_stride: 1280 * 4,
            surface_stride: 1280 * 720 * 4,
        };
        let words = build_fbd(&g, 1280, 720, &rt, 0).unwrap();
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

/// Number of tiler bin hierarchy levels (Mesa PAN_BIN_LEVEL_COUNT).
pub const PAN_BIN_LEVEL_COUNT: usize = 12;

/// Size in bytes of the tiler's bin pointer arrays for a hierarchy mask
/// (v10: 8-byte pointers).  Mirrors pan_calc_bins_pointer_size().
pub fn bins_pointer_size(
    width: u32,
    height: u32,
    tile_size: u32,
    hierarchy_mask: u32,
) -> u32 {
    let _ = tile_size;
    let mut bins_x = [0u32; PAN_BIN_LEVEL_COUNT];
    let mut bins_y = [0u32; PAN_BIN_LEVEL_COUNT];
    let mut bins = [0u32; PAN_BIN_LEVEL_COUNT];
    bins_x[0] = width.div_ceil(16);
    bins_y[0] = height.div_ceil(16);
    bins[0] = bins_x[0] * bins_y[0];
    for i in 1..PAN_BIN_LEVEL_COUNT {
        bins_x[i] = bins_x[i - 1].div_ceil(2);
        bins_y[i] = bins_y[i - 1].div_ceil(2);
        bins[i] = bins_x[i] * bins_y[i];
    }
    let mut enabled = 0u32;
    for (i, b) in bins.iter().enumerate() {
        if hierarchy_mask & (1 << i) != 0 {
            enabled += b;
        }
    }
    enabled.div_ceil(8) * 8 * 8
}

/// Mirror of pan_select_tiler_hierarchy_mask() for v10 (no v12 shortcut).
pub fn select_tiler_hierarchy_mask(
    width: u32,
    height: u32,
    max_levels: u32,
    tile_size: u32,
    mem_budget: u32,
) -> u32 {
    let max_fb_wh = width.max(height);
    let last_hierarchy_bit = 32 - max_fb_wh.div_ceil(16).leading_zeros();
    let mut max_levels = max_levels;
    let mut hierarchy_mask;
    if max_levels < 8 {
        let default_mask = [0u32, 0x80, 0x82, 0xa2, 0xaa, 0xea, 0xee, 0xfe];
        hierarchy_mask = default_mask[max_levels as usize];
        max_levels = 8;
    } else {
        hierarchy_mask = (1u32 << max_levels) - 1;
    }
    if last_hierarchy_bit > max_levels {
        hierarchy_mask <<= last_hierarchy_bit - max_levels;
    }
    let mut disable = 0u32;
    while tile_size > (16 * 16) << (disable * 2) {
        disable += 1;
    }
    hierarchy_mask &= !((1u32 << disable) - 1);
    while disable < PAN_BIN_LEVEL_COUNT as u32 {
        if bins_pointer_size(width, height, tile_size, hierarchy_mask) < mem_budget {
            break;
        }
        disable += 1;
        hierarchy_mask &= !((1u32 << disable) - 1);
    }
    hierarchy_mask
}
