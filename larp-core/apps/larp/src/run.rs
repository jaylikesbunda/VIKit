use std::mem::size_of;
use std::path::Path;

use anyhow::{Context, Result};

use crate::{Console, Unimplemented};

pub fn run(
    exe: &Path,
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    warm: bool,
    console: Console,
    stream_budget: Option<u64>,
    card_budget: Option<u64>,
    title_source: Option<&Path>,
    title_args: &[String],
) -> Result<()> {
    use larp_hle::{HleResolver, HostPolicy};
    use larp_loader::{BindReport, UnimplementedPolicy, WithTitleDlls};
    use std::sync::Arc;

    // A title that relaunched itself: the old process must be gone first.
    larp_hle::modules::lifecycle::wait_for_previous();
    larp_hle::modules::d3d12x::set_f16_selftest(crate::F16_SELFTEST_DXIL);
    let identity = crate::identity::resolve(exe, title_source)?;
    crate::identity::publish_base_hash(&identity);
    let cfg = larp_core::Config::load()?;
    // `--warm` (the launcher's pre-launch pass): the host device and every
    // pipeline creation recorded by earlier runs, before the title is
    // mapped. The same host device serves the run.
    if warm {
        larp_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
        larp_hle::modules::d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
        if let Ok(digest) = identity.preparation_digest(exe) {
            // SAFETY: this is the first thread of the run; no pipeline worker exists yet.
            unsafe { std::env::set_var("LARP_TITLE_EXE_DIGEST", digest) };
        }
        // The reason a checkpoint does not match goes to the launcher's
        // job log in one line.
        let mismatch = larp_hle::modules::d3d12x::prepare::checkpoint_mismatch(
            larp_hle::modules::d3d12x::prepare::Tier::Playable,
        );
        if mismatch.is_none() {
            println!("warm           skipped: a complete compatible prepare checkpoint is ready");
        } else {
            if let Some(why) = mismatch {
                println!("warm           {why}");
            }
            let (queued, total, missing) = larp_hle::modules::d3d12x::warm_listed();
            println!(
                "warm           {queued} of {total} pipeline creations made ({missing} without a stored shader)"
            );
        }
    }
    let original = std::fs::read(exe).with_context(|| format!("reading {}", exe.display()))?;
    let prepared = larp_loader::prepare(&original)?;
    let image_hash = prepared.original_hash.to_hex().to_string();
    let hash = identity.build_hash(&image_hash).to_owned();
    let build_hash = identity
        .base_blake3
        .as_deref()
        .map(blake3::Hash::from_hex)
        .transpose()
        .map_err(|e| anyhow::anyhow!("bad canonical title hash: {e}"))?
        .unwrap_or(prepared.original_hash);
    if identity.build_hash(&image_hash) != image_hash {
        println!(
            "build image    patched ({image_hash}){}",
            identity
                .runtime_patched
                .as_ref()
                .map(|kind| format!(", {kind}"))
                .unwrap_or_default()
        );
        println!("build base     {hash}");
        if let Some(section) = prepared.viper_section {
            println!(
                "viper section  rva {:#x}, {} bytes, relocations {}, exceptions {}",
                section.rva,
                section.virtual_size,
                if prepared.info.has_relocations {
                    "present"
                } else {
                    "missing"
                },
                if prepared.info.has_exception_table {
                    "present"
                } else {
                    "missing"
                },
            );
        }
    }
    match larp_game::identify(&hash) {
        Some(build) => println!("build          {} ({hash})", build.label),
        None => println!("build          unknown ({hash})"),
    }

    let images = cfg.cache_subdir("images")?;
    larp_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    // Our replacement shaders, before the title starts.
    larp_hle::modules::d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
    // DirectStorage's decoded results, beside the translations.
    larp_hle::modules::dstorage::use_cache(cfg.cache_subdir("dstorage")?);
    let image = larp_loader::load(&prepared, &images)?;
    // The title's watchdog is fed while a draw or dispatch waits for its
    // pipeline (`larp_gpu::pipeline`, "wait for every pipeline").
    if let Some(heartbeat) = larp_loader::watchdog_heartbeat(image.base(), &build_hash) {
        larp_hle::modules::d3d12x::feed_watchdog_at(heartbeat);
        // And from a stall watcher while a wait of ours is open
        // (`LARP_FEED_ON_STALL=report|1`; unset: nothing).
        larp_hle::stallfeed::our_waits_from(larp_hle::stallfeed::layer_waits);
        larp_hle::stallfeed::start(heartbeat);
    }
    // The program is mapped from the copy `load` wrote: the file's bytes
    // and their patched copy are not read again, and were held for the
    // whole run (two blocks of 114.7 MB each for the title, in
    // physical memory: one run's memory map).
    drop(prepared);
    drop(original);
    larp_hle::runtime::set_main_image(image.base());
    larp_hle::runtime::set_image_path(image.base(), exe);
    larp_hle::modules::kernel::set_title_args(exe, title_args);
    println!(
        "mapped at      {:#x} (preferred {:#x})",
        image.base(),
        image.info().image_base
    );
    let resolver = HleResolver::new(if strict {
        HostPolicy::none()
    } else {
        HostPolicy::default()
    });
    let wanted = |dll: &str| title_dll(&resolver.host, dll);
    let title_dir = exe.parent().unwrap_or(Path::new("."));
    // A missing manifest leaves id 0 and no storage quota.
    let manifest =
        std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
    let title = larp_hle::runtime::Title::from_manifest(&manifest);
    let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id))?;
    println!(
        "title          {:08X}, storage {} ({} MB)",
        title.id,
        storage.display(),
        title.storage_bytes >> 20
    );
    // The console's fixed drives: the package as `G:`, temporary files `T:`.
    larp_hle::modules::files::mount_at('G', title_dir);
    let temp = cfg.data_subdir(&format!("{:08X}/temp", title.id))?;
    larp_hle::modules::files::mount_at('T', &temp);
    larp_hle::runtime::set_title(larp_hle::runtime::Title { storage, ..title });
    larp_hle::console::set(match console {
        Console::SeriesX => larp_hle::console::Console::SeriesX,
        Console::SeriesS => larp_hle::console::Console::SeriesS,
    });
    println!("console        {}", larp_hle::console::current().name());
    larp_hle::cardmem::ask(card_budget.map(|mb| mb << 20));
    let dlls = larp_loader::load_title_dlls(image.info(), title_dir, &images, &wanted)?;
    for (name, dll) in &dlls {
        println!("title dll      {name} at {:#x}", dll.base());
        larp_hle::runtime::set_image_path(dll.base(), &title_dir.join(name));
    }

    let policy = match unimplemented {
        Unimplemented::Trap => UnimplementedPolicy::Trap,
        Unimplemented::Zero => UnimplementedPolicy::ReturnZero,
    };
    let with_dlls = WithTitleDlls {
        inner: &resolver,
        dlls: &dlls,
    };
    let show = |name: &str, report: BindReport| {
        println!(
            "bound          {name}: {} hle, {} host, {} title, {} missing",
            report.hle,
            report.host,
            report.title,
            report.missing.len()
        );
        for m in &report.missing {
            println!("  missing      {}!{}", m.dll, m.symbol);
        }
    };
    for (name, dll) in &dlls {
        show(name, dll.bind_imports(&with_dlls, policy)?);
    }
    let exe_name = std::borrow::Cow::from(identity.image_name.as_str());
    show(&exe_name, image.bind_imports(&with_dlls, policy)?);
    if !execute {
        println!("not executing (pass --execute to start the title)");
        return Ok(());
    }
    // Which processors title threads run on, before anything starts one.
    larp_hle::modules::placement::start();
    // The settings file before the hooks that read it.
    larp_hle::settings::load(larp_hle::runtime::title().settings_file());
    larp_loader::report_crashes();
    // `LARP_PATCH_CLZERO` / `LARP_PATCH_WAITS` (off by default): console
    // instructions replaced in the title's code at their first fault.
    larp_loader::patches_start(image.base());
    larp_loader::log_crashes_to(temp.with_file_name("crashes.log"));
    // Panics in hook bodies caught and counted (`LARP_HOOK_CATCH=report|1`);
    // its counters, and the record-set guards', in every crash report.
    larp_hle::hookguard::start();
    larp_loader::crash_lines_from(larp_hle::hookguard::crash_lines);
    larp_hle::modules::kernel::report_host_aborts();
    larp_hle::runtime::use_console_timers();
    // Every thread's stack when the title stops for good (the stall observer).
    larp_hle::modules::d3d12x::stacks_at_stall(larp_loader::dump_stacks);
    // `LARP_STALL_STACKS`: states and stacks of every thread during a stall
    // (and once in the crash report of a fatal exception during one).
    larp_loader::crash_lines_from(larp_hle::stallstacks::crash_lines);
    larp_hle::stallstacks::names_from(larp_hle::modules::waits::hook_names);
    // The title watchdog's words (and `LARP_TITLE_STALL_HOLD`), for the known image only.
    larp_hle::stallstacks::title_image(&hash, image.base());
    #[cfg(feature = "diagnostics")]
    diagnostics();
    // v1 byte patches and detours describe original title bytes, so apply
    // them before every runtime hook below. Plugin initialisation is deferred
    // until those hooks exist; plugins are already loaded so detour rows can
    // resolve their hook exports here.
    let planned_hook_sites = crate::hook_sites::planned(&hash);
    tracing::info!(
        sites = planned_hook_sites.len(),
        "v1 mod plan: runtime hook preflight"
    );
    // SAFETY: the image is resident and no title code has run.
    let mod_plan = unsafe {
        larp_loader::mod_plan::start_mod_plan(
            exe_name.as_ref(),
            image.base(),
            image.info().size_of_image as usize,
            &planned_hook_sites,
        )
    };

    // Check the row-ordering sites before `recording_threads` changes the rank bounds inside the task maker.
    crate::subrender_order::check(image.base());
    // Before any hook: it aims the title's instructions at moved arrays, and a detour's copy of some would not follow.
    crate::subrender::recording_threads(&hash, image.base());
    // SAFETY: the image is mapped and no title code runs yet.
    unsafe { crate::subrender_order::install(image.base()) };
    bvh_builder(&image, &hash)?;
    crate::hooks::constant_uploads(&hash, image.base());
    crate::hooks::capacities(&hash, image.base());
    crate::pieces::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::stream_pager(&hash, image.base(), stream_budget.map(|mb| mb << 20))
        .map_err(anyhow::Error::msg)?;
    crate::mips::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::streamed_final(&hash, image.base());
    crate::hooks::render_phases(&hash, image.base());
    crate::hooks::render_phases_create(&hash, image.base());
    crate::hooks::reflex(&hash, image.base());
    crate::hooks::global_tables(&hash, image.base());
    crate::hooks::descriptor_tables(&hash, image.base());
    crate::hooks::wcheap_final(&hash, image.base());
    dlss(&hash, &image)?;
    crate::hooks::view_pool_free(&hash, image.base());
    crate::hooks::stream_band_choice(&hash, image.base());
    crate::hooks::settings(&hash, image.base());
    crate::hooks::rain_height_range(&hash, image.base());
    crate::copyback::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    #[cfg(feature = "diagnostics")]
    crate::hooks::mip_counts(&hash, image.base());
    #[cfg(feature = "diagnostics")]
    crate::hooks::speech(&hash, image.base());
    crate::hooks::video_planes(&hash, image.base());
    crate::heap_events::heap_events(&hash, image.base());
    if larp_game::title_pack::profile()
        .and_then(|p| p.hook(&hash))
        .is_some()
    {
        if let Some(hooks) = larp_game::title_pack::dualsense_hooks() {
            let mut fields = Vec::new();
            if let Some(value) = hooks.pad_vtable_rva {
                fields.push(format!("pad_vtable_rva=0x{value:x}"));
            }
            if let Some(value) = hooks.pad_handler_rva {
                fields.push(format!("pad_handler_rva=0x{value:x}"));
            }
            if let Some(value) = hooks.effect_kind_slot {
                fields.push(format!("effect_kind_slot=0x{value:x}"));
            }
            if let Some(value) = hooks.effect_fields_off {
                fields.push(format!("effect_fields_off=0x{value:x}"));
            }
            if let Some(value) = hooks.mixer_fn_rva {
                fields.push(format!("mixer_fn_rva=0x{value:x}"));
            }
            if let Some(value) = hooks.haptics_group_rva {
                fields.push(format!("haptics_group_rva=0x{value:x}"));
            }
            if let Some(value) = hooks.audio_engine_rva {
                fields.push(format!("audio_engine_rva=0x{value:x}"));
            }
            if let Some(value) = hooks.group_count_off {
                fields.push(format!("group_count_off=0x{value:x}"));
            }
            if let Some(value) = hooks.groups_off {
                fields.push(format!("groups_off=0x{value:x}"));
            }
            if let Some(value) = hooks.group_size {
                fields.push(format!("group_size=0x{value:x}"));
            }
            if let Some(value) = hooks.group_buffers_off {
                fields.push(format!("group_buffers_off=0x{value:x}"));
            }
            if let Some(value) = hooks.group_channels_off {
                fields.push(format!("group_channels_off=0x{value:x}"));
            }
            if let Some(value) = hooks.group_output_off {
                fields.push(format!("group_output_off=0x{value:x}"));
            }
            if let Some(value) = hooks.group_sends_off {
                fields.push(format!("group_sends_off=0x{value:x}"));
            }
            if let Some(bytes) = &hooks.mixer_prologue {
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                fields.push(format!("mixer_prologue={hex}"));
            }
            larp_loader::dualsense_hooks::set_default_spec(fields.join(","));
        }
    }
    // DualSense light bar, adaptive triggers and haptics (LARP_DUALSENSE=1 or VICTORY_DUALSENSE=1).
    {
        let size = image.info().size_of_image as usize;
        // SAFETY: the image stays mapped and nothing of it has run yet.
        unsafe {
            larp_loader::pad_effects::apply_asked(image.base(), size);
            larp_loader::haptics::apply_asked(image.base(), size);
        }
    }
    // `LARP_GRAPH_NODES=report` (unset: nothing placed): which node or child
    // job a long task-graph join waited for. Report only. Also places
    // `LARP_JOIN_WAKE=report|1|all` (unset: nothing placed), which shares
    // the join's entry hook (larp-hle joinwake.rs).
    // SAFETY: the image is mapped at its base and no title code runs yet.
    unsafe { larp_hle::graphnodes::install(&hash, image.base()) };
    // The range allocator's slot resize under its own lock
    // (`LARP_RANGE_LOCK=report|1`; unset: nothing placed).
    // SAFETY: the image is mapped at its base and no title code runs yet.
    unsafe { larp_hle::rangelock::install(&hash, image.base()) };
    // The stuck weather (`LARP_WEATHER_FIX=report|classic`; unset: nothing
    // placed or read). Known build only, six sites compared first, all or
    // nothing (after the cnf-source-2026-12-06e drop / ZiZc3's VI-Patch).
    // SAFETY: the image is mapped at its base and no title code runs yet.
    unsafe { crate::weather::install(&hash, image.base(), image.info().size_of_image as usize) };
    // The moving benchmark (`LARP_DRIVE_BENCH=1`; unset: nothing installed or started).
    // SAFETY: the image is mapped at its base and no title code runs yet.
    unsafe { larp_hle::benchfly::install(image.base()) };
    // Last of the hooks in the title's code, so that their byte checks see
    // what every other hook left: the record-set guard
    // (`LARP_RECSET_GUARD=report|1`), then its tripwire
    // (`LARP_RECSET_CHECK=1|full|poison`). Unset: nothing is changed. Only
    // for the build the hook tables know; every byte relied on is compared
    // first and nothing is placed on a difference.
    {
        let known = larp_game::hooks::hooks(&hash).is_some();
        let size = image.info().size_of_image as usize;
        // SAFETY: the image is mapped at its base, `size` bytes, and no
        // title code runs yet.
        unsafe {
            larp_hle::recguard::install(image.base(), size, known);
            larp_hle::recset::install(image.base(), size, known);
        }
        // `LARP_BUCKET_CANARY=report` (unset: nothing): reads the title's
        // draw-bucket table once a frame; changes nothing.
        larp_hle::titlewatch::canary_install(image.base(), known);
    }

    // v1 plugins now see the runtime hook state their detour trampolines
    // compose with, while still running before title code starts.
    let plan = mod_plan.finish_plugins();

    let late = LateDlls {
        host: resolver.host.clone(),
        title_dir: title_dir.to_owned(),
        cache_dir: images,
        policy,
        mapped: std::sync::Mutex::new(dlls.clone()),
        lock: LoaderLock::default(),
    };
    larp_hle::runtime::set_title_dll_loader(Box::new(move |file| {
        late.load(file, show).map_err(|e| format!("{e:#}"))
    }));
    // Host DLLs (`LARP_LOAD_DLLS`, `VICTORY_LOAD_DLLS` fallback) stay late,
    // after the deterministic runtime/v1 ordering but before title code runs.
    #[cfg(windows)]
    load_host_dlls(image.base(), image.info().size_of_image as u64, exe);
    if plan.plugins_loaded > 0
        || plan.patches_applied > 0
        || plan.patches_disabled > 0
        || plan.patches_refused > 0
        || plan.conflicts > 0
    {
        println!(
            "v1 mod plan   {} plugin(s), {} patch(es) applied, {} disabled, {} refused, {} conflict(s)",
            plan.plugins_loaded,
            plan.patches_applied,
            plan.patches_disabled,
            plan.patches_refused,
            plan.conflicts
        );
    }
    // SAFETY: imports are bound; from here on we run title code.
    let main =
        unsafe { Arc::new(image).spawn_main(dlls, larp_hle::modules::placement::title_thread)? };
    let code = main
        .join()
        .map_err(|_| anyhow::anyhow!("title main thread panicked"))??;
    println!("title exited with {code}");
    larp_hle::modules::gameinput::stop_rumble();
    larp_hle::hookguard::exit_summary();
    crate::weather::exit_summary();
    Ok(())
}

