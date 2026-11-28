//! The title's bottom-level geometry descriptions, as its structure builder
//! is given them: `D3D12_RAYTRACING_GEOMETRY_DESC` records of 56 bytes, the
//! PC's layout (confirmed against a build's inputs dumped by
//! `VICTORY_RT_TRACE=1`: index counts in threes, `R32G32B32_FLOAT` vertices
//! 12 bytes apart). What differs is a format or two the console accepts and
//! the PC does not (`R16_TYPELESS` indices), mapped here to the PC's.

/// Bytes of one geometry description.
pub(crate) const GEOMETRY_DESC_BYTES: usize = 56;

/// `D3D12_RAYTRACING_GEOMETRY_TYPE`.
const TRIANGLES: u32 = 0;
const AABBS: u32 = 1;

/// A triangle geometry with the title's addresses and the host's formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Triangles {
    /// `D3D12_RAYTRACING_GEOMETRY_FLAGS` (1: opaque, 2: any hit once).
    pub flags: u32,
    /// Title address of a 3x4 float matrix, or 0.
    pub transform: u64,
    /// Host `DXGI_FORMAT` of the indices (0: none, vertices in threes).
    pub index_format: u32,
    pub vertex_format: u32,
    pub index_count: u32,
    pub vertex_count: u32,
    pub index_buffer: u64,
    pub vertex_buffer: u64,
    pub vertex_stride: u64,
}

impl Triangles {
    /// Bytes of title memory the indices take.
    pub(crate) fn index_bytes(&self) -> u64 {
        u64::from(self.index_count) * index_size(self.index_format)
    }

    /// Bytes of title memory the vertices take (the last one ends at its
    /// format's size, not at the stride).
    pub(crate) fn vertex_bytes(&self) -> u64 {
        match self.vertex_count {
            0 => 0,
            n => u64::from(n - 1) * self.vertex_stride + vertex_size(self.vertex_format).unwrap_or(0),
        }
    }

    pub(crate) fn triangles(&self) -> u32 {
        if self.index_format == 0 { self.vertex_count / 3 } else { self.index_count / 3 }
    }
}

/// Why a description is not built natively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    Short,
    Procedural,
    UnknownType(u32),
    IndexFormat(u32),
    VertexFormat(u32),
    NotTriangles,
    Stride,
    Alignment,
    Empty,
}

impl Refused {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Refused::Short => "description cut short",
            Refused::Procedural => "procedural (AABB) geometry",
            Refused::UnknownType(_) => "unknown geometry type",
            Refused::IndexFormat(_) => "index format the host cannot build from",
            Refused::VertexFormat(_) => "vertex format the host cannot build from",
            Refused::NotTriangles => "an index or vertex count that is not whole triangles",
            Refused::Stride => "vertex stride below the vertex size or misaligned",
            Refused::Alignment => "vertex, index, or transform address misaligned for DXR",
            Refused::Empty => "no triangles",
        }
    }
}

/// The host index format for the title's: `R16_TYPELESS` (53) and
/// `R32_TYPELESS` (39) are the console's way of saying 16- and 32-bit indices.
pub(crate) fn host_index_format(format: u32) -> Option<u32> {
    match format {
        0 => Some(0),
        53 | 57 => Some(57),
        39 | 42 => Some(42),
        _ => None,
    }
}

fn index_size(format: u32) -> u64 {
    match format {
        57 => 2,
        42 => 4,
        _ => 0,
    }
}

/// Bytes of one vertex position of a format DXR 1.1 builds from.
pub(crate) fn vertex_size(format: u32) -> Option<u64> {
    Some(match format {
        6 => 12,                       // R32G32B32_FLOAT
        16 | 10 | 13 | 11 => 8,        // R32G32_FLOAT, R16G16B16A16_{FLOAT,SNORM,UNORM}
        34 | 37 | 35 | 24 | 28 | 31 => 4, // R16G16_{FLOAT,SNORM,UNORM}, R10G10B10A2_UNORM, R8G8B8A8_{UNORM,SNORM}
        49 | 51 => 2,                  // R8G8_{UNORM,SNORM}
        _ => return None,
    })
}

/// Required GPU VA / stride alignment (bytes) for a DXR 1.1 vertex format.
pub(crate) fn vertex_align(format: u32) -> u64 {
    match format {
        6 | 16 | 24 | 28 | 31 => 4, // 32-bit float or 32-bit packed
        10 | 11 | 13 | 34 | 35 | 37 => 2, // 16-bit components
        49 | 51 => 1, // 8-bit components
        _ => 4,
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or_default())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or_default())
}

