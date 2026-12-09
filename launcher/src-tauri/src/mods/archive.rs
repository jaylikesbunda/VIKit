#![allow(clippy::items_after_test_module)] // The module predates the lint; moving it is a larger refactor.
use super::*;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::sync::{Mutex, MutexGuard};

static ARCHIVE_OPERATIONS: Mutex<()> = Mutex::new(());
const TRANSACTION_DIR: &str = "archive-transaction";

pub(super) struct ArchiveLock {
    _file: File,
    _guard: MutexGuard<'static, ()>,
}

pub(super) fn lock(game_dir: &Path) -> Result<ArchiveLock, String> {
    let guard = ARCHIVE_OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let file = open_lockfile(game_dir)?;
    file.try_lock().map_err(|e| format!("Cannot acquire the archive lock. Close any running game, preparation job, or other launcher modifying this game ({e})."))?;
    Ok(ArchiveLock {
        _file: file,
        _guard: guard,
    })
}

fn open_lockfile(game_dir: &Path) -> Result<File, String> {
    let root = checked_child(game_dir, ".vikit-mods")?;
    fs::create_dir_all(&root).map_err(|e| format!("creating {}: {e}", root.display()))?;
    let path = checked_child(game_dir, ".vikit-mods/archive.lock")?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("opening archive lock: {e}"))
}

pub(super) fn lock_for_job(game_dir: &Path) -> Result<File, String> {
    let file = open_lockfile(game_dir)?;
    file.try_lock_shared().map_err(|e| format!("An archive operation is in progress. Wait for it to finish before starting the game ({e})."))?;
    if pending(game_dir) {
        return Err("An archive operation was interrupted. Open Mods and use Verify & Restore Stock Archives before starting the game.".into());
    }
    Ok(file)
}