/// `LARP_LOAD_DLLS=<path>;<path>` (`VICTORY_LOAD_DLLS` fallback) loads each
/// host DLL once the title image is mapped (before any title code runs) and
/// calls its `larp_on_title_mapped` export (else
/// `victory_on_title_mapped`). Failures are logged and skipped so the title
/// keeps running.
#[cfg(windows)]
fn load_host_dlls(base: usize, size: u64, exe: &Path) {
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    struct TitleInfo {
        struct_size: u32,
        version: u32,
        image_base: *mut core::ffi::c_void,
        image_size: u64,
        exe_path: *const u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut core::ffi::c_void;
        fn GetProcAddress(
            module: *mut core::ffi::c_void,
            name: *const u8,
        ) -> *mut core::ffi::c_void;
    }
    let Ok(list) = std::env::var("LARP_LOAD_DLLS").or_else(|_| std::env::var("VICTORY_LOAD_DLLS"))
    else {
        return;
    };
    let entries: Vec<&str> = list
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if entries.is_empty() {
        return;
    }
    let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain(Some(0)).collect() };
    // Kept for the whole run: a loaded host DLL may retain `exe_path`.
    let exe_w: &'static [u16] = Vec::leak(wide(exe.as_os_str()));
    for path in entries {
        let path_w = wide(std::ffi::OsStr::new(path));
        // SAFETY: NUL-terminated UTF-16 path; the module stays loaded for the run.
        let module = unsafe { LoadLibraryW(path_w.as_ptr()) };
        if module.is_null() {
            eprintln!(
                "larp: host dll {path}: not loaded ({})",
                std::io::Error::last_os_error()
            );
            continue;
        }
        // SAFETY: NUL-terminated ASCII export name on a loaded module.
        let entry = unsafe {
            let found = GetProcAddress(module, c"larp_on_title_mapped".as_ptr().cast());
            if found.is_null() {
                GetProcAddress(module, c"victory_on_title_mapped".as_ptr().cast())
            } else {
                found
            }
        };
        if entry.is_null() {
            eprintln!("larp: host dll {path}: loaded, no larp_on_title_mapped export");
            continue;
        }
        let info = TitleInfo {
            struct_size: size_of::<TitleInfo>() as u32,
            version: 1,
            image_base: base as *mut _,
            image_size: size,
            exe_path: exe_w.as_ptr(),
        };
        // SAFETY: matches the documented `larp_on_title_mapped` C ABI; `info` outlives the call.
        let entry: unsafe extern "C" fn(*const TitleInfo) -> i32 =
            unsafe { std::mem::transmute(entry) };
        let rc = unsafe { entry(&info) };
        eprintln!("larp: host dll {path}: larp_on_title_mapped returned {rc}");
    }
}

