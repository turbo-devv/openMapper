//! Autosave: every few minutes the changed tiles and the global settings go into a folder of
//! their own (never into the map). Saving, closing or quitting normally clears it; found at
//! the next start, it means openMapper ended without saving, and the changes are offered
//! back.
//!
//! Each openMapper running keeps its own folder (`openMapper/autosaves/<id>`) and holds a lock
//! beside it (`<id>.lock`) for as long as it runs: one shared folder was cleared by any other
//! openMapper that ended (a check run, a second window), and the first one's crash then lost
//! its changes; started while the first ran, a second offered the first's changes back. A
//! folder found whose lock no one holds is one whose openMapper ended without saving.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{Document, TileKey};
use crate::i18n::tr;
use crate::icons::{self, Icon};
use crate::theme::pal;

/// How often the changes are kept (`OPENMAPPER_AUTOSAVE=<seconds>` for checks).
fn every() -> Duration {
    Duration::from_secs(std::env::var("OPENMAPPER_AUTOSAVE").ok().and_then(|s| s.parse().ok()).unwrap_or(180))
}

const META: &str = "autosave.json";
const PROTECTED_AUTOSAVE: &str = "publisher-protected maps cannot be written to an autosave";

/// What an autosave is of.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    /// The map's name, for the question.
    pub name: String,
    /// The map's own folder (where it is saved to).
    pub dir: PathBuf,
    /// Where it was read from when that is another (the installation's copy, the template).
    pub source: Option<PathBuf>,
    pub fresh: bool,
    /// The tiles kept (the changed ones).
    pub tiles: Vec<TileKey>,
    /// The timetable (`TTData`) and the traffic files kept whole (they had changed).
    #[serde(default)]
    pub timetable: bool,
    #[serde(default)]
    pub traffic: bool,
    /// The descriptions in other languages, kept whole.
    #[serde(default)]
    pub descriptions: bool,
    /// Seconds since 1970.
    pub time: u64,
    /// The map's files were written after the autosave (by OMSI 2's editor say): bringing it
    /// back puts older tiles over newer ones.
    #[serde(skip)]
    pub disk_newer: bool,
    /// The folder it was found in.
    #[serde(skip)]
    pub at: PathBuf,
}

impl Meta {
    /// How long ago, in words.
    pub fn age(&self) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let min = now.saturating_sub(self.time) / 60;
        match min {
            0 => tr("just now", "только что").to_string(),
            m if m < 120 => format!("{m} {}", tr("min ago", "мин назад")),
            m => format!("{} {}", m / 60, tr("h ago", "ч назад")),
        }
    }
}

/// Where the autosaves of a content folder are, one folder for each openMapper.
fn autosaves(content: &Path) -> PathBuf {
    content.join("openMapper").join("autosaves")
}

/// The one shared folder of before 0.3.5, read as one left behind.
fn legacy(content: &Path) -> PathBuf {
    content.join("openMapper").join("autosave")
}

/// This openMapper's name among the autosaves: its process and when it started (a process id
/// comes back after a restart).
fn own_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)))
}

/// This openMapper's autosave folder, its lock taken first (held till it ends, however it
/// ends: the system lets go of it).
pub fn dir(content: &Path) -> PathBuf {
    static HELD: std::sync::Mutex<Vec<(PathBuf, std::fs::File)>> = std::sync::Mutex::new(Vec::new());
    let all = autosaves(content);
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if !held.iter().any(|(d, _)| *d == all) {
        let _ = std::fs::create_dir_all(&all);
        match lock(&all.join(format!("{}.lock", own_id()))) {
            Some(f) => held.push((all.clone(), f)),
            None => log::warn!("autosave: no lock beside {}", all.display()),
        }
    }
    all.join(own_id())
}

/// The lock file opened and locked, or None (another holds it, or it cannot be opened).
fn lock(path: &Path) -> Option<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        // (shared with no one: another opening it is refused while this one is open)
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
    }
    let f = o.open(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return None;
        }
    }
    Some(f)
}

