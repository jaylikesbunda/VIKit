#![cfg(all(windows, feature = "host"))]

#[path = "offline.rs"]
mod offline;

use larp_shader::emit::{self, HostShader};
use larp_shader::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

fn synthetic_shader() -> Result<HostShader, String> {
    let simple: [u32; 7] = [
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x7e04_0300,
        0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let fast_fp: [u32; 9] = [
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x7e04_0300,
        0x1004_04ff, 0x3e00_0000, 0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let guarded: [u32; 19] = [
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x7e04_0300,
        0x3606_0081, 0x7d84_0680, 0xbe84_3c6a,
        0x4a04_0481, 0x4a04_0481, 0x4a04_0481, 0x4a04_0481,
        0x4a04_0481, 0x4a04_0481, 0x4a04_0481, 0x4a04_0481,
        0xbefe_0304, 0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let alternate: [u32; 28] = [
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x7e04_0300,
        0x3606_0081, 0x7d84_0680, 0xbe84_3c6a,
        0x4a04_0481, 0x4a04_0481, 0x4a04_0481, 0x4a04_0481,
        0x4a04_0481, 0x4a04_0481, 0x4a04_0481, 0x4a04_0481,
        0x8a7e_6a04,
        0x4a04_0482, 0x4a04_0482, 0x4a04_0482, 0x4a04_0482,
        0x4a04_0482, 0x4a04_0482, 0x4a04_0482, 0x4a04_0482,
        0xbefe_0304, 0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let guarded_memory: [u32; 18] = [
        0xbe82_0380, 0xbe83_0380, 0xbe86_0380, 0xbe87_0380,
        0x3402_0082, 0x7e04_0300, 0x3606_0081, 0x7d84_0680, 0xbe88_3c6a,
        0xe030_1000, 0x8001_0401, 0xe030_1004, 0x8001_0501, 0x4a04_0b04,
        0xbefe_0308, 0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let table: [u32; 12] = [
        0xbe82_0380, 0xbe83_0380, 0xbe85_0380, 0xf408_0202, 0xfa00_0000,
        0x3402_0082, 0xe030_1000, 0x8002_0201, 0xbf8c_3f70,
        0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let table_uav: [u32; 8] = [
        0xbe85_0380, 0xf408_0202, 0xfa00_0000, 0x3402_0082,
        0x4a04_0081, 0xe070_1000, 0x8002_0201, 0xbf81_0000,
    ];
    let table_mixed: [u32; 16] = [
        0xbe82_0380, 0xbe83_0380, 0xbe85_0380,
        0xf408_0202, 0xfa00_0000, 0x8707_bf06, 0xf408_0302, 0x0e00_0000,
        0x3402_0082, 0xe030_1000, 0x8002_0201,
        0xe030_1004, 0x8003_0301, 0xbf8c_3f70, 0x4a04_0702, 0xe070_1000,
    ];
    let mut table_mixed_code = table_mixed.to_vec();
    table_mixed_code.extend([0x8000_0201, 0xbf81_0000]);
    let lds_exchange: [u32; 17] = [
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x3a06_0081, 0x3406_0682,
        0xd760_000a, 0x0001_4100,
        0xd834_0000, 0x0000_0001, 0xbf8a_0000, 0xd8d8_0000, 0x0200_0003,
        0x4a04_040a, 0xbf8a_0000, 0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let lds_stress: &[u32] = &[
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x3a06_0081, 0x3406_0682,
        0x7e08_0300, 0x360c_0081, 0x7d84_0c80, 0xbe88_246a, 0xbf88_0001,
        0x4a08_0885, 0xbefe_0408, 0xd760_000a, 0x0001_4100,
        0xd834_0000, 0x0000_0401, 0xbf8a_0000, 0xd8d8_0000, 0x0500_0003,
        0x7e04_0304, 0x360c_0081, 0x7d8a_0c80, 0xbe88_246a, 0xbf88_0001,
        0x4a04_0505, 0xbefe_0408, 0xbf8a_0000,
        0xd834_0000, 0x0000_0201, 0xbf8a_0000,
        0x3a06_0082, 0x3806_0681, 0x3406_0682, 0xd8d8_0000, 0x0500_0003,
        0x360c_0082, 0x7d8a_0c80, 0xbe88_246a, 0xbf88_0001,
        0x4a04_0505, 0xbefe_0408, 0xbf8a_0000, 0x4a04_040a,
        0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let case = std::env::var("LARP_GPU_CASE").unwrap_or_default();
    let lds = matches!(case.as_str(), "lds" | "lds-stress" | "lds-bench" | "lds-heavy");
    let wave_loop = case == "wave-loop";
    let guard_bench = case == "guard-bench";
    let guard_else_bench = case == "guard-else-bench";
    let group = std::env::var("LARP_GPU_GROUP").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(64);
    if lds && ![64, 128, 256, 512, 1024].contains(&group) { return Err("invalid group size".to_owned()); }
    let guard = matches!(case.as_str(), "guard" | "alternate" | "guard-memory" | "guard-bench" | "guard-else-bench" | "sdwa");
    let memory = case == "guard-memory";
    let table_case = matches!(case.as_str(), "table" | "table-fixed" | "table-wrap" | "table-bench" | "table-uav" | "table-mixed");
    let heap_case = matches!(case.as_str(), "heap" | "heap-fixed" | "heap-wrap" | "heap-bench" | "heap-typed");
    let mut heap = table;
    heap[4] = 0xfa00_0020;
    let heap_typed: [u32; 11] = [
        0xbe82_0380, 0xbe83_0380, 0xbe85_0380, 0xf408_0202, 0xfa00_0020,
        0x3402_0082, 0xe200_2000, 0x8002_0200, 0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ];
    let mut fixed_offset = vec![
        0xbe82_0380, 0xbe83_0380, 0xbe85_0380, 0xf408_0202,
        if heap_case { 0xfa00_0020 } else { 0xfa00_0000 }, 0x3402_0082,
    ];
    if case.ends_with("-wrap") {
        fixed_offset.extend([0x4a06_02ff, 0xffff_fffc]);
    } else {
        let offset = std::env::var("LARP_GPU_OFFSET").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        fixed_offset.extend([0x7e06_02ff, offset]);
    }
    fixed_offset.extend([0xe030_1000, 0x8002_0203, 0xbf8c_3f70, 0xe070_1000, 0x8000_0201, 0xbf81_0000]);
    let mut table_bench = vec![
        0xbe82_0380, 0xbe83_0380, 0xbe85_0380, 0x8f06_8606, 0x4a00_0006,
        0x3402_0082, 0x3606_02ff, 8188, 0x7e08_0280,
    ];
    for descriptor in 0..26u32 {
        table_bench.extend([
            0xf408_0202, 0xfa00_0000 | descriptor * 32,
            0xe030_1000, 0x8002_0203,
            0x4a08_0902, 0x3606_04ff, 8188,
        ]);
    }
    table_bench.extend([0xe070_1000, 0x8000_0401, 0xbf81_0000]);
    let mut heap_bench = vec![
        0xbe82_0380, 0xbe83_0380, 0xbe85_0380, 0x8f06_8606, 0x4a00_0006,
        0x3402_0082, 0x3606_00ff, 2047, 0x7e08_0280,
    ];
    for descriptor in 1..=57u32 {
        heap_bench.extend([
            0xf408_0202, 0xfa00_0000 | descriptor * 32,
            0xe030_2000, 0x8002_0203,
            0x4a08_0902, 0x3606_04ff, 2047,
        ]);
    }
    heap_bench.extend([0xe070_1000, 0x8000_0401, 0xbf81_0000]);
    let mut guarded_sdwa = vec![
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x7e04_0300,
        0x3606_0081, 0x7d84_0680, 0xbe84_3c6a,
    ];
    for _ in 0..8 {
        guarded_sdwa.extend([0x7e04_02f9, 0x0606_1100]);
    }
    guarded_sdwa.extend([0xbefe_0304, 0xe070_1000, 0x8000_0201, 0xbf81_0000]);
    let mut guarded_bench = vec![
        0xbe82_0380, 0xbe83_0380, 0x8f04_8604, 0x4a00_0004,
        0x3402_0082, 0x7e04_0300, 0x3606_0081, 0x7d84_0680, 0xbe88_3c6a,
    ];
    guarded_bench.extend(std::iter::repeat_n(0x4a04_0481, 256));
    guarded_bench.extend([0xbefe_0308, 0xe070_1000, 0x8000_0201, 0xbf81_0000]);
    let rounds = std::env::var("LARP_GPU_ROUNDS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(64);
    if rounds == 0 || rounds > 256 { return Err("invalid benchmark rounds".to_owned()); }
    let mut guarded_else_bench = vec![
        0xbe82_0380, 0xbe83_0380, 0x8f04_8604, 0x4a00_0004,
        0x3402_0082, 0x7e04_0300, 0x3606_0081, 0x7d84_0680, 0xbe88_3c6a,
    ];
    for arm in 0..2 {
        for _ in 0..rounds {
            guarded_else_bench.extend([
                0x3406_048d, 0x3a04_0503, 0x2c06_0491, 0x3a04_0503,
                0x3406_0485, 0x3a04_0503,
            ]);
            if arm == 1 { guarded_else_bench.push(0x3a04_0482); }
        }
        if arm == 0 { guarded_else_bench.push(0x8a7e_6a08); }
    }
    guarded_else_bench.extend([0xbefe_0308, 0xe070_1000, 0x8000_0201, 0xbf81_0000]);
    let mut lds_heavy = vec![
        0xbe82_0380, 0xbe83_0380,
        0x8f04_0004 | ((128 + group.trailing_zeros()) << 8),
        0x4a02_0004, 0x3402_0282, 0x3406_0082, 0x7e08_0300, 0xbe8b_0380,
    ];
    for lane in 0..8u32 {
        lds_heavy.extend([0xd760_000a, 0x100 | ((128 + lane) << 9), 0x800b_0a0b]);
    }
    lds_heavy.push(0x4a08_080b);
    for _ in 0..rounds {
        lds_heavy.extend([
            0x360c_0081, 0x7d8a_0c80, 0xbe88_246a, 0xbf88_0001,
            0x4a08_0885, 0xbefe_0408,
            0xd834_0000, 0x0000_0403, 0xbf8a_0000,
            0x3a0a_0081, 0x340a_0a82, 0xd8d8_0000, 0x0600_0005,
            0x4a08_0906, 0x3a08_0900, 0xbf8a_0000,
        ]);
    }
    lds_heavy.extend([0xe070_1000, 0x8000_0401, 0xbf81_0000]);
    let mut wave_loop_code = vec![
        0xbe82_0380, 0xbe83_0380, 0x3402_0082, 0x7e04_0300,
        0xbe86_0380, 0xbe8b_0380,
    ];
    for lane in 0..7u32 {
        wave_loop_code.extend([0xd760_000a, 0x100 | ((128 + lane) << 9), 0x800b_0a0b]);
    }
    wave_loop_code.extend([
        0x3606_0081, 0x7d84_0680, 0xbe88_246a, 0xbf88_0001,
        0x4a04_0485, 0xbefe_0408,
        0xd760_000a, 0x0000_0d02,
        0x800b_0a0b, 0x8006_8206, 0xbf0a_c006, 0xbf85_fff4,
        0x4a04_040b,
        0x7e06_026a, 0x7e08_026b, 0x4a04_0503, 0x4a04_0504,
        0xe070_1000, 0x8000_0201, 0xbf81_0000,
    ]);
    let words = match case.as_str() {
        "guard" => &guarded[..],
        "alternate" => &alternate[..],
        "guard-memory" => &guarded_memory[..],
        "table" => &table[..],
        "table-uav" => &table_uav[..],
        "table-mixed" => &table_mixed_code[..],
        "table-bench" => &table_bench[..],
        "heap" => &heap[..],
        "heap-typed" => &heap_typed[..],
        "heap-bench" => &heap_bench[..],
        "table-fixed" | "table-wrap" | "heap-fixed" | "heap-wrap" => &fixed_offset[..],
        "guard-bench" => &guarded_bench[..],
        "guard-else-bench" => &guarded_else_bench[..],
        "sdwa" => &guarded_sdwa[..],
        "lds" => &lds_exchange[..],
        "lds-stress" => lds_stress,
        "lds-bench" => lds_stress,
        "lds-heavy" => &lds_heavy[..],
        "wave-loop" => &wave_loop_code[..],
        "fast-fp" => &fast_fp[..],
        _ => &simple[..],
    };
    let code: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut layout = vec![RootParam {
        root: RootType::Descriptor, table_offset_dwords: 0, sgprs: 2,
        base_register: 0, user_data: 0, slot: 0,
    }];
    let mut used = vec![UsedResource {
        kind: ResourceType::Uav, root: RootType::Descriptor, table_offset_dwords: 0,
        lower_bound: 0, stride: 1, dwords: 4, user_data: 0, slot: 0,
    }];
    if memory {
        layout.push(RootParam {
            root: RootType::Descriptor, table_offset_dwords: 0, sgprs: 2,
            base_register: 0, user_data: 4, slot: 1,
        });
        used.push(UsedResource {
            kind: ResourceType::Srv, root: RootType::Descriptor, table_offset_dwords: 0,
            lower_bound: 0, stride: 1, dwords: 4, user_data: 4, slot: 1,
        });
    }
    if table_case || heap_case {
        let root = if table_case { RootType::Table } else { RootType::ResourceHeap };
        layout.push(RootParam {
            root, table_offset_dwords: 0, sgprs: 1,
            base_register: 0, user_data: 4, slot: 2,
        });
        used.push(UsedResource {
            kind: if case == "table-uav" { ResourceType::Uav } else { ResourceType::Srv }, root, table_offset_dwords: 0,
            lower_bound: 0, stride: 1, dwords: if case == "table-bench" { 26 * 8 } else { 4 }, user_data: 4, slot: 2,
        });
    }
    if case == "table-mixed" {
        layout.push(RootParam {
            root: RootType::Constants, table_offset_dwords: 0, sgprs: 1,
            base_register: 0, user_data: 6, slot: 3,
        });
    }
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: lds || wave_loop,
        vgprs: if matches!(case.as_str(), "lds-stress" | "lds-bench" | "lds-heavy") { 7 } else if memory { 6 } else if matches!(case.as_str(), "table-bench" | "heap-bench" | "wave-loop") { 5 } else if guard || lds || case.ends_with("-fixed") || case.ends_with("-wrap") || case == "table-mixed" { 4 } else { 3 },
        layout,
        used,
        io: StageIo::Cs(ComputeIo {
            rsrc2: if matches!(case.as_str(), "table-bench" | "heap-bench") { 12 | (1 << 7) } else if case == "table-mixed" { 14 } else if memory { 12 } else if table_case || heap_case { 10 } else if case == "lds-heavy" { 8 | (1 << 7) | (8 << 15) } else if lds { 4 | (8 << 15) } else if guard_bench || guard_else_bench { 8 | (1 << 7) } else { 4 },
            threads: [if lds { group } else { 64 }, 1, 1],
        }),
        code,
    };
    let program = larp_shader::ir::build(&native.code, native.wave64, native.vgprs).map_err(|e| e.to_string())?;
    let structured = larp_shader::structure::structure(&program).map_err(|e| e.to_string())?;
    let io = larp_shader::io::raise(&program, &native).map_err(|e| e.to_string())?;
    let resources = larp_shader::resource::track(&program, &native.layout, native.stage, Some(&structured)).map_err(|e| e.to_string())?;
    if std::env::var_os("LARP_GPU_RESOURCE_REPORT").is_some() {
        eprintln!("layout={:?} used={:?} resources={resources:?}", native.layout, native.used);
    }
    let mut bytes = [0u8; 32];
    bytes[..4].copy_from_slice(b"DXBC");
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[24..28].copy_from_slice(&32u32.to_le_bytes());
    let container = larp_shader::Container::parse(&bytes).map_err(|e| e.to_string())?;
    emit::set_host_max_wave(32);
    emit::emit(&container, &native, &program, &structured, &io, &resources).map_err(|e| e.to_string())
}

#[test]
#[ignore = "offline DXIL validation and disassembly"]
fn fast_fp_synthetic_validates() {
    assert_eq!(std::env::var("LARP_GPU_CASE").as_deref(), Ok("fast-fp"));
    let mut shader = synthetic_shader().expect("translate float shader");
    let mut validator = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()).unwrap();
    validator.validate(&mut shader.dxil).expect("validate float shader");
    if std::env::var("LARP_FAST_FP").as_deref() == Ok("1") {
        let dxc = std::env::var_os("LARP_OFFLINE_DXC").expect("LARP_OFFLINE_DXC");
        let path = std::env::temp_dir().join(format!("larp-fast-fp-{}.dxil", std::process::id()));
        std::fs::write(&path, &shader.dxil).unwrap();
        let output = std::process::Command::new(dxc).arg("-dumpbin").arg(&path).output().expect("disassemble DXIL");
        let _ = std::fs::remove_file(path);
        assert!(output.status.success(), "DXIL disassembly failed: {}", String::from_utf8_lossy(&output.stderr));
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains("fmul fast"), "no fast multiplication in DXIL: {text}");
    }
}

#[test]
#[ignore = "offline synthetic shader validation"]
fn synthetic_shader_validates() {
    let mut shader = synthetic_shader().expect("translate synthetic shader");
    let mut validator = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()).unwrap();
    validator.validate(&mut shader.dxil).expect("validate synthetic shader");
    assert!(shader.root_uavs.contains(&0));
}

fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, bytes: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
    let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: bytes, Height: 1, DepthOrArraySize: 1,
        MipLevels: 1, Format: DXGI_FORMAT_UNKNOWN, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, Flags: flags, ..Default::default()
    };
    let mut resource = None;
    unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut resource) }.expect("buffer");
    resource.expect("buffer object")
}

fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before, StateAfter: after,
            }),
        },
    }
}

