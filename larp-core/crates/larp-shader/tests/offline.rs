#![cfg(all(windows, feature = "host"))]

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use larp_shader::emit::{self, HostShader, ROOT_CBV_SPACE, SAMPLER_SPACE, SLOT_FAULTS, SLOT_TABLES, USER_DATA_SPACE};
use larp_shader::emit::host::{self, Host};
use larp_shader::emit::validator::Validator;
use larp_shader::HwStage;
use larp_shader::dxbc::FourCC;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;

struct Record {
    stage: u8,
    hash: String,
    bytes: Vec<u8>,
}

fn corpus(path: &Path, filter: Option<&Path>) -> Result<(Vec<Record>, usize, usize, usize), String> {
    let wanted: Option<HashSet<String>> = filter.map(|dir| {
        fs::read_dir(dir).map_err(|e| e.to_string())?.map(|entry| {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Ok(name.ends_with(".native.txt").then(|| name.split('.').next().unwrap_or_default().to_ascii_lowercase()))
        }).filter_map(|item: Result<Option<String>, String>| item.transpose()).collect()
    }).transpose()?;
    let mut f = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
    let mut records = Vec::new();
    let (mut total, mut skipped, mut selected_skipped) = (0, 0, 0);
    loop {
        let mut header = [0u8; 37];
        match f.read(&mut header[..1]).map_err(|e| e.to_string())? {
            0 => break,
            1 => {}
            _ => unreachable!(),
        }
        f.read_exact(&mut header[1..]).map_err(|e| format!("truncated header: {e}"))?;
        let size = u32::from_le_bytes(header[33..37].try_into().unwrap()) as usize;
        let mut bytes = vec![0; size];
        f.read_exact(&mut bytes).map_err(|e| format!("truncated record: {e}"))?;
        let hash: String = header[1..33].iter().map(|b| format!("{b:02x}")).collect();
        let selected = wanted.as_ref().is_none_or(|w| w.contains(&hash[..16]));
        total += 1;
        let container = larp_shader::Container::parse(&bytes).map_err(|e| format!("record {total}: {e}"))?;
        if container.part(FourCC::DXIL).is_none() {
            skipped += 1;
            selected_skipped += usize::from(selected);
        } else if selected {
            records.push(Record { stage: header[0], hash, bytes });
        }
    }
    Ok((records, total, skipped, selected_skipped))
}

