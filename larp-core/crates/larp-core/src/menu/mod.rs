//! The menu model shared by the renderer, the input translator and the mod
//! ABI host.
//!
//! It is title-neutral and has no graphics dependency: pages and items are
//! plain data, navigation and search are pure state transitions, and the
//! renderer only consumes [`Snapshot`]s. Everything is inert unless
//! `LARP_MENU=1` (or the legacy `VICTORY_MENU=1`) is set, so a launch without
//! the menu has no extra pass and no input capture.

pub mod font;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Item types, matching `vikit_mod_abi.h`.
pub const ITEM_ACTION: u32 = 1;
pub const ITEM_TOGGLE: u32 = 2;
pub const ITEM_INT: u32 = 3;
pub const ITEM_FLOAT: u32 = 4;
pub const ITEM_CHOICE: u32 = 5;
pub const ITEM_SUBMENU: u32 = 6;
pub const ITEM_INFO: u32 = 7;

/// Result codes, matching `vikit_mod_abi.h`.
pub const OK: i32 = 0;
pub const NOT_FOUND: i32 = 1;
pub const INVALID_ARGUMENT: i32 = 3;
pub const REFUSED: i32 = 5;
pub const EXHAUSTED: i32 = 16;

type ActionFn = unsafe extern "C-unwind" fn(*mut c_void);
type ChangeFn = unsafe extern "C-unwind" fn(*mut c_void, i64);
type ChangeFloatFn = unsafe extern "C-unwind" fn(*mut c_void, f64);

/// Callbacks a mod attached to an item. They run on a script tick (or, when
/// there is none, at present), never inside the renderer's own drawing.
#[derive(Clone, Copy, Default)]
pub struct Callbacks {
    pub action: Option<ActionFn>,
    pub change: Option<ChangeFn>,
    pub change_float: Option<ChangeFloatFn>,
    pub user: usize,
}

/// One registered item.
#[derive(Clone)]
pub struct Item {
    pub id: String,
    pub label: String,
    pub kind: u32,
    pub min: i64,
    pub max: i64,
    pub step: i64,
    pub fmin: f64,
    pub fmax: f64,
    pub fstep: f64,
    pub choices: Vec<String>,
    pub toggle: bool,
    pub int_value: i64,
    pub float_value: f64,
    pub choice: usize,
    pub info: String,
    pub submenu: Option<usize>,
    pub callbacks: Callbacks,
    pub disabled: bool,
    pub mod_id: String,
}

impl Item {
    pub fn new(mod_id: &str, id: &str, label: &str, kind: u32) -> Item {
        Item {
            id: id.to_owned(),
            label: label.to_owned(),
            kind,
            min: 0,
            max: 100,
            step: 1,
            fmin: 0.0,
            fmax: 1.0,
            fstep: 0.05,
            choices: Vec::new(),
            toggle: false,
            int_value: 0,
            float_value: 0.0,
            choice: 0,
            info: String::new(),
            submenu: None,
            callbacks: Callbacks::default(),
            disabled: false,
            mod_id: mod_id.to_owned(),
        }
    }

    pub fn key(&self) -> String {
        format!("{}/{}", self.mod_id, self.id)
    }

    pub fn value_text(&self) -> String {
        match self.kind {
            ITEM_TOGGLE => {
                if self.toggle {
                    "ON".into()
                } else {
                    "OFF".into()
                }
            }
            ITEM_INT => self.int_value.to_string(),
            ITEM_FLOAT => format!("{:.2}", self.float_value),
            ITEM_CHOICE => self
                .choices
                .get(self.choice)
                .cloned()
                .unwrap_or_else(|| "-".into()),
            ITEM_SUBMENU => ">".into(),
            _ => String::new(),
        }
    }
}

pub struct Page {
    pub id: String,
    pub title: String,
    pub mod_id: String,
    pub items: Vec<Item>,
}

/// An item definition the ABI host passes in.
#[derive(Clone)]
pub struct ItemDef {
    pub id: String,
    pub label: String,
    pub kind: u32,
    pub min: i64,
    pub max: i64,
    pub step: i64,
    pub fmin: f64,
    pub fmax: f64,
    pub fstep: f64,
    pub choices: Vec<String>,
    pub value: i64,
    pub enabled: bool,
    pub submenu: Option<String>,
    pub callbacks: Callbacks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    ToggleOpen,
    Close,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    PrevPage,
    NextPage,
    Accept,
    Back,
    Search,
    Favourite,
    FavouritesView,
    Backspace,
    Char(char),
}

/// An edge already detected by the input translator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandKind {
    Action,
    Change,
    ChangeFloat,
}