/// Where an autosave folder is written before it takes the old one's place.
fn new_beside(target: &Path) -> PathBuf {
    target.with_file_name(format!("{}.new", target.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()))
}

/// Whether a running openMapper holds the autosave folder `id`'s lock.
fn held(all: &Path, id: &str) -> bool {
    let path = all.join(format!("{id}.lock"));
    if !path.is_file() {
        return false;
    }
    // (taken and let go at once: its openMapper is gone)
    lock(&path).is_none()
}

/// Keep the map's changes (the changed tiles, the global settings). The folder is written
/// beside the old one and takes its place whole, so one cut short leaves the last.
#[cfg(test)]
pub fn write(doc: &Document, content: &Path) -> anyhow::Result<()> {
    prepare(doc, content).run()
}

/// Counts up whenever the autosave is cleared: one still being written then is dropped.
static EPOCH: std::sync::Mutex<u64> = std::sync::Mutex::new(0);

/// An autosave made ready on the main thread (what it writes, in memory), to be written
/// on another.
pub struct Job {
    protected_source: bool,
    target: PathBuf,
    ops: Vec<super::safe::Op>,
    meta: Meta,
    epoch: u64,
}

/// What an autosave needs of the map, copied on the main thread (only the changed tiles are
/// copied: cheap) so the text of it can be made on another and the window never waits.
pub struct Snapshot {
    doc: Document,
    tiles: std::collections::HashSet<TileKey>,
    epoch: u64,
}

/// Copy what an autosave of the map writes.
pub fn snapshot(doc: &Document) -> Snapshot {
    let copy = Document {
        global: doc.global.clone(),
        _publisher_mounts: doc._publisher_mounts.clone(),
        _publisher_protected_source: doc._publisher_protected_source,
        tiles: doc.tiles.iter().filter(|(_, t)| t.dirty).map(|(k, t)| (*k, t.clone())).collect(),
        order: doc.order.clone(),
        dir: doc.dir.clone(),
        source: doc.source.clone(),
        global_dirty: doc.global_dirty,
        fresh: doc.fresh,
        global_rev: doc.global_rev,
        timetable: if doc.timetable.dirty { doc.timetable.clone() } else { Default::default() },
        traffic: if doc.traffic.dirty { doc.traffic.clone() } else { Default::default() },
        descriptions: if doc.descriptions.dirty { doc.descriptions.clone() } else { Default::default() },
        groups: Vec::new(),
        global_extra: doc.global_extra.clone(),
    };
    Snapshot { doc: copy, tiles: doc.tiles.keys().copied().collect(), epoch: *EPOCH.lock().unwrap_or_else(|e| e.into_inner()) }
}

/// What an autosave of the map writes (the tiles' text is made here; nothing is written).
#[cfg(test)]
pub fn prepare(doc: &Document, content: &Path) -> Job {
    let known: std::collections::HashSet<TileKey> = doc.tiles.keys().copied().collect();
    let epoch = *EPOCH.lock().unwrap_or_else(|e| e.into_inner());
    // (as one an openMapper that ended left: a check reads it back as found)
    prepare_from(doc, &known, epoch, autosaves(content).join(format!("test-{}", std::process::id())))
}

impl Snapshot {
    pub fn write(&self, content: &Path) -> anyhow::Result<()> {
        // dir() takes a session-long lock. A refused autosave must not create it.
        anyhow::ensure!(!self.doc._publisher_protected_source, PROTECTED_AUTOSAVE);
        prepare_from(&self.doc, &self.tiles, self.epoch, dir(content)).run()
    }
}

