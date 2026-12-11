use std::sync::OnceLock;

use larp_shader::emit::StaticSampler;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;

type Words = [u32; 10];

/// What names a pipeline's static samplers on this machine. Set once, by
/// [`prime_table`] and nowhere else: until it is set, nothing is known and
/// [`places`] gives `None` for a pipeline with static samplers.
#[derive(Debug, PartialEq)]
struct Plan {
    /// Disk blobs carry the samplers' places (NVIDIA, a table to prime).
    /// Off, they carry none, and the pipelines are named without.
    needs: bool,
    /// Every sampler of the table was made first, in table order.
    complete: bool,
    table: Vec<Words>,
}

struct Primed {
    _roots: Vec<ID3D12RootSignature>,
    plan: Plan,
}

// SAFETY: D3D12 objects are free-threaded and held after startup.
unsafe impl Send for Primed {}
unsafe impl Sync for Primed {}

static PRIMED: OnceLock<Primed> = OnceLock::new();

pub(crate) fn prime(device: &ID3D12Device, vendor: Option<u32>) {
    // A prepare derives the table from its translations and calls
    // `prime_table` itself. Deferring decides nothing: a latch set here would
    // stand for the whole process.
    if std::env::var_os("LARP_DEFER_SAMPLER_PRIME").is_some() {
        return;
    }
    let table = derived_table().unwrap_or_else(|| larp_shader::emit::static_samplers().to_vec());
    prime_table(device, vendor, &table);
}

/// Prime a table derived locally by `larp prepare` (or the pack's fallback
/// table in a diagnostic build). Called after the device exists but before
/// any PSO is made.
pub(crate) fn prime_table(device: &ID3D12Device, vendor: Option<u32>, table: &[Words]) {
    let mut roots = Vec::new();
    let verdict = verdict(table, crate::host::on_wine(), vendor);
    let mut complete = false;
    match verdict {
        Verdict::Off => {}
        Verdict::NoAdapter => {
            tracing::warn!("static samplers: adapter unknown; disk blobs with static samplers are disabled");
        }
        Verdict::Prime => {
            complete = true;
            for words in table {
                match root_with(device, words) {
                    Ok(root) => roots.push(root),
                    Err(e) => {
                        tracing::warn!(error = %e, sampler = ?words, "static samplers: initialization incomplete; disk blobs with static samplers are disabled");
                        complete = false;
                        break;
                    }
                }
            }
            if complete {
                tracing::info!(samplers = roots.len(), "static samplers: made first, in a fixed order (NVIDIA)");
            }
        }
    }
    let _ = PRIMED.set(Primed { _roots: roots, plan: plan_of(verdict, complete, table) });
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    /// No priming: Wine, another vendor, or nothing to prime.
    Off,
    /// A table to prime, adapter unknown.
    NoAdapter,
    Prime,
}

fn verdict(table: &[Words], wine: bool, vendor: Option<u32>) -> Verdict {
    if table.is_empty() || wine || vendor.is_some_and(|v| v != 0x10de) {
        Verdict::Off
    } else if vendor.is_none() {
        Verdict::NoAdapter
    } else {
        Verdict::Prime
    }
}

fn plan_of(verdict: Verdict, complete: bool, table: &[Words]) -> Plan {
    match verdict {
        Verdict::Off => Plan { needs: false, complete: false, table: Vec::new() },
        Verdict::NoAdapter => Plan { needs: true, complete: false, table: table.to_vec() },
        Verdict::Prime => Plan { needs: true, complete, table: table.to_vec() },
    }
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
    places_by(PRIMED.get().map(|p| &p.plan), samplers)
}

/// The places for `samplers` under `plan`; `None` when the name cannot be
/// known (not primed yet, table incomplete, a sampler not in it).
fn places_by(plan: Option<&Plan>, samplers: &[StaticSampler]) -> Option<Vec<u8>> {
    if samplers.is_empty() {
        return Some(Vec::new());
    }
    let plan = plan?;
    if !plan.needs {
        return Some(Vec::new());
    }
    if !plan.complete {
        return None;
    }
    places_in(&plan.table, samplers)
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

    fn table() -> Vec<Words> {
        vec![[0; 10], [1; 10], [2; 10]]
    }

    const NVIDIA: Option<u32> = Some(0x10de);

    #[test]
    fn deferred_then_primed_gives_the_places_a_run_gives() {
        let t = table();
        let samplers = [sampler(t[2]), sampler(t[0])];
        // The deferral decides nothing: before the prime there are no places
        // to name a pipeline by, and no "none needed" either.
        assert_eq!(places_by(None, &samplers), None);
        assert_eq!(places_by(None, &[]), Some(Vec::new()));
        // After the prime with a complete table: what a run gives.
        let v = verdict(&t, false, NVIDIA);
        assert_eq!(v, Verdict::Prime);
        let plan = plan_of(v, true, &t);
        let got = places_by(Some(&plan), &samplers);
        assert_eq!(got, places_in(&t, &samplers));
        assert!(got.is_some_and(|name| name.len() > b"sampler places".len()));
    }

    #[test]
    fn other_vendors_and_wine_name_without_places() {
        let t = table();
        let samplers = [sampler(t[1])];
        for (wine, vendor) in [(false, Some(0x1002)), (false, Some(0x8086)), (true, NVIDIA), (true, None)] {
            let v = verdict(&t, wine, vendor);
            assert_eq!(v, Verdict::Off);
            assert_eq!(places_by(Some(&plan_of(v, false, &t)), &samplers), Some(Vec::new()));
        }
        // Nothing to prime: also without places.
        let v = verdict(&[], false, NVIDIA);
        assert_eq!(places_by(Some(&plan_of(v, false, &[])), &samplers), Some(Vec::new()));
    }

    #[test]
    fn incomplete_table_or_unknown_adapter_gives_none() {
        let t = table();
        let samplers = [sampler(t[1])];
        // A root signature failed: not complete.
        let plan = plan_of(Verdict::Prime, false, &t);
        assert_eq!(places_by(Some(&plan), &samplers), None);
        // Adapter unknown.
        let v = verdict(&t, false, None);
        assert_eq!(v, Verdict::NoAdapter);
        assert_eq!(places_by(Some(&plan_of(v, false, &t)), &samplers), None);
        // A sampler outside a complete table.
        let plan = plan_of(Verdict::Prime, true, &t);
        assert_eq!(places_by(Some(&plan), &[sampler([9; 10])]), None);
        // No static samplers: always a name.
        assert_eq!(places_by(Some(&plan), &[]), Some(Vec::new()));
    }
}