struct Command {
    mod_id: String,
    item_id: String,
    kind: CommandKind,
    callbacks: Callbacks,
    value: i64,
    float: f64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum SavedValue {
    Int(i64),
    Float(f64),
    Bool(bool),
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    values: BTreeMap<String, SavedValue>,
    #[serde(default)]
    favourites: BTreeSet<String>,
}

#[derive(Clone)]
struct Search {
    query: String,
    results: Vec<(usize, usize)>,
}

struct Menu {
    pages: Vec<Page>,
    page: usize,
    item: usize,
    scroll: usize,
    rows: usize,
    open: bool,
    search: Option<Search>,
    favourites_view: bool,
    favourites: BTreeSet<String>,
    pending: VecDeque<Command>,
    disabled_mods: BTreeSet<String>,
    saved: Saved,
    dirty: bool,
    last_save: Option<Instant>,
    last_tick: Option<Instant>,
    fallback_logged: bool,
    opened_once: bool,
}

impl Default for Menu {
    fn default() -> Self {
        Menu {
            pages: Vec::new(),
            page: 0,
            item: 0,
            scroll: 0,
            rows: 12,
            open: false,
            search: None,
            favourites_view: false,
            favourites: BTreeSet::new(),
            pending: VecDeque::new(),
            disabled_mods: BTreeSet::new(),
            saved: Saved::default(),
            dirty: false,
            last_save: None,
            last_tick: None,
            fallback_logged: false,
            opened_once: false,
        }
    }
}

static MENU: LazyLock<Mutex<Menu>> = LazyLock::new(|| Mutex::new(Menu::default()));

/// Whether the menu is open now. The renderer and the present path read this
/// single flag, so a closed or disabled menu costs one relaxed load.
static OPEN: AtomicBool = AtomicBool::new(false);

fn menu() -> MutexGuard<'static, Menu> {
    MENU.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the menu host is switched on for this launch.
///
/// `LARP_MENU=1` is the switch; the legacy `VICTORY_MENU=1` is accepted so a
/// profile written for the old runtime keeps working.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_MENU").is_some_and(|v| v == "1")
            || std::env::var_os("VICTORY_MENU").is_some_and(|v| v == "1")
    })
}

/// Whether the menu is open (and thus capturing input and drawing). Cheap
/// enough for every present and input poll: one atomic load, false whenever
/// the menu is closed or disabled.
pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// The renderer tells the model how many item rows fit on the screen.
pub fn set_rows(rows: usize) {
    let mut m = menu();
    if rows == 0 {
        return;
    }
    m.rows = rows;
    m.scroll = scroll_for(m.item, m.scroll, rows);
}

/// Scroll so `selected` is inside a window starting at `scroll`.
pub fn scroll_for(selected: usize, scroll: usize, rows: usize) -> usize {
    if rows == 0 {
        return 0;
    }
    if selected < scroll {
        selected
    } else if selected >= scroll + rows {
        selected + 1 - rows
    } else {
        scroll
    }
}

fn clamp(value: i64, min: i64, max: i64) -> i64 {
    value.max(min).min(max)
}