/// The title's calls into the console's ray-tracing structure builder
/// (`XboxBvhBuilder.dll`) go to `larp_gpu::bvh`, which answers the prebuild with the host's
/// sizes and the build, rehydrate and copy calls with host structures alone (the prebuild with
/// the DLL's own when the host has no ray tracing), and the title's structure memory is the
/// layer's buffers (`crate::hooks::bvh_memory`). Only if all four imports are there and both
/// memory functions are detoured; else no import is touched (a detour placed runs the function
/// as it was), and nothing builds the title's structures.
fn bvh_builder(image: &larp_loader::LoadedImage, hash: &str) -> Result<()> {
    use larp_hle::bvh;
    const DLL: &str = "xboxbvhbuilder";
    const PREBUILD: &str = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@";
    let imports = [
        (PREBUILD, bvh::prebuild as *const () as usize),
        (
            "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@",
            bvh::build as *const () as usize,
        ),
        (
            "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@",
            bvh::rehydrate as *const () as usize,
        ),
        (
            "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@",
            bvh::copy as *const () as usize,
        ),
    ];
    // All four first: one missing, or bound to nothing (the prebuild's is called without host
    // ray tracing), leaves every slot as it was.
    let bound = |symbol: &str| {
        image
            .bound_import(DLL, symbol)
            .is_some_and(|(_, at)| at != 0)
    };
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| !bound(symbol)) {
        tracing::warn!(
            "hook: none for the ray-tracing structure builder: no bound import {missing}"
        );
        return Ok(());
    }
    if !crate::hooks::bvh_memory(hash, image.base()) {
        tracing::warn!(
            "hook: none for the ray-tracing structure builder: its structure memory's functions are not detoured"
        );
        return Ok(());
    }
    let mut console_prebuild = 0;
    for (symbol, entry) in imports {
        let original = image.hook_import(DLL, symbol, entry)?;
        if symbol == PREBUILD {
            console_prebuild = original.unwrap_or(0);
        }
        tracing::debug!("hook: {symbol} (host ray tracing)");
    }
    bvh::now_hooked(console_prebuild);
    Ok(())
}