fn uav_barrier(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
            }),
        },
    }
}

fn device_messages(device: &ID3D12Device) {
    let Ok(queue) = device.cast::<ID3D12InfoQueue>() else { return };
    unsafe {
        for i in 0..queue.GetNumStoredMessages() {
            let mut size = 0;
            if queue.GetMessage(i, None, &mut size).is_err() || size == 0 { continue; }
            let mut data = vec![0u64; size.div_ceil(8)];
            let message = data.as_mut_ptr().cast::<D3D12_MESSAGE>();
            if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                let message = &*message;
                let text = std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength);
                eprintln!("D3D12 severity {}: {}", message.Severity.0, String::from_utf8_lossy(text));
            }
        }
    }
}

fn run_compute(shader: &HostShader, count: usize) -> (Vec<u32>, Vec<f64>) {
    let host = emit::host::Host::new().expect("D3D12 device");
    let device = &host.device;
    assert!(shader.root_cbvs.is_empty());
    assert!(shader.root_srvs.iter().all(|&slot| matches!(slot, 1 | emit::SLOT_TABLES | emit::SLOT_SHIFTS | emit::SLOT_STRIDES)));
    let table_uav = std::env::var("LARP_GPU_CASE").as_deref() == Ok("table-uav");
    if table_uav { assert!(shader.root_uavs.is_empty()); } else { assert_eq!(shader.root_uavs, [0]); }
    let root = offline::runtime_root(&host, &[(shader, D3D12_SHADER_VISIBILITY_ALL)], true).expect("root signature");
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
    unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut options).cast(), size_of_val(&options) as u32).expect("wave options");
    }
    eprintln!("device_wave_range={}..{}", options.WaveLaneCountMin, options.WaveLaneCountMax);
    let pso = host.compute_pipeline_with(&root, &shader.dxil).unwrap_or_else(|error| {
        device_messages(device);
        panic!("compute PSO: {error}")
    });
    let replacement = if std::env::var("LARP_GPU_REPLACEMENT").as_deref() == Ok("1") {
        assert_eq!(std::env::var("LARP_GPU_CASE").as_deref(), Ok("heap-typed"));
        assert_eq!(std::env::var("LARP_PACKED_HEAP_SHIFTS").as_deref(), Ok("1"));
        let base = std::env::temp_dir().join(format!("larp-offline-replacement-{}", std::process::id()));
        let source = base.with_extension("hlsl");
        let output = base.with_extension("dxil");
        std::fs::write(&source, "ByteAddressBuffer legacy : register(t255, space1); RWByteAddressBuffer output : register(u0, space1); [numthreads(64,1,1)] void main(uint3 id : SV_DispatchThreadID) { output.Store((id.x + 64) * 4, legacy.Load(4)); }").expect("replacement source");
        let compiler = std::env::var_os("LARP_OFFLINE_DXC").expect("LARP_OFFLINE_DXC");
        let result = std::process::Command::new(&compiler).args(["-T", "cs_6_6", "-E", "main", "-Fo"]).arg(&output).arg(&source).output().expect("compile replacement");
        let _ = std::fs::remove_file(source);
        assert!(result.status.success(), "replacement compilation: {}", String::from_utf8_lossy(&result.stderr));
        let mut replacement = shader.clone();
        replacement.dxil = std::fs::read(&output).expect("replacement DXIL");
        let _ = std::fs::remove_file(output);
        replacement.user_data.clear();
        replacement.root_cbvs.clear();
        replacement.root_srvs = vec![emit::SLOT_STRIDES];
        replacement.root_uavs = vec![0];
        replacement.static_samplers.clear();
        let validator_path = std::path::PathBuf::from(compiler).with_file_name("dxil.dll");
        let mut validator = emit::validator::Validator::load(Some(&validator_path)).unwrap();
        validator.validate(&mut replacement.dxil).expect("replacement validation");
        let replacement_root = offline::runtime_root(&host, &[(&replacement, D3D12_SHADER_VISIBILITY_ALL)], true).expect("replacement root");
        let replacement_pso = host.compute_pipeline_with(&replacement_root, &replacement.dxil).expect("replacement PSO");
        Some((replacement_root, replacement_pso))
    } else { None };
    let bytes = (count * 4) as u64;
    let output = buffer(device, D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
    let input = buffer(device, D3D12_HEAP_TYPE_UPLOAD, 8192, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    let table_data = buffer(device, D3D12_HEAP_TYPE_UPLOAD, 256, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    let stride_data = buffer(device, D3D12_HEAP_TYPE_UPLOAD, 256, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    let legacy_stride_data = buffer(device, D3D12_HEAP_TYPE_UPLOAD, 256, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    let shift_data = buffer(device, D3D12_HEAP_TYPE_UPLOAD, 256, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    let readback = buffer(device, D3D12_HEAP_TYPE_READBACK, bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    let stamps = buffer(device, D3D12_HEAP_TYPE_READBACK, 60 * 8, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    unsafe {
        let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 59,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
        }).expect("view heap");
        let samplers: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, NumDescriptors: 1,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
        }).expect("sampler heap");
        let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS, ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Buffer: D3D12_BUFFER_UAV {
                FirstElement: 0, NumElements: count as u32, StructureByteStride: 0,
                CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW,
            }},
        };
        let increment = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart();
        let gpu = heap.GetGPUDescriptorHandleForHeapStart();
        let table_oob = std::env::var("LARP_GPU_TABLE_OOB").as_deref() == Ok("1");
        assert!(!table_oob || std::env::var("LARP_GPU_CASE").as_deref() == Ok("table-mixed"));
        let output_slot = if table_oob { 57 } else { 0 };
        device.CreateUnorderedAccessView(&output, None::<&ID3D12Resource>, Some(&uav), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + output_slot * increment });
        let typed = std::env::var("LARP_GPU_CASE").as_deref() == Ok("heap-typed");
        let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: if typed { DXGI_FORMAT_R32G32B32A32_FLOAT } else { DXGI_FORMAT_R32_TYPELESS },
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Buffer: D3D12_BUFFER_SRV {
                FirstElement: 0, NumElements: if typed { 512 } else { 2048 }, StructureByteStride: 0,
                Flags: if typed { D3D12_BUFFER_SRV_FLAG_NONE } else { D3D12_BUFFER_SRV_FLAG_RAW },
            }},
        };
        if table_oob {
            device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&srv), cpu);
        }
        for index in 1..if table_oob { 57 } else { 58 } {
            let input_handle = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + index * increment };
            if std::env::var("LARP_GPU_NULL").as_deref() == Ok("1") {
                device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&srv), input_handle);
            } else {
                device.CreateShaderResourceView(&input, Some(&srv), input_handle);
            }
        }
        let table_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Buffer: D3D12_BUFFER_SRV {
                FirstElement: 0, NumElements: if table_oob { 1 } else { 64 }, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW,
            }},
            ..srv
        };
        device.CreateShaderResourceView(&table_data, Some(&table_srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + 58 * increment });
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
        }).expect("queue");
        let frequency = queue.GetTimestampFrequency().expect("timestamp frequency") as f64;
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, &pso).expect("command list");
        let mut query: Option<ID3D12QueryHeap> = None;
        device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 60, NodeMask: 0,
        }, &mut query).expect("timestamp query heap");
        let query = query.expect("query heap object");
        let mut input_ptr = std::ptr::null_mut();
        input.Map(0, None, Some(&mut input_ptr)).expect("map input");
        let typed_negative = std::env::var("LARP_GPU_TYPED_NEGATIVE").as_deref() == Ok("1");
        for i in 0..2048 {
            let value = if typed && typed_negative { 0x3f80_8001 }
                else if typed { 0x3f80_0001 } else { (i as u32) * 3 + 1 };
            input_ptr.cast::<u32>().add(i).write(value);
        }
        input.Unmap(0, None);
        let shift = std::env::var("LARP_GPU_SHIFT").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        assert!([0, 4, 8, 12].contains(&shift));
        let in_heap = std::env::var("LARP_GPU_IN_HEAP").as_deref() == Ok("1");
        assert!(!in_heap || shift == 0);
        let table_word = if table_uav { 0 } else if in_heap { emit::BYTES_IN_HEAP | 1 } else { 1 | (shift << 19) };
        let mut table_ptr = std::ptr::null_mut();
        table_data.Map(0, None, Some(&mut table_ptr)).expect("map table");
        for entry in 0..64 {
            table_ptr.cast::<u32>().add(entry).write(table_word);
        }
        table_data.Unmap(0, None);
        let view_flags = std::env::var("LARP_GPU_VIEW_FLAGS").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let packed = std::env::var("LARP_PACKED_HEAP_SHIFTS").as_deref() == Ok("1");
        for (resource, value) in [(&stride_data, 4 | view_flags | if packed { shift << emit::VIEW_SHIFT_POS } else { 0 }), (&legacy_stride_data, 4 | view_flags), (&shift_data, shift)] {
            let mut ptr = std::ptr::null_mut();
            resource.Map(0, None, Some(&mut ptr)).expect("map view metadata");
            for index in 0..64 { ptr.cast::<u32>().add(index).write(value); }
            resource.Unmap(0, None);
        }
        list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        list.SetDescriptorHeaps(&[Some(heap.clone()), Some(samplers.clone())]);
        list.SetComputeRootSignature(&root);
        let dwords = shader.user_data_dwords();
        let mut table = 0;
        if dwords > 0 {
            let mut constants = vec![0u32; dwords as usize];
            for user in &shader.user_data {
                if user.root == RootType::Other(emit::USER_TABLE_WORD) {
                    constants[user.index as usize] = table_word;
                }
                if user.root == RootType::Constants && user.slot == 3 {
                    constants[user.index as usize] = 32;
                }
            }
            list.SetComputeRoot32BitConstants(0, dwords, constants.as_ptr().cast(), 0);
            table = 1;
        }
        for slot in &shader.root_srvs {
            if *slot == emit::SLOT_TABLES {
                list.SetComputeRootDescriptorTable(table, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + (58 * increment) as u64 });
            } else if *slot == emit::SLOT_SHIFTS {
                list.SetComputeRootShaderResourceView(table, shift_data.GetGPUVirtualAddress());
            } else if *slot == emit::SLOT_STRIDES {
                list.SetComputeRootShaderResourceView(table, stride_data.GetGPUVirtualAddress());
            } else {
                list.SetComputeRootShaderResourceView(table, input.GetGPUVirtualAddress());
            }
            table += 1;
        }
        if !table_uav { list.SetComputeRootDescriptorTable(table, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + (output_slot * increment) as u64 }); }
        let groups = match std::env::var("LARP_GPU_CASE").as_deref() {
            Ok("guard-bench") => 128,
            Ok("guard-else-bench" | "lds-heavy" | "table-bench" | "heap-bench") => std::env::var("LARP_GPU_GROUPS").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(128),
            _ => 1,
        };
        assert!((1..=32768).contains(&groups));
        let batch = if matches!(std::env::var("LARP_GPU_CASE").as_deref(), Ok("guard-bench" | "lds-bench")) { 32 } else { 1 };
        for _ in 0..3 {
            list.Dispatch(groups, 1, 1);
            list.ResourceBarrier(&[uav_barrier(&output)]);
        }
        for n in 0..30 {
            list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, 2 * n);
            for _ in 0..batch {
                list.Dispatch(groups, 1, 1);
                list.ResourceBarrier(&[uav_barrier(&output)]);
            }
            list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, 2 * n + 1);
        }
        list.ResolveQueryData(&query, D3D12_QUERY_TYPE_TIMESTAMP, 0, 60, &stamps, 0);
        if let Some((replacement_root, replacement_pso)) = &replacement {
            list.SetPipelineState(replacement_pso);
            list.SetComputeRootSignature(replacement_root);
            list.SetComputeRootShaderResourceView(0, legacy_stride_data.GetGPUVirtualAddress());
            list.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
            list.Dispatch(1, 1, 1);
            list.ResourceBarrier(&[uav_barrier(&output)]);
        }
        list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyBufferRegion(&readback, 0, &output, 0, bytes);
        list.Close().expect("close list");
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
        queue.ExecuteCommandLists(&[Some(list.cast().expect("command list interface"))]);
        if let Err(error) = queue.Signal(&fence, 1) {
            device_messages(device);
            panic!("signal fence: {error}; device reason: {:?}", device.GetDeviceRemovedReason());
        }
        let started = Instant::now();
        loop {
            let done = fence.GetCompletedValue();
            if done == u64::MAX {
                device_messages(device);
                panic!("device removed: {:?}", device.GetDeviceRemovedReason());
            }
            if done >= 1 { break; }
            assert!(started.elapsed() < Duration::from_secs(30), "GPU wait timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut ptr = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut ptr)).expect("map output");
        let words = std::slice::from_raw_parts(ptr.cast::<u32>(), count).to_vec();
        readback.Unmap(0, None);
        stamps.Map(0, None, Some(&mut ptr)).expect("map timestamps");
        let ticks = std::slice::from_raw_parts(ptr.cast::<u64>(), 60).to_vec();
        stamps.Unmap(0, None);
        let times = ticks.chunks_exact(2).map(|t| (t[1] - t[0]) as f64 * 1e6 / frequency / f64::from(batch)).collect();
        (words, times)
    }
}