fn prepare_from(doc: &Document, known: &std::collections::HashSet<TileKey>, epoch: u64, target: PathBuf) -> Job {
    let fresh_dir = new_beside(&target);
    let (ops, tiles) = super::save::plan_known(doc, &fresh_dir, false, &|k| known.contains(k));
    let mut ops: Vec<_> = ops.into_iter().filter(|o| matches!(o, super::safe::Op::Write(..))).collect();
    // the timetable and the traffic through their own writers, every file of them (a copy
    // marked as all changed: the map's own stays as it is)
    if doc.timetable.dirty {
        let mut tt = doc.timetable.clone();
        tt.restored(&Default::default());
        ops.extend(crate::timetable::plan(&mut tt, &fresh_dir, &doc.order).into_iter().filter(|o| matches!(o, super::safe::Op::Write(..))));
    }
    if doc.traffic.dirty {
        let mut t = doc.traffic.clone();
        t.restored();
        ops.extend(crate::traffic::plan(&t, &fresh_dir).into_iter().filter(|o| matches!(o, super::safe::Op::Write(..))));
    }
    if doc.descriptions.dirty {
        let mut d = doc.descriptions.clone();
        d.restored(&Default::default());
        ops.extend(d.plan(&fresh_dir).into_iter().filter(|o| matches!(o, super::safe::Op::Write(..))));
    }
    let meta = Meta {
        name: doc.display_name().to_string(),
        dir: doc.dir.clone(),
        source: doc.source.clone(),
        fresh: doc.fresh,
        tiles,
        timetable: doc.timetable.dirty,
        traffic: doc.traffic.dirty,
        descriptions: doc.descriptions.dirty,
        time: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        disk_newer: false,
        at: PathBuf::new(),
    };
    Job {
        target,
        ops,
        meta,
        epoch,
        protected_source: doc._publisher_protected_source,
    }
}

impl Job {
    pub fn run(self) -> anyhow::Result<()> {
        if self.protected_source {
            anyhow::bail!(PROTECTED_AUTOSAVE);
        }
        let fresh_dir = new_beside(&self.target);
        let _ = std::fs::remove_dir_all(&fresh_dir);
        std::fs::create_dir_all(&fresh_dir)?;
        super::safe::commit(&self.ops)?;
        super::safe::write_atomic(&fresh_dir.join(META), serde_json::to_string_pretty(&self.meta)?.as_bytes())?;
        // (saved or dropped since it was made ready: it is not wanted)
        let epoch = EPOCH.lock().unwrap_or_else(|e| e.into_inner());
        if *epoch != self.epoch {
            let _ = std::fs::remove_dir_all(&fresh_dir);
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(&self.target);
        std::fs::rename(&fresh_dir, &self.target)?;
        drop(epoch);
        Ok(())
    }
}

/// The autosave left by a session that did not end normally (the latest, when there are
/// more); never one of an openMapper still running.
pub fn pending(content: &Path) -> Option<Meta> {
    let all = autosaves(content);
    // (the locks of openMappers that ended with nothing to keep go)
    for e in std::fs::read_dir(&all).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if let Some(id) = name.strip_suffix(".lock") {
            if id != own_id() && !all.join(id).exists() && !held(&all, id) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let read = |at: PathBuf| -> Option<Meta> {
        let s = std::fs::read_to_string(at.join(META)).ok()?;
        let mut meta: Meta = serde_json::from_str(&s).ok()?;
        meta.at = at;
        Some(meta)
    };
    let left = std::fs::read_dir(&all)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().to_string();
            (!id.ends_with(".new") && id != own_id() && !held(&all, &id)).then(|| e.path())
        })
        .chain(std::iter::once(legacy(content)))
        .filter_map(read)
        .max_by_key(|m| m.time);
    let mut meta = left?;
    meta.disk_newer = !meta.fresh && newer_on_disk(&meta);
    Some(meta)
}

/// Whether a file of the map was written after the autosave was.
fn newer_on_disk(meta: &Meta) -> bool {
    let after = meta.time.saturating_add(1).saturating_mul(1_000_000_000);
    [Some(meta.dir.clone()), meta.source.clone()].into_iter().flatten().any(|d| super::sync::stamp(&d).files.values().any(|s| s.1 >= after))
}