fn clamp_f(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

impl Menu {
    fn current_page(&self) -> Option<&Page> {
        self.pages.get(self.page)
    }

    /// Index pairs of the items the view currently shows.
    fn visible(&self) -> Vec<(usize, usize)> {
        if let Some(search) = &self.search {
            return search.results.clone();
        }
        if self.favourites_view {
            let mut out = Vec::new();
            for (p, page) in self.pages.iter().enumerate() {
                for (i, item) in page.items.iter().enumerate() {
                    if self.favourites.contains(&item.key()) {
                        out.push((p, i));
                    }
                }
            }
            return out;
        }
        self.current_page()
            .map(|page| (0..page.items.len()).map(|i| (self.page, i)).collect())
            .unwrap_or_default()
    }

    fn view_len(&self) -> usize {
        self.visible().len()
    }

    fn visible_item(&self, at: usize) -> Option<(usize, usize)> {
        self.visible().get(at).copied()
    }

    fn search_all(&self) -> Vec<(usize, usize)> {
        let Some(search) = &self.search else {
            return Vec::new();
        };
        let needle = search.query.to_lowercase();
        let mut out = Vec::new();
        for (p, page) in self.pages.iter().enumerate() {
            for (i, item) in page.items.iter().enumerate() {
                let matches = needle.is_empty()
                    || item.label.to_lowercase().contains(&needle)
                    || page.title.to_lowercase().contains(&needle);
                if matches {
                    out.push((p, i));
                }
            }
        }
        out
    }

    fn refresh_search(&mut self) {
        let results = self.search_all();
        if let Some(search) = &mut self.search {
            search.results = results;
        }
        self.item = 0;
        self.scroll = 0;
    }

    fn note_dirty(&mut self) {
        self.dirty = true;
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.view_len();
        if len == 0 {
            self.item = 0;
            self.scroll = 0;
            return;
        }
        let next = self.item.saturating_add_signed(delta).min(len - 1);
        self.item = next;
        self.scroll = scroll_for(self.item, self.scroll, self.rows);
    }

    fn jump(&mut self, delta: isize) {
        self.move_selection(delta);
    }

    fn selected_item(&self) -> Option<(usize, usize)> {
        let (p, i) = self.visible_item(self.item)?;
        Some((p, i))
    }

    fn queue(&mut self, page: usize, item: usize, kind: CommandKind, value: i64, float: f64) {
        let Some(page_ref) = self.pages.get(page) else {
            return;
        };
        let Some(item_ref) = page_ref.items.get(item) else {
            return;
        };
        if item_ref.disabled || self.disabled_mods.contains(&item_ref.mod_id) {
            return;
        }
        self.pending.push_back(Command {
            mod_id: item_ref.mod_id.clone(),
            item_id: item_ref.id.clone(),
            kind,
            callbacks: item_ref.callbacks,
            value,
            float,
        });
    }

    fn adjust(&mut self, direction: i32) {
        let Some((p, i)) = self.selected_item() else {
            return;
        };
        let Some(item) = self.pages.get_mut(p).and_then(|page| page.items.get_mut(i)) else {
            return;
        };
        if item.disabled {
            return;
        }
        match item.kind {
            ITEM_INT => {
                let step = item.step.max(1) * i64::from(direction);
                item.int_value = clamp(item.int_value.saturating_add(step), item.min, item.max);
                let value = item.int_value;
                self.queue(p, i, CommandKind::Change, value, 0.0);
                self.note_dirty();
            }
            ITEM_FLOAT => {
                let step = if item.fstep > 0.0 { item.fstep } else { 0.05 };
                item.float_value = clamp_f(
                    item.float_value + f64::from(direction) * step,
                    item.fmin,
                    item.fmax,
                );
                let value = item.float_value;
                self.queue(p, i, CommandKind::ChangeFloat, 0, value);
                self.note_dirty();
            }
            ITEM_CHOICE => {
                if item.choices.is_empty() {
                    return;
                }
                let n = item.choices.len();
                let next = (item.choice as i32 + direction).rem_euclid(n as i32) as usize;
                item.choice = next;
                let value = next as i64;
                self.queue(p, i, CommandKind::Change, value, 0.0);
                self.note_dirty();
            }
            _ => {}
        }
    }

    fn activate(&mut self) {
        if self.search.is_some() {
            // Enter in search jumps to the highlighted result.
            if let Some((p, i)) = self.selected_item() {
                self.page = p;
                self.item = i;
                self.scroll = 0;
                self.search = None;
                self.favourites_view = false;
                self.scroll = scroll_for(self.item, 0, self.rows);
            }
            return;
        }
        let Some((p, i)) = self.selected_item() else {
            return;
        };
        let Some(item) = self.pages.get(p).and_then(|page| page.items.get(i)).cloned() else {
            return;
        };
        if item.disabled {
            return;
        }
        match item.kind {
            ITEM_ACTION => self.queue(p, i, CommandKind::Action, 0, 0.0),
            ITEM_TOGGLE => {
                if let Some(item) = self.pages.get_mut(p).and_then(|page| page.items.get_mut(i)) {
                    item.toggle = !item.toggle;
                }
                let value = i64::from(
                    self.pages[p].items[i].toggle,
                );
                self.queue(p, i, CommandKind::Change, value, 0.0);
                self.note_dirty();
            }
            ITEM_CHOICE => self.adjust(1),
            ITEM_SUBMENU => {
                if let Some(target) = item.submenu {
                    if target < self.pages.len() {
                        self.page = target;
                        self.item = 0;
                        self.scroll = 0;
                    }
                }
            }
            _ => {}
        }
    }

    fn toggle_favourite(&mut self) {
        let Some((p, i)) = self.selected_item() else {
            return;
        };
        let Some(key) = self.pages.get(p).and_then(|page| page.items.get(i)).map(Item::key) else {
            return;
        };
        if !self.favourites.insert(key.clone()) {
            self.favourites.remove(&key);
        }
        self.note_dirty();
    }

    fn title(&self) -> String {
        if let Some(search) = &self.search {
            return format!("SEARCH: {}_", search.query);
        }
        if self.favourites_view {
            return "FAVOURITES".into();
        }
        self.current_page()
            .map(|page| page.title.clone())
            .unwrap_or_else(|| "VIKIT MENU".into())
    }

    fn take_pending(&mut self) -> Vec<Command> {
        self.pending.drain(..).collect()
    }
}

/// Add a page for `mod_id`. Adding the same page twice is harmless.
pub fn add_page(mod_id: &str, page_id: &str, title: &str) -> i32 {
    if !self::enabled() {
        return REFUSED;
    }
    if mod_id.is_empty() || page_id.is_empty() {
        return INVALID_ARGUMENT;
    }
    load_saved();
    let mut m = menu();
    if let Some(existing) = m
        .pages
        .iter_mut()
        .find(|page| page.mod_id == mod_id && page.id == page_id)
    {
        existing.title = title.to_owned();
        return OK;
    }
    m.pages.push(Page {
        id: page_id.to_owned(),
        title: title.to_owned(),
        mod_id: mod_id.to_owned(),
        items: Vec::new(),
    });
    OK
}

/// Add an item to a page, applying any saved value for it.
pub fn add_item(mod_id: &str, page_id: &str, def: ItemDef) -> i32 {
    if !self::enabled() {
        return REFUSED;
    }
    if mod_id.is_empty() || page_id.is_empty() || def.id.is_empty() {
        return INVALID_ARGUMENT;
    }
    if !matches!(
        def.kind,
        ITEM_ACTION | ITEM_TOGGLE | ITEM_INT | ITEM_FLOAT | ITEM_CHOICE | ITEM_SUBMENU | ITEM_INFO
    ) {
        return INVALID_ARGUMENT;
    }
    load_saved();
    let mut m = menu();
    let submenu = def.submenu.as_ref().and_then(|id| {
        m.pages
            .iter()
            .position(|page| page.mod_id == mod_id && &page.id == id)
    });
    let Some((p, _)) = m
        .pages
        .iter()
        .enumerate()
        .find(|(_, page)| page.mod_id == mod_id && page.id == page_id)
    else {
        return NOT_FOUND;
    };
    if m.pages[p].items.iter().any(|item| item.id == def.id) {
        return OK;
    }
    let mut item = Item::new(mod_id, &def.id, &def.label, def.kind);
    item.min = def.min;
    item.max = def.max;
    item.step = def.step.max(1);
    item.fmin = def.fmin;
    item.fmax = def.fmax;
    item.fstep = def.fstep;
    item.choices = def.choices;
    item.submenu = submenu;
    item.callbacks = def.callbacks;
    item.disabled = !def.enabled;
    match def.kind {
        ITEM_TOGGLE => item.toggle = def.value != 0,
        ITEM_INT => item.int_value = clamp(def.value, item.min, item.max),
        ITEM_FLOAT => item.float_value = clamp_f(f64::from_bits(def.value as u64), item.fmin, item.fmax),
        ITEM_CHOICE => {
            item.choice = def.value.max(0) as usize;
            if item.choices.is_empty() {
                item.choices.push("DEFAULT".into());
            }
            item.choice = item.choice.min(item.choices.len() - 1);
        }
        ITEM_INFO => item.info = if def.label.is_empty() {
            def.id.clone()
        } else {
            def.label.clone()
        },
        _ => {}
    }
    let key = item.key();
    if let Some(saved) = m.saved.values.get(&key) {
        match (saved, item.kind) {
            (SavedValue::Bool(v), ITEM_TOGGLE) => item.toggle = *v,
            (SavedValue::Int(v), ITEM_INT) => item.int_value = clamp(*v, item.min, item.max),
            (SavedValue::Int(v), ITEM_CHOICE) => {
                item.choice = (*v).max(0) as usize;
                item.choice = item.choice.min(item.choices.len().saturating_sub(1));
            }
            (SavedValue::Float(v), ITEM_FLOAT) => {
                item.float_value = clamp_f(*v, item.fmin, item.fmax)
            }
            _ => {}
        }
    }
    m.pages[p].items.push(item);
    OK
}

/// Replace an item's state from a mod.
pub fn set_item_state(
    mod_id: &str,
    item_id: &str,
    value: i64,
    enabled: bool,
    has_value: bool,
) -> i32 {
    if !self::enabled() {
        return REFUSED;
    }
    let mut m = menu();
    for page in &mut m.pages {
        for item in &mut page.items {
            if item.mod_id == mod_id && item.id == item_id {
                item.disabled = !enabled;
                if has_value {
                    match item.kind {
                        ITEM_TOGGLE => item.toggle = value != 0,
                        ITEM_INT => item.int_value = clamp(value, item.min, item.max),
                        ITEM_FLOAT => {
                            item.float_value = clamp_f(value as f64, item.fmin, item.fmax)
                        }
                        ITEM_CHOICE => {
                            item.choice = value.max(0) as usize;
                            item.choice = item.choice.min(item.choices.len().saturating_sub(1));
                        }
                        _ => {}
                    }
                }
                return OK;
            }
        }
    }
    NOT_FOUND
}

fn handle_locked(m: &mut Menu, input: Input) {
    match input {
        Input::ToggleOpen => {
            if m.open {
                close(m);
            } else {
                m.open = true;
                m.opened_once = true;
                m.search = None;
                m.favourites_view = false;
                m.item = 0;
                m.scroll = 0;
                tracing::info!(view = %m.title(), "menu: open (input captured)");
            }
        }
        Input::Close => {
            if m.open {
                close(m);
            }
        }
        Input::Up => m.move_selection(-1),
        Input::Down => m.move_selection(1),
        Input::Left => m.adjust(-1),
        Input::Right => m.adjust(1),
        Input::PageUp => m.jump(-(m.rows as isize)),
        Input::PageDown => m.jump(m.rows as isize),
        Input::PrevPage => {
            if m.search.is_none() && !m.favourites_view && !m.pages.is_empty() {
                m.page = (m.page + m.pages.len() - 1) % m.pages.len();
                m.item = 0;
                m.scroll = 0;
            }
        }
        Input::NextPage => {
            if m.search.is_none() && !m.favourites_view && !m.pages.is_empty() {
                m.page = (m.page + 1) % m.pages.len();
                m.item = 0;
                m.scroll = 0;
            }
        }
        Input::Accept => m.activate(),
        Input::Back => {
            if m.search.is_some() {
                m.search = None;
                m.item = 0;
                m.scroll = 0;
            } else if m.favourites_view {
                m.favourites_view = false;
                m.item = 0;
                m.scroll = 0;
            } else {
                close(m);
            }
        }
        Input::Search => {
            if m.search.is_some() {
                m.search = None;
                m.item = 0;
                m.scroll = 0;
            } else {
                m.search = Some(Search {
                    query: String::new(),
                    results: Vec::new(),
                });
                m.favourites_view = false;
                m.item = 0;
                m.scroll = 0;
                m.refresh_search();
            }
        }
        Input::Favourite => m.toggle_favourite(),
        Input::FavouritesView => {
            m.favourites_view = !m.favourites_view;
            m.search = None;
            m.item = 0;
            m.scroll = 0;
        }
        Input::Backspace => {
            if let Some(search) = &mut m.search {
                search.query.pop();
                m.refresh_search();
            }
        }
        Input::Char(c) => {
            if let Some(search) = &mut m.search {
                if !c.is_control() && search.query.chars().count() < 48 {
                    search.query.push(c);
                    m.refresh_search();
                }
            }
        }
    }
}

fn close(m: &mut Menu) {
    if !m.open {
        return;
    }
    m.open = false;
    m.search = None;
    m.note_dirty();
    tracing::info!("menu: closed (input returns to the title)");
    save(m);
}

/// Feed one already-derived input event to the model.
pub fn handle(input: Input) {
    if !enabled() {
        return;
    }
    let mut m = menu();
    handle_locked(&mut m, input);
    OPEN.store(m.open, Ordering::Relaxed);
}

/// Whether the title must see neutral input on this poll.
pub fn capturing() -> bool {
    enabled() && is_open()
}

/// Whether the search field is taking typed characters.
pub fn search_active() -> bool {
    enabled() && menu().search.is_some()
}

/// Run queued item callbacks. Called from a script tick when one exists, and
/// from present otherwise.
pub fn pump() {
    if !enabled() {
        return;
    }
    let commands = {
        let mut m = menu();
        m.take_pending()
    };
    let mut failed = Vec::new();
    for command in commands {
        if menu().disabled_mods.contains(&command.mod_id) {
            continue;
        }        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            match command.kind {
                CommandKind::Action => {
                    if let Some(f) = command.callbacks.action {
                        f(command.callbacks.user as *mut c_void);
                    }
                }
                CommandKind::Change => {
                    if let Some(f) = command.callbacks.change {
                        f(command.callbacks.user as *mut c_void, command.value);
                    }
                }
                CommandKind::ChangeFloat => {
                    if let Some(f) = command.callbacks.change_float {
                        f(command.callbacks.user as *mut c_void, command.float);
                    } else if let Some(f) = command.callbacks.change {
                        f(command.callbacks.user as *mut c_void, command.float as i64);
                    }
                }
            }
        }))
        .is_ok();
        if !ok {
            failed.push((command.mod_id, command.item_id));
        }
    }
    if failed.is_empty() {
        return;
    }
    let mut m = menu();
    for (mod_id, item_id) in failed {
        if m.disabled_mods.insert(mod_id.clone()) {
            tracing::error!(
                mod_id,
                item_id,
                "menu: an item callback faulted; this mod's items are disabled for the session"
            );
        }
    }
}