pub(crate) fn runtime_root(host: &Host, stages: &[(&HostShader, D3D12_SHADER_VISIBILITY)], compute: bool) -> Result<ID3D12RootSignature, String> {
    let mut params = Vec::<D3D12_ROOT_PARAMETER1>::new();
    let mut ranges = Vec::<Box<D3D12_DESCRIPTOR_RANGE1>>::new();
    let mut samplers = Vec::new();
    for &(shader, visibility) in stages {
        let dwords = shader.user_data_dwords();
        if dwords > 0 {
            params.push(D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0, RegisterSpace: USER_DATA_SPACE, Num32BitValues: dwords,
                }},
                ShaderVisibility: visibility,
            });
        }
        for (slots, kind) in [
            (&shader.root_cbvs, D3D12_ROOT_PARAMETER_TYPE_CBV),
            (&shader.root_srvs, D3D12_ROOT_PARAMETER_TYPE_SRV),
            (&shader.root_uavs, D3D12_ROOT_PARAMETER_TYPE_UAV),
        ] {
            for &slot in slots {
                let uav = kind == D3D12_ROOT_PARAMETER_TYPE_UAV;
                let tabled = if uav {
                    !(slot == SLOT_FAULTS || slot == emit::sites::SLOT_RT_COUNTS
                        || slot == 254 || emit::sites::is_rtas_slot(slot))
                } else {
                    kind == D3D12_ROOT_PARAMETER_TYPE_SRV && slot == SLOT_TABLES
                };
                if tabled {
                    ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                        RangeType: if uav { D3D12_DESCRIPTOR_RANGE_TYPE_UAV } else { D3D12_DESCRIPTOR_RANGE_TYPE_SRV },
                        NumDescriptors: 1, BaseShaderRegister: u32::from(slot), RegisterSpace: ROOT_CBV_SPACE,
                        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                        OffsetInDescriptorsFromTableStart: 0,
                    }));
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 { DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: 1, pDescriptorRanges: &**ranges.last().unwrap(),
                        }},
                        ShaderVisibility: visibility,
                    });
                } else {
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: kind,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 { Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                            ShaderRegister: u32::from(slot), RegisterSpace: ROOT_CBV_SPACE,
                            Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                        }},
                        ShaderVisibility: visibility,
                    });
                }
            }
        }
        for (n, sampler) in shader.static_samplers.iter().enumerate() {
            samplers.push(D3D12_STATIC_SAMPLER_DESC {
                Filter: D3D12_FILTER(sampler.filter as i32),
                AddressU: D3D12_TEXTURE_ADDRESS_MODE(sampler.address[0] as i32),
                AddressV: D3D12_TEXTURE_ADDRESS_MODE(sampler.address[1] as i32),
                AddressW: D3D12_TEXTURE_ADDRESS_MODE(sampler.address[2] as i32),
                MipLODBias: sampler.mip_lod_bias, MaxAnisotropy: sampler.max_anisotropy,
                ComparisonFunc: D3D12_COMPARISON_FUNC(sampler.comparison as i32),
                BorderColor: D3D12_STATIC_BORDER_COLOR(sampler.border as i32),
                MinLOD: sampler.min_lod, MaxLOD: sampler.max_lod,
                ShaderRegister: n as u32, RegisterSpace: SAMPLER_SPACE, ShaderVisibility: visibility,
            });
        }
    }
    let input = if compute { D3D12_ROOT_SIGNATURE_FLAG_NONE } else { D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT };
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 { Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
            NumParameters: params.len() as u32, pParameters: params.as_ptr(),
            NumStaticSamplers: samplers.len() as u32, pStaticSamplers: samplers.as_ptr(),
            Flags: input | D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED,
        }},
    };
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut errors)).map_err(|e| {
            let detail = errors.as_ref().map(|blob| {
                String::from_utf8_lossy(std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize())).into_owned()
            }).unwrap_or_default();
            format!("{e}: {detail}")
        })?;
        let blob = blob.ok_or("no root signature blob")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize());
        host.device.CreateRootSignature(0, bytes).map_err(|e| e.to_string())
    }
}

fn pipeline(host: &Host, shader: &HostShader) -> Result<(), String> {
    match shader.stage {
        HwStage::Cs => {
            let root = runtime_root(host, &[(shader, D3D12_SHADER_VISIBILITY_ALL)], true)?;
            host.compute_pipeline_with(&root, &shader.dxil).map(|_| ())
        }
        HwStage::Vs => {
            let ps = host::stub_ps();
            let root = runtime_root(host, &[(shader, D3D12_SHADER_VISIBILITY_VERTEX), (&ps, D3D12_SHADER_VISIBILITY_PIXEL)], false)?;
            host.pipeline_with(&root, &shader.dxil, &ps.dxil).map(|_| ())
        }
        HwStage::Ps => {
            let vs = host::stub_vs(shader)?;
            let root = runtime_root(host, &[(&vs, D3D12_SHADER_VISIBILITY_VERTEX), (shader, D3D12_SHADER_VISIBILITY_PIXEL)], false)?;
            host.pipeline_with(&root, &vs.dxil, &shader.dxil).map(|_| ())
        }
        HwStage::Ms => {
            let ps = host::stub_ps();
            let root = runtime_root(host, &[(shader, D3D12_SHADER_VISIBILITY_MESH), (&ps, D3D12_SHADER_VISIBILITY_PIXEL)], false)?;
            host.mesh_pipeline_with(&root, &shader.dxil, &ps.dxil).map(|_| ())
        }
        _ => Err("unsupported stage".to_owned()),
    }
}