#[test]
#[ignore = "offline D3D12 compute execution and readback"]
fn synthetic_compute_readback() {
    if let Some(path) = std::env::var_os("LARP_WARP_DLL") {
        use std::os::windows::ffi::OsStrExt;
        assert_eq!(std::env::var("LARP_WARP").as_deref(), Ok("1"));
        let path: Vec<u16> = path.encode_wide().chain(std::iter::once(0)).collect();
        let module = unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(path.as_ptr()) };
        assert!(!module.is_null(), "could not load WARP DLL: {}", std::io::Error::last_os_error());
    }
    let mut shader = synthetic_shader().expect("translate synthetic shader");
    eprintln!("shader_lds_meetings={:?}", shader.lds_meetings);
    let mut validator = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()).unwrap();
    validator.validate(&mut shader.dxil).expect("validate synthetic shader");
    let case = std::env::var("LARP_GPU_CASE").unwrap_or_default();
    if case.starts_with("table") {
        if std::env::var("LARP_DIRECT_TABLE_SLOTS").as_deref() == Ok("1") {
            assert_eq!(shader.root_srvs.contains(&emit::SLOT_TABLES), case == "table-mixed", "unexpected table fallback");
            assert!(shader.user_data.iter().any(|u| u.root == RootType::Other(emit::USER_TABLE_WORD)));
            if case == "table-bench" {
                assert_eq!(shader.user_data.iter().filter(|u| u.root == RootType::Other(emit::USER_TABLE_WORD)).count(), 26);
            }
        } else {
            assert!(shader.root_srvs.contains(&emit::SLOT_TABLES));
            if case == "table-bench" && std::env::var("LARP_DIRECT_TABLE_SLOTS").as_deref() == Ok("2") {
                assert_eq!(shader.user_data.iter().filter(|u| u.root == RootType::Other(emit::USER_TABLE_WORD)).count(), 2);
            }
        }
    }
    if case == "heap-typed" {
        assert!(shader.root_srvs.contains(&emit::SLOT_STRIDES));
    } else if case.starts_with("heap") {
        if std::env::var("LARP_PACKED_HEAP_SHIFTS").as_deref() == Ok("1") {
            assert!(shader.root_srvs.contains(&emit::SLOT_STRIDES));
            assert!(!shader.root_srvs.contains(&emit::SLOT_SHIFTS));
        } else {
            assert!(shader.root_srvs.contains(&emit::SLOT_SHIFTS));
        }
        if case == "heap-bench" {
            assert!(shader.root_srvs.contains(&emit::SLOT_STRIDES));
        }
    }
    eprintln!("shader_root_srvs={:?}", shader.root_srvs);
    if let Some(path) = std::env::var_os("LARP_GPU_DXIL") {
        std::fs::write(path, &shader.dxil).expect("write translated DXIL");
    }
    let count = if matches!(case.as_str(), "lds" | "lds-stress" | "lds-bench") {
        std::env::var("LARP_GPU_GROUP").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(64)
    } else if case == "lds-heavy" {
        let group = std::env::var("LARP_GPU_GROUP").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(64);
        let groups = std::env::var("LARP_GPU_GROUPS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(128);
        let rounds = std::env::var("LARP_GPU_ROUNDS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(64);
        assert!(groups <= 8192 && group * groups * rounds <= 67_108_864);
        group * groups
    } else if case == "guard-bench" {
        128 * 64
    } else if matches!(case.as_str(), "guard-else-bench" | "table-bench" | "heap-bench") {
        std::env::var("LARP_GPU_GROUPS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(128) * 64
    } else if std::env::var("LARP_GPU_REPLACEMENT").as_deref() == Ok("1") { 128 } else { 64 };
    let (words, mut times) = run_compute(&shader, count);
    let shift = std::env::var("LARP_GPU_SHIFT").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let is_null = std::env::var("LARP_GPU_NULL").as_deref() == Ok("1");
    let offset = std::env::var("LARP_GPU_OFFSET").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let view_flags = std::env::var("LARP_GPU_VIEW_FLAGS").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let typed_negative = std::env::var("LARP_GPU_TYPED_NEGATIVE").as_deref() == Ok("1");
    let in_heap = std::env::var("LARP_GPU_IN_HEAP").as_deref() == Ok("1");
    let table_oob = std::env::var("LARP_GPU_TABLE_OOB").as_deref() == Ok("1");
    let rounds = std::env::var("LARP_GPU_ROUNDS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(64);
    let heavy_expected = if case == "lds-heavy" {
        let group = std::env::var("LARP_GPU_GROUP").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(64);
        let mut values: Vec<u32> = (0..group as u32).map(|lane| lane + 8 * (lane / 64 * 64) + 28).collect();
        for _ in 0..rounds {
            for (lane, value) in values.iter_mut().enumerate() {
                if lane % 2 == 0 { *value = value.wrapping_add(5); }
            }
            values = (0..group).map(|lane| values[lane].wrapping_add(values[lane ^ 1]) ^ lane as u32).collect();
        }
        values
    } else { Vec::new() };
    let expected: Vec<_> = (0..count as u32).map(|i| match (case.as_str(), i % 2) {
        ("table-bench", _) => {
            let mut at = i.wrapping_mul(4) & 8188;
            let mut sum = 0u32;
            for _ in 0..26 {
                let shifted = at + if in_heap { 16 } else { shift };
                let value = if shifted / 4 < 2048 { 3 * (shifted / 4) + 1 } else { 0 };
                sum = sum.wrapping_add(value);
                at = value & 8188;
            }
            sum
        }
        ("table-uav", _) => i + 1,
        ("table-mixed", _) => if table_oob { 3 * i + 1 } else { 6 * i + 5 },
        ("heap-bench", _) => {
            let mut index = i & 2047;
            let mut sum = 0u32;
            for _ in 0..57 {
                let value = 3 * index + 1;
                sum = sum.wrapping_add(value);
                index = value & 2047;
            }
            sum
        }
        ("heap-typed", _) if i >= 64 => 4 | view_flags,
        ("heap-typed", _) => {
            if view_flags & emit::VIEW_INTEGER != 0 { if typed_negative { 0x8001 } else { 1 } }
            else if typed_negative { 0x3c04 } else { 0x3c00 }
        }
        (name, _) if name.starts_with("table") || name.starts_with("heap") => {
            let at = if name.ends_with("-fixed") { offset } else if name.ends_with("-wrap") { i.wrapping_mul(4).wrapping_add(0xffff_fffc) } else { i * 4 };
            let at = at.checked_add(shift).unwrap_or(at);
            if is_null || at / 4 >= 2048 { 0 } else { 3 * (at / 4) + 1 }
        }
        ("lds", _) => (i ^ 1) + (i / 64) * 64 + 32,
        ("lds-stress" | "lds-bench", _) => ((i / 4 * 4)..=i).map(|v| v + if v % 2 == 0 { 5 } else { 0 }).sum::<u32>() + (i / 64) * 64 + 32,
        ("lds-heavy", _) => heavy_expected[i as usize % heavy_expected.len()],
        ("wave-loop", parity) => {
            let value = if parity == 0 { i + 160 + 3653 } else { i + 3653 };
            value.wrapping_add(0xaaaa_aaaa)
        }
        ("guard-bench", 0) => i + 256,
        ("guard-else-bench", parity) => {
            let mut value = i;
            for _ in 0..rounds {
                value ^= value << 13;
                value ^= value >> 17;
                value ^= value << 5;
                if parity != 0 { value ^= 2; }
            }
            value
        }
        ("sdwa", 0) => i | (i << 8),
        ("guard-memory", 0) => 6 * i + 5,
        ("guard" | "alternate", 0) => i + 8,
        ("alternate", _) => i + 16,
        _ => i,
    }).collect();
    assert_eq!(words, expected);
    if let Some(path) = std::env::var_os("LARP_GPU_OUTPUT") {
        std::fs::write(path, words.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
    }
    times.sort_by(|a, b| a.total_cmp(b));
    eprintln!("synthetic compute readback: words={} median_us={:.6}", words.len(), times[times.len() / 2]);
}
