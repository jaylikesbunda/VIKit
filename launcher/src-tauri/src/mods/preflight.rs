use super::*;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ModPreflightAction {
    Check,
    Toggle {
        mod_id: String,
        enabled: bool,
        variant: Option<String>,
    },
    Profile {
        name: String,
    },
    Bulk {
        enabled: bool,
    },
    Reorder {
        ordered_ids: Vec<String>,
    },
    Restore,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Category {
    Compatibility,
    Dependencies,
    DiskSpace,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreflightIssue {
    category: Category,
    blocking: bool,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreflightDisk {
    location: String,
    required_bytes: u64,
    copy_fallback_bytes: u64,
    available_bytes: Option<u64>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModPreflight {
    issues: Vec<PreflightIssue>,
    conflicts: Vec<ArchiveConflict>,
    disk: Vec<PreflightDisk>,
}

impl ModPreflight {
    pub(super) fn issue(&mut self, category: Category, blocking: bool, message: impl Into<String>) {
        self.issues.push(PreflightIssue {
            category,
            blocking,
            message: message.into(),
        });
    }

    pub(super) fn conflicts(&mut self, conflicts: Vec<ArchiveConflict>) {
        self.conflicts = conflicts;
    }

    pub(super) fn disk(&mut self, path: &Path, required: u64, fallback: u64) {
        self.record_disk(
            path,
            required,
            fallback,
            hardware::disk_space(path).map(|(free, _)| free),
        );
    }

    fn record_disk(&mut self, path: &Path, required: u64, fallback: u64, available: Option<u64>) {
        if required > 0 || fallback > required {
            match available {
                Some(free) if free < required => self.issue(Category::DiskSpace, true,
                    format!("Free up space on {} before applying changes.", path.display())),
                Some(free) if free < fallback => self.issue(Category::DiskSpace, false,
                    "There is room for staging if the drive supports hard links. If the launcher needs to copy backup files, more space may be needed."),
                None => self.issue(Category::DiskSpace, false, "Available disk space could not be read. Check the destination drive before continuing."),
                _ => {}
            }
        }
        self.disk.push(PreflightDisk {
            location: path.display().to_string(),
            required_bytes: required,
            copy_fallback_bytes: fallback,
            available_bytes: available,
        });
    }
}

pub fn check_mod_preflight(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    action: ModPreflightAction,
) -> Result<ModPreflight, String> {
    let _guard = archive::lock_for_preflight(&game.game_dir)?;
    let old = archive::read_state(&game.game_dir)?;
    let snapshot = inspect_game_mods(config_dir, settings, game);
    let mut report = ModPreflight::default();
    let checking = matches!(action, ModPreflightAction::Check);
    let restoring = matches!(action, ModPreflightAction::Restore);
    let needs_clean_state = matches!(
        action,
        ModPreflightAction::Profile { .. } | ModPreflightAction::Bulk { .. }
    );
    if snapshot.runtime_path.is_none() && checking {
        report.issue(
            Category::Compatibility,
            false,
            "No VIKit runtime is configured for this game.",
        );
    }
    let dirty = &snapshot.dirty_archive_slugs;
    let mut target_recovery = false;
    let mut plugin_changes = Vec::new();
    let mut next = old.clone();
    match action {
        ModPreflightAction::Check => {}
        ModPreflightAction::Toggle {
            mod_id,
            enabled,
            variant,
        } => {
            let Some(m) = snapshot.mods.iter().find(|m| m.id == mod_id) else {
                report.issue(
                    Category::Dependencies,
                    true,
                    "This mod is no longer installed.",
                );
                return Ok(report);
            };
            if m.kind == ModKind::Archive {
                if enabled {
                    let variant = variant
                        .as_ref()
                        .or(m.active_variant.as_ref())
                        .or_else(|| m.variants.first());
                    let Some(variant) = variant else {
                        report.issue(
                            Category::Compatibility,
                            true,
                            "This archive mod has no usable variants.",
                        );
                        return Ok(report);
                    };
                    next.applied.insert(mod_id, variant.clone());
                } else {
                    target_recovery = !dirty.is_empty()
                        && dirty
                            .iter()
                            .all(|s| archive::slug(&mod_id) == Ok(s.as_str()));
                    next.applied.remove(&mod_id);
                }
            } else if m.enabled != enabled {
                plugin_changes.push((m.id.as_str(), enabled));
            }
        }
        ModPreflightAction::Profile { name } => {
            match profile_selection(&old, &snapshot, name.trim(), true) {
                Ok((planned, plugins)) => {
                    next = planned;
                    plugin_changes = plugins;
                }
                Err(error) => {
                    report.issue(Category::Dependencies, true, error);
                    return Ok(report);
                }
            }
        }
        ModPreflightAction::Bulk { enabled } => {
            match bulk_archive_selection(&old, &snapshot, enabled) {
                Ok(planned) => next = planned,
                Err(error) => {
                    report.issue(Category::Compatibility, true, error);
                    return Ok(report);
                }
            }
            plugin_changes.extend(
                snapshot
                    .mods
                    .iter()
                    .filter(|m| m.kind != ModKind::Archive && m.enabled != enabled)
                    .map(|m| (m.id.as_str(), enabled)),
            );
        }
        ModPreflightAction::Reorder { ordered_ids } => next.load_order = ordered_ids,
        ModPreflightAction::Restore => next.applied.clear(),
    }
    let archive_changes = next.applied != old.applied
        || archive::ordered_ids(&next) != archive::ordered_ids(&old)
        || restoring
        || target_recovery;
    if !checking && (archive_changes || !plugin_changes.is_empty()) {
        if let Err(error) = ensure_game_stopped(game) {
            report.issue(Category::Compatibility, true, error);
        }
    }
    if !restoring && (archive_changes || checking || needs_clean_state) {
        if archive::pending(&game.game_dir) {
            report.issue(Category::Compatibility, true, "An earlier archive operation was interrupted. Use Verify & Restore Stock Archives first.");
        }
        if !dirty.is_empty() && !target_recovery {
            report.issue(
                Category::Compatibility,
                true,
                format!(
                    "Unrecorded edits for {}. Use Verify & Restore Stock Archives first.",
                    dirty.join(", ")
                ),
            );
        }
    }

    check_plugins(&snapshot, &plugin_changes, checking, &mut report);
    if restoring && archive::pending(&game.game_dir) {
        report.issue(Category::Compatibility, false, "The launcher will recover the interrupted transaction before checking the stock archives.");
        report.issue(
            Category::DiskSpace,
            false,
            "The staging estimate will be known after the interrupted transaction is recovered.",
        );
    } else if archive_changes || checking {
        archive::check_preflight(game, &old, &next, archive_changes, restoring, &mut report);
    }
    Ok(report)
}

fn check_plugins(
    snapshot: &GameModsSnapshot,
    changes: &[(&str, bool)],
    checking: bool,
    report: &mut ModPreflight,
) {
    // Existing unrelated plugin issues should not block disabling or repairing
    // another mod. Check them in the standalone review as well as on enable.
    let requested =
        |m: &ModEntry| changes.contains(&(m.id.as_str(), true)) || (checking && m.enabled);
    let relevant = |kind| snapshot.mods.iter().any(|m| m.kind == kind && requested(m));
    if relevant(ModKind::Viper) && snapshot.viper.patcher_path.is_none() {
        report.issue(
            Category::Dependencies,
            true,
            "Configure the VIper patcher before enabling VIper DLL mods.",
        );
    }
    if relevant(ModKind::ScriptHook) {
        if !snapshot.scripthook.core_present {
            report.issue(
                Category::Dependencies,
                true,
                "Install ScriptHook core (shvi_core.dll) before enabling .asi plugins.",
            );
        }
        if !snapshot.scripthook.runtime_supported {
            report.issue(
                Category::Compatibility,
                true,
                "Choose a runtime that supports loading ScriptHook DLLs.",
            );
        }
        if snapshot.scripthook.native_tables.is_empty() {
            report.issue(Category::Dependencies, false, "No ScriptHook native tables were found. Plugins that call game natives may require a table for this build.");
        }
    }
    if relevant(ModKind::Proxy) {
        if let Some(runtime_dir) = snapshot
            .runtime_path
            .as_ref()
            .and_then(|path| path.parent())
        {
            if changes.contains(&("proxy:dxgi", true)) {
                if let Some(m) = snapshot.mods.iter().find(|m| m.id == "proxy:dxgi") {
                    report.disk(runtime_dir, m.size_bytes, m.size_bytes);
                }
            }
        } else {
            report.issue(
                Category::Compatibility,
                true,
                "Choose a runtime before deploying the DXGI proxy beside it.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_insufficient_space_from_optional_backup_copy_space() {
        let mut report = ModPreflight::default();
        report.record_disk(Path::new("game"), 10, 20, Some(9));
        report.record_disk(Path::new("runtime"), 10, 20, Some(15));
        report.record_disk(Path::new("other"), 10, 20, None);
        assert_eq!(
            report
                .issues
                .iter()
                .map(|item| item.blocking)
                .collect::<Vec<_>>(),
            [true, false, false]
        );
    }
}