#[derive(Default)]
struct Metrics {
    instructions: usize,
    selects: usize,
    phis: usize,
    barriers: usize,
    cbuffer: usize,
    raw: usize,
    root_loads: [usize; 3],
}

fn metrics(dxil: &[u8], executable: &Path) -> Result<Metrics, String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!("larp-offline-{}-{}.dxil", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::write(&path, dxil).map_err(|e| e.to_string())?;
    let result = Command::new(executable).arg("-dumpbin").arg(&path).output().map_err(|e| e.to_string());
    let _ = fs::remove_file(path);
    let output = result?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let mut m = Metrics::default();
    let mut handles = HashMap::<String, usize>::new();
    let mut body = false;
    for line in String::from_utf8_lossy(&output.stdout).lines().map(str::trim) {
        if line.starts_with("define ") && line.contains("@main(") { body = true; continue; }
        if body && line == "}" { body = false; }
        if !body || line.is_empty() || line.starts_with(';') || line.ends_with(':') { continue; }
        m.instructions += 1;
        m.selects += usize::from(line.contains(" = select "));
        m.phis += usize::from(line.contains(" = phi "));
        m.barriers += usize::from(line.contains("@dx.op.barrier"));
        m.cbuffer += usize::from(line.contains("@dx.op.cbufferLoadLegacy"));
        m.raw += usize::from(line.contains("@dx.op.rawBufferLoad"));
        let result = line.split_once(" = ").map(|(result, _)| result);
        if line.contains("@dx.op.createHandleFromBinding") {
            if let (Some(result), Some(binding)) = (result, line.split("ResBind { ").nth(1).and_then(|s| s.split(" }").next())) {
                let fields: Vec<_> = binding.split(", ").collect();
                if fields.len() == 4 && fields[2] == "i32 1" && fields[3] == "i8 0" {
                    if let Some(slot) = fields[0].strip_prefix("i32 ").and_then(|s| s.parse::<usize>().ok())
                        && (252..=255).contains(&slot) && slot != 254
                    {
                        handles.insert(result.to_owned(), if slot == 255 { 2 } else { slot - 252 });
                    }
                }
            }
        } else if line.contains("@dx.op.annotateHandle") {
            if let (Some(result), Some(source)) = (result, line.split(", %dx.types.Handle ").nth(1).and_then(|s| s.split([',', ' ']).next()))
                && let Some(&slot) = handles.get(source)
            {
                handles.insert(result.to_owned(), slot);
            }
        } else if line.contains("@dx.op.rawBufferLoad") {
            if let Some(source) = line.split(", %dx.types.Handle ").nth(1).and_then(|s| s.split([',', ' ']).next())
                && let Some(&slot) = handles.get(source)
            {
                m.root_loads[slot] += 1;
            }
        }
    }
    Ok(m)
}

fn eligible_baseline(status: Option<&str>) -> bool {
    status.is_none_or(|status| status == "ok")
}

fn resume_status(status: &str, continue_baseline: bool) -> bool {
    matches!(status, "ok" | "translation")
        || continue_baseline && matches!(status, "validation" | "budget" | "pso" | "stage" | "metrics" | "panic")
}