/// Nothing to keep any more (saved, or the changes were dropped): this openMapper's own
/// autosave goes, never another's.
pub fn clear(content: &Path) {
    let mut epoch = EPOCH.lock().unwrap_or_else(|e| e.into_inner());
    *epoch += 1;
    let d = autosaves(content).join(own_id());
    if d.exists() {
        if let Err(e) = std::fs::remove_dir_all(&d) {
            log::warn!("{}: {e}", d.display());
        }
    }
}

/// An autosave found at the start not wanted: it goes, and the lock its openMapper left.
pub fn drop_found(meta: &Meta) {
    remove_found(&meta.at);
}

fn remove_found(at: &Path) {
    if let Err(e) = std::fs::remove_dir_all(at) {
        log::warn!("{}: {e}", at.display());
    }
    if let (Some(all), Some(id)) = (at.parent(), at.file_name()) {
        let _ = std::fs::remove_file(all.join(format!("{}.lock", id.to_string_lossy())));
    }
}

/// An autosave found at the start brought back: this openMapper's own from now on (kept till
/// the map is saved or its own next autosave takes its place, cleared as its own are).
pub fn adopt(content: &Path, meta: &Meta) {
    let own = dir(content);
    if meta.at == own {
        return;
    }
    let _ = std::fs::remove_dir_all(&own);
    match std::fs::rename(&meta.at, &own) {
        Ok(()) => {
            if let (Some(all), Some(id)) = (meta.at.parent(), meta.at.file_name()) {
                let _ = std::fs::remove_file(all.join(format!("{}.lock", id.to_string_lossy())));
            }
        }
        Err(e) => log::warn!("autosave: {} kept where it is: {e}", meta.at.display()),
    }
}

/// The map with the autosaved changes laid over it: read from its folder (or where it came
/// from), then the kept global settings and tiles put in, marked as not saved yet.
pub fn restore(roots: &crate::install::Roots, meta: &Meta) -> anyhow::Result<Document> {
    let saved = meta.at.clone();
    let base = [meta.dir.join("global.cfg"), meta.source.clone().unwrap_or_default().join("global.cfg")].into_iter().find(|p| p.is_file() && !meta.fresh);
    let mut doc = match &base {
        Some(cfg) => Document::load(roots, cfg, |_| {})?,
        // (a map never saved: all of it is in the autosave)
        None => Document::load(roots, &saved.join("global.cfg"), |_| {})?,
    };
    let global = omsi_map::GlobalCfg::load(&saved.join("global.cfg")).map_err(|e| anyhow::anyhow!("{e}"))?;
    omsi_map::configure_grid(&global);
    let listed: std::collections::HashSet<TileKey> = global.tiles.iter().map(|t| (t.x, t.y)).collect();
    for t in global.tiles.iter().filter(|t| meta.tiles.contains(&(t.x, t.y))) {
        let Some(mut td) = super::load_tile(&saved, &global, &[], t) else { continue };
        if let Some(old) = doc.tiles.get(&(t.x, t.y)) {
            td.chrono = old.chrono.clone();
        }
        td.dirty = true;
        doc.tiles.insert((t.x, t.y), td);
    }
    doc.tiles.retain(|k, _| listed.contains(k));
    doc.order = global.raw_tiles.clone();
    doc.global = global;
    doc.global_dirty = true;
    doc.global_rev = super::next_rev();
    doc.dir = meta.dir.clone();
    doc.source = meta.source.clone().or(doc.source.take()).filter(|s| *s != meta.dir);
    doc.fresh = meta.fresh;
    doc.sync_mask_slots();
    if meta.timetable {
        let mut tt = crate::timetable::Timetable::load(&saved, &doc.order);
        // (written whole on the next save; what only the map's had goes)
        tt.restored(&doc.timetable);
        doc.timetable = tt;
    }
    if meta.traffic {
        let mut t = crate::traffic::Traffic::load(&saved);
        t.restored();
        doc.traffic = t;
    }
    if meta.descriptions {
        let mut d = crate::descriptions::Descriptions::load(&saved);
        // (what only the map's had goes)
        d.restored(&doc.descriptions);
        doc.descriptions = d;
    }
    Ok(doc)
}