/// One description from its 56 bytes.
pub(crate) fn parse(b: &[u8]) -> Result<Triangles, Refused> {
    if b.len() < GEOMETRY_DESC_BYTES {
        return Err(Refused::Short);
    }
    match u32_at(b, 0) {
        TRIANGLES => {}
        AABBS => return Err(Refused::Procedural),
        other => return Err(Refused::UnknownType(other)),
    }
    let console_index = u32_at(b, 16);
    let index_format = host_index_format(console_index).ok_or(Refused::IndexFormat(console_index))?;
    let vertex_format = u32_at(b, 20);
    let size = vertex_size(vertex_format).ok_or(Refused::VertexFormat(vertex_format))?;
    let t = Triangles {
        flags: u32_at(b, 4),
        transform: u64_at(b, 8),
        index_format,
        vertex_format,
        index_count: u32_at(b, 24),
        vertex_count: u32_at(b, 28),
        index_buffer: u64_at(b, 32),
        vertex_buffer: u64_at(b, 40),
        vertex_stride: u64_at(b, 48),
    };
    let counted = if index_format == 0 { t.vertex_count } else { t.index_count };
    if counted % 3 != 0 {
        return Err(Refused::NotTriangles);
    }
    let align = vertex_align(vertex_format);
    if t.vertex_stride < size || !t.vertex_stride.is_multiple_of(align.max(2)) {
        return Err(Refused::Stride);
    }
    if counted == 0 || t.vertex_count == 0 || t.vertex_buffer == 0 || (index_format != 0 && t.index_buffer == 0) {
        return Err(Refused::Empty);
    }
    let idx_align = index_size(index_format);
    if !t.vertex_buffer.is_multiple_of(align)
        || (idx_align != 0 && !t.index_buffer.is_multiple_of(idx_align))
        || (t.transform != 0 && !t.transform.is_multiple_of(16))
    {
        return Err(Refused::Alignment);
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(dwords: &[u32]) -> Vec<u8> {
        dwords.iter().flat_map(|d| d.to_le_bytes()).collect()
    }

    /// The first two descriptions of a 17-geometry build, as a trace run
    /// dumped them.
    #[test]
    fn a_dumped_build_reads_as_the_pcs_layout() {
        let b = bytes(&[
            0, 1, 0, 0, 0x35, 6, 0x4a4, 0x219, 0x1082_77d0, 7, 0xf4ec_5d28, 0xa, 0xc, 0, //
            0, 1, 0, 0, 0x35, 6, 0x42f, 0x1b7, 0x1082_82a0, 7, 0xf4ec_7654, 0xa, 0xc, 0,
        ]);
        let first = parse(&b[..GEOMETRY_DESC_BYTES]).unwrap();
        assert_eq!(first.flags, 1);
        assert_eq!(first.index_format, 57);
        assert_eq!(first.vertex_format, 6);
        assert_eq!((first.index_count, first.vertex_count), (0x4a4, 0x219));
        assert_eq!(first.index_buffer, 0x7_1082_77d0);
        assert_eq!(first.vertex_buffer, 0xa_f4ec_5d28);
        assert_eq!(first.vertex_stride, 12);
        assert_eq!(first.triangles(), 396);
        assert_eq!(first.index_bytes(), 0x4a4 * 2);
        assert_eq!(first.vertex_bytes(), 0x218 * 12 + 12);
        let second = parse(&b[GEOMETRY_DESC_BYTES..]).unwrap();
        assert_eq!((second.triangles(), second.vertex_count), (357, 0x1b7));
        // A count that is not whole triangles is refused, not misbuilt.
        let mut cut = b[..GEOMETRY_DESC_BYTES].to_vec();
        cut[24..28].copy_from_slice(&0x4a5u32.to_le_bytes());
        assert_eq!(parse(&cut), Err(Refused::NotTriangles));
    }

    #[test]
    fn two_component_vertices_and_bad_formats() {
        let mut d = [0, 0, 0, 0, 0x35, 16, 0x30, 0x20, 0xf01b_fc00, 6, 0xf01b_f880, 6, 8, 0];
        let t = parse(&bytes(&d)).unwrap();
        assert_eq!((t.vertex_format, t.vertex_stride, t.flags), (16, 8, 0));
        d[4] = 0x2a;
        assert_eq!(parse(&bytes(&d)).unwrap().index_format, 42);
        d[4] = 0x3a;
        assert_eq!(parse(&bytes(&d)), Err(Refused::IndexFormat(0x3a)));
        d[4] = 0x35;
        // Misaligned vertex buffer (not 4-byte aligned for R32G32_FLOAT) is refused.
        let mut mis = d;
        mis[10] = 0xf01b_f882;
        assert_eq!(parse(&bytes(&mis)), Err(Refused::Alignment));
        // Misaligned transform (not 16-byte aligned) is refused.
        let mut xform = d;
        xform[2] = 0x1008;
        assert_eq!(parse(&bytes(&xform)), Err(Refused::Alignment));
        // Misaligned stride (not 4-byte aligned for R32G32_FLOAT) is refused.
        let mut bad_stride = d;
        bad_stride[12] = 10;
        assert_eq!(parse(&bytes(&bad_stride)), Err(Refused::Stride));
        d[5] = 2;
        assert_eq!(parse(&bytes(&d)), Err(Refused::VertexFormat(2)));
        d[5] = 16;
        d[12] = 4;
        assert_eq!(parse(&bytes(&d)), Err(Refused::Stride));
        d[12] = 8;
        d[0] = 1;
        assert_eq!(parse(&bytes(&d)), Err(Refused::Procedural));
        assert_eq!(parse(&bytes(&d[..10])), Err(Refused::Short));
    }
}