#[test]
#[ignore = "offline native resource declaration census"]
fn offline_resource_declarations() {
    let source = std::env::var_os("LARP_CORPUS_FILE").expect("LARP_CORPUS_FILE");
    let output = std::env::var_os("LARP_CORPUS_RESOURCE_TSV").expect("LARP_CORPUS_RESOURCE_TSV");
    let (records, total, skipped, _) = corpus(Path::new(&source), None).expect("read corpus");
    let mut out = std::io::BufWriter::new(fs::File::create(output).expect("resource report"));
    writeln!(out, "hash\tstage\tdeclarations\tstatus").unwrap();
    let mut failures = 0;
    for record in &records {
        let count = larp_shader::Container::parse(&record.bytes).ok()
            .and_then(|c| c.part(FourCC::DXIL).and_then(|part| larp_shader::native_programs(part.data).ok()))
            .and_then(|programs| programs.into_iter().find(|p| match p.stage {
                HwStage::Vs => record.stage == 0, HwStage::Ps => record.stage == 1,
                HwStage::Cs => record.stage == 5, HwStage::Ms => record.stage == 7, _ => false,
            }).map(|p| p.used.len()));
        match count {
            Some(count) => writeln!(out, "{}\t{}\t{count}\tok", record.hash, record.stage).unwrap(),
            _ => {
                failures += 1;
                writeln!(out, "{}\t{}\t0\tunavailable", record.hash, record.stage).unwrap();
            }
        }
    }
    out.flush().unwrap();
    eprintln!("records={total} skipped={skipped} selected={} unavailable={failures}", records.len());
}

#[test]
fn baseline_failure_resume_policy() {
    assert!(eligible_baseline(None));
    assert!(eligible_baseline(Some("ok")));
    assert!(!eligible_baseline(Some("validation")));
    assert!(resume_status("validation", true));
    assert!(!resume_status("validation", false));
    assert!(!resume_status("unknown", true));
}