/// When to autosave next.
pub struct Timer {
    last: Instant,
    /// The autosave being written (on a thread of its own).
    running: Option<std::thread::JoinHandle<()>>,
}

impl Default for Timer {
    fn default() -> Self {
        Timer { last: Instant::now(), running: None }
    }
}

impl Timer {
    /// Autosave the map if it has changes and the time has come (not in the middle of an
    /// edit). Errors go to the log and are tried again later.
    pub fn tick(&mut self, doc: Option<&Document>, content: Option<&Path>, editing: bool) {
        let (Some(doc), Some(content)) = (doc, content) else { return };
        if doc._publisher_protected_source || editing || self.last.elapsed() < every() || !doc.is_dirty() || self.running.as_ref().map(|h| !h.is_finished()).unwrap_or(false) {
            return;
        }
        self.last = Instant::now();
        let t = Instant::now();
        // (only the changed tiles are copied here; their text is made and written off the
        // main thread: a big map's do not hold the window)
        let snap = snapshot(doc);
        let copied = t.elapsed().as_secs_f32() * 1000.0;
        let at = dir(content);
        let content = content.to_path_buf();
        self.running = Some(std::thread::spawn(move || match snap.write(&content) {
            Ok(()) => log::info!("autosave: {} ({copied:.0} ms to copy on the main thread, {:.0} ms in all)", at.display(), t.elapsed().as_secs_f32() * 1000.0),
            Err(e) => log::warn!("autosave: {e}"),
        }));
    }

    /// Start counting again (just saved).
    pub fn reset(&mut self) {
        self.last = Instant::now();
    }
}