pub(super) fn checked_child(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let path = resolve_safe_child(root, rel)?;
    let mut current = root.to_path_buf();
    for part in path.strip_prefix(root).map_err(|e| e.to_string())? {
        let name = part.to_str().ok_or("archive paths must be valid Unicode")?;
        if name.contains(':') || name.ends_with([' ', '.']) || windows_reserved_name(name) {
            return Err(format!("unsafe archive path: {rel}"));
        }
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                #[cfg(windows)]
                let link = {
                    use std::os::windows::fs::MetadataExt;
                    metadata.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let link = metadata.file_type().is_symlink();
                if link {
                    return Err(format!(
                        "archive path contains a link: {}",
                        current.display()
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("checking {}: {e}", current.display())),
        }
    }
    Ok(path)
}

pub(super) fn target_rel(path: &str) -> Result<String, String> {
    let portable = path.replace('\\', "/");
    let clean = validate_untrusted_rel(&portable, "archive")?;
    let clean = clean
        .to_str()
        .ok_or("invalid archive path")?
        .replace('\\', "/");
    if clean
        .split('/')
        .next()
        .is_some_and(|p| p.eq_ignore_ascii_case(".vikit-mods"))
    {
        return Err(format!("archive target is inside launcher data: {path}"));
    }
    Ok(clean)
}

fn package_rel(rel: &str) -> Result<String, String> {
    let portable = rel.replace('\\', "/");
    let clean = validate_untrusted_rel(&portable, "mod package")?;
    let clean = clean
        .to_str()
        .ok_or("invalid mod package path")?
        .replace('\\', "/");
    if !clean.starts_with(".vikit-mods/archives/") {
        return Err("not a mod package path".into());
    }
    Ok(clean)
}

fn key(rel: &str) -> String {
    if cfg!(windows) {
        rel.to_lowercase()
    } else {
        rel.to_owned()
    }
}

pub(super) fn slug(id: &str) -> Result<&str, String> {
    let slug = id
        .strip_prefix("archive:")
        .ok_or("not an archive patch mod")?;
    validate_stem(slug)?;
    Ok(slug)
}

fn read_manifest(game_dir: &Path, id: &str) -> Result<(PathBuf, ArchiveManifest), String> {
    let manifest_path = checked_child(
        game_dir,
        &format!(".vikit-mods/archives/{}/manifest.json", slug(id)?),
    )?;
    let manifest: ArchiveManifest = read_json(&manifest_path)?;
    if manifest.version != 1 || manifest.files.is_empty() {
        return Err(format!("{id} has an unsupported or empty archive manifest"));
    }
    Ok((manifest_path.parent().unwrap().to_owned(), manifest))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let file = File::open(path).map_err(|e| format!("opening {}: {e}", path.display()))?;
    serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|e| format!("reading {}: {e}", path.display()))
}

pub(super) fn read_state(game_dir: &Path) -> Result<ArchiveState, String> {
    let path = checked_child(game_dir, ".vikit-mods/state.json")?;
    if !path.exists() {
        return Ok(ArchiveState::default());
    }
    read_json(&path)
}

pub(super) fn ordered_ids(state: &ArchiveState) -> Vec<String> {
    let mut remaining: BTreeSet<_> = state.applied.keys().cloned().collect();
    let mut ids = Vec::new();
    for id in state.load_order.iter().chain(&state.apply_order) {
        if remaining.remove(id) {
            ids.push(id.clone());
        }
    }
    ids.extend(remaining);
    ids
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StockFile {
    rel: String,
    stock_id: String,
    stock_size: u64,
    stock_hash: String,
    installed_hash: String,
    members: Vec<(String, String)>,
}

#[derive(Clone)]
struct StockSpec {
    rel: String,
    size: u64,
    hash: String,
}

impl StockSpec {
    fn from_file(file: &ArchiveFileSpec) -> Result<Self, String> {
        Ok(Self {
            rel: target_rel(&file.path)?,
            size: file.size,
            hash: file._sha256.to_ascii_lowercase(),
        })
    }

    fn verify(&self, path: &Path) -> Result<String, String> {
        let size = fs::metadata(path)
            .map_err(|e| format!("reading {}: {e}", path.display()))?
            .len();
        if size != self.size {
            return Err(format!(
                "stock size mismatch for {} (expected {}, got {size})",
                self.rel, self.size
            ));
        }
        let hash = sha256_file(path)?;
        if !self.hash.is_empty() && hash != self.hash {
            return Err(format!(
                "stock SHA-256 mismatch for {} ({})",
                self.rel,
                path.display()
            ));
        }
        Ok(hash)
    }
}

fn insert_spec(specs: &mut BTreeMap<String, StockSpec>, stock: StockSpec) -> Result<(), String> {
    let index = key(&stock.rel);
    if let Some(other) = specs.get_mut(&index) {
        if other.size != stock.size
            || (!other.hash.is_empty() && !stock.hash.is_empty() && other.hash != stock.hash)
        {
            return Err(format!(
                "mods disagree on the stock version of {}",
                stock.rel
            ));
        }
        if other.hash.is_empty() {
            other.hash = stock.hash;
        }
    } else {
        specs.insert(index, stock);
    }
    Ok(())
}

struct PatchHunk {
    hunk: ArchiveHunk,
    payload: PathBuf,
}

#[derive(Default)]
struct FilePlan {
    members: Vec<(String, String)>,
    hunks: Vec<PatchHunk>,
    solo_hash: String,
}

type SelectedArchive = (String, String, ArchiveManifest, PathBuf);

fn read_selection(game_dir: &Path, state: &ArchiveState) -> Result<Vec<SelectedArchive>, String> {
    ordered_ids(state)
        .into_iter()
        .map(|id| {
            let (dir, manifest) = read_manifest(game_dir, &id)?;
            let variant = state.applied[&id].clone();
            Ok((id, variant, manifest, dir))
        })
        .collect()
}

fn selection_conflicts(manifests: &[SelectedArchive]) -> Vec<ArchiveConflict> {
    let selection: Vec<_> = manifests
        .iter()
        .map(|(id, variant, manifest, _)| {
            (
                pretty_mod_name(id.strip_prefix("archive:").unwrap()),
                variant.clone(),
                manifest,
            )
        })
        .collect();
    detect_archive_conflicts(&selection)
}

fn missing_dependencies(state: &ArchiveState, manifests: &[SelectedArchive]) -> Vec<String> {
    let mut missing = Vec::new();
    for (id, _, manifest, _) in manifests {
        for required in &manifest.requires {
            if slug(required).is_err() || required == id {
                missing.push(format!(
                    "{id} declares an invalid archive dependency: {required}"
                ));
            } else if !state.applied.contains_key(required) {
                missing.push(format!("{id} requires {required} to be enabled"));
            }
        }
    }
    missing
}

fn conflict_description(c: &ArchiveConflict) -> String {
    if c.length == 0 {
        return format!(
            "{} ({}) and {} ({}) share an insertion point in {} at byte {}",
            c.mod_a, c.variant_a, c.mod_b, c.variant_b, c.file, c.offset
        );
    }
    format!(
        "{} ({}) and {} ({}) overlap in {} at byte {} ({} byte(s))",
        c.mod_a, c.variant_a, c.mod_b, c.variant_b, c.file, c.offset, c.length
    )
}

type PlanMaps = (BTreeMap<String, StockSpec>, BTreeMap<String, FilePlan>);

// Manifests describe positions in the stock file. The load order determines the
// selected recipes, then one pass in stock-offset order composes their hunks.
fn plan(manifests: Vec<SelectedArchive>) -> Result<PlanMaps, String> {
    let mut specs = BTreeMap::new();
    let mut plans = BTreeMap::<String, FilePlan>::new();
    let mut hashes = BTreeMap::new();
    for (id, variant, manifest, dir) in manifests {
        let mut seen = BTreeSet::new();
        for file in manifest.files {
            let stock = StockSpec::from_file(&file)?;
            let index = key(&stock.rel);
            if !seen.insert(index.clone()) {
                return Err(format!("{id} lists {} twice", stock.rel));
            }
            insert_spec(&mut specs, stock)?;
            let recipe = file
                .variants
                .get(&variant)
                .ok_or_else(|| format!("{id} has no variant '{variant}' for {}", file.path))?;
            let payload = checked_child(&dir, &recipe.payload)?;
            let payload_len = fs::metadata(&payload)
                .map_err(|e| format!("reading {}: {e}", payload.display()))?
                .len();
            let payload_hash = match hashes.entry(payload.clone()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => e.insert(sha256_file(&payload)?),
            };
            if !payload_hash.eq_ignore_ascii_case(&recipe.payload_sha256) {
                return Err(format!(
                    "payload hash mismatch for {id}: {}",
                    recipe.payload
                ));
            }
            let file_plan = plans.entry(index).or_default();
            validate_hunks(&file, recipe, payload_len)?;
            file_plan.members.push((id.clone(), variant.clone()));
            file_plan.solo_hash = recipe._sha256.to_ascii_lowercase();
            file_plan.hunks.extend(
                recipe
                    .hunks
                    .iter()
                    .filter(|h| h.remove != 0 || h.length != 0)
                    .cloned()
                    .map(|hunk| PatchHunk {
                        hunk,
                        payload: payload.clone(),
                    }),
            );
        }
    }
    for file in plans.values_mut() {
        file.hunks.sort_by_key(|p| p.hunk.offset);
    }
    Ok((specs, plans))
}

fn validate_hunks(
    file: &ArchiveFileSpec,
    recipe: &ArchiveVariantSpec,
    payload_len: u64,
) -> Result<(), String> {
    let mut pos = 0;
    let mut size = i128::from(file.size);
    for h in &recipe.hunks {
        let Some(end) = h.offset.checked_add(h.remove) else {
            return Err(format!("invalid hunk offset in {}", file.path));
        };
        if h.offset < pos
            || end > file.size
            || h.data_offset
                .checked_add(h.length)
                .is_none_or(|end| end > payload_len)
        {
            return Err(format!("invalid hunk boundaries in {}", file.path));
        }
        pos = end;
        size += i128::from(h.length) - i128::from(h.remove);
    }
    if size != i128::from(recipe.size) {
        return Err(format!("patched size mismatch in {}", file.path));
    }
    Ok(())
}

fn build_file(stock: &Path, dest: &Path, plan: &FilePlan) -> Result<(), String> {
    let mut input = File::open(stock).map_err(|e| format!("opening {}: {e}", stock.display()))?;
    let mut output = File::create(dest).map_err(|e| format!("creating {}: {e}", dest.display()))?;
    let mut payloads = BTreeMap::new();
    let mut buf = vec![0; 4 * 1024 * 1024];
    let mut pos = 0;
    for patch in &plan.hunks {
        let h = &patch.hunk;
        copy_exact(&mut input, &mut output, h.offset - pos, &mut buf)?;
        let payload = match payloads.entry(&patch.payload) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(File::open(&patch.payload).map_err(|e| e.to_string())?)
            }
        };
        payload
            .seek(SeekFrom::Start(h.data_offset))
            .map_err(|e| e.to_string())?;
        copy_exact(payload, &mut output, h.length, &mut buf)?;
        pos = h.offset + h.remove;
        input
            .seek(SeekFrom::Start(pos))
            .map_err(|e| e.to_string())?;
    }
    std::io::copy(&mut input, &mut output)
        .and_then(|_| output.sync_all())
        .map_err(|e| format!("writing {}: {e}", dest.display()))
}
fn transaction_path(game_dir: &Path) -> PathBuf {
    game_dir.join(".vikit-mods").join(TRANSACTION_DIR)
}

