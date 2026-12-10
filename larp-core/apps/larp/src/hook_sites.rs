//! Planned runtime write sites in the title image, used to preflight v1 mods.
//!
//! Most runtime hooks are data-driven (`larp-game`'s serialized tables). The
//! collector understands the shapes used there (`Function`, patch `Site`,
//! `Load` and call-site records) without copying build-specific addresses into
//! this crate.

use larp_loader::mod_plan::HookSite;

fn collect_json(value: &serde_json::Value, path: &str, out: &mut Vec<HookSite>) {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(rva) = map.get("rva").and_then(serde_json::Value::as_u64) {
                let len = ["entry", "old", "bytes"]
                    .iter()
                    .filter_map(|key| map.get(*key).and_then(serde_json::Value::as_array))
                    .map(Vec::len)
                    .next()
                    .unwrap_or(0);
                if len != 0 {
                    out.push(HookSite {
                        name: path.to_owned(),
                        rva: rva as usize,
                        len,
                    });
                }
            }
            for (key, value) in map {
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_json(value, &next, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                collect_json(value, &format!("{path}[{index}]"), out);
            }
        }
        _ => {}
    }
}

/// Every hook/patch site we can know before installing runtime hooks. Sites
/// behind diagnostic env switches are included conservatively: refusing a rare
/// overlap is preferable to corrupting either implementation.
pub fn planned(blake3_hex: &str) -> Vec<HookSite> {
    let mut out = Vec::new();
    if let Some(hooks) = larp_game::hooks::hooks(blake3_hex) {
        if let Ok(value) = serde_json::to_value(hooks) {
            collect_json(&value, "hooks", &mut out);
        }
        for (index, rva) in hooks.constant_alignments.iter().enumerate() {
            out.push(HookSite {
                name: format!("hooks.constant_alignments[{index}]"),
                rva: *rva,
                len: 6,
            });
        }
        if let Some(c) = hooks.capacities.as_ref() {
            for (index, (rva, _)) in c.wc_heap.iter().enumerate() {
                out.push(HookSite {
                    name: format!("hooks.capacities.wc_heap[{index}]"),
                    rva: *rva,
                    len: 8,
                });
            }
            for (index, (rva, ..)) in c.alias_pages.iter().enumerate() {
                out.push(HookSite {
                    name: format!("hooks.capacities.alias_pages[{index}]"),
                    rva: *rva,
                    len: 5,
                });
            }
            for (index, (rva, _)) in c.alias_page_table_uses.iter().enumerate() {
                out.push(HookSite {
                    name: format!("hooks.capacities.alias_page_table_uses[{index}]"),
                    rva: *rva,
                    len: 7,
                });
            }
        }
    }
    if let Some(mips) = larp_game::mips::mips(blake3_hex) {
        if let Ok(value) = serde_json::to_value(mips) {
            collect_json(&value, "mips", &mut out);
        }
    }
    out.extend(crate::weather::planned_sites());
    out.extend(crate::subrender_order::planned_sites());
    out.sort_by_key(|site| (site.rva, site.len, site.name.clone()));
    out.dedup_by(|a, b| a.rva == b.rva && a.len == b.len && a.name == b.name);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_collector_finds_function_site_and_callsite_shapes() {
        let value = serde_json::json!({
            "outer": {
                "function": {"rva": 0x100, "entry": [1,2,3,4,5], "rip_relative": []},
                "call": {"rva": 0x200, "bytes": [0xe8,0,0,0,0]},
                "patch": {"rva": 0x300, "old": [1,2], "new": [3,4]}
            }
        });
        let mut out = Vec::new();
        collect_json(&value, "test", &mut out);
        assert_eq!(out.len(), 3);
        assert!(out.iter().any(|s| s.rva == 0x100 && s.len == 5));
        assert!(out.iter().any(|s| s.rva == 0x200 && s.len == 5));
        assert!(out.iter().any(|s| s.rva == 0x300 && s.len == 2));
    }
}