/// Unless `LARP_UPSCALER=off`: the title's FidelityFX upscaler is answered
/// by DLSS or FSR (`larp_gpu::dlss`, `larp_gpu::fsr`): the four
/// FidelityFX imports go to the layer and the title's upscaler pick is
/// detoured to the FidelityFX path. Everything is checked first (the build's
/// hooks, the imports, NGX and AMD's runtime on the host device); each of
/// the two missing is said, and with neither the title is left as it is.
fn dlss(hash: &str, image: &larp_loader::LoadedImage) -> Result<()> {
    use larp_hle::dlss;
    if !dlss::wanted() {
        return Ok(());
    }
    let not_used = |why: &str| {
        println!("dlss           not used: {why}");
        dlss::not_used(why);
    };
    const DLL: &str = "amd_fidelityfx_loader_xbox";
    let Some(mode) = larp_game::hooks::hooks(hash).and_then(|h| h.upscaler_mode) else {
        not_used("no hooks for this build (the upscaler's pick)");
        return Ok(());
    };
    let imports = [
        (
            "ffxCreateContext",
            dlss::create_context as *const () as usize,
        ),
        (
            "ffxDestroyContext",
            dlss::destroy_context as *const () as usize,
        ),
        ("ffxDispatch", dlss::dispatch as *const () as usize),
        ("ffxQuery", dlss::query as *const () as usize),
    ];
    if let Some((missing, _)) = imports
        .iter()
        .find(|(symbol, _)| image.bound_import(DLL, symbol).is_none())
    {
        not_used(&format!("no import {missing}"));
        return Ok(());
    }
    // The optional RTX 20/30 DLSS-G proxy goes in before NGX starts. With
    // the switch unset this is None and nothing is loaded.
    let sm86 = crate::dlssg_sm86::load_from_env();
    // Each upscaler readied by itself: one missing leaves the other.
    let mut ready = false;
    for (upscaler, name, prepared) in [
        (dlss::DLSS, "DLSS", dlss::prepare()),
        (dlss::FSR, "FSR", larp_hle::fsr::prepare()),
    ] {
        match prepared {
            Ok(line) => {
                println!("dlss           {name}: {line}");
                ready = true;
            }
            Err(why) => {
                println!("dlss           {name} not there: {why}");
                dlss::missing(upscaler, &why);
            }
        }
    }
    if !ready {
        not_used("neither DLSS nor FSR is there");
        return Ok(());
    }
    // The imports first: only the FidelityFX path calls them, and it is not
    // taken until the pick is detoured. The console's FidelityFX code is
    // never called.
    for (symbol, entry) in imports {
        image.hook_import(DLL, symbol, entry)?;
        tracing::debug!("hook: {symbol} (LARP_UPSCALER)");
    }
    if crate::hooks::upscaler_mode(image.base(), &mode) {
        // Frame generation goes by the upscaler dispatch's inputs.
        crate::hooks::camera_source(hash, image.base());
        // Each generator's answer: NGX's where DLSS's prepare made it
        // ready, AMD's where its runtime loads (`larp_hle::ffx::prepare`).
        for line in larp_hle::dlssfg::prepare() {
            println!("dlss           {line}");
        }
        if let Some(load) = &sm86 {
            let support = larp_hle::dlssfg::offered();
            let mut fallback = None;
            if support.is_err() || matches!(load, Err(_)) {
                let why = support
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "the proxy was not loaded".to_owned());
                // An explicit DLSS request would otherwise stand even when
                // the backend refused; ask for FSR so it can take over.
                larp_hle::dlssfg::ask_generator(Some(2));
                let fsr = larp_hle::dlssfg::offered();
                fallback = Some(format!(
                    "DLSS path not usable ({why}); after asking for FSR: {}",
                    match fsr {
                        Ok((generator, most)) =>
                            format!("{} at most {most} generated ({}x)", generator.name(), most + 1),
                        Err(why) => format!("not offered either ({why})"),
                    }
                ));
            }
            let support_text = match &support {
                Ok((generator, most)) => format!(
                    "{} offers at most {most} generated frames ({}x)",
                    generator.name(),
                    most + 1
                ),
                Err(why) => format!("not offered: {why}"),
            };
            match load {
                Ok(loaded) => tracing::info!(
                    "DLSSG SM86 startup: {}; NGX support: {support_text}; fallback: {}",
                    loaded.details(),
                    fallback.as_deref().unwrap_or("none")
                ),
                Err(why) => tracing::warn!(
                    "DLSSG SM86 startup: mode=on but the proxy was not used: {why}; NGX support: {support_text}; fallback: {}",
                    fallback.as_deref().unwrap_or("none")
                ),
            }
        }
    }
    Ok(())
}