/// The question at start when an autosave was left behind: Some(true) restore, Some(false)
/// drop it.
pub fn offer(ctx: &egui::Context, meta: &Meta) -> Option<bool> {
    let mut answer = None;
    egui::Window::new(icons::labelled(Icon::Backup, tr("Unsaved changes found", "Найдены несохранённые изменения"))).collapsible(false).resizable(true).anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(format!(
            "{} «{}» ({}).",
            tr("openMapper was closed without saving the map", "openMapper был закрыт, не сохранив карту"),
            meta.name,
            meta.age()
        ));
        ui.label(egui::RichText::new(tr("The changes kept by the autosave can be brought back. The map itself was not changed.", "Изменения, сохранённые автосохранением, можно вернуть. Сама карта не изменялась.")).small().color(pal().text_dim));
        if meta.disk_newer {
            ui.add_space(4.0);
            ui.colored_label(pal().warn, tr("The map's files were changed after this autosave (by another program, OMSI 2's editor say). Restoring puts the autosaved, older tiles over those changes.", "Файлы карты изменены после этого автосохранения (другой программой, например редактором OMSI 2). Восстановление положит старые тайлы из автосохранения поверх этих изменений."));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(icons::labelled(Icon::Backup, tr("Restore the changes", "Вернуть изменения"))).clicked() {
                answer = Some(true);
            }
            if ui.button(icons::labelled(Icon::Delete, tr("Drop them", "Отбросить"))).clicked() {
                answer = Some(false);
            }
        });
    });
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_autosave_holds_the_changed_tiles() {
        let _map = crate::doc::one_map();
        let content = std::env::temp_dir().join(format!("openmapper-test-autosave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&content);
        let mut doc = Document {
            global: Default::default(),
            _publisher_mounts: std::sync::Arc::new(Default::default()),
            _publisher_protected_source: false,
            tiles: Default::default(),
            order: Vec::new(),
            dir: content.join("maps").join("M"),
            source: None,
            global_dirty: true,
            fresh: false,
            global_rev: 0,
            timetable: Default::default(),
            traffic: Default::default(),
            descriptions: Default::default(),
            groups: Vec::new(),
            global_extra: Vec::new(),
        };
        doc.global.name = "M".into();
        for k in [(0, 0), (1, 0)] {
            doc.add_tile(k);
        }
        doc.tiles.get_mut(&(1, 0)).unwrap().dirty = false;
        doc.tiles.get_mut(&(0, 0)).unwrap().tile.objects.push(omsi_map::MapObject { file: "Sceneryobjects\\x.sco".into(), id: 3, pos: [5.0, 6.0, 0.0], ..Default::default() });
        write(&doc, &content).unwrap();
        let meta = pending(&content).unwrap();
        assert_eq!(meta.tiles, vec![(0, 0)]);
        let d = meta.at.clone();
        assert!(d.join("tile_0_0.map").is_file() && !d.join("tile_1_0.map").exists() && d.join("global.cfg").is_file());
        // the tile reads back with what was on it
        let t = omsi_map::Tile::load(&d.join("tile_0_0.map")).unwrap();
        assert_eq!(t.objects.len(), 1);
        // the map's own files written later: the question says so
        assert!(!meta.disk_newer);
        std::fs::create_dir_all(&doc.dir).unwrap();
        std::fs::write(doc.dir.join("global.cfg"), "[name]\nM\n").unwrap();
        let mut old = meta.clone();
        old.time -= 60;
        assert!(newer_on_disk(&old) && !newer_on_disk(&Meta { time: old.time + 3600, ..old.clone() }));
        drop_found(&meta);
        assert!(pending(&content).is_none());
        let _ = std::fs::remove_dir_all(&content);
    }

    /// Two openMappers on one content folder: each clears only its own autosave, and one still
    /// running is never offered back; one that ended without saving (or of before 0.3.5, in the
    /// one shared folder) is, and brought back it is the bringer's own.
    #[test]
    fn an_openmapper_keeps_to_its_own_autosave() {
        let _map = crate::doc::one_map();
        let content = std::env::temp_dir().join(format!("openmapper-test-autosave-two-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&content);
        let mut doc = Document {
            _publisher_mounts: std::sync::Arc::new(Default::default()),
            _publisher_protected_source: false,
            global: Default::default(),
            tiles: Default::default(),
            order: Vec::new(),
            dir: content.join("maps").join("M"),
            source: None,
            global_dirty: true,
            fresh: true,
            global_rev: 0,
            timetable: Default::default(),
            traffic: Default::default(),
            descriptions: Default::default(),
            groups: Vec::new(),
            global_extra: Vec::new(),
        };
        doc.global.name = "M".into();
        doc.add_tile((0, 0));
        let all = autosaves(&content);
        // another openMapper's, still running (its lock held): not offered, not cleared
        write(&doc, &content).unwrap();
        let other = all.join(format!("test-{}", std::process::id()));
        let lock_of_other = lock(&all.join(format!("test-{}.lock", std::process::id()))).expect("the other's lock");
        assert!(pending(&content).is_none(), "a running openMapper's autosave offered");
        // this one's own: never offered to itself; cleared, the other's stays
        snapshot(&doc).write(&content).unwrap();
        let own = dir(&content);
        assert!(own.join(META).is_file());
        assert!(pending(&content).is_none());
        clear(&content);
        assert!(!own.exists() && other.join(META).is_file(), "another's autosave cleared");
        // the other ends without saving: its autosave is offered, and brought back is this one's
        drop(lock_of_other);
        let found = pending(&content).expect("the autosave of one that ended");
        assert_eq!(found.at, other);
        adopt(&content, &found);
        assert!(own.join(META).is_file() && !other.exists());
        assert!(pending(&content).is_none());
        clear(&content);
        assert!(!own.exists());
        // the one shared folder of before is found as left behind, and dropped
        let old = legacy(&content);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(META), serde_json::to_string(&Meta { at: PathBuf::new(), ..found.clone() }).unwrap()).unwrap();
        let found = pending(&content).expect("the old folder's autosave");
        assert_eq!(found.at, old);
        drop_found(&found);
        assert!(!old.exists() && pending(&content).is_none());
        let _ = std::fs::remove_dir_all(&content);
    }
}
