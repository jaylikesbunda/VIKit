use std::sync::OnceLock;

use larp_shader::emit::StaticSampler;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;

type Words = [u32; 10];

struct Primed {
    _roots: Vec<ID3D12RootSignature>,
    table: Vec<Words>,
    complete: bool,
}

// SAFETY: D3D12 objects are free-threaded and held after startup.
unsafe impl Send for Primed {}
unsafe impl Sync for Primed {}

static PRIMED: OnceLock<Primed> = OnceLock::new();
static NEEDS_PRIMING: OnceLock<bool> = OnceLock::new();

pub(crate) fn prime(device: &ID3D12Device, vendor: Option<u32>) {
    if std::env::var_os("LARP_DEFER_SAMPLER_PRIME").is_some() {
        let _ = NEEDS_PRIMING.set(false);
        return;
    }
    let table = derived_table().unwrap_or_else(|| larp_shader::emit::static_samplers().to_vec());
    prime_table(device, vendor, &table);
}

/// Prime a table derived locally by `larp prepare` (or the pack's fallback
/// table in a diagnostic build). Called after the device exists but before
/// any PSO is made.
pub(crate) fn prime_table(device: &ID3D12Device, vendor: Option<u32>, table: &[Words]) {
    if table.is_empty() || crate::host::on_wine() || vendor.is_some_and(|v| v != 0x10de) {
        let _ = NEEDS_PRIMING.set(false);
        return;
    }
    let _ = NEEDS_PRIMING.set(true);
    let mut roots = Vec::with_capacity(table.len());
    if vendor.is_none() {
        tracing::warn!("static samplers: adapter unknown; disk blobs with static samplers are disabled");
        let _ = PRIMED.set(Primed { _roots: roots, table: table.to_vec(), complete: false });
        return;
    }
    for words in table {
        match root_with(device, words) {
            Ok(root) => roots.push(root),
            Err(e) => {
                tracing::warn!(error = %e, sampler = ?words, "static samplers: initialization incomplete; disk blobs with static samplers are disabled");
                let _ = PRIMED.set(Primed { _roots: roots, table: table.to_vec(), complete: false });
                return;
            }
        }
    }
    tracing::info!(samplers = roots.len(), "static samplers: made first, in a fixed order (NVIDIA)");
    let _ = PRIMED.set(Primed { _roots: roots, table: table.to_vec(), complete: true });
}

/// The table derived on this machine by `larp prepare`:
/// `<pipelines>/static-samplers.txt`, one sampler's ten words a line.
fn derived_table() -> Option<Vec<Words>> {
    let dir = super::blobs::dir()?;
    let text = std::fs::read_to_string(dir.join("static-samplers.txt")).ok()?;
    let mut table = Vec::new();
    for line in text.lines() {
        let words: Vec<u32> = line
            .split_whitespace()
            .filter_map(|w| w.parse().ok())
            .collect();
        if words.len() == 10 {
            table.push(words.try_into().ok()?);
        }
    }
    (!table.is_empty()).then_some(table)
}

/// Write the table derived by an offline preparation. Atomic in the same
/// directory; a run loads exactly this file for its priming order.
pub(crate) fn write_derived_table(table: &[Words]) -> Result<(), String> {
    let dir = super::blobs::dir().ok_or_else(|| "pipeline cache directory is not set".to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let mut text = String::new();
    for words in table {
        for (i, word) in words.iter().enumerate() {
            if i > 0 {
                text.push(' ');
            }
            text.push_str(&word.to_string());
        }
        text.push('\n');
    }
    let tmp = dir.join(format!("static-samplers.{}.tmp", std::process::id()));
    let path = dir.join("static-samplers.txt");
    std::fs::write(&tmp, text).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("publishing {}: {e}", path.display()))
}

pub(crate) fn places(samplers: &[StaticSampler]) -> Option<Vec<u8>> {
    if samplers.is_empty() {
        return Some(Vec::new());
    }
    if !*NEEDS_PRIMING.get()? {
        return Some(Vec::new());
    }
    let primed = PRIMED.get()?;
    if !primed.complete {
        return None;
    }
    places_in(&primed.table, samplers)
}

/// One sampler's ten stable words, for the locally derived table.
pub(crate) fn words_of(s: &StaticSampler) -> Words {
    words(s)
}

fn places_in(table: &[Words], samplers: &[StaticSampler]) -> Option<Vec<u8>> {
    let mut name = b"sampler places".to_vec();
    for sampler in samplers {
        let w = words(sampler);
        let Some(place) = table.iter().position(|known| *known == w) else {
            tracing::debug!(sampler = ?w, "static samplers: unknown order; skipping disk blob for its pipeline");
            return None;
        };
        name.extend((place as u32).to_le_bytes());
    }
    Some(name)
}

fn words(s: &StaticSampler) -> Words {
    [s.filter, s.address[0], s.address[1], s.address[2], s.mip_lod_bias.to_bits(), s.max_anisotropy,
     s.comparison, s.border, s.min_lod.to_bits(), s.max_lod.to_bits()]
}

fn root_with(device: &ID3D12Device, w: &Words) -> windows::core::Result<ID3D12RootSignature> {
    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER(w[0] as i32),
        AddressU: D3D12_TEXTURE_ADDRESS_MODE(w[1] as i32),
        AddressV: D3D12_TEXTURE_ADDRESS_MODE(w[2] as i32),
        AddressW: D3D12_TEXTURE_ADDRESS_MODE(w[3] as i32),
        MipLODBias: f32::from_bits(w[4]),
        MaxAnisotropy: w[5],
        ComparisonFunc: D3D12_COMPARISON_FUNC(w[6] as i32),
        BorderColor: D3D12_STATIC_BORDER_COLOR(w[7] as i32),
        MinLOD: f32::from_bits(w[8]),
        MaxLOD: f32::from_bits(w[9]),
        ShaderRegister: 0,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let desc = D3D12_ROOT_SIGNATURE_DESC { NumStaticSamplers: 1, pStaticSamplers: &sampler, ..Default::default() };
    // SAFETY: the description and sampler live through serialization; the blob lives through creation.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sampler(w: Words) -> StaticSampler {
        StaticSampler {
            filter: w[0], address: [w[1], w[2], w[3]], mip_lod_bias: f32::from_bits(w[4]),
            max_anisotropy: w[5], comparison: w[6], border: w[7],
            min_lod: f32::from_bits(w[8]), max_lod: f32::from_bits(w[9]),
        }
    }

    #[test]
    fn stable_indices_and_unknown_samplers() {
        let table = [[0; 10], [1; 10]];
        assert_eq!(places_in(&table, &[sampler(table[1]), sampler(table[0])]),
                   Some([b"sampler places".as_slice(), &1u32.to_le_bytes(), &0u32.to_le_bytes()].concat()));
        assert_eq!(places_in(&table, &[sampler([2; 10])]), None);
        assert_eq!(places(&[]), Some(Vec::new()));
    }
}