pub(super) fn pending(game_dir: &Path) -> bool {
    transaction_path(game_dir).join("journal.json").is_file()
}

fn default_install() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
struct Swap {
    rel: String,
    had_previous: bool,
    #[serde(default = "default_install")]
    install: bool,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    id: String,
    swaps: Vec<Swap>,
    retire: Vec<String>,
}

pub(super) struct Transaction<'a> {
    game_dir: &'a Path,
    dir: PathBuf,
    journal: Journal,
}

impl<'a> Transaction<'a> {
    pub(super) fn start(game_dir: &'a Path) -> Result<Self, String> {
        let dir = checked_child(game_dir, &format!(".vikit-mods/{TRANSACTION_DIR}"))?;
        fs::create_dir_all(&dir).map_err(|e| format!("creating archive transaction: {e}"))?;
        Ok(Self {
            game_dir,
            dir,
            journal: Journal {
                id: uuid::Uuid::new_v4().to_string(),
                swaps: Vec::new(),
                retire: Vec::new(),
            },
        })
    }

    fn stage(&mut self, rel: String, source: &Path) -> Result<(), String> {
        let index = self.journal.swaps.len();
        let dest = checked_child(self.game_dir, &rel)?;
        let parent = dest.parent().ok_or("archive path has no parent")?;
        fs::create_dir_all(parent).map_err(|e| format!("creating {}: {e}", parent.display()))?;
        let had_previous = dest.exists();
        if had_previous {
            OpenOptions::new().write(true).open(&dest).map_err(|e| {
                format!(
                    "opening {} for replacement. Close the game and check permissions: {e}",
                    dest.display()
                )
            })?;
            snapshot_file(&dest, &self.dir.join(format!("old-{index}")))?;
        }
        snapshot_file(source, &self.dir.join(format!("new-{index}")))?;
        self.journal.swaps.push(Swap {
            rel,
            had_previous,
            install: true,
        });
        Ok(())
    }

    pub(super) fn stage_game_file(&mut self, rel: String, source: &Path) -> Result<(), String> {
        target_rel(&rel)?;
        if !source.is_file() {
            return Err(format!(
                "transaction source is missing: {}",
                source.display()
            ));
        }
        self.stage(rel, source)
    }

    pub(super) fn write_game_file(&mut self, rel: String, contents: &[u8]) -> Result<(), String> {
        target_rel(&rel)?;
        let dest = checked_child(self.game_dir, &rel)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        let had_previous = dest.exists();
        if had_previous {
            if !dest.is_file() {
                return Err(format!("transaction target is not a file: {rel}"));
            }
            let index = self.journal.swaps.len();
            snapshot_file(&dest, &self.dir.join(format!("old-{index}")))?;
        }
        let index = self.journal.swaps.len();
        std::fs::write(self.dir.join(format!("new-{index}")), contents)
            .map_err(|e| format!("staging {rel}: {e}"))?;
        self.journal.swaps.push(Swap {
            rel,
            had_previous,
            install: true,
        });
        Ok(())
    }

    pub(super) fn remove_game_file(&mut self, rel: String) -> Result<(), String> {
        target_rel(&rel)?;
        let dest = checked_child(self.game_dir, &rel)?;
        let had_previous = dest.exists();
        if had_previous {
            if !dest.is_file() {
                return Err(format!("transaction removal is not a file: {rel}"));
            }
            let index = self.journal.swaps.len();
            snapshot_file(&dest, &self.dir.join(format!("old-{index}")))?;
        }
        self.journal.swaps.push(Swap {
            rel,
            had_previous,
            install: false,
        });
        Ok(())
    }

    pub(super) fn stage_package_file(&mut self, rel: String, source: &Path) -> Result<(), String> {
        package_rel(&rel)?;
        if !source.is_file() {
            return Err(format!(
                "transaction source is missing: {}",
                source.display()
            ));
        }
        let dest = checked_child(self.game_dir, &rel)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        self.stage(rel, source)
    }