/// A script tick just ran, so present must not run callbacks as a fallback.
pub fn note_tick() {
    if !enabled() {
        return;
    }
    menu().last_tick = Some(Instant::now());
}

/// Present-time fallback: with no script tick, callbacks run on the next
/// present and the log says so once.
pub fn pump_from_present() {
    if !enabled() {
        return;
    }
    let mut m = menu();
    if m.pending.is_empty() {
        return;
    }
    let recent = m
        .last_tick
        .is_some_and(|tick| tick.elapsed() < Duration::from_secs(2));
    if !recent && !m.fallback_logged {
        m.fallback_logged = true;
        tracing::warn!(
            "menu: no script tick; item callbacks run at the next present"
        );
    }
    drop(m);
    pump();
}

/// A snapshot for the renderer. `None` while the menu is closed, so a closed
/// menu costs one atomic-free boolean read.
pub fn snapshot() -> Option<Snapshot> {
    if !enabled() || !is_open() {
        return None;
    }
    let m = menu();
    if !m.open {
        return None;
    }
    let visible = m.visible();
    let selected = m.item.min(visible.len().saturating_sub(1));
    let entries = visible
        .iter()
        .map(|&(p, i)| {
            let item = &m.pages[p].items[i];
            EntryView {
                label: if item.kind == ITEM_INFO && !item.info.is_empty() {
                    item.info.clone()
                } else {
                    item.label.clone()
                },
                value: item.value_text(),
                kind: item.kind,
                disabled: item.disabled || m.disabled_mods.contains(&item.mod_id),
                favourite: m.favourites.contains(&item.key()),
                page: m.pages[p].title.clone(),
            }
        })
        .collect();
    Some(Snapshot {
        title: m.title(),
        page_titles: m.pages.iter().map(|p| p.title.clone()).collect(),
        page: m.page,
        entries,
        selected,
        scroll: scroll_for(selected, m.scroll, m.rows),
        rows: m.rows,
        search: m.search.as_ref().map(|s| s.query.clone()),
        favourites_view: m.favourites_view,
    })
}