#[test]
#[ignore = "offline corpus validation and driver pipeline creation"]
fn offline_corpus() {
    let source = std::env::var_os("LARP_CORPUS_FILE").expect("LARP_CORPUS_FILE");
    let filter = std::env::var_os("LARP_CORPUS_FILTER_DIR");
    let (records, total, skipped, selected_skipped) = corpus(Path::new(&source), filter.as_deref().map(Path::new)).expect("read corpus");
    eprintln!("corpus_total={total} dxil={} non_dxil_skipped={skipped} selected_dxil={} selected_non_dxil_skipped={selected_skipped}", total - skipped, records.len());
    let continue_baseline = std::env::var("LARP_CORPUS_CONTINUE_BASELINE").as_deref() == Ok("1")
        && std::env::var_os("LARP_CORPUS_BASELINE").is_none();
    let resumed = std::env::var_os("LARP_CORPUS_RESUME").map(|path| {
        let text = fs::read_to_string(path).expect("read prior results");
        text.lines().skip(1).filter_map(|line| {
            let mut fields = line.split('\t');
            let hash = fields.next()?;
            let _stage = fields.next()?;
            let status = fields.next()?;
            resume_status(status, continue_baseline).then(|| (hash.to_owned(), line.to_owned()))
        }).collect::<HashMap<_, _>>()
    }).unwrap_or_default();
    let output = std::env::var_os("LARP_CORPUS_RESULTS").expect("LARP_CORPUS_RESULTS");
    let mut out = BufWriter::new(File::create(output).expect("create results"));
    writeln!(out, "hash\tstage\tstatus\tdwords\tt252_bound\tt253_bound\tinst\tselect\tphi\tbarrier\tcbuffer\traw\tt252_load\tt253_load\tt255_load\terror").unwrap();
    let baseline = std::env::var_os("LARP_CORPUS_BASELINE").map(|path| {
        let text = fs::read_to_string(path).expect("read baseline results");
        text.lines().skip(1).filter_map(|line| {
            let mut fields = line.split('\t');
            let hash = fields.next()?;
            let _stage = fields.next()?;
            let status = fields.next()?;
            Some((hash.to_owned(), status.to_owned()))
        }).collect::<HashMap<_, _>>()
    });
    let limit = std::env::var("LARP_CORPUS_LIMIT").ok().and_then(|s| s.parse().ok()).unwrap_or(records.len());
    let start_index = std::env::var("LARP_CORPUS_START").ok().and_then(|s| s.parse().ok()).unwrap_or(0usize);
    emit::set_host_max_wave(32);
    let host = Host::new().expect("hardware device");
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("DXGI factory");
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(host.device.GetAdapterLuid()).expect("device adapter");
        let desc = adapter.GetDesc1().expect("adapter description");
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..len]);
        eprintln!("device={name} vendor={:#x} device={:#x}", desc.VendorId, desc.DeviceId);
        if let Ok(wanted) = std::env::var("LARP_OFFLINE_ADAPTER") {
            assert!(name.to_ascii_lowercase().contains(&wanted.to_ascii_lowercase()), "unexpected hardware adapter");
        }
    }
    let dxc = std::env::var_os("LARP_OFFLINE_DXC");
    let start = Instant::now();
    let mut validated = 0usize;
    let mut failures = 0usize;
    let end = records.len().min(start_index.saturating_add(limit));
    let workers = std::env::var("LARP_CORPUS_WORKERS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(6).clamp(1, 32);
    let next = AtomicUsize::new(start_index);
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel::<(usize, String, bool)>();
    let mut fatal = None;
    let mut processed = 0usize;
    let mut max_cost = HashMap::<u8, usize>::new();
    let mut reused = 0usize;
    let mut baseline_skipped = 0usize;
    for record in records.iter().skip(start_index).take(limit) {
        let prior = baseline.as_ref().map(|b| b.get(&record.hash).expect("record missing from baseline").as_str());
        if !eligible_baseline(prior) {
            baseline_skipped += 1;
            continue;
        }
        if let Some(line) = resumed.get(&record.hash) {
            let fields: Vec<_> = line.split('\t').collect();
            assert_eq!(fields.get(1).and_then(|s| s.parse::<u8>().ok()), Some(record.stage), "resumed stage mismatch");
            if let Some(baseline) = &baseline {
                let prior = baseline.get(&record.hash).expect("resumed record missing from baseline");
                assert!(prior != "ok" || fields.get(2) == Some(&"ok"), "resumed translation regression");
            }
            if fields.get(2) == Some(&"ok") {
                validated += 1;
                let cost = fields.get(3).and_then(|s| s.parse::<usize>().ok()).expect("invalid resumed root cost");
                max_cost.entry(record.stage).and_modify(|v| *v = (*v).max(cost)).or_insert(cost);
            } else {
                failures += 1;
            }
            writeln!(out, "{line}").unwrap();
            reused += 1;
        }
    }
    if !resumed.is_empty() { eprintln!("reused_results={reused}"); }
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let tx = tx.clone();
            let next = &next;
            let cancel = &cancel;
            let records = &records;
            let dxc = &dxc;
            let resumed = &resumed;
            let baseline = &baseline;
            std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn_scoped(scope, move || {
                let host = Host::new().expect("worker hardware device");
                let mut validator = Validator::load(Validator::default_path().as_deref()).expect("worker DXIL validator");
                while !cancel.load(Ordering::Relaxed) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= end { break; }
                    let record = &records[index];
                    let prior = baseline.as_ref().map(|b| b.get(&record.hash).expect("record missing from baseline").as_str());
                    if !eligible_baseline(prior) { continue; }
                    if resumed.contains_key(&record.hash) { continue; }
                    let result = std::panic::catch_unwind(|| emit::translate(&record.bytes));
                    let mut was_validated = false;
                    let row = match result {
            Ok(Ok(mut shader)) => {
                let cost = emit::root_signature_dwords(&shader);
                let budget = match shader.stage { HwStage::Cs => 60, HwStage::Ps => 34, HwStage::Vs | HwStage::Ms => 28, _ => 16 };
                let expected = match record.stage { 0 => HwStage::Vs, 1 => HwStage::Ps, 5 => HwStage::Cs, 7 => HwStage::Ms, _ => shader.stage };
                let validation = validator.validate(&mut shader.dxil);
                if validation.is_err()
                    && let Some(path) = std::env::var_os("LARP_OFFLINE_INVALID_DXIL")
                {
                    fs::write(path, &shader.dxil).expect("write rejected DXIL");
                }
                was_validated = validation.is_ok();
                let counts = dxc.as_deref().map(|path| metrics(&shader.dxil, Path::new(path))).transpose();
                let status = if let Err(e) = validation {
                    Err(("validation", e))
                } else if let Err(e) = &counts {
                    Err(("metrics", e.clone()))
                } else if shader.stage != expected {
                    Err(("stage", format!("expected {expected:?}, got {:?}", shader.stage)))
                } else if cost > budget {
                    Err(("budget", format!("{cost} > {budget}")))
                } else {
                    pipeline(&host, &shader).map_err(|e| ("pso", e))
                };
                let (status, error) = status.map_or_else(|(s, e)| (s, e), |_| ("ok", String::new()));
                let metric = match counts {
                    Ok(Some(m)) => format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", m.instructions, m.selects, m.phis, m.barriers, m.cbuffer, m.raw, m.root_loads[0], m.root_loads[1], m.root_loads[2]),
                    _ => "-\t-\t-\t-\t-\t-\t-\t-\t-".to_owned(),
                };
                format!("{status}\t{cost}\t{}\t{}\t{metric}\t{}", u8::from(shader.root_srvs.contains(&SLOT_TABLES)), u8::from(shader.root_srvs.contains(&emit::SLOT_SHIFTS)), error.replace(['\r', '\n', '\t'], " "))
            }
            Ok(Err(e)) => format!("translation\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t{}", e.to_string().replace(['\r', '\n', '\t'], " ")),
            Err(_) => "panic\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\ttranslation panicked".to_owned(),
                    };
                    if tx.send((index, row, was_validated)).is_err() { break; }
                }
            }).expect("spawn corpus worker");
        }
        drop(tx);
        for (index, row, was_validated) in rx {
            let record = &records[index];
            processed += 1;
            validated += usize::from(was_validated);
            failures += usize::from(!row.starts_with("ok\t"));
            writeln!(out, "{}\t{}\t{}", record.hash, record.stage, row).unwrap();
            if row.starts_with("ok\t") {
                if let Some(cost) = row.split('\t').nth(1).and_then(|s| s.parse::<usize>().ok()) {
                    max_cost.entry(record.stage).and_modify(|v| *v = (*v).max(cost)).or_insert(cost);
                }
            }
            let regression = baseline.as_ref().is_some_and(|baseline| {
                let prior = baseline.get(&record.hash).expect("record missing from baseline");
                prior == "ok" && !row.starts_with("ok\t")
            });
            if regression || !continue_baseline && ["validation\t", "budget\t", "pso\t", "stage\t", "metrics\t", "panic\t"].iter().any(|status| row.starts_with(status)) {
                cancel.store(true, Ordering::Relaxed);
                fatal.get_or_insert_with(|| format!("{} at record {}: {}", if regression { "regression" } else { "offline check failed" }, index + 1, row));
            }
            if processed % 100 == 0 {
                out.flush().unwrap();
                eprintln!("processed={processed} validated={validated} failures={failures} elapsed={:.1}s", start.elapsed().as_secs_f64());
            }
        }
    });
    out.flush().unwrap();
    let graphics = max_cost.get(&0).copied().unwrap_or(0).max(max_cost.get(&7).copied().unwrap_or(0));
    let pixel = max_cost.get(&1).copied().unwrap_or(0);
    eprintln!("selected_dxil={} processed={} reused={reused} baseline_skipped={baseline_skipped} validated={validated} failures={failures} root_max={max_cost:?} graphics_pair_max={} elapsed={:.1}s", records.len(), processed + reused, graphics + pixel, start.elapsed().as_secs_f64());
    if !continue_baseline {
        assert!(graphics + pixel <= 64, "paired graphics root signature overflow");
    }
    if let Some(error) = fatal { panic!("{error}"); }
}