/// The debugging aids (README): scheduled stack dumps.
#[cfg(feature = "diagnostics")]
fn diagnostics() {
    larp_loader::dump_stacks_on_schedule();
    larp_hle::modules::audio::timing_probe();
}

/// DLLs the host or our runtime provide are never taken from the title.
fn title_dll(host: &larp_hle::HostPolicy, dll: &str) -> bool {
    !host.allows(dll) && !larp_hle::registry().iter().any(|m| m.serves(dll))
}

/// Title DLLs the title loads itself (`LoadLibrary`) that nothing imports,
/// e.g. The title's upscaler behind its FidelityFX loader.
struct LateDlls {
    host: larp_hle::HostPolicy,
    title_dir: std::path::PathBuf,
    cache_dir: std::path::PathBuf,
    policy: larp_loader::UnimplementedPolicy,
    /// Every title DLL mapped so far, to bind new ones against.
    mapped: std::sync::Mutex<Vec<(String, larp_loader::LoadedImage)>>,
    lock: LoaderLock,
}

impl LateDlls {
    /// Every `LoadLibrary` of the title comes here first. Returns a title
    /// image called `file`, mapping it and the title DLLs it needs first,
    /// binding them and running their `DllMain` on the calling thread, as
    /// the Windows loader would; `None` if `file` is no title image.
    fn load(
        &self,
        file: &str,
        show: impl Fn(&str, larp_loader::BindReport),
    ) -> Result<Option<usize>> {
        use larp_hle::runtime::{forget_image, image_named, set_image_path};
        // Waits while another thread initialises a DLL; a `DllMain` that
        // loads another DLL re-enters.
        self.lock.hold(|| {
            if let Some(base) = image_named(file) {
                return Ok(Some(base));
            }
            let new = {
                let mut mapped = self.mapped.lock().unwrap_or_else(|e| e.into_inner());
                let wanted = |dll: &str| title_dll(&self.host, dll) && image_named(dll).is_none();
                let new =
                    larp_loader::load_title_dll(file, &self.title_dir, &self.cache_dir, &wanted)?;
                let hle = larp_hle::HleResolver::new(self.host.clone());
                let old = larp_loader::WithTitleDlls {
                    inner: &hle,
                    dlls: &mapped,
                };
                let resolver = larp_loader::WithTitleDlls {
                    inner: &old,
                    dlls: &new,
                };
                for (name, dll) in &new {
                    println!(
                        "title dll      {name} at {:#x} (loaded by the title)",
                        dll.base()
                    );
                    show(name, dll.bind_imports(&resolver, self.policy)?);
                    set_image_path(dll.base(), &self.title_dir.join(name));
                }
                // Visible before their `DllMain`s run, which may load more.
                mapped.extend(new.iter().cloned());
                new
            };
            let failed = new.iter().enumerate().find_map(|(i, (name, dll))| {
                // SAFETY: bound above, dependencies attached first.
                let attached = unsafe { dll.attach() };
                attached
                    .err()
                    .map(|e| (i, e.context(format!("attaching {name}"))))
            });
            let Some((i, error)) = failed else {
                return Ok(new.last().map(|(_, dll)| dll.base()));
            };
            // As `LoadLibrary` does when a `DllMain` fails: detach what this
            // load attached (the failed one too) and unmap all of it.
            let bases: Vec<_> = new.iter().map(|(_, d)| d.base()).collect();
            self.mapped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, d)| !bases.contains(&d.base()));
            for (_, done) in new[..=i].iter().rev() {
                // SAFETY: attached (or failing to) on this thread just now.
                unsafe { done.detach() };
            }
            for (_, dll) in new {
                forget_image(dll.base());
                // SAFETY: detached, and no title code holds it yet.
                unsafe { dll.unload() };
            }
            Err(error)
        })
    }
}

/// The Windows loader lock's shape: one thread at a time, re-entered by
/// the thread that holds it.
#[derive(Default)]
struct LoaderLock {
    owner: std::sync::Mutex<(Option<std::thread::ThreadId>, usize)>,
    free: std::sync::Condvar,
}

impl LoaderLock {
    fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let me = std::thread::current().id();
        let lock = || self.owner.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut owner = lock();
            while owner.0.is_some_and(|o| o != me) {
                owner = self.free.wait(owner).unwrap_or_else(|e| e.into_inner());
            }
            *owner = (Some(me), owner.1 + 1);
        }
        let result = f();
        let mut owner = lock();
        owner.1 -= 1;
        if owner.1 == 0 {
            owner.0 = None;
            self.free.notify_one();
        }
        result
    }
}