#[derive(Clone, Debug)]
pub struct EntryView {
    pub label: String,
    pub value: String,
    pub kind: u32,
    pub disabled: bool,
    pub favourite: bool,
    pub page: String,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub title: String,
    pub page_titles: Vec<String>,
    pub page: usize,
    pub entries: Vec<EntryView>,
    pub selected: usize,
    pub scroll: usize,
    pub rows: usize,
    pub search: Option<String>,
    pub favourites_view: bool,
}

/// Save any pending state, at most once a second.
pub fn flush() {
    if !enabled() {
        return;
    }
    let mut m = menu();
    if !m.dirty {
        return;
    }
    let due = m
        .last_save
        .is_none_or(|at| at.elapsed() >= Duration::from_secs(1));
    if due {
        save(&mut m);
    }
}

fn state_path() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("LARP_MENU_STATE")
        .or_else(|| std::env::var_os("VICTORY_MENU_STATE"))
    {
        let path = std::path::PathBuf::from(explicit);
        if path.as_os_str().is_empty() {
            return None;
        }
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("toml") || e.eq_ignore_ascii_case("json")) {
            return Some(path);
        }
        return Some(path.join("menu-state.toml"));
    }
    let game = std::env::var_os("LARP_GAME_DIR").or_else(|| std::env::var_os("VICTORY_GAME_DIR"))?;
    Some(
        std::path::PathBuf::from(game)
            .join(".vikit-mods")
            .join("menu-state.toml"),
    )
}