    pub(super) fn remove_package_file(&mut self, rel: String) -> Result<(), String> {
        package_rel(&rel)?;
        let dest = checked_child(self.game_dir, &rel)?;
        let had_previous = dest.exists();
        if had_previous {
            if !dest.is_file() {
                return Err(format!("transaction removal is not a file: {rel}"));
            }
            let index = self.journal.swaps.len();
            snapshot_file(&dest, &self.dir.join(format!("old-{index}")))?;
        }
        self.journal.swaps.push(Swap {
            rel,
            had_previous,
            install: false,
        });
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn test_new_path(&self, index: usize) -> PathBuf {
        self.dir.join(format!("new-{index}"))
    }

    #[cfg(test)]
    pub(super) fn test_journal_id(&self) -> String {
        self.journal.id.clone()
    }

    pub(super) fn publish(&self) -> Result<(), String> {
        let draft = self.dir.join("journal.tmp");
        let mut file =
            File::create(&draft).map_err(|e| format!("creating archive journal: {e}"))?;
        serde_json::to_writer(&mut file, &self.journal)
            .map_err(|e| format!("writing archive journal: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("saving archive journal: {e}"))?;
        drop(file);
        replace_file(&draft, &self.dir.join("journal.json"))
    }

    pub(super) fn commit(self, state: &mut ArchiveState) -> Result<(), String> {
        self.publish()?;
        let result = (|| {
            for (index, swap) in self.journal.swaps.iter().enumerate() {
                let dest = checked_child(self.game_dir, &swap.rel)?;
                if swap.install {
                    replace_file(&self.dir.join(format!("new-{index}")), &dest)?;
                } else {
                    remove_file(&dest)?;
                }
            }
            state.transaction_id = Some(self.journal.id.clone());
            save_archive_state(self.game_dir, state)
        })();
        match result {
            Ok(()) => {
                // If cleanup is interrupted the committed state still owns the new
                // archives. The next operation will finish retiring recovery files.
                let _ = finish_journal(self.game_dir, &self.dir, &self.journal, true);
                Ok(())
            }
            Err(error) => match finish_journal(self.game_dir, &self.dir, &self.journal, false) {
                Ok(()) => Err(error),
                Err(rollback) => Err(format!("{error}. Archive rollback is pending: {rollback}")),
            },
        }
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.dir.join("journal.json").exists() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

fn snapshot_file(source: &Path, dest: &Path) -> Result<(), String> {
    // The launcher only replaces archives. Hard links therefore preserve the
    // previous file across a swap without copying multi-gigabyte archives twice.
    if fs::hard_link(source, dest).is_err() {
        fs::copy(source, dest).map_err(|e| format!("copying {}: {e}", source.display()))?;
        OpenOptions::new()
            .write(true)
            .open(dest)
            .and_then(|file| file.sync_all())
            .map_err(|e| format!("saving {}: {e}", dest.display()))?;
    }
    Ok(())
}

fn remove_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cleaning up {}: {e}", path.display())),
    }
}

fn finish_journal(
    game_dir: &Path,
    dir: &Path,
    journal: &Journal,
    committed: bool,
) -> Result<(), String> {
    for swap in &journal.swaps {
        if let Some(id) = swap.rel.strip_prefix(".vikit-mods/stock/") {
            stock_rel(id)?;
        } else if package_rel(&swap.rel).is_err() {
            target_rel(&swap.rel)?;
        }
    }
    for rel in &journal.retire {
        if let Some(id) = rel.strip_prefix(".vikit-mods/stock/") {
            stock_rel(id)?;
        } else if let Some(backup) = rel.strip_prefix(".vikit-mods/backups/") {
            target_rel(backup)?;
        } else if let Some(record) = rel.strip_prefix(".vikit-mods/undo/") {
            let (id, ext) = record.rsplit_once('.').ok_or("invalid undo journal path")?;
            validate_stem(id)?;
            if ext != "json" && ext != "bin" {
                return Err("invalid undo journal path".into());
            }
        } else {
            return Err(format!("invalid archive cleanup path {rel}"));
        }
    }
    if committed {
        for rel in &journal.retire {
            remove_file(&checked_child(game_dir, rel)?)?;
        }
    } else {
        for (i, swap) in journal.swaps.iter().enumerate().rev() {
            let dest = checked_child(game_dir, &swap.rel)?;
            if !swap.install {
                if swap.had_previous {
                    let old = dir.join(format!("old-{i}"));
                    if old.is_file() {
                        replace_file(&old, &dest)?;
                    } else {
                        return Err(format!("Missing rollback file for {}", swap.rel));
                    }
                }
                continue;
            }
            // A replacement consumes its staged file. An unconsumed stage was
            // never installed. A successful rollback consumes its old-i file.
            if dir.join(format!("new-{i}")).exists() {
                continue;
            }
            if swap.had_previous {
                let old = dir.join(format!("old-{i}"));
                if old.is_file() {
                    replace_file(&old, &dest)?;
                } else if !dest.is_file() {
                    return Err(format!("Missing rollback file for {}", swap.rel));
                }
            } else {
                remove_file(&dest)?;
            }
        }
    }
    remove_file(&dir.join("journal.json"))?;
    // Removing scratch data must not affect the outcome of a committed rollback.
    let _ = fs::remove_dir_all(dir);
    Ok(())
}

pub(super) fn recover(game_dir: &Path) -> Result<ArchiveState, String> {
    let state = read_state(game_dir)?;
    let dir = checked_child(game_dir, &format!(".vikit-mods/{TRANSACTION_DIR}"))?;
    let path = dir.join("journal.json");
    if path.is_file() {
        let journal: Journal = read_json(&path)?;
        let committed = state.transaction_id.as_deref() == Some(journal.id.as_str());
        finish_journal(game_dir, &dir, &journal, committed)?;
    } else if dir.is_dir() {
        // No game path can be replaced before the journal is published.
        fs::remove_dir_all(&dir).map_err(|e| format!("cleaning interrupted staging: {e}"))?;
    }
    Ok(state)
}

fn stock_rel(id: &str) -> Result<String, String> {
    validate_stem(id)?;
    Ok(format!(".vikit-mods/stock/{id}"))
}

struct UndoRecord {
    slug: String,
    entries: Vec<UndoEntry>,
    bin: PathBuf,
    order: Option<u64>,
    modified: Option<std::time::SystemTime>,
}

fn undo_records(game_dir: &Path, state: &ArchiveState) -> Result<Vec<UndoRecord>, String> {
    let root = checked_child(game_dir, ".vikit-mods/undo")?;
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut slugs = BTreeSet::new();
    for entry in fs::read_dir(&root).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("json" | "bin")
        ) {
            let slug = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("invalid undo filename")?;
            validate_stem(slug)?;
            slugs.insert(slug.to_owned());
        }
    }
    let mut records = Vec::new();
    for slug in slugs {
        let json = checked_child(&root, &format!("{slug}.json"))?;
        let bin = checked_child(&root, &format!("{slug}.bin"))?;
        let manifest: UndoManifest = read_json(&json)?;
        let length = fs::metadata(&bin)
            .map_err(|e| format!("missing undo data for {slug}: {e}"))?
            .len();
        for entry in &manifest.entries {
            if entry
                .data_offset
                .checked_add(entry.length)
                .is_none_or(|end| end > length)
            {
                return Err(format!("invalid undo data for {slug}"));
            }
        }
        records.push(UndoRecord {
            slug,
            entries: manifest.entries,
            bin,
            order: manifest.apply_sequence,
            modified: mtime(&json),
        });
    }
    // State records the actual apply order, separately from the editable load order.
    // Legacy orphans have file times, and newer undo records may carry a sequence.
    let rank = |slug: &str| {
        state
            .apply_order
            .iter()
            .position(|id| id.strip_prefix("archive:") == Some(slug))
    };
    let mut ordered = Vec::new();
    let mut unrecorded = Vec::new();
    for record in records {
        if let Some(rank) = rank(&record.slug) {
            ordered.push((rank, record));
        } else {
            unrecorded.push(record);
        }
    }
    ordered.sort_by_key(|(rank, _)| *rank);
    let mut records: Vec<_> = ordered.into_iter().map(|(_, record)| record).collect();
    if unrecorded.iter().all(|record| record.order.is_some()) {
        unrecorded.sort_by_key(|r| (r.order, r.modified, r.slug.clone()));
    } else {
        unrecorded.sort_by_key(|r| (r.modified, r.slug.clone()));
    }
    if records.is_empty() {
        return Ok(unrecorded);
    }
    // Records absent from the committed order are normally failed applies, and
    // must be undone first. The reconstructed stock hash remains the final check.
    records.extend(unrecorded);
    Ok(records)
}

fn legacy_specs(
    game_dir: &Path,
    needed: &BTreeSet<String>,
) -> Result<BTreeMap<String, Vec<StockSpec>>, String> {
    let mut specs = BTreeMap::<_, Vec<_>>::new();
    let root = archive_root_dir(game_dir);
    if let Ok(dirs) = fs::read_dir(root) {
        for dir in dirs.flatten() {
            let Some(slug) = dir.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Ok((_, manifest)) = read_manifest(game_dir, &format!("archive:{slug}")) else {
                continue;
            };
            for file in &manifest.files {
                let Ok(spec) = StockSpec::from_file(file) else {
                    continue;
                };
                if !spec.hash.is_empty() && needed.contains(&key(&spec.rel)) {
                    specs.entry(key(&spec.rel)).or_default().push(spec);
                }
            }
        }
    }
    Ok(specs)
}

fn restore_legacy(
    game_dir: &Path,
    old: &ArchiveState,
    tx: &mut Transaction<'_>,
    recover_stock: bool,
) -> Result<BTreeMap<String, (StockSpec, PathBuf)>, String> {
    let records = undo_records(game_dir, old)?;
    let mut targets = BTreeMap::new();
    for record in &records {
        for entry in &record.entries {
            let rel = target_rel(&entry.file)?;
            targets.insert(key(&rel), (rel, None));
        }
        tx.journal
            .retire
            .push(format!(".vikit-mods/undo/{}.json", record.slug));
        tx.journal
            .retire
            .push(format!(".vikit-mods/undo/{}.bin", record.slug));
    }
    let backups = checked_child(game_dir, ".vikit-mods/backups")?;
    if backups.is_dir() {
        for entry in WalkDir::new(&backups).follow_links(false) {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().is_file() {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(&backups)
                .map_err(|e| e.to_string())?;
            let rel = target_rel(relative.to_str().ok_or("invalid backup path")?)?;
            let backup_rel = format!(".vikit-mods/backups/{rel}");
            let path = checked_child(game_dir, &backup_rel)?;
            targets.insert(key(&rel), (rel, Some(path)));
            tx.journal.retire.push(backup_rel);
        }
    }
    let mut recorded_targets = BTreeSet::new();
    for record in &records {
        for entry in &record.entries {
            recorded_targets.insert(key(&target_rel(&entry.file)?));
        }
    }
    // A state-only legacy entry can be cleared only if its targets are provably
    // stock already or can be restored from a backup/undo record.
    if old.files.is_empty() {
        for id in old.applied.keys() {
            let (_, manifest) = read_manifest(game_dir, id)?;
            for file in manifest.files {
                let rel = target_rel(&file.path)?;
                recorded_targets.insert(key(&rel));
                targets.entry(key(&rel)).or_insert((rel, None));
            }
        }
    }
    if targets.is_empty() {
        return Ok(BTreeMap::new());
    }
    let needed = targets.keys().cloned().collect();
    let specs = legacy_specs(game_dir, &needed)?;
    let mut stock = BTreeMap::new();
    for (i, (index, (rel, backup))) in targets.into_iter().enumerate() {
        let has_backup = backup.is_some();
        let source = match backup {
            Some(path) => path,
            None => {
                let target = checked_child(game_dir, &rel)?;
                let staged = tx.dir.join(format!("legacy-{i}"));
                fs::copy(&target, &staged)
                    .map_err(|e| format!("staging {rel} for recovery: {e}"))?;
                let mut output = OpenOptions::new()
                    .write(true)
                    .open(&staged)
                    .map_err(|e| e.to_string())?;
                let size = output.metadata().map_err(|e| e.to_string())?.len();
                let mut buf = vec![0; 4 * 1024 * 1024];
                for record in records.iter().rev() {
                    let mut undo = File::open(&record.bin).map_err(|e| e.to_string())?;
                    for entry in record.entries.iter().rev() {
                        if key(&target_rel(&entry.file)?) != index {
                            continue;
                        }
                        if entry
                            .offset
                            .checked_add(entry.length)
                            .is_none_or(|end| end > size)
                        {
                            return Err(format!("invalid undo range for {rel}"));
                        }
                        undo.seek(SeekFrom::Start(entry.data_offset))
                            .map_err(|e| e.to_string())?;
                        output
                            .seek(SeekFrom::Start(entry.offset))
                            .map_err(|e| e.to_string())?;
                        copy_exact(&mut undo, &mut output, entry.length, &mut buf)?;
                    }
                }
                output.sync_all().map_err(|e| e.to_string())?;
                staged
            }
        };
        let length = fs::metadata(&source).map_err(|e| e.to_string())?.len();
        let hash = sha256_file(&source)?;
        let verified = specs.get(&index).is_some_and(|variants| {
            variants
                .iter()
                .any(|spec| spec.size == length && spec.hash == hash)
        });
        if !verified && specs.contains_key(&index) {
            return Err(format!(
                "recovery data for {rel} does not reconstruct a verified stock archive"
            ));
        }
        if has_backup && !recover_stock && !recorded_targets.contains(&index) {
            let live = checked_child(game_dir, &rel)?;
            if !live.is_file() || sha256_file(&live)? != hash {
                return Err(format!(
                    "Unrecorded archive edits for {rel}. Use Verify & Restore Stock Archives first."
                ));
            }
        }
        stock.insert(
            index,
            (
                StockSpec {
                    rel,
                    size: length,
                    hash,
                },
                source,
            ),
        );
    }
    Ok(stock)
}
pub(super) fn rebuild(
    game: &GameEntry,
    old: &ArchiveState,
    mut next: ArchiveState,
    recover_stock: bool,
    before_commit: impl FnOnce(&mut Transaction) -> Result<(), String>,
) -> Result<usize, String> {
    let game_dir = &game.game_dir;
    let manifests = read_selection(game_dir, &next)?;
    let conflicts = selection_conflicts(&manifests);
    if !conflicts.is_empty() {
        let details = conflicts
            .iter()
            .map(conflict_description)
            .collect::<Vec<_>>();
        return Err(format!("Archive conflict. {}", details.join(". ")));
    }
    let missing = missing_dependencies(&next, &manifests);
    if !missing.is_empty() {
        return Err(format!("Archive dependencies. {}", missing.join(". ")));
    }
    let (specs, plans) = plan(manifests)?;
    let mut tx = Transaction::start(game_dir)?;
    let legacy = restore_legacy(game_dir, old, &mut tx, recover_stock)?;
    let all_keys: BTreeSet<_> = plans
        .keys()
        .chain(legacy.keys())
        .chain(old.files.keys())
        .cloned()
        .collect();
    next.files.clear();
    let mut changed = 0;
    for (i, index) in all_keys.into_iter().enumerate() {
        let spec = specs.get(&index);
        let legacy = legacy.get(&index);
        let previous = old.files.get(&index);
        let plan = plans.get(&index);
        let rel = previous
            .map(|p| p.rel.as_str())
            .or_else(|| legacy.map(|(s, _)| s.rel.as_str()))
            .or_else(|| spec.map(|s| s.rel.as_str()))
            .ok_or("missing archive target")?;
        let rel = target_rel(rel)?;
        let live = checked_child(game_dir, &rel)?;
        if !recover_stock
            && previous
                .zip(plan)
                .is_some_and(|(p, f)| p.members == f.members)
            && legacy.is_none()
        {
            next.files.insert(index, previous.unwrap().clone());
            continue;
        }
        let live_hash;
        let stock;
        let stock_id;
        let proof;
        if let Some(previous) = previous {
            if legacy.is_some() {
                return Err(format!(
                    "both managed and legacy recovery data reference {rel}"
                ));
            }
            stock_id = previous.stock_id.clone();
            stock = checked_child(game_dir, &stock_rel(&stock_id)?)?;
            proof = StockSpec {
                rel: rel.clone(),
                size: previous.stock_size,
                hash: previous.stock_hash.clone(),
            };
            proof.verify(&stock)?;
            live_hash = live.is_file().then(|| sha256_file(&live)).transpose()?;
            if !recover_stock && live_hash.as_deref() != Some(&previous.installed_hash) {
                return Err(format!(
                    "{rel} changed outside the launcher. Use Verify & Restore Stock Archives."
                ));
            }
            if plan.is_none() {
                tx.journal.retire.push(stock_rel(&stock_id)?);
            }
        } else {
            stock_id = format!("{}-{i}", tx.journal.id);
            if let Some((verified, source)) = legacy {
                stock = source.clone();
                proof = verified.clone();
                live_hash = live.is_file().then(|| sha256_file(&live)).transpose()?;
            } else {
                stock = live.clone();
                let spec = spec.ok_or("missing stock manifest")?;
                let hash = spec.verify(&stock)?;
                proof = StockSpec {
                    rel: rel.clone(),
                    size: spec.size,
                    hash: hash.clone(),
                };
                live_hash = Some(hash);
            }
        }
        if let Some(spec) = spec {
            if spec.size != proof.size || (!spec.hash.is_empty() && spec.hash != proof.hash) {
                return Err(format!(
                    "stock manifest does not match the verified base for {rel}"
                ));
            }
        }
        let (source, hash) = if let Some(plan) = plan {
            let output = tx.dir.join(format!("built-{i}"));
            build_file(&stock, &output, plan)?;
            let hash = sha256_file(&output)?;
            if plan.members.len() == 1 && !plan.solo_hash.is_empty() && plan.solo_hash != hash {
                return Err(format!("patched SHA-256 mismatch for {rel}"));
            }
            if previous.is_none() {
                let stock_source = if stock == live && live_hash.as_deref() == Some(&hash) {
                    &output
                } else {
                    &stock
                };
                tx.stage(stock_rel(&stock_id)?, stock_source)?;
            }
            next.files.insert(
                index,
                StockFile {
                    rel: rel.clone(),
                    stock_id,
                    stock_size: proof.size,
                    stock_hash: proof.hash,
                    installed_hash: hash.clone(),
                    members: plan.members.clone(),
                },
            );
            (output, hash)
        } else {
            (stock, proof.hash)
        };
        if live_hash.as_deref() != Some(&hash) {
            tx.stage(rel, &source)?;
        }
        changed += 1;
    }
    next.apply_order = ordered_ids(&next);
    ensure_game_stopped(game)?;
    before_commit(&mut tx)?;
    tx.commit(&mut next)?;
    Ok(changed)
}

pub(super) fn cleanup_empty_stages(game_dir: &Path) {
    for stage in stage_dirs(game_dir) {
        let _ = fs::remove_dir(&stage);
    }
}
pub(super) fn same_target(a: &str, b: &str) -> bool {
    match (target_rel(a), target_rel(b)) {
        (Ok(a), Ok(b)) => key(&a) == key(&b),
        _ => false,
    }
}

pub(super) fn legacy_backup_needed(
    game_dir: &Path,
    id: &str,
    state: &ArchiveState,
) -> Result<Option<String>, String> {
    let root = backup_root_dir(game_dir);
    if !root.is_dir() {
        return Ok(None);
    }
    let (_, manifest) = read_manifest(game_dir, id)?;
    for file in manifest.files {
        let rel = target_rel(&file.path)?;
        if !state.files.contains_key(&key(&rel))
            && checked_child(game_dir, &format!(".vikit-mods/backups/{rel}"))?.is_file()
        {
            return Ok(Some(rel));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filesystem_lock_excludes_other_operations_and_runtime_jobs() {
        let game = tempfile::tempdir().unwrap();
        let root = game.path();
        {
            let _operation = lock(root).unwrap();
            assert!(open_lockfile(root).unwrap().try_lock().is_err());
            assert!(lock_for_job(root).is_err());
        }
        {
            let _job = lock_for_job(root).unwrap();
            assert!(lock(root).is_err());
        }
        lock(root).unwrap();
    }

    #[test]
    fn failed_second_swap_restores_first_and_keeps_old_state() {
        let game = tempfile::tempdir().unwrap();
        let root = game.path();
        let _lock = lock(root).unwrap();
        let mut state = ArchiveState::default();
        save_archive_state(root, &state).unwrap();
        fs::write(root.join("a"), b"old a").unwrap();
        fs::write(root.join("b"), b"old b").unwrap();
        fs::write(root.join("source"), b"new").unwrap();
        let mut tx = Transaction::start(root).unwrap();
        tx.stage("a".into(), &root.join("source")).unwrap();
        tx.stage("b".into(), &root.join("source")).unwrap();
        // Keep the second target locked against replacement after preflight.
        #[cfg(windows)]
        let _locked_b = {
            use std::os::windows::fs::OpenOptionsExt;
            OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(root.join("b"))
                .unwrap()
        };
        #[cfg(not(windows))]
        {
            fs::remove_file(root.join("b")).unwrap();
            fs::create_dir(root.join("b")).unwrap();
        }
        assert!(tx.commit(&mut state).is_err());
        assert_eq!(fs::read(root.join("a")).unwrap(), b"old a");
        #[cfg(windows)]
        assert_eq!(fs::read(root.join("b")).unwrap(), b"old b");
        assert!(read_state(root).unwrap().transaction_id.is_none());
        assert!(!transaction_path(root).exists());
    }

    #[test]
    fn interrupted_swap_is_recovered_using_published_journal() {
        for committed in [false, true] {
            let game = tempfile::tempdir().unwrap();
            let root = game.path();
            let _lock = lock(root).unwrap();
            fs::write(root.join("archive"), b"old").unwrap();
            fs::write(root.join("source"), b"new").unwrap();
            let mut tx = Transaction::start(root).unwrap();
            tx.stage("archive".into(), &root.join("source")).unwrap();
            tx.publish().unwrap();
            replace_file(&tx.dir.join("new-0"), &root.join("archive")).unwrap();
            if committed {
                save_archive_state(
                    root,
                    &ArchiveState {
                        transaction_id: Some(tx.journal.id.clone()),
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            drop(tx);
            drop(_lock);
            assert!(lock_for_job(root).unwrap_err().contains("interrupted"));
            {
                let _recovery_lock = lock(root).unwrap();
                recover(root).unwrap();
            }
            assert_eq!(
                fs::read(root.join("archive")).unwrap(),
                if committed { b"new" } else { b"old" }
            );
            assert!(!pending(root));
            assert!(lock_for_job(root).is_ok());
        }
    }
    #[test]
    fn interrupted_create_and_delete_are_recovered_using_journal() {
        for committed in [false, true] {
            let game = tempfile::tempdir().unwrap();
            let root = game.path();
            let _lock = lock(root).unwrap();
            fs::write(root.join("delete-me"), b"old").unwrap();
            fs::write(root.join("source"), b"new").unwrap();
            let mut tx = Transaction::start(root).unwrap();
            tx.stage_game_file("created".into(), &root.join("source"))
                .unwrap();
            tx.remove_game_file("delete-me".into()).unwrap();
            tx.publish().unwrap();
            replace_file(&tx.dir.join("new-0"), &root.join("created")).unwrap();
            remove_file(&root.join("delete-me")).unwrap();
            if committed {
                save_archive_state(
                    root,
                    &ArchiveState {
                        transaction_id: Some(tx.journal.id.clone()),
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            drop(tx);
            drop(_lock);
            {
                let _recovery_lock = lock(root).unwrap();
                recover(root).unwrap();
            }
            assert_eq!(root.join("created").is_file(), committed);
            assert_eq!(root.join("delete-me").is_file(), !committed);
            if !committed {
                assert_eq!(fs::read(root.join("delete-me")).unwrap(), b"old");
            }
            assert!(!pending(root));
        }
    }
}

pub(super) fn lock_for_preflight(game_dir: &Path) -> Result<PreflightLock, String> {
    let guard = ARCHIVE_OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let path = checked_child(game_dir, ".vikit-mods/archive.lock")?;
    let file = match File::open(path) {
        Ok(file) => {
            file.try_lock_shared().map_err(|e| {
                format!("Mod files are changing. Check again when the operation finishes ({e}).")
            })?;
            Some(file)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("opening archive lock: {e}")),
    };
    // Keep the guards together for the duration of the scan without creating
    // a lockfile in a game that has not used mod management yet.
    Ok(PreflightLock {
        _file: file,
        _guard: guard,
    })
}

pub(super) struct PreflightLock {
    _file: Option<File>,
    _guard: MutexGuard<'static, ()>,
}

pub(super) fn check_preflight(
    game: &GameEntry,
    old: &ArchiveState,
    next: &ArchiveState,
    will_rebuild: bool,
    restoring: bool,
    report: &mut preflight::ModPreflight,
) {
    use preflight::Category;

    let game_dir = &game.game_dir;
    let result = (|| -> Result<(), String> {
        let manifests = read_selection(game_dir, next)?;
        report.conflicts(selection_conflicts(&manifests));
        for dependency in missing_dependencies(next, &manifests) {
            report.issue(Category::Dependencies, true, dependency);
        }
        let (specs, plans) = plan(manifests)?;
        let (legacy, legacy_bytes) = legacy_preflight(game_dir, old)?;
        if !legacy.is_empty() {
            report.issue(Category::Compatibility, false, "Legacy backup data was found. The transaction checks the reconstructed stock hashes before replacing any files.");
        }
        let mut required = if will_rebuild { legacy_bytes } else { 0 };
        let mut fallback = required;
        let targets: BTreeSet<_> = specs
            .keys()
            .chain(old.files.keys())
            .chain(legacy.keys())
            .collect();

        for index in targets {
            let spec = specs.get(index);
            let previous = old.files.get(index);
            let planned = plans.get(index);
            let legacy_target = legacy.get(index);
            let rel = previous
                .map(|p| p.rel.as_str())
                .or_else(|| spec.map(|s| s.rel.as_str()))
                .or_else(|| legacy_target.map(|(r, _)| r.as_str()))
                .ok_or("missing archive target")?;
            let live = checked_child(game_dir, &target_rel(rel)?)?;
            let live_size = live
                .metadata()
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());

            if let Some(previous) = previous {
                let stock = checked_child(game_dir, &stock_rel(&previous.stock_id)?)?;
                if stock
                    .metadata()
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len())
                    != Some(previous.stock_size)
                {
                    report.issue(
                        Category::Compatibility,
                        true,
                        format!(
                            "The verified stock copy of {rel} is missing or has the wrong size."
                        ),
                    );
                }
                if spec.is_some_and(|s| {
                    s.size != previous.stock_size
                        || (!s.hash.is_empty() && s.hash != previous.stock_hash)
                }) {
                    report.issue(
                        Category::Compatibility,
                        true,
                        format!("The mod expects a different stock version of {rel}."),
                    );
                }
                if !restoring && live_size.is_none() {
                    report.issue(
                        Category::Compatibility,
                        true,
                        format!("{rel} is missing. Use Verify & Restore Stock Archives."),
                    );
                }
            } else if let (Some(spec), None) = (spec, legacy_target) {
                if let Err(error) = spec.verify(&live) {
                    report.issue(Category::Compatibility, true, error);
                }
            }

            if !will_rebuild
                || (legacy_target.is_none()
                    && previous
                        .zip(planned)
                        .is_some_and(|(p, f)| p.members == f.members))
            {
                continue;
            }
            let stock_size = previous
                .map(|p| p.stock_size)
                .or_else(|| spec.map(|s| s.size))
                .or_else(|| legacy_target.map(|(_, size)| *size))
                .unwrap_or(0);
            let mut fallback_for_file = live_size.unwrap_or(0);
            if let Some(planned) = planned {
                let output_size =
                    planned
                        .hunks
                        .iter()
                        .fold(i128::from(stock_size), |size, patch| {
                            size + i128::from(patch.hunk.length) - i128::from(patch.hunk.remove)
                        });
                let output_size = u64::try_from(output_size)
                    .map_err(|_| format!("Invalid combined output size for {rel}"))?;
                required = required.saturating_add(output_size);
                fallback_for_file = fallback_for_file.saturating_add(output_size.saturating_mul(2));
                if previous.is_none() {
                    fallback_for_file = fallback_for_file.saturating_add(stock_size);
                }
            } else {
                fallback_for_file = fallback_for_file.saturating_add(stock_size);
            }
            fallback = fallback.saturating_add(fallback_for_file);
        }
        report.disk(game_dir, required, fallback);
        Ok(())
    })();
    if let Err(error) = result {
        report.issue(Category::Compatibility, true, error);
        report.issue(
            Category::DiskSpace,
            false,
            "The staging estimate is unavailable until the archive plan can be read.",
        );
    }
}

type LegacyPreflight = (BTreeMap<String, (String, u64)>, u64);

fn legacy_preflight(game_dir: &Path, old: &ArchiveState) -> Result<LegacyPreflight, String> {
    let mut targets = BTreeMap::new();
    let mut reconstruct = BTreeSet::new();
    for record in undo_records(game_dir, old)? {
        for entry in record.entries {
            let rel = target_rel(&entry.file)?;
            reconstruct.insert(rel);
        }
    }
    let backups = checked_child(game_dir, ".vikit-mods/backups")?;
    if backups.is_dir() {
        for entry in WalkDir::new(&backups).follow_links(false) {
            let entry = entry.map_err(|e| format!("reading stock backups: {e}"))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(&backups)
                .map_err(|e| e.to_string())?;
            let rel = target_rel(rel.to_str().ok_or("invalid backup path")?)?;
            let bytes = entry.metadata().map_err(|e| e.to_string())?.len();
            targets.insert(key(&rel), (rel, bytes));
        }
    }
    if old.files.is_empty() {
        for id in old.applied.keys() {
            let (_, manifest) = read_manifest(game_dir, id)?;
            for file in manifest.files {
                reconstruct.insert(target_rel(&file.path)?);
            }
        }
    }
    let mut bytes_to_reconstruct = 0u64;
    for rel in reconstruct {
        let index = key(&rel);
        if targets.contains_key(&index) {
            continue;
        }
        let live = checked_child(game_dir, &rel)?;
        let bytes = live
            .metadata()
            .map_err(|e| format!("reading {rel} for undo recovery: {e}"))?
            .len();
        bytes_to_reconstruct = bytes_to_reconstruct.saturating_add(bytes);
        targets.insert(index, (rel, bytes));
    }
    Ok((targets, bytes_to_reconstruct))
}