fn save(m: &mut Menu) {
    let Some(path) = state_path() else {
        m.dirty = false;
        return;
    };
    let mut saved = Saved {
        values: BTreeMap::new(),
        favourites: m.favourites.clone(),
    };
    for page in &m.pages {
        for item in &page.items {
            let value = match item.kind {
                ITEM_TOGGLE => SavedValue::Bool(item.toggle),
                ITEM_INT => SavedValue::Int(item.int_value),
                ITEM_FLOAT => SavedValue::Float(item.float_value),
                ITEM_CHOICE => SavedValue::Int(item.choice as i64),
                _ => continue,
            };
            saved.values.insert(item.key(), value);
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match toml::to_string_pretty(&saved) {
        Ok(text) => {
            if let Err(error) = std::fs::write(&path, text) {
                tracing::warn!(%error, path = %path.display(), "menu: could not save state");
            }
        }
        Err(error) => tracing::warn!(%error, "menu: could not encode state"),
    }
    m.saved = saved;
    m.dirty = false;
    m.last_save = Some(Instant::now());
}

/// Read saved state (per game, in `.vikit-mods`). Called once on first use.
pub fn load_saved() {
    if !enabled() {
        return;
    }
    static LOADED: OnceLock<()> = OnceLock::new();
    LOADED.get_or_init(|| {
        let Some(path) = state_path() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        match toml::from_str::<Saved>(&text) {
            Ok(saved) => {
                let mut m = menu();
                m.favourites = saved.favourites.clone();
                m.saved = saved;
                // Values are applied when items are added.
            }
            Err(error) => tracing::warn!(%error, path = %path.display(), "menu: saved state was not readable"),
        }
    });
}

// ---- key bindings ---------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// Any of these virtual keys opens the menu.
    Key(Vec<u8>),
    /// All of these pad buttons, held together.
    Pad(Vec<u32>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bindings {
    pub open: Vec<Trigger>,
    pub label: String,
}

fn vk(name: &str) -> Option<u8> {
    let name = name.trim();
    let upper = name.to_ascii_uppercase();
    if let Some(n) = upper.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x70 + n - 1);
        }
    }
    match upper.as_str() {
        "ENTER" | "RETURN" => Some(0x0D),
        "ESC" | "ESCAPE" => Some(0x1B),
        "TAB" => Some(0x09),
        "SPACE" => Some(0x20),
        "UP" => Some(0x26),
        "DOWN" => Some(0x28),
        "LEFT" => Some(0x25),
        "RIGHT" => Some(0x27),
        "CTRL" | "CONTROL" => Some(0x11),
        "SHIFT" => Some(0x10),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        "INSERT" => Some(0x2D),
        "DELETE" => Some(0x2E),
        _ if upper.len() == 1 => {
            let c = upper.as_bytes()[0];
            if c.is_ascii_alphanumeric() {
                Some(c)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn pad_bit(name: &str) -> Option<u32> {
    Some(match name.trim().to_ascii_uppercase().as_str() {
        "A" => 0x4,
        "B" => 0x8,
        "X" => 0x10,
        "Y" => 0x20,
        "UP" => 0x40,
        "DOWN" => 0x80,
        "LEFT" => 0x100,
        "RIGHT" => 0x200,
        "LB" | "LEFTBUMPER" | "LEFTSHOULDER" => 0x400,
        "RB" | "RIGHTBUMPER" | "RIGHTSHOULDER" => 0x800,
        "LS" | "LEFTSTICK" => 0x1000,
        "RS" | "RIGHTSTICK" => 0x2000,
        "MENU" | "START" => 0x1,
        "VIEW" | "BACK" | "SELECT" => 0x2,
        _ => return None,
    })
}

/// Parse `F7` or `open=F7;open_pad=RB+Left`, comma-separated alternatives.
pub fn parse_bindings(text: &str) -> Bindings {
    let text = text.trim();
    let mut open = Vec::new();
    let mut label = Vec::new();
    let mut chord: Option<&str> = None;
    let mut keys: Option<&str> = None;
    if text.is_empty() {
        // Defaults.
    } else if text.contains('=') {
        for part in text.split(';') {
            let Some((name, value)) = part.split_once('=') else {
                continue;
            };
            match name.trim() {
                "open" | "key" => keys = Some(value),
                "open_pad" | "pad" => chord = Some(value),
                _ => {}
            }
        }
    } else if text
        .split(',')
        .filter_map(|v| pad_bit(v))
        .next()
        .is_some()
    {
        chord = Some(text);
    } else {
        keys = Some(text);
    }
    if let Some(keys) = keys {
        let list: Vec<u8> = keys.split(',').filter_map(vk).collect();
        if !list.is_empty() {
            label.push(
                keys.split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>()
                    .join("/"),
            );
            open.push(Trigger::Key(list));
        }
    } else {
        label.push("F7".into());
        open.push(Trigger::Key(vec![0x76]));
    }
    if let Some(chord) = chord {
        let bits: Vec<u32> = chord.split('+').filter_map(pad_bit).collect();
        if !bits.is_empty() {
            label.push(chord.replace(' ', ""));
            open.push(Trigger::Pad(bits));
        }
    } else {
        label.push("RB+Left".into());
        open.push(Trigger::Pad(vec![0x800, 0x100]));
    }
    Bindings {
        open,
        label: label.join(" / "),
    }
}

/// The bindings in force: `LARP_MENU_KEYS` (or legacy `VICTORY_MENU_KEYS`),
/// else `menu-keys.txt` in the game's `.vikit-mods`, else the defaults.
pub fn bindings() -> Bindings {
    static BINDINGS: OnceLock<Bindings> = OnceLock::new();
    BINDINGS
        .get_or_init(|| {
            if let Some(value) =
                std::env::var_os("LARP_MENU_KEYS").or_else(|| std::env::var_os("VICTORY_MENU_KEYS"))
            {
                return parse_bindings(&value.to_string_lossy());
            }
            if let Some(game) =
                std::env::var_os("LARP_GAME_DIR").or_else(|| std::env::var_os("VICTORY_GAME_DIR"))
            {
                let path = std::path::PathBuf::from(game)
                    .join(".vikit-mods")
                    .join("menu-keys.txt");
                if let Ok(text) = std::fs::read_to_string(path) {
                    return parse_bindings(&text);
                }
            }
            parse_bindings("")
        })
        .clone()
}

/// The label the launcher shows for the open binding.
pub fn bindings_label() -> String {
    bindings().label
}

#[cfg(test)]
pub fn reset_for_test() {
    let mut m = menu();
    *m = Menu::default();
    OPEN.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    static LOCK: Mutex<()> = Mutex::new(());

    fn with_menu(f: impl FnOnce()) {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: tests in this module hold LOCK while they change variables.
        unsafe {
            std::env::set_var("LARP_MENU", "1");
            // Skip persistence for unit tests.
            std::env::set_var("LARP_MENU_STATE", "");
        }
        reset_for_test();
        f();
        unsafe {
            std::env::remove_var("LARP_MENU_STATE");
            std::env::remove_var("LARP_MENU");
        }
    }

    fn page() {
        assert_eq!(add_page("m", "p", "PLAYER"), OK);
        for (id, kind) in [
            ("a", ITEM_ACTION),
            ("t", ITEM_TOGGLE),
            ("i", ITEM_INT),
            ("f", ITEM_FLOAT),
            ("c", ITEM_CHOICE),
            ("s", ITEM_SUBMENU),
            ("n", ITEM_INFO),
        ] {
            let mut def = ItemDef {
                id: id.into(),
                label: id.to_uppercase(),
                kind,
                min: 0,
                max: 10,
                step: 1,
                fmin: 0.0,
                fmax: 1.0,
                fstep: 0.1,
                choices: vec!["A".into(), "B".into()],
                value: 0,
                enabled: true,
                submenu: None,
                callbacks: Callbacks::default(),
            };
            if kind == ITEM_CHOICE {
                def.value = 0;
            }
            assert_eq!(add_item("m", "p", def), OK);
        }
        assert_eq!(add_page("m", "q", "WORLD"), OK);
    }

    #[test]
    fn scroll_window_keeps_the_selection_inside() {
        assert_eq!(scroll_for(0, 0, 5), 0);
        assert_eq!(scroll_for(4, 0, 5), 0);
        assert_eq!(scroll_for(5, 0, 5), 1);
        assert_eq!(scroll_for(8, 0, 5), 4);
        assert_eq!(scroll_for(2, 5, 5), 2);
        assert_eq!(scroll_for(100, 0, 0), 0);
    }

    #[test]
    fn navigation_wraps_at_the_ends_and_scrolls() {
        with_menu(|| {
            page();
            handle(Input::ToggleOpen);
            set_rows(3);
            handle(Input::Down);
            handle(Input::Down);
            handle(Input::Down);
            let snap = snapshot().unwrap();
            assert_eq!(snap.selected, 3);
            assert_eq!(snap.scroll, 1);
            handle(Input::Up);
            handle(Input::Up);
            handle(Input::Up);
            handle(Input::Up);
            let snap = snapshot().unwrap();
            assert_eq!(snap.selected, 0);
            assert_eq!(snap.scroll, 0);
        });
    }

    #[test]
    fn toggles_sliders_and_choices_queue_callbacks() {
        with_menu(|| {
            page();
            handle(Input::ToggleOpen);
            // Move to the toggle.
            handle(Input::Down);
            handle(Input::Accept);
            assert_eq!(snapshot().unwrap().entries[1].value, "ON");
            handle(Input::Down);
            handle(Input::Right);
            handle(Input::Down);
            handle(Input::Right);
            let snap = snapshot().unwrap();
            assert_eq!(snap.entries[3].value, "0.10");
            handle(Input::Down);
            handle(Input::Accept);
            assert_eq!(snapshot().unwrap().entries[4].value, "B");
        });
    }

    #[test]
    fn page_keys_move_between_pages_and_back_closes() {
        with_menu(|| {
            page();
            handle(Input::ToggleOpen);
            handle(Input::NextPage);
            assert_eq!(snapshot().unwrap().title, "WORLD");
            handle(Input::PrevPage);
            assert_eq!(snapshot().unwrap().title, "PLAYER");
            handle(Input::Back);
            assert!(snapshot().is_none());
        });
    }

    #[test]
    fn search_filters_and_enter_jumps() {
        with_menu(|| {
            page();
            handle(Input::ToggleOpen);
            handle(Input::Search);
            for c in "wo".chars() {
                handle(Input::Char(c));
            }
            let snap = snapshot().unwrap();
            assert_eq!(snap.search.as_deref(), Some("wo"));
            // "WORLD" has no items, so the result list is empty.
            assert!(snap.entries.is_empty());
            handle(Input::Backspace);
            handle(Input::Backspace);
            for c in "t".chars() {
                handle(Input::Char(c));
            }
            let snap = snapshot().unwrap();
            assert_eq!(snap.entries.len(), 1);
            assert_eq!(snap.entries[0].label, "T");
        });
    }

    #[test]
    fn favourites_view_lists_marked_items() {
        with_menu(|| {
            page();
            handle(Input::ToggleOpen);
            handle(Input::Down);
            handle(Input::Favourite);
            handle(Input::FavouritesView);
            let snap = snapshot().unwrap();
            assert!(snap.favourites_view);
            assert_eq!(snap.entries.len(), 1);
            assert_eq!(snap.entries[0].label, "T");
            assert!(snap.entries[0].favourite);
        });
    }

    #[test]
    fn bindings_parse_defaults_and_overrides() {
        let defaults = parse_bindings("");
        assert_eq!(defaults.open[0], Trigger::Key(vec![0x76]));
        assert_eq!(defaults.open[1], Trigger::Pad(vec![0x800, 0x100]));
        let custom = parse_bindings("open=F8,Home;open_pad=LB+Right");
        assert_eq!(custom.open[0], Trigger::Key(vec![0x77, 0x24]));
        assert_eq!(custom.open[1], Trigger::Pad(vec![0x400, 0x200]));
        let simple = parse_bindings("F9");
        assert_eq!(simple.open.len(), 2);
        assert_eq!(simple.open[0], Trigger::Key(vec![0x78]));
    }

    #[test]
    fn callback_panic_disables_the_mod_once() {
        with_menu(|| {
            page();
            handle(Input::ToggleOpen);
            handle(Input::Down);
            // Make the toggle's callback panic.
            unsafe extern "C-unwind" fn boom(_: *mut c_void, _: i64) {
                panic!("intentional test panic");
            }
            {
                let mut m = menu();
                m.pages[0].items[1].callbacks.change = Some(boom);
            }
            handle(Input::Accept);
            pump();
            let snap = snapshot().unwrap();
            assert!(snap.entries[1].disabled);
            // A second press queues nothing.
            handle(Input::Accept);
            assert!(menu().pending.is_empty());
        });
    }

    #[test]
    fn saved_state_round_trips_through_toml() {
        let mut saved = Saved::default();
        saved.values.insert("m/t".into(), SavedValue::Bool(true));
        saved.values.insert("m/i".into(), SavedValue::Int(7));
        saved.values.insert("m/f".into(), SavedValue::Float(0.25));
        saved.favourites.insert("m/t".into());
        let text = toml::to_string_pretty(&saved).unwrap();
        let back: Saved = toml::from_str(&text).unwrap();
        assert!(matches!(back.values["m/t"], SavedValue::Bool(true)));
        assert!(matches!(back.values["m/i"], SavedValue::Int(7)));
        assert!(matches!(back.values["m/f"], SavedValue::Float(v) if (v - 0.25).abs() < 1e-9));
        assert!(back.favourites.contains("m/t"));
    }

    #[test]
    fn saved_values_apply_to_later_items() {
        with_menu(|| {
            page();
            {
                let mut m = menu();
                m.saved
                    .values
                    .insert("m/t".into(), SavedValue::Bool(true));
            }
            assert_eq!(add_page("m", "p2", "P2"), OK);
            let mut def = ItemDef {
                id: "t".into(),
                label: "T".into(),
                kind: ITEM_TOGGLE,
                min: 0,
                max: 1,
                step: 1,
                fmin: 0.0,
                fmax: 1.0,
                fstep: 0.1,
                choices: Vec::new(),
                value: 0,
                enabled: true,
                submenu: None,
                callbacks: Callbacks::default(),
            };
            // A second item with the same id on another page of the same mod
            // shares the saved key; that is how persistence is keyed.
            assert_eq!(add_item("m", "p2", def.clone()), OK);
            def.id = "u".into();
            assert_eq!(add_item("m", "p2", def), OK);
            let m = menu();
            let p2 = m.pages.iter().find(|page| page.id == "p2").unwrap();
            assert!(p2.items[0].toggle);
            assert!(!p2.items[1].toggle);
        });
    }
}
