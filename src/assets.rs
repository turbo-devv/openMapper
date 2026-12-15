//! Loading what the map shows, off the main thread: scenery objects (their model.cfg and
//! meshes), spline types and textures (with their PBR maps, found as openOMSI finds them).

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};

use glam::{Vec2, Vec3};
use omsi_geometry::MeshData;
use omsi_scenery::{SceneryObject, Spline};
use omsi_texture::Image;

/// How a material treats the texture's alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Alpha {
    Opaque,
    Test,
    Blend,
}

#[derive(Debug, Clone)]
pub struct Material {
    pub texture: Option<PathBuf>,
    pub color: [f32; 4],
    pub alpha: Alpha,
    /// What lights it at night: its `[matl_nightmap]` (shown glowing; true) or its
    /// `[matl_lightmap]` (lighting its texture; false).
    pub glow: Option<(PathBuf, bool)>,
}

/// One mesh of a model with its materials (`ranges` name them by slot).
pub struct Part {
    pub mesh: MeshData,
    pub materials: Vec<Material>,
    /// Material slots showing one of the model's text textures: (slot, text texture).
    pub texts: Vec<(usize, usize)>,
    /// Material slots whose picture an object's label picks (`[matl_freetex]`): (slot, the
    /// label). The label's value is a picture's name, looked for where the object's own
    /// textures are; an empty one leaves the slot's own picture, as in Omsi.exe.
    pub freetex: Vec<(usize, usize)>,
    /// The script variable that shows it (`[visible]`) and the value it shows at: a signal
    /// head's lens, lit by its crossing's program (None: always shown).
    pub visible: Option<(String, f32)>,
    /// The script variable that fades it (`[alphascale] red` and its like): the other way a
    /// signal head's lens is lit - its "on" picture shows while the variable is 1 (None: not
    /// faded; the lens meshes of the Hong Kong signal heads, which have no `[visible]`).
    pub faded: Option<String>,
}

impl Part {
    /// The lamp whose lens this is, if it is one: shown by `[visible]`, or faded in by
    /// `[alphascale]`. Both name the lamp variable `red`, `yellow` or `green`.
    pub fn lamp(&self) -> Option<crate::editable::Lamp> {
        let shown = self.visible.as_ref().and_then(|(var, _)| crate::editable::Lamp::of_var(var));
        shown.or_else(|| self.faded.as_deref().and_then(crate::editable::Lamp::of_var))
    }
}

#[derive(Default)]
pub struct ObjectModel {
    pub parts: Vec<Part>,
    pub lo: Vec3,
    pub hi: Vec3,
    pub abs_height: bool,
    /// A tree: drawn as two crossed cards of this texture folder, (texture, height, ratio).
    pub tree: Option<(Vec<PathBuf>, String, f32, f32)>,
    /// True for any tree/foliage object, both `[tree]` crossed-card billboards and 3D mesh
    /// trees/bushes/hedges, so the `Hide trees` view toggle hides all of them.
    pub is_tree: bool,
    /// Where splines meet the object: (x, y, z, heading) in its frame, both ends of each.
    /// (and the spline type each one is for)
    pub helpers: Vec<([f32; 4], String)>,
    /// Its `[new_attachment]` points, in its frame.
    pub attachments: Vec<glam::Mat4>,
    /// Laid on the ground (`[surface]` or a ground-layer `[rendertype]`): the terrain is cut
    /// under it.
    pub surface: bool,
    /// `[terrainhole]` cutter meshes (object frame).
    pub holes: Vec<MeshData>,
    /// Its own lanes (`[path]`: junctions, stops), in its frame.
    pub paths: Vec<omsi_scenery::PathDef>,
    /// Its `[crossing_heightdeformation]` field: its mesh is draped onto it, and so are its
    /// paths when they are laid into the world (`object_paths::world_point`).
    pub deform: Option<Arc<MeshData>>,
    /// Not seen in the game (`[onlyeditor]`, a start point, a car park, a help arrow,
    /// nothing to draw): the editor shows it as a marker that casts no shadow.
    pub technical: bool,
    /// Its meshes are seen in the editor only (`[onlyeditor]`): a tree's helper box, while
    /// its tree is seen in the game.
    pub editor_parts: bool,
    /// Its `[texttexture]`s (drawn from the object's labels).
    pub texts: Vec<omsi_model::TextTexture>,
    /// What its labels mean (`[stringvarnamelist]`; empty names where only a text texture
    /// says a label is read). Empty: it reads no labels.
    pub labels: Vec<String>,
    /// Its `[script]`s compiled, with the `{init}` block openOMSI and Omsi.exe run before a
    /// `[matl_freetex]` name is read (a sign that builds its picture's path there).
    pub program: Option<Arc<omsi_script::Program>>,
    /// The lights of its traffic light program (`[traffic_light]`, each with its phases): a
    /// crossing whose signal heads take their state from it (`[varparent]`).
    pub lights: Vec<omsi_scenery::TrafficLight>,
    /// Its `[traffic_lights_group]`: the seconds of the program's cycle (None: the phases'
    /// own sum).
    pub cycle: Option<f32>,
    /// A signal head (`[trafficlight]` with no program of its own): its first label names a
    /// light of its parent's program.
    pub light_head: bool,
}

impl ObjectModel {
    pub fn radius(&self) -> f32 {
        (self.hi - self.lo).length() * 0.5
    }
    pub fn centre(&self) -> Vec3 {
        (self.hi + self.lo) * 0.5
    }
    /// The names of its program's lights, in the order the crossing counts them.
    pub fn light_names(&self) -> Vec<String> {
        self.lights.iter().map(|l| l.name.clone()).collect()
    }

    /// The labels as the object's own script leaves them after `{init}` - what openOMSI and
    /// Omsi.exe read a `[matl_freetex]` name from: `{init}` runs once for the placement, on
    /// the map's labels, before the picture's name is taken (a sign may build the path there,
    /// e.g. `"..\..\CDLX\KMB\texture\" (L.$.BusStopName) $+ (S.$.BusStopName)`). `{frame}`
    /// comes too late for a picture: it runs after the name was read.
    ///
    /// The map's labels go in in the order the object declares them (positional, as
    /// `SceneryInstance::new` fills them), and labels beyond the program's string variables
    /// keep their own value.
    pub fn labels_after_init<'a>(&self, labels: &'a [String]) -> Cow<'a, [String]> {
        let Some(program) = self.program.as_ref().filter(|p| !p.init.is_empty()) else {
            return Cow::Borrowed(labels);
        };
        let mut state = omsi_script::State::new(program);
        let n = state.str_vars.len().min(labels.len());
        for (v, s) in state.str_vars.iter_mut().zip(labels.iter().take(n)) {
            v.clone_from(s);
        }
        let mut vm = omsi_script::Vm::new();
        vm.run_init(program, &mut state, &mut omsi_script::NullHost);
        let mut out = labels.to_vec();
        for (i, v) in state.str_vars.iter().enumerate().take(n) {
            out[i].clone_from(v);
        }
        Cow::Owned(out)
    }
}

pub struct SplineModel {
    pub def: Spline,
    pub materials: Vec<Material>,
    pub half_width: f32,
}

impl SplineModel {
    /// A road one can see and join: drawn (a profile, not `[onlyeditor]`), and either
    /// carrying a street lane or drawn across its centre line. The invisible AI splines that
    /// maps lay under their roads are not.
    /// A track: rail lanes only (OMSI's path type 2). Tracks meet in switches and cross on
    /// the level, never in a junction plate.
    pub fn is_track(&self) -> bool {
        !self.def.paths.is_empty() && self.def.paths.iter().all(|q| q.kind == 2)
    }

    /// An AI path: lanes and nothing to see (`[onlyeditor]` or no drawn profile).
    pub fn is_ai_path(&self) -> bool {
        !self.def.paths.is_empty() && (self.def.only_editor || !self.def.profiles.iter().any(|p| p.points.len() >= 2))
    }

    /// How far above its line a spline is drawn (a wall, a fence, a hedge stand up from the
    /// line; a road, a marking and a kerb lie on it).
    pub fn top(&self) -> f32 {
        self.def.profiles.iter().flat_map(|p| p.points.iter()).map(|q| q.z).fold(0.0, f32::max).max(0.0)
    }

    /// Where the spline is drawn, in metres to the right of its line (`x0`..`x1`) and how far
    /// it stands up. A road, a kerb or a marking is the ribbon between its profile points; a
    /// wall or a fence (`standing`) is the face there. A line thinner than a hand is widened
    /// so it can be clicked at all. Nothing drawn: a metre and a half either side, as an AI path.
    pub fn surface_span(&self) -> (f32, f32, f32, bool) {
        let mut x0 = f32::INFINITY;
        let mut x1 = f32::NEG_INFINITY;
        let mut any = false;
        for q in self.def.profiles.iter().flat_map(|p| p.points.iter()) {
            any = true;
            x0 = x0.min(q.x);
            x1 = x1.max(q.x);
        }
        let top = self.top();
        if !any {
            return (-1.5, 1.5, 0.0, false);
        }
        let standing = top > 0.5;
        let slack = if standing { 0.06 } else { 0.2 };
        if x1 - x0 < slack {
            let mid = (x0 + x1) * 0.5;
            let half = slack * 0.5;
            x0 = mid - half;
            x1 = mid + half;
        }
        (x0, x1, top, standing)
    }

    pub fn joinable(&self) -> bool {
        let drawn = !self.def.only_editor && self.def.profiles.iter().any(|p| p.points.len() >= 2);
        let across = self.def.profiles.iter().any(|p| p.points.iter().any(|q| q.x < -0.5) && p.points.iter().any(|q| q.x > 0.5))
            || (self.def.profiles.iter().any(|p| p.points.iter().any(|q| q.x.abs() < 0.05)) && self.half_width > 2.5);
        drawn && (self.def.paths.iter().any(|q| q.kind == 0) || across)
    }
}

/// A tree's picture reduced to *where it is solid*: a click on a tree goes by the picture, as
/// the view cuts its transparent parts away. `w` × `h` texels, alpha only, `u` left to right,
/// `v` top to bottom.
pub struct TreeMask {
    pub w: usize,
    pub h: usize,
    pub alpha: Vec<u8>,
}

impl TreeMask {
    fn of(image: &Image) -> TreeMask {
        // (a click needs the shape, not the picture: 96 texels across is well under a pixel)
        let side = 96usize;
        let (w, h) = (image.width.max(1) as usize, image.height.max(1) as usize);
        let (mw, mh) = if w >= h { (side, (side * h / w).max(1)) } else { ((side * w / h).max(1), side) };
        let mut alpha = Vec::with_capacity(mw * mh);
        for y in 0..mh {
            let sy = (y * h / mh).min(h - 1);
            for x in 0..mw {
                let sx = (x * w / mw).min(w - 1);
                alpha.push(image.rgba[(sy * w + sx) * 4 + 3]);
            }
        }
        TreeMask { w: mw, h: mh, alpha }
    }

    /// Is the picture solid at `(u, v)`, each from 0 to 1?
    pub fn solid(&self, u: f32, v: f32) -> bool {
        let x = ((u * self.w as f32) as isize).clamp(0, self.w as isize - 1) as usize;
        let y = ((v * self.h as f32) as isize).clamp(0, self.h as isize - 1) as usize;
        self.alpha[y * self.w + x] > 100
    }
}

pub struct TextureImage {
    pub image: Image,
    pub normal: Option<Image>,
    pub orm: Option<Image>,
    /// normal (1 / 2 GL style), occlusion, roughness, metalness present
    pub pbr_flags: [f32; 4],
}

/// A read asked of the loader threads, numbered (see `Assets::reads`).
enum Req {
    Object(String, PathBuf, u64),
    Spline(String, PathBuf, u64),
    Texture(PathBuf, u64),
}

enum Resp {
    Object(String, Option<Arc<ObjectModel>>, u64),
    Spline(String, Option<Arc<SplineModel>>, u64),
    Texture(PathBuf, Option<Arc<TextureImage>>, u64),
}

/// Which asset a read is of.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Id {
    Object(String),
    Spline(String),
    Texture(PathBuf),
}

/// An asset's reads: the newest asked for, the one its slot holds the result of, how many
/// times a result replaced one read before, and the file it is read from. (The file is read
/// again from where it was first found: found again from the asset's lower-case key, a
/// model on a disk that ignores case came back with every picture's path spelt anew - other
/// pictures, other materials, all read again.)
#[derive(Clone, Default)]
struct Read {
    asked: u64,
    made: u64,
    swaps: u64,
    path: PathBuf,
}

/// What is to be read again (`Assets::refresh`).
#[derive(Clone, Copy, Debug)]
pub enum Scope<'a> {
    /// Everything read so far (Reload from disk, an import, a season's pictures).
    All,
    /// What these files bear on: each changed file, and whether it came or went (rather than
    /// being written to).
    Files(&'a [(PathBuf, bool)]),
}

/// A path as compared with another: forward slashes, lower case (OMSI's names are not case
/// sensitive, and the watcher's paths are spelt as the disk spells them).
fn norm_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn is_picture(name: &str) -> bool {
    [".dds", ".bmp", ".png", ".jpg", ".jpeg", ".tga", ".tif", ".tiff", ".webp"].iter().any(|e| name.ends_with(e))
}

/// Whether a change of the file `f` (normalised, see `norm_path`; `came_or_went`: it was made
/// or taken away rather than written to) bears on the object or spline whose own file is
/// `own`. Its own file does; so does a mesh, a model or a cfg in its folder or below. A picture
/// there only when it came or went (one written to is read again by itself, see
/// `bears_on_picture`; one that came may be what a material looked for and did not find).
/// Another object's or spline's file in the same folder does not.
fn bears_on_model(f: &str, came_or_went: bool, own: &str) -> bool {
    if f == own {
        return true;
    }
    if f.ends_with(".sco") || f.ends_with(".sli") {
        return false;
    }
    let Some(dir) = own.rsplit_once('/').map(|(d, _)| d) else { return false };
    f.len() > dir.len() + 1 && f.starts_with(dir) && f.as_bytes()[dir.len()] == b'/' && (came_or_went || !is_picture(f))
}

/// Whether a change of the file `f` (normalised) bears on the picture `tex` (normalised): the
/// picture itself, a file beside it named after it (its PBR maps, its `.cfg`), its copy in a
/// season's folder below it, or the maps openMapper's PBR maker made of it.
fn bears_on_picture(f: &str, tex: &str) -> bool {
    if f == tex {
        return true;
    }
    let split = |p: &str| -> (String, String) {
        match p.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (String::new(), p.to_string()),
        }
    };
    let (tdir, tname) = split(tex);
    let stem = tname.rsplit_once('.').map(|(s, _)| s.to_string()).unwrap_or(tname.clone());
    let (fdir, fname) = split(f);
    if [format!("{stem}_nn.png"), format!("{stem}_orm.png"), format!("{stem}_pbr.json")].contains(&fname) {
        return true;
    }
    let season_copy = fdir.rsplit_once('/').is_some_and(|(up, _)| up == tdir) && fname == tname;
    (fdir == tdir && fname.starts_with(&stem)) || season_copy
}

pub enum Slot<T> {
    Loading,
    Ready(Arc<T>),
    Failed,
}

/// Everything loaded so far, keyed by lower-case paths.
pub struct Assets {
    /// How many pictures have arrived so far (one coming in between two looks is still seen).
    pub textures_arrived: u64,
    tx: mpsc::Sender<Req>,
    rx: mpsc::Receiver<Resp>,
    pub objects: HashMap<String, Slot<ObjectModel>>,
    pub splines: HashMap<String, Slot<SplineModel>>,
    pub textures: HashMap<PathBuf, Slot<TextureImage>>,
    /// Pictures shown before and read again since the renderer last looked (or gone): the view
    /// puts the new one up in place of the old, which it drew until then.
    pub replaced_textures: Vec<PathBuf>,
    /// Counts up when a model or picture already read is replaced by its file read again (or
    /// the file went): what was made of the old one (an instance list, a road's mesh) is made
    /// again.
    pub rev: u64,
    /// Each asset's newest read asked for and the read its slot holds the result of. A read
    /// asked for again (its files changed) leaves the slot as it was until it arrives, so what
    /// was shown stays shown; one that arrives after a newer one was asked for is let go (it
    /// may have read the file before the change).
    reads: HashMap<Id, Read>,
    read_count: u64,
    /// The solid part of each tree's picture, by its path (None: the picture says nothing,
    /// a tree drawn solid).
    tree_masks: HashMap<PathBuf, Option<Arc<TreeMask>>>,
    pub pending: usize,
    omsi: PathBuf,
    content: PathBuf,
    map_scope: Option<(PathBuf, Arc<omsi_cfg::publisher::DependencyMounts>)>,
    scope_epoch: u64,
}

/// The largest texture side kept (the editor need not hold 4K pictures).
const MAX_SIDE: u32 = 1024;

#[inline]
pub(crate) fn norm_asset_key(rel: &str) -> String {
    rel.replace('\\', "/").to_lowercase()
}

impl Assets {
    pub fn new(omsi: PathBuf, content: PathBuf) -> Assets {
        let (tx, wrx) = mpsc::channel::<Req>();
        let (wtx, rx) = mpsc::channel::<Resp>();
        let wrx = Arc::new(Mutex::new(wrx));
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8) - 1;
        for _ in 0..n.max(1) {
            let wrx = wrx.clone();
            let wtx = wtx.clone();
            let (omsi, content) = (omsi.clone(), content.clone());
            std::thread::spawn(move || loop {
                let req = { wrx.lock().unwrap_or_else(|e| e.into_inner()).recv() };
                let Ok(req) = req else { break };
                let resp = match req {
                    Req::Object(k, p, n) => Resp::Object(k, load_object(&p, &omsi, &content).map(Arc::new), n),
                    Req::Spline(k, p, n) => Resp::Spline(k, load_spline(&p, &omsi, &content).map(Arc::new), n),
                    Req::Texture(p, n) => {
                        let t = load_texture(&p, &omsi, &content).map(Arc::new);
                        Resp::Texture(p, t, n)
                    }
                };
                if wtx.send(resp).is_err() {
                    break;
                }
            });
        }
        Assets {
            tx,
            rx,
            objects: HashMap::new(),
            splines: HashMap::new(),
            textures: HashMap::new(),
            replaced_textures: Vec::new(),
            rev: 0,
            reads: HashMap::new(),
            read_count: 0,
            tree_masks: HashMap::new(),
            pending: 0,
            textures_arrived: 0,
            omsi,
            content,
            map_scope: None,
            scope_epoch: 0,
        }
    }

    /// Start a map session; reopening the same directory replaces its dependency mount.
    /// Replies queued for the previous session carry its epoch and are discarded.
    pub fn set_map_scope(&mut self, map_dir: &Path, mounts: Arc<omsi_cfg::publisher::DependencyMounts>) {
        let map = std::fs::canonicalize(map_dir).unwrap_or_else(|_| map_dir.to_path_buf());
        self.map_scope = Some((map, mounts));
        self.scope_epoch = self.read_count;
        self.objects.clear();
        self.splines.clear();
        self.textures.clear();
        self.replaced_textures.clear();
        self.reads.clear();
        self.rev += 1;
        self.tree_masks.clear();
    }

    /// Ask the loader threads for a read of `id` (from `path`), numbered after every one before.
    fn ask(&mut self, id: Id, path: PathBuf) -> u64 {
        self.read_count += 1;
        let n = self.read_count;
        let r = self.reads.entry(id.clone()).or_default();
        r.asked = n;
        r.path = path.clone();
        self.pending += 1;
        let _ = self.tx.send(match id {
            Id::Object(k) => Req::Object(k, path, n),
            Id::Spline(k) => Req::Spline(k, path, n),
            Id::Texture(p) => Req::Texture(p, n),
        });
        n
    }

    /// Whether the read numbered `n` of `id` is the newest asked for (an older one arriving is
    /// let go); it is noted as the one the slot now holds.
    /// `replacing`: the slot held a result already (counted in `swaps`).
    fn take_read(&mut self, id: Id, n: u64, replacing: bool) -> bool {
        if n <= self.scope_epoch { return false; }
        let r = self.reads.entry(id).or_insert(Read { asked: n, ..Default::default() });
        if r.asked > n {
            return false;
        }
        r.made = n;
        r.swaps += replacing as u64;
        true
    }

    /// How many times a spline type's model was replaced by its file read again: a road built
    /// of an older one is built again (and one is not built again when it is first read).
    pub fn spline_swaps(&self, rel: &str) -> u64 {
        self.reads.get(&Id::Spline(norm_asset_key(rel))).map(|r| r.swaps).unwrap_or(0)
    }

    /// Read again what changed on disk (`Scope::All`: everything read so far). What is shown
    /// stays as it is until its new read arrives, and is then replaced in place (see `rev`,
    /// `replaced_textures`); what could not be read is tried again when next asked for.
    /// Returns the keys of the objects read again (their thumbnails are made again).
    pub fn refresh(&mut self, scope: Scope) -> Vec<String> {
        self.forget_failed();
        self.tree_masks.clear();
        let objects: Vec<String> = self.objects.keys().filter(|k| self.model_touched(scope, Id::Object(k.to_string()), k)).cloned().collect();
        let splines: Vec<String> = self.splines.keys().filter(|k| self.model_touched(scope, Id::Spline(k.to_string()), k)).cloned().collect();
        let textures: Vec<PathBuf> = self
            .textures
            .keys()
            .filter(|t| match scope {
                Scope::All => true,
                Scope::Files(files) => {
                    let tex = norm_path(t);
                    files.iter().any(|(f, _)| bears_on_picture(&norm_path(f), &tex))
                }
            })
            .cloned()
            .collect();
        for k in &objects {
            let p = self.read_from(Id::Object(k.clone()), k);
            self.ask(Id::Object(k.clone()), p);
        }
        for k in splines {
            let p = self.read_from(Id::Spline(k.clone()), &k);
            self.ask(Id::Spline(k), p);
        }
        for t in textures {
            self.ask(Id::Texture(t.clone()), t);
        }
        objects
    }

    /// The file an object or spline is read from: found anew each time, so that a copy put in
    /// the content folder over the installation's (a stock spline saved from the spline
    /// editor) is read, and the installation's again once that copy is gone; the file it was
    /// read from before is kept when it is the same one (its spelling of the name).
    fn read_from(&self, id: Id, rel: &str) -> PathBuf {
        let fresh = self.resolve(rel);
        self.reads.get(&id).map(|r| r.path.clone()).filter(|p| !p.as_os_str().is_empty() && norm_path(p) == norm_path(&fresh)).unwrap_or(fresh)
    }

    fn model_touched(&self, scope: Scope, id: Id, key: &str) -> bool {
        match scope {
            Scope::All => true,
            Scope::Files(files) => {
                let own = norm_path(&self.read_from(id, key));
                files.iter().any(|(f, came)| bears_on_model(&norm_path(f), *came, &own))
            }
        }
    }

    /// One object's files were written anew: its model and the pictures in its folder `dir`
    /// (None: the model alone) are read again, the old ones shown until then. Waits (at most
    /// `ms`) for the model, so that the next frame draws the new one rather than the old.
    pub fn reread_object(&mut self, rel: &str, dir: Option<&Path>, ms: u64) {
        let key = norm_asset_key(rel);
        // (it is kept under one spelling of its name from now on)
        for other in [rel.to_lowercase(), rel.to_string()] {
            if other != key {
                if let Some(s) = self.objects.remove(&other) {
                    self.objects.entry(key.clone()).or_insert(s);
                }
            }
        }
        self.objects.entry(key.clone()).or_insert(Slot::Loading);
        let p = self.read_from(Id::Object(key.clone()), rel);
        let n = self.ask(Id::Object(key.clone()), p);
        let pictures: Vec<PathBuf> = self.textures.keys().filter(|t| dir.is_some_and(|d| t.starts_with(d))).cloned().collect();
        for t in pictures {
            self.ask(Id::Texture(t.clone()), t);
        }
        let start = std::time::Instant::now();
        let id = Id::Object(key);
        while self.reads.get(&id).is_some_and(|r| r.made < n) && start.elapsed().as_millis() < ms as u128 {
            self.poll();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    pub(crate) fn resolve(&self, rel: &str) -> PathBuf {
        if let Some((map, mounts)) = &self.map_scope {
            if let Some(alias) = mounts.resolve_map_alias(map, rel) {
                return alias;
            }
            let scoped = omsi_cfg::resolve_path(map, rel);
            if omsi_cfg::vfs::is_file(&scoped) {
                return scoped;
            }
        }
        let c = omsi_cfg::resolve_path(&self.content, rel);
        if omsi_cfg::vfs::exists(&c) {
            c
        } else {
            omsi_cfg::resolve_path(&self.omsi, rel)
        }
    }

    pub fn object(&mut self, rel: &str) -> Option<Arc<ObjectModel>> {
        let key = norm_asset_key(rel);
        let lower = rel.to_lowercase();
        let slot = self.objects.get(&key).or_else(|| self.objects.get(&lower)).or_else(|| self.objects.get(rel));
        match slot {
            Some(Slot::Ready(m)) => Some(m.clone()),
            Some(_) => None,
            None => {
                let p = self.resolve(rel);
                self.objects.insert(key.clone(), Slot::Loading);
                self.ask(Id::Object(key), p);
                None
            }
        }
    }

    /// [`Assets::object`], waiting for the model when it has to be read first (for what is done
    /// once, on a click, not every frame): None if it cannot be read in `ms` milliseconds.
    pub fn object_wait(&mut self, rel: &str, ms: u64) -> Option<Arc<ObjectModel>> {
        let key = norm_asset_key(rel);
        let lower = rel.to_lowercase();
        let start = std::time::Instant::now();
        loop {
            if let Some(m) = self.object(rel) {
                return Some(m);
            }
            if matches!(self.objects.get(&key).or_else(|| self.objects.get(&lower)).or_else(|| self.objects.get(rel)), Some(Slot::Failed)) || start.elapsed().as_millis() as u64 > ms {
                return None;
            }
            self.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Every object and spline model of a map asked for and waited for (at most `ms`): what
    /// looks at all of them at once (a check) must not take one still loading for none.
    pub fn load_map_models(&mut self, doc: &crate::doc::Document, ms: u64) {
        let start = std::time::Instant::now();
        let mut objects = std::collections::HashSet::new();
        let mut splines = std::collections::HashSet::new();
        for t in doc.tiles.values() {
            for o in &t.tile.objects {
                objects.insert(o.file.to_lowercase());
            }
            for s in t.tile.splines.iter().filter(|s| !s.deleted) {
                splines.insert(s.file.to_lowercase());
            }
        }
        loop {
            let mut waiting = false;
            // (a file that is not there is failed under its name with the slashes turned: looked
            // for under the name as written, it was never seen to have failed, and every map
            // with a missing model waited the whole time - a minute for the street check)
            for f in &objects {
                waiting |= self.object(f).is_none() && !self.object_failed(f);
            }
            for f in &splines {
                waiting |= self.spline(f).is_none() && !self.spline_failed(f);
            }
            if !waiting || start.elapsed().as_millis() as u64 > ms {
                return;
            }
            self.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// [`Assets::spline`], waiting for the model (see [`Assets::object_wait`]).
    pub fn spline_wait(&mut self, rel: &str, ms: u64) -> Option<Arc<SplineModel>> {
        let key = norm_asset_key(rel);
        let lower = rel.to_lowercase();
        let start = std::time::Instant::now();
        loop {
            if let Some(m) = self.spline(rel) {
                return Some(m);
            }
            if matches!(self.splines.get(&key).or_else(|| self.splines.get(&lower)).or_else(|| self.splines.get(rel)), Some(Slot::Failed)) || start.elapsed().as_millis() as u64 > ms {
                return None;
            }
            self.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    pub fn spline(&mut self, rel: &str) -> Option<Arc<SplineModel>> {
        let key = norm_asset_key(rel);
        let lower = rel.to_lowercase();
        let slot = self.splines.get(&key).or_else(|| self.splines.get(&lower)).or_else(|| self.splines.get(rel));
        match slot {
            Some(Slot::Ready(m)) => Some(m.clone()),
            Some(_) => None,
            None => {
                let p = self.resolve(rel);
                self.splines.insert(key.clone(), Slot::Loading);
                self.ask(Id::Spline(key), p);
                None
            }
        }
    }

    /// Where a tree's picture is solid, for the pick: read once per picture.
    ///
    /// A tree is drawn as two crossed cards cut by the picture's alpha (`Alpha::Test` in the
    /// view). The pick goes by the same picture, so a click through the gap between two
    /// branches, or through the empty corners of the card, reaches the road behind it - and a
    /// click on the leaves does not.
    pub fn tree_mask(&mut self, dirs: &[PathBuf], tex: &str) -> Option<Arc<TreeMask>> {
        if std::env::var_os("OPENMAPPER_TREE_SOLID").is_some() {
            return None;
        }
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        let path = omsi_texture::find_texture(tex, &refs)?;
        if let Some(m) = self.tree_masks.get(&path) {
            return m.clone();
        }
        // (a picture with no alpha is drawn as a solid card: no shape to go by)
        let mask = omsi_texture::decode_file(&path)
            .ok()
            .filter(|i| i.has_alpha)
            .map(|i| Arc::new(TreeMask::of(&i)));
        self.tree_masks.insert(path, mask.clone());
        mask
    }

    /// The picture a `[matl_freetex]` label of `object` names: looked for where the object's
    /// own textures are, as Omsi.exe looks for it. The label's value may name a subfolder of
    /// the texture folder (`freetex\LTR12.png`, with backslashes as OMSI's labels use them).
    pub fn freetex_texture(&self, object: &str, name: &str) -> Option<PathBuf> {
        let name = name.trim().trim_matches('"').trim();
        if name.is_empty() {
            return None;
        }
        let p = self.resolve(object);
        let dir = p.parent()?;
        let dirs = texture_dirs(&self.omsi, &self.content, dir);
        find_tex(name, &dirs)
    }

    pub fn texture(&mut self, path: &Path) -> Option<Arc<TextureImage>> {
        match self.textures.get(path) {
            Some(Slot::Ready(t)) => Some(t.clone()),
            Some(_) => None,
            None => {
                self.textures.insert(path.to_path_buf(), Slot::Loading);
                self.ask(Id::Texture(path.to_path_buf()), path.to_path_buf());
                None
            }
        }
    }

    /// Take finished loads; true when anything arrived.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(r) = self.rx.try_recv() {
            any = true;
            self.pending = self.pending.saturating_sub(1);
            // (an asset read before shows until its new read is here: replacing it is news to
            // what was made of it)
            match r {
                Resp::Object(k, m, n) => {
                    let had = matches!(self.objects.get(&k), Some(Slot::Ready(_)));
                    if self.take_read(Id::Object(k.clone()), n, had) {
                        self.objects.insert(k, m.map(Slot::Ready).unwrap_or(Slot::Failed));
                        self.rev += had as u64;
                    }
                }
                Resp::Spline(k, m, n) => {
                    let had = matches!(self.splines.get(&k), Some(Slot::Ready(_)));
                    if self.take_read(Id::Spline(k.clone()), n, had) {
                        self.splines.insert(k, m.map(Slot::Ready).unwrap_or(Slot::Failed));
                        self.rev += had as u64;
                    }
                }
                Resp::Texture(p, t, n) => {
                    self.textures_arrived += 1;
                    let had = matches!(self.textures.get(&p), Some(Slot::Ready(_)));
                    if self.take_read(Id::Texture(p.clone()), n, had) {
                        self.textures.insert(p.clone(), t.map(Slot::Ready).unwrap_or(Slot::Failed));
                        if had {
                            self.rev += 1;
                            self.replaced_textures.push(p);
                        }
                    }
                }
            }
        }
        any
    }

    /// Pictures asked for and not arrived yet (diagnostics).
    pub fn textures_loading(&self) -> Vec<String> {
        self.textures.iter().filter(|(_, s)| matches!(s, Slot::Loading)).map(|(p, _)| p.display().to_string()).collect()
    }

    /// The picture could not be read (missing, cut short, a format nothing reads).
    pub fn texture_failed(&self, path: &Path) -> bool {
        matches!(self.textures.get(path), Some(Slot::Failed))
    }

    pub fn spline_failed(&self, rel: &str) -> bool {
        let lower = rel.to_lowercase();
        matches!(self.splines.get(&norm_asset_key(rel)).or_else(|| self.splines.get(&lower)).or_else(|| self.splines.get(rel)), Some(Slot::Failed))
    }

    pub fn object_failed(&self, rel: &str) -> bool {
        let lower = rel.to_lowercase();
        matches!(self.objects.get(&norm_asset_key(rel)).or_else(|| self.objects.get(&lower)).or_else(|| self.objects.get(rel)), Some(Slot::Failed))
    }

    /// Forget one object's model, so it is read again (its file was written anew), under
    /// whichever spelling of its name it was asked for.
    #[cfg(test)]
    pub fn forget_object_model(&mut self, rel: &str) {
        self.objects.remove(&norm_asset_key(rel));
        self.objects.remove(&rel.to_lowercase());
        self.objects.remove(rel);
    }

    /// Forget one spline type's model, and the pictures in its folder, so they are read
    /// again (its files were written anew).
    pub fn forget_spline(&mut self, rel: &str, dir: &Path) {
        self.splines.remove(&rel.to_lowercase());
        self.textures.retain(|k, s| matches!(s, Slot::Loading) || !k.starts_with(dir));
    }

    /// Forget what could not be read (files may have been written since): tried again when
    /// next asked for.
    pub fn forget_failed(&mut self) {
        self.objects.retain(|_, s| !matches!(s, Slot::Failed));
        self.splines.retain(|_, s| !matches!(s, Slot::Failed));
        self.textures.retain(|_, s| !matches!(s, Slot::Failed));
    }

}

/// The folders a content file's textures are looked for in (as openOMSI does).
pub fn texture_dirs(omsi: &Path, content: &Path, dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![omsi_cfg::resolve_path(dir, "texture"), dir.to_path_buf()];
    if let Some(parent) = dir.parent() {
        dirs.push(omsi_cfg::resolve_path(parent, "texture"));
    }
    dirs.push(omsi_cfg::resolve_path(content, "Texture"));
    dirs.push(omsi_cfg::resolve_path(omsi, "Texture"));
    dirs
}

fn find_tex(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    if name.trim().is_empty() {
        return None;
    }
    let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
    omsi_texture::find_texture(name, &refs)
}

/// Which label of an object picks the picture of a `[matl_freetex]` slot.
///
/// The variable the tag names is a label of the object's `[stringvarnamelist]`, and its value
/// (the map's `[object]` record holds it) is the picture's name. Failing that, OMSI falls back
/// to the order the freetex slots are declared in, one label each, which is what a model whose
/// labels are unnamed relies on.
fn freetex_label(names: &[String], var: &str, order: usize) -> Option<usize> {
    let var = var.trim();
    if !var.is_empty() {
        // (by name, which is how the tutorial says to write it)
        if let Some(i) = names.iter().position(|n| n.trim().eq_ignore_ascii_case(var)) {
            return Some(i);
        }
        // (a variable that is a number names a label by its place, as a text texture does)
        if let Ok(i) = var.parse::<usize>() {
            return Some(i);
        }
    }
    (order < names.len()).then_some(order)
}

/// The builtin variables of a scenery object's scripts (`program/varlist_scenobj.txt`), as
/// openOMSI reads them - a script that says `(L.Switch)` needs the name declared. (Read once
/// per process: every object type asks for it.)
fn scenery_builtin_vars(omsi: &Path) -> Vec<String> {
    static ONCE: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let mut v: Vec<String> = match omsi_cfg::CfgFile::read(omsi.join("program/varlist_scenobj.txt")) {
            Ok(f) => f.lines.iter().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
            Err(_) => ["NightlightA", "InUse", "TrafficLightPhase", "TrafficLightApproach", "Colorscheme", "Signal", "NextSignal", "Refresh_Strings", "Switch"].iter().map(|s| s.to_string()).collect(),
        };
        for n in ["NightlightA", "TrafficLightPhase", "Switch"] {
            if !v.iter().any(|x| x.eq_ignore_ascii_case(n)) {
                v.push(n.to_string());
            }
        }
        v
    })
    .clone()
}

pub(crate) fn load_object(path: &Path, omsi: &Path, content: &Path) -> Option<ObjectModel> {
    let mut sco = SceneryObject::load(path).map_err(|e| log::debug!("{}: {e}", path.display())).ok()?;
    let sco_dir = path.parent()?.to_path_buf();
    let (model, model_dir) = match &sco.model_file {
        Some(m) => {
            let mp = omsi_cfg::resolve_path(&sco_dir, m);
            let model = omsi_model::Model::load(&mp).ok()?;
            let d = mp.parent()?.to_path_buf();
            (model, d)
        }
        None => (sco.model.clone(), sco_dir.clone()),
    };
    sco.inherit_model_tags(&model);
    let mut dirs = texture_dirs(omsi, content, &model_dir);
    if sco.model_file.is_some() {
        let own = omsi_cfg::resolve_path(&sco_dir, "texture");
        dirs.retain(|d| *d != own);
        dirs.insert(0, own);
    }
    let mesh_defs: Vec<&omsi_model::MeshDef> = if model.lods.is_empty() { model.meshes.iter().collect() } else { model.lod_meshes(0).iter().collect() };
    // (the names of the object's labels: a `[matl_freetex]` variable is one of them)
    let label_names = crate::texts::label_names(&sco.scripts.stringvarlists, &model.text_textures);
    // Its scripts, compiled as openOMSI compiles them for a scenery object: the `{init}`
    // block runs before a `[matl_freetex]` name is read (`labels_after_init`). (an object
    // with no `[script]` has no `{init}` either: nothing to compile)
    let program = (!sco.scripts.scripts.is_empty()).then(|| {
        Arc::new(omsi_script::compile(&omsi_script::CompileInput {
            builtin_vars: scenery_builtin_vars(omsi),
            varlists: sco.scripts.varlists.clone(),
            stringvarlists: sco.scripts.stringvarlists.clone(),
            constfiles: sco.scripts.constfiles.clone(),
            scripts: sco.scripts.scripts.clone(),
            ..Default::default()
        }))
    });
    let mut parts = Vec::new();
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    // (a signal head's lenses: the German ones say `[visible] red 1`, the Hong Kong ones
    // fade an "on" picture in by `[alphascale] red`; both name the lamp)
    let signal = sco.is_traffic_light;
    for md in mesh_defs {
        // (the meshes a script switches on are left out unless they show by default; but a
        // signal head's lenses, which its crossing's program lights, are kept - dark until
        // it lights one; the seasons' props stay shown, as the cows and hay bales of summer)
        let visible = match gate_of(md.visible.as_ref()) {
            Gate::Shown => None,
            Gate::Skipped => continue,
            Gate::Lamp(var, value) => Some((var, value)),
        };
        let faded = signal.then(|| md.materials.iter().find_map(|d| d.alphascale.as_deref()).filter(|v| crate::editable::Lamp::of_var(v).is_some()).map(str::to_string)).flatten();
        let in_model = omsi_cfg::resolve_path(&omsi_cfg::resolve_path(&model_dir, "model"), &md.file);
        let mesh_path = if omsi_cfg::vfs::is_file(&in_model) { in_model } else { omsi_cfg::resolve_path(&model_dir, &md.file) };
        let Ok(m) = omsi_o3d::load_mesh(&mesh_path) else { continue };
        let mesh = omsi_geometry::mesh_from_o3d(&m);
        if mesh.is_empty() {
            continue;
        }
        for p in &mesh.positions {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        // a material's settings by its texture and the how-many-th use of it
        let mut seen: HashMap<String, i32> = HashMap::new();
        let mut texts = Vec::new();
        let mut freetex = Vec::new();
        let mut freetex_order = 0usize;
        let materials = m
            .materials
            .iter()
            .enumerate()
            .map(|(slot, mat)| {
                let key = mat.texture.to_lowercase();
                let n = seen.entry(key.clone()).or_insert(-1);
                *n += 1;
                let def = md.materials.iter().find(|d| d.texture.to_lowercase() == key && d.index == *n);
                if let Some(t) = def.and_then(|d| d.use_text_texture).filter(|t| *t >= 0 && (*t as usize) < model.text_textures.len()) {
                    texts.push((slot, t as usize));
                }
                // (a slot whose picture the map's label picks: `[matl_freetex] texture var`,
                // where `var` names a label of the object's `[stringvarnamelist]`)
                if let Some((_, var)) = def.and_then(|d| d.freetex.as_ref()) {
                    if let Some(i) = freetex_label(&label_names, var, freetex_order) {
                        freetex.push((slot, i));
                    }
                    freetex_order += 1;
                }
                let alpha = match def.map(|d| d.alpha).unwrap_or(0) {
                    1 => Alpha::Test,
                    2 => Alpha::Blend,
                    _ => Alpha::Opaque,
                };
                let glow = def.and_then(|d| d.nightmap.as_ref().and_then(|n| find_tex(n, &dirs)).map(|p| (p, true)).or_else(|| d.lightmap.as_ref().and_then(|l| find_tex(&l.0, &dirs)).map(|p| (p, false))));
                Material { texture: find_tex(&mat.texture, &dirs), color: mat.diffuse, alpha, glow }
            })
            .collect();
        parts.push(Part { mesh, materials, texts, freetex, visible, faded });
    }
    // a junction plate draped onto its `[crossing_heightdeformation]` field, as openOMSI
    // (and Omsi.exe, as it loads the type) does: its arms meet roads that do not lie at the
    // plate's height, and the file's normals give way to ones made from the faces
    let deform = crate::object_paths::load_field(&sco, path);
    if let Some(field) = &deform {
        for part in &mut parts {
            for v in part.mesh.positions.iter_mut() {
                if let Some(d) = crate::object_paths::field_height(field, v.x, v.y) {
                    v.z += d;
                }
            }
            omsi_geometry::compute_normals_d3d(&mut part.mesh);
        }
    }
    let tree = sco.tree.as_ref().map(|t| {
        let (tex, a, b, c, d) = t.clone();
        // (texture, the height range and the width ratio range)
        let height = if a > 0.0 && b > 0.0 { (a + b) * 0.5 } else { 10.0 };
        let ratio = if c > 0.0 && d > 0.0 { (c + d) * 0.5 } else { 0.7 };
        (dirs.clone(), tex, height, ratio)
    });
    if let Some((_, _, h, r)) = &tree {
        let w = h * r * 0.5;
        lo = lo.min(Vec3::new(-w, -w, 0.0));
        hi = hi.max(Vec3::new(w, w, *h));
    }
    if parts.is_empty() && tree.is_none() {
        // nothing to draw (sound sources, invisible helpers): a small marker
        lo = Vec3::new(-1.0, -1.0, 0.0);
        hi = Vec3::new(1.0, 1.0, 2.0);
    }
    let mut helpers = Vec::new();
    // OMSI writes a helper's place as x, height, forward (Direct3D's y up); openMapper's
    // junctions of before wrote x, forward, height and are read so still
    let legacy = std::fs::read(path).map(|b| { let t = omsi_cfg::decode_text(&b); t.contains("openMapper junction:") && !t.contains("helpers=omsi") }).unwrap_or(false);
    for h in &sco.spline_helpers {
        let (fwd, up) = if legacy { (h.y, h.z) } else { (h.z, h.y) };
        // both ends, each with the heading that leads out of the junction there
        helpers.push(([h.x, fwd, up, h.heading + 180.0], h.spline.clone()));
        let c = omsi_geometry::SplineCurve {
            start: glam::DVec3::new(h.x as f64, fwd as f64, up as f64),
            heading_deg: h.heading as f64,
            length: h.length as f64,
            radius: h.radius as f64,
            grad_start: 0.0,
            grad_end: 0.0,
            delta_h: None,
            cant_start: 0.0,
            cant_end: 0.0,
            skew_start: 0.0,
            skew_end: 0.0,
            tex_offset: 0.0,
            seed: 0,
            half_cant_width: 0.0,
        };
        let e = c.end_point();
        helpers.push(([e.x as f32, e.y as f32, e.z as f32, c.heading_at(c.length) as f32], h.spline.clone()));
    }
    let attachments = sco.attachments.iter().map(crate::place::attachment_matrix).collect();
    let surface = sco.render_type.is_ground_layer() || sco.surface;
    let mut holes = Vec::new();
    if sco.tree.is_none() && !sco.only_editor {
        for (dir, file) in sco.terrain_hole_sources(&model) {
            let in_model = omsi_cfg::resolve_path(&omsi_cfg::resolve_path(dir, "model"), file);
            let p = if omsi_cfg::vfs::is_file(&in_model) { in_model } else { omsi_cfg::resolve_path(dir, file) };
            if let Ok(m) = omsi_o3d::load_mesh(&p) {
                holes.push(omsi_geometry::mesh_from_o3d(&m));
            }
        }
    }
    // (a tree with an editor-only helper box is seen in the game: only the box is not)
    let technical = (sco.only_editor && tree.is_none()) || sco.is_entry_point || sco.is_car_park || sco.is_help_arrow || (parts.is_empty() && tree.is_none());
    let is_tree = tree.is_some()
        || (!technical
            && !surface
            && !sco.is_bus_stop
            && !sco.is_entry_point
            && sco.paths.is_empty()
            && sco.spline_helpers.is_empty()
            && !sco.is_traffic_light
            && is_tree_object(path, &sco.friendly_name, &sco.groups));
    Some(ObjectModel { parts, lo, hi, abs_height: sco.absolute_height(), tree, is_tree, helpers, attachments, surface, holes, technical, editor_parts: sco.only_editor, paths: sco.paths.clone(), deform: deform.map(Arc::new), texts: model.text_textures.clone(), labels: label_names.clone(), program, lights: sco.traffic_lights.clone(), cycle: sco.traffic_lights_group, light_head: sco.is_traffic_light && sco.traffic_lights.is_empty() && !crate::texts::first_label_is_own(&label_names) })
}

impl Assets {
    /// A model in memory (a custom shape being changed, drawn before its files are written):
    /// its meshes as `editable::save` writes them, their pictures looked for as `load_object`
    /// looks for an object's in `sco_dir`, so that its materials (and so its pictures on the
    /// GPU) are the ones the written object shows.
    pub fn object_in_memory(&self, sco_dir: &Path, model: &openmapper_mesh::Model, surface: bool) -> ObjectModel {
        let dirs = texture_dirs(&self.omsi, &self.content, sco_dir);
        let mut parts = Vec::new();
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for (_, mesh) in model.evaluated(None) {
            if mesh.is_empty() {
                continue;
            }
            let (bytes, used) = openmapper_mesh::export::to_o3d(&mesh, &model.materials);
            let Ok(m) = omsi_o3d::parse_o3d(&bytes) else { continue };
            let data = omsi_geometry::mesh_from_o3d(&m);
            if data.is_empty() {
                continue;
            }
            for p in &data.positions {
                lo = lo.min(*p);
                hi = hi.max(*p);
            }
            let materials = m
                .materials
                .iter()
                .enumerate()
                .map(|(slot, mat)| {
                    // (the `[matl]` settings are written for a material with a picture only)
                    let own = used.get(slot).and_then(|&i| model.materials.get(i as usize)).filter(|s| s.texture.is_some());
                    let alpha = match own.map(|s| s.alpha).unwrap_or(0) {
                        1 => Alpha::Test,
                        2 => Alpha::Blend,
                        _ => Alpha::Opaque,
                    };
                    let glow = own.and_then(|s| s.night_map.as_ref().and_then(|n| find_tex(n, &dirs)).map(|p| (p, true)).or_else(|| s.light_map.as_ref().and_then(|l| find_tex(l, &dirs)).map(|p| (p, false))));
                    Material { texture: find_tex(&mat.texture, &dirs), color: mat.diffuse, alpha, glow }
                })
                .collect();
            parts.push(Part { mesh: data, materials, texts: Vec::new(), freetex: Vec::new(), visible: None, faded: None });
        }
        if parts.is_empty() {
            (lo, hi) = (Vec3::ZERO, Vec3::ZERO);
        }
        ObjectModel { parts, lo, hi, surface, ..Default::default() }
    }
}

/// Heuristic for 3D mesh trees, bushes, hedges, and foliage `.sco` objects that do not use OMSI's
/// `[tree]` billboard keyword (avoiding false positives like `street` or `powerplant`).
pub fn is_tree_object(path: &Path, friendly_name: &str, groups: &[String]) -> bool {
    let mut combined = path.to_string_lossy().to_lowercase();
    combined.push(' ');
    combined.push_str(&friendly_name.to_lowercase());
    for g in groups {
        combined.push(' ');
        combined.push_str(&g.to_lowercase());
    }
    // Strip words that happen to contain "tree" or "plant" (e.g. "street", "power plant").
    let cleaned = combined
        .replace("street", " ")
        .replace("powerplant", " ")
        .replace("power_plant", " ")
        .replace("power plant", " ");
    let direct = [
        "tree", "baum", "baeume", "bäume", "busch", "bush", "hedge", "hecke", "shrub",
        "foliage", "vegetation", "greenery", "derev", "kust", "\\les\\", "/les/",
        "wald", "forest", "pflanz", "樹", "树", "灌木", "植物",
    ];
    if direct.iter().any(|w| cleaned.contains(w)) {
        return true;
    }
    let tokens: Vec<&str> = cleaned.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect();
    let industrial = tokens.iter().any(|t| matches!(*t, "power" | "factory" | "industry" | "industrial" | "sewage" | "treatment"));
    if tokens.iter().any(|t| matches!(*t, "nature" | "natur" | "les")) || (!industrial && tokens.iter().any(|t| matches!(*t, "plant" | "plants"))) {
        return true;
    }
    let non_tree_hint = tokens.iter().any(|t| {
        matches!(
            *t,
            "building" | "house" | "haus" | "shop" | "station" | "stop" | "sign" | "lamp"
                | "pole" | "bench" | "fence" | "wall" | "bridge" | "road" | "crossing" | "junction"
        )
    });
    if !non_tree_hint {
        let species = [
            "palm", "pine", "birch", "banyan", "cypress", "oak", "maple", "willow",
            "poplar", "spruce", "buche", "eiche", "birke", "tanne", "fichte", "linde", "ahorn",
        ];
        if tokens.iter().any(|t| species.contains(t)) {
            return true;
        }
    }
    false
}

fn load_spline(path: &Path, omsi: &Path, content: &Path) -> Option<SplineModel> {
    let def = Spline::load(path).ok()?;
    let dir = path.parent()?.to_path_buf();
    let dirs = texture_dirs(omsi, content, &dir);
    let materials = def
        .textures
        .iter()
        .map(|t| Material {
            texture: find_tex(&t.file, &dirs),
            glow: None,
            color: [1.0; 4],
            alpha: match t.alpha {
                1 => Alpha::Test,
                2 => Alpha::Blend,
                _ => Alpha::Opaque,
            },
        })
        .collect();
    let half_width = def.profiles.iter().flat_map(|p| p.points.iter()).map(|q| q.x.abs()).fold(0.0, f32::max);
    omsi_geometry::register_half_cant_width(&path.to_string_lossy(), &def);
    Some(SplineModel { def, materials, half_width })
}

fn load_texture(path: &Path, omsi: &Path, content: &Path) -> Option<TextureImage> {
    if crate::texts::is_text(path) {
        return Some(TextureImage { image: crate::texts::draw(path, omsi, content)?, normal: None, orm: None, pbr_flags: [0.0; 4] });
    }
    let image = shrink(omsi_texture::decode_file(path).map_err(|e| log::debug!("{e}")).ok()?);
    let mut files = omsi_texture::pbr::find(path);
    // (maps made here this session: the finder lists a folder once and would miss them)
    let [nn, orm, _] = crate::pbr_maker::files(path, omsi, content);
    if nn.is_file() && orm.is_file() {
        files.normal = Some(nn.clone());
        files.normal_gl = false;
        files.normals = vec![(nn, false)];
        files.packed = Some((orm, [0, 1, 2]));
        files.rough = None;
        files.metal = None;
        files.ao = None;
    }
    let (mut normal, mut orm, mut flags) = (None, None, [0.0; 4]);
    if !files.is_empty() {
        if let Some(set) = omsi_texture::pbr::load_set(&files) {
            normal = set.normal.map(shrink);
            orm = set.orm.map(shrink);
            flags = set.flags;
        }
    }
    Some(TextureImage { image, normal, orm, pbr_flags: flags })
}

/// Halve a picture until it fits `MAX_SIDE`.
fn shrink(mut img: Image) -> Image {
    while img.width > MAX_SIDE || img.height > MAX_SIDE {
        img = half(&img);
    }
    img
}

/// A picture at half the size (2×2 box filter).
pub fn half(img: &Image) -> Image {
    let w = (img.width / 2).max(1);
    let h = (img.height / 2).max(1);
    let mut out = vec![0u8; (w * h * 4) as usize];
    let sw = img.width as usize;
    for y in 0..h as usize {
        for x in 0..w as usize {
            for c in 0..4 {
                let mut s = 0u32;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (x * 2 + dx).min(img.width as usize - 1);
                    let sy = (y * 2 + dy).min(img.height as usize - 1);
                    s += img.rgba[(sy * sw + sx) * 4 + c] as u32;
                }
                out[(y * w as usize + x) * 4 + c] = (s / 4) as u8;
            }
        }
    }
    Image { width: w, height: h, rgba: out, has_alpha: img.has_alpha }
}

/// Two crossed upright cards, 1 m wide and 1 m high (scaled per tree).
pub fn tree_mesh() -> MeshData {
    let mut m = MeshData::default();
    for (dx, dy) in [(1.0f32, 0.0f32), (0.0, 1.0)] {
        let base = m.positions.len() as u32;
        let a = Vec3::new(-0.5 * dx, -0.5 * dy, 0.0);
        let b = Vec3::new(0.5 * dx, 0.5 * dy, 0.0);
        m.positions.extend([a, b, b + Vec3::Z, a + Vec3::Z]);
        let n = Vec3::new(-dy, dx, 0.0);
        m.normals.extend([n; 4]);
        m.uvs.extend([Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, 0.0)]);
        m.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    m.ranges.push((0, m.indices.len() as u32, 0));
    m
}

/// A script variable that only says the time of year (`sommerhalbjahr`): the meshes it
/// switches are there most of the time and the editor shows them.
fn is_season(var: &str) -> bool {
    let v = var.to_lowercase();
    ["sommer", "summer", "winter", "season", "jahreszeit"].iter().any(|w| v.contains(w))
}

/// How a mesh gated by `[visible]` is kept: as it comes (a season's prop, a mesh shown while
/// its variable is off), left out (a script's own switch, as a shop's sign), or a signal
/// head's lens, kept dark until its crossing's program lights it.
enum Gate {
    Shown,
    Skipped,
    Lamp(String, f32),
}

fn gate_of(visible: Option<&(String, f32)>) -> Gate {
    let Some((var, value)) = visible else { return Gate::Shown };
    if *value == 0.0 || is_season(var) {
        return Gate::Shown;
    }
    match crate::editable::Lamp::of_var(var) {
        Some(_) => Gate::Lamp(var.clone(), *value),
        None => Gate::Skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mesh gated by a script variable: a season's prop stays, a shop's sign is left out,
    /// and a signal's lens is kept (dark) for the crossing's program.
    #[test]
    fn a_mesh_switched_by_a_script_is_kept_only_for_a_lamp_or_a_season() {
        assert!(matches!(gate_of(None), Gate::Shown));
        // (shown while its variable is off, as openMapper shows them today)
        assert!(matches!(gate_of(Some(&("ShopSign".into(), 0.0))), Gate::Shown));
        assert!(matches!(gate_of(Some(&("ShopSign".into(), 1.0))), Gate::Skipped));
        assert!(matches!(gate_of(Some(&("sommerhalbjahr".into(), 1.0))), Gate::Shown));
        for (var, lamp) in [("Red", crate::editable::Lamp::Red), ("red", crate::editable::Lamp::Red), ("YELLOW", crate::editable::Lamp::Yellow), ("green", crate::editable::Lamp::Green)] {
            assert!(matches!(gate_of(Some(&(var.into(), 1.0))), Gate::Lamp(..)), "{var}");
            assert_eq!(crate::editable::Lamp::of_var(var), Some(lamp));
        }
        // (the other names a lamp's variable goes by: no lamp, no crash)
        assert!(matches!(gate_of(Some(&("Left".into(), 1.0))), Gate::Skipped));
        assert_eq!(crate::editable::Lamp::of_var("#12"), None);
    }

    /// A lens faded in by `[alphascale]` (the Hong Kong signal heads: no `[visible]`) is a
    /// lamp too, so the crossing's program lights it as it lights the German heads' lenses.
    #[test]
    fn a_lens_faded_by_a_variable_is_a_lamp() {
        let part = |faded: Option<&str>| Part { mesh: MeshData::default(), materials: Vec::new(), texts: Vec::new(), freetex: Vec::new(), visible: None, faded: faded.map(str::to_string) };
        assert_eq!(part(Some("red")).lamp(), Some(crate::editable::Lamp::Red));
        assert_eq!(part(Some("Yellow")).lamp(), Some(crate::editable::Lamp::Yellow));
        assert_eq!(part(Some("green")).lamp(), Some(crate::editable::Lamp::Green));
        // (another `[alphascale]`, as a sign's brightness: not a lamp)
        assert_eq!(part(Some("Licht")).lamp(), None);
        assert_eq!(part(None).lamp(), None);
        // (a `[visible]` lens, as the German heads have them, is still seen)
        let shown = Part { visible: Some(("red".into(), 1.0)), ..part(None) };
        assert_eq!(shown.lamp(), Some(crate::editable::Lamp::Red));
    }

    #[test]
    fn a_freetex_variable_names_one_of_the_objects_labels() {
        let names = vec!["Texture".to_string(), "Route".to_string()];
        // (the tutorial's way: the tag's variable is the label's name)
        assert_eq!(freetex_label(&names, "Texture", 0), Some(0));
        assert_eq!(freetex_label(&names, "route", 0), Some(1));
        assert_eq!(freetex_label(&names, " Texture ", 0), Some(0));
        // (a variable that is a number names a label by its place)
        assert_eq!(freetex_label(&names, "1", 0), Some(1));
        // (a name that matches nothing falls back to the order the slots are declared in)
        assert_eq!(freetex_label(&names, "nothing", 1), Some(1));
        // (no labels at all: nothing to pick, the slot keeps its own picture)
        assert_eq!(freetex_label(&[], "Texture", 0), None);
        // (fewer labels than slots: the later slots keep theirs)
        assert_eq!(freetex_label(&names, "nothing", 2), None);
    }

    /// A sign's `[matl_freetex]` name may be built by its own script's `{init}` block (the
    /// Hong Kong content's bus stops: `"..\..\CDLX\KMB\texture\" (L.$.BusStopName) $+ (...)`)
    /// - openOMSI and Omsi.exe run that block once for the placement, before the name is
    /// read, so the editor must too (a `{frame}` block comes too late: the picture is chosen
    /// when the object is placed).
    #[test]
    fn init_writes_the_freetex_name_the_labels_then_show() {
        let dir = std::env::temp_dir().join(format!("openmapper-init-freetex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let vars = dir.join("strings.txt");
        let script = dir.join("sign.osc");
        std::fs::write(&vars, "BusStopName\nRoutes\n").unwrap();
        // (the content's script: a name that is no path is given the CDLX folder's)
        std::fs::write(
            &script,
            "{init}\n(L.$.BusStopName) $length 1 >\n(L.$.BusStopName) 1 $SetLengthL \".\" $= ! &&\n{if}\n\"..\\..\\CDLX\\KMB\\texture\\\" (L.$.BusStopName) $+ (S.$.BusStopName)\n{endif}\n{end}\n{frame}\n{end}\n",
        )
        .unwrap();
        let program = Arc::new(omsi_script::compile(&omsi_script::CompileInput {
            stringvarlists: vec![vars],
            scripts: vec![script],
            ..Default::default()
        }));
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let m = ObjectModel { labels: vec!["BusStopName".into(), "Routes".into()], program: Some(program), ..Default::default() };

        let map = ["NT\\KW04.png".to_string(), "57M".to_string()];
        let after = m.labels_after_init(&map);
        assert_eq!(
            after.as_ref(),
            ["..\\..\\CDLX\\KMB\\texture\\NT\\KW04.png".to_string(), "57M".to_string()],
            "the name the map gives gains the folder; the other label is left alone"
        );
        // (a name that already starts with a dot is left as it is, as the script says)
        let dotted_in = [".\\own\\x.png".to_string(), String::new()];
        let dotted = m.labels_after_init(&dotted_in);
        assert_eq!(dotted[0], ".\\own\\x.png");
        // (no script: the labels stand as the map wrote them)
        let plain = ObjectModel { labels: vec!["BusStopName".into()], ..Default::default() };
        let one = ["x.png".to_string()];
        assert_eq!(plain.labels_after_init(&one)[0], "x.png");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The Hong Kong content's bus stop: its `{init}` builds the `CDLX` folder in front of
    /// the map's label, so a `NT\...` name the map gives finds the picture there - and the
    /// editor resolves it just as openOMSI does. (The real content's script, not a copy.)
    #[test]
    fn a_bus_stop_reads_the_cdlx_picture_its_label_names() {
        let Some(omsi) = crate::install::find_omsi_root(&crate::install::Prefs::default()) else {
            eprintln!("no OMSI 2 installation: skipped");
            return;
        };
        let content = std::env::temp_dir().join("openmapper-freetex-cdlx");
        let sco = omsi_cfg::resolve_path(&omsi, "Sceneryobjects/HKBTS/KMB/NewLollipop2026_3x3_NoBase.sco");
        let wanted = omsi_cfg::resolve_path(&omsi, "Sceneryobjects/CDLX/KMB/texture/NT/KW04-N-1150-0_KWAI_HING_ESTATE_KWAI_HING_ROAD.png");
        if !sco.is_file() || !wanted.is_file() {
            eprintln!("no HKBTS KMB bus stop or its CDLX picture: skipped");
            return;
        }
        let m = load_object(&sco, &omsi, &content).expect("the bus stop reads");
        let Some(bus_stop) = m.labels.iter().position(|l| l.eq_ignore_ascii_case("BusStopName")) else {
            eprintln!("this bus stop has no BusStopName label: skipped");
            return;
        };
        let mut map = vec![String::new(); m.labels.len()];
        map[bus_stop] = "NT\\KW04-N-1150-0_KWAI_HING_ESTATE_KWAI_HING_ROAD.png".to_string();
        let after = m.labels_after_init(&map);
        assert!(
            after[bus_stop].ends_with("KW04-N-1150-0_KWAI_HING_ESTATE_KWAI_HING_ROAD.png") && after[bus_stop].contains("CDLX"),
            "the script put the CDLX folder in front: {:?}",
            after[bus_stop]
        );
        // (and the picture is then found where the object's own textures are looked for)
        let assets = Assets::new(omsi.clone(), content);
        let found = assets.freetex_texture("Sceneryobjects/HKBTS/KMB/NewLollipop2026_3x3_NoBase.sco", &after[bus_stop]);
        assert_eq!(found.as_deref(), Some(wanted.as_path()), "the CDLX picture the label names");
    }

    /// The Hong Kong content's gantry: its two slots are painted with a picture the object does
    /// not ship, and the map's label names the one to use instead.
    #[test]
    fn a_gantry_takes_the_picture_its_label_names() {
        let Some(omsi) = crate::install::find_omsi_root(&crate::install::Prefs::default()) else {
            eprintln!("no OMSI 2 installation: skipped");
            return;
        };
        let content = std::env::temp_dir().join("openmapper-freetex-none");
        let sco = omsi_cfg::resolve_path(&omsi, "Sceneryobjects/76K_GM/FreetexGantry.sco");
        if !sco.is_file() {
            eprintln!("no FreetexGantry: skipped");
            return;
        }
        let m = load_object(&sco, &omsi, &content).expect("the gantry reads");
        assert_eq!(m.labels.first().map(String::as_str), Some("Texture"), "the label the freetex names");
        let (slot, label) = m.parts.iter().flat_map(|p| p.freetex.iter()).copied().next().expect("a freetex slot");
        assert_eq!(label, 0, "the label named Texture is the first");
        // (the slot's own picture is not in the object's folders, so it is bare without a label)
        let assets = Assets::new(omsi.clone(), content);
        let own = &m.parts[0].materials[slot];
        assert!(own.texture.is_none(), "the gantry ships no picture of its own");
        // (the picture the map's label names is found where the object's textures are)
        let found = assets.freetex_texture("Sceneryobjects/76K_GM/FreetexGantry.sco", "freetex\\LTR12.png");
        assert!(found.is_some(), "the label's picture is not found");
        assert!(found.unwrap().to_string_lossy().to_lowercase().ends_with("ltr12.png"));
        // (an empty label picks nothing: the slot keeps its own, as Omsi.exe leaves it)
        assert!(assets.freetex_texture("Sceneryobjects/76K_GM/FreetexGantry.sco", "  ").is_none());
    }

    /// The stock content's signal head: its body and its three lenses, which OMSI switches by
    /// the lamps' variables - all four kept, the lenses dark until a crossing lights them.
    #[test]
    fn a_signal_head_keeps_its_lenses_and_shows_no_lamp_by_itself() {
        let Some(omsi) = crate::install::find_omsi_root(&crate::install::Prefs::default()) else {
            eprintln!("no OMSI 2 installation: skipped");
            return;
        };
        let content = std::env::temp_dir().join("openmapper-ampel-none");
        let sco = omsi_cfg::resolve_path(&omsi, "Sceneryobjects/Verkehrszeichen_MC/Ampel_Kfz_1.sco");
        if !sco.is_file() {
            eprintln!("no Ampel_Kfz_1: skipped");
            return;
        }
        let m = load_object(&sco, &omsi, &content).expect("the signal head reads");
        assert_eq!(m.parts.len(), 4, "the body and a lens for each lamp");
        let lamps: Vec<crate::editable::Lamp> = m.parts.iter().filter_map(Part::lamp).collect();
        assert_eq!(lamps, [crate::editable::Lamp::Red, crate::editable::Lamp::Yellow, crate::editable::Lamp::Green]);
        assert_eq!(m.parts.iter().filter(|p| p.visible.is_none()).count(), 1, "the body is not switched");
        assert!(m.light_head, "it takes its state from a crossing");
    }

    /// Waiting for a map's models ends once the missing ones have failed, not at the time
    /// given: a model named with backslashes was never seen to fail.
    #[test]
    fn a_missing_model_does_not_hold_the_wait_for_the_maps_models() {
        let dir = std::env::temp_dir().join(format!("om-missing-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut doc = crate::selection::tests::flat_map(1);
        crate::selection::tests::add_spline(&mut doc, (0, 0), 1, 10.0, 10.0, 0.0, 20.0, 0, 0);
        crate::selection::tests::add_object(&mut doc, (0, 0), 2, 10.0, 10.0);
        let mut assets = Assets::new(dir.clone(), dir.clone());
        let t = std::time::Instant::now();
        assets.load_map_models(&doc, 20_000);
        assert!(t.elapsed().as_secs() < 10, "waited {:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A crossing saved in place is read again: its model was kept under its name with the
    /// slashes turned, and the save forgot it under the name as written, so the map went on
    /// showing the old paths and lights until a restart.
    #[test]
    fn an_object_written_anew_is_read_again() {
        let dir = std::env::temp_dir().join(format!("om-reread-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("Sceneryobjects/X"));
        let rel = "Sceneryobjects\\X\\Crossing.sco";
        let write = |cycle: u32| std::fs::write(dir.join("Sceneryobjects/X/Crossing.sco"), format!("[traffic_lights_group]\n{cycle}\n\n[traffic_light]\nMain\n")).unwrap();
        let mut assets = Assets::new(dir.clone(), dir.clone());
        let load = |assets: &mut Assets| {
            let t = std::time::Instant::now();
            loop {
                if let Some(m) = assets.object(rel) {
                    return m.cycle;
                }
                assert!(!assets.object_failed(rel) && t.elapsed().as_secs() < 20, "the crossing does not read");
                assets.poll();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        write(30);
        assert_eq!(load(&mut assets), Some(30.0));
        write(45);
        assets.forget_object_model(rel);
        assert_eq!(load(&mut assets), Some(45.0), "the file as it is now");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Content read again (a file changed on disk, Reload from disk) keeps what was read
    /// until the new read is here: the view never finds the model missing in between, which
    /// was every object of the map gone for a second. A file that bears on nothing read is
    /// read again by nothing.
    #[test]
    fn a_model_read_again_is_kept_until_its_new_read_is_here() {
        let dir = std::env::temp_dir().join(format!("om-refresh-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("Sceneryobjects/X"));
        let rel = "Sceneryobjects\\X\\Crossing.sco";
        let file = dir.join("Sceneryobjects/X/Crossing.sco");
        let write = |cycle: u32| std::fs::write(&file, format!("[traffic_lights_group]\n{cycle}\n\n[traffic_light]\nMain\n")).unwrap();
        let mut assets = Assets::new(dir.clone(), dir.clone());
        write(30);
        assert_eq!(assets.object_wait(rel, 20_000).and_then(|m| m.cycle), Some(30.0));
        let rev = assets.rev;
        // (another object's file beside it: nothing read again)
        assert!(assets.refresh(Scope::Files(&[(dir.join("Sceneryobjects/X/Other.sco"), false)])).is_empty());
        assert_eq!(assets.pending, 0);
        write(45);
        let read = assets.refresh(Scope::Files(&[(file.clone(), false)]));
        assert_eq!(read, vec!["sceneryobjects/x/crossing.sco".to_string()]);
        // (asked again, it is still the old one, not missing)
        assert_eq!(assets.object(rel).and_then(|m| m.cycle), Some(30.0));
        let t = std::time::Instant::now();
        while assets.rev == rev {
            assert_eq!(assets.object(rel).and_then(|m| m.cycle).is_some(), true, "the model went missing while it was read again");
            assert!(t.elapsed().as_secs() < 20, "the new read does not come");
            assets.poll();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(assets.object(rel).and_then(|m| m.cycle), Some(45.0), "the file as it is now");
        // (written again by the editor itself: waited for, in place)
        write(60);
        assets.reread_object(rel, None, 20_000);
        assert_eq!(assets.object(rel).and_then(|m| m.cycle), Some(60.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A read asked for before its file changed again, arriving after the newer one, is let go:
    /// the model is the file as it is last.
    #[test]
    fn an_older_read_arriving_late_is_let_go() {
        let dir = std::env::temp_dir().join(format!("om-late-{}", std::process::id()));
        let mut assets = Assets::new(dir.clone(), dir.clone());
        let old = Arc::new(ObjectModel { cycle: Some(1.0), ..Default::default() });
        let new = Arc::new(ObjectModel { cycle: Some(2.0), ..Default::default() });
        let k = "sceneryobjects/x.sco".to_string();
        assets.objects.insert(k.clone(), Slot::Loading);
        let first = assets.ask(Id::Object(k.clone()), dir.join("missing-1.sco"));
        let second = assets.ask(Id::Object(k.clone()), dir.join("missing-2.sco"));
        assert!(assets.take_read(Id::Object(k.clone()), second, false));
        assets.objects.insert(k.clone(), Slot::Ready(new));
        assert!(!assets.take_read(Id::Object(k.clone()), first, true), "an older read replaced a newer one");
        drop(old);
        assert_eq!(assets.object("Sceneryobjects\\x.sco").and_then(|m| m.cycle), Some(2.0));
    }

    /// Which changed files bear on a model and on a picture.
    #[test]
    fn a_changed_file_bears_on_what_it_is_part_of() {
        let own = "c:/omsi/sceneryobjects/houses/a.sco";
        assert!(bears_on_model(own, false, own));
        // (its mesh, its model cfg, below its folder)
        assert!(bears_on_model("c:/omsi/sceneryobjects/houses/model/a.o3d", false, own));
        assert!(bears_on_model("c:/omsi/sceneryobjects/houses/model/model.cfg", false, own));
        // (another object of the folder, another folder whose name begins the same)
        assert!(!bears_on_model("c:/omsi/sceneryobjects/houses/b.sco", false, own));
        assert!(!bears_on_model("c:/omsi/sceneryobjects/houses2/model/a.o3d", false, own));
        // (a picture written to is read again by itself; one that came may be one it looked for)
        assert!(!bears_on_model("c:/omsi/sceneryobjects/houses/texture/a.dds", false, own));
        assert!(bears_on_model("c:/omsi/sceneryobjects/houses/texture/a.dds", true, own));
        let tex = "c:/omsi/sceneryobjects/houses/texture/wall.dds";
        assert!(bears_on_picture(tex, tex));
        assert!(bears_on_picture("c:/omsi/sceneryobjects/houses/texture/wall_normal.png", tex));
        assert!(bears_on_picture("c:/omsi/sceneryobjects/houses/texture/winter/wall.dds", tex));
        assert!(bears_on_picture("c:/content/openmapper/pbr/wall_orm.png", tex));
        assert!(!bears_on_picture("c:/omsi/sceneryobjects/houses/texture/roof.dds", tex));
        assert!(!bears_on_picture("c:/omsi/sceneryobjects/shops/texture/wall.dds", tex));
        assert_eq!(norm_path(Path::new("C:\\OMSI\\Texture\\A.dds")), "c:/omsi/texture/a.dds");
    }

    /// A crossing's program: not only the lights' names but their phases and the cycle, which
    /// is what the signal heads standing at it are lit by.
    #[test]
    fn a_crossing_keeps_its_light_program() {
        let dir = std::env::temp_dir().join(format!("om-crossing-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("crossing.sco");
        // (a main road's light and a side road's, as openMapper's junctions write them)
        let text = "[friendlyname]\nCrossing\n\n[traffic_lights_group]\n30\n\n[traffic_light]\nMain road\n\n[phase]\n3\n2\n\n[phase]\n6\n20\n\n[phase]\n9\n3\n\n[phase]\n0\n0\n\n[traffic_light]\nSide roads\n\n[phase]\n0\n22\n\n[phase]\n3\n2\n\n[phase]\n6\n5\n\n[phase]\n9\n3\n";
        std::fs::write(&path, text).expect("the crossing writes");
        let m = load_object(&path, &dir, &dir).expect("the crossing reads");
        assert_eq!(m.cycle, Some(30.0), "the group's cycle");
        assert_eq!(m.light_names(), ["Main road", "Side roads"]);
        let phases: Vec<(i32, f32)> = m.lights[0].phases.iter().map(|p| (p.state, p.duration)).collect();
        assert_eq!(phases, [(3, 2.0), (6, 20.0), (9, 3.0), (0, 0.0)]);
        assert_eq!(m.lights[1].phases.len(), 4, "the side road's light keeps its own");
        assert!(!m.light_head, "it runs a program of its own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn object_and_spline_waits_follow_the_active_map_alias_scope_and_drop_stale_responses() {
        fn source_object(root: &Path, content: &Path, width: f32) -> (Vec<u8>, Vec<u8>, Vec<u8>, String) {
            std::fs::create_dir_all(root).unwrap();
            let input = root.join("triangle.obj");
            let source = format!("v 0 0 0\nv {width} 0 0\nv 0 {width} 0\nf 1 2 3\n");
            std::fs::write(&input, source.as_bytes()).unwrap();
            std::fs::create_dir_all(content).unwrap();
            let imported = crate::import::import(&input, content).unwrap();
            let roots = crate::install::Roots {
                omsi: Default::default(),
                content: content.to_path_buf(),
            };
            let (object, _) = crate::editable::folder_of(&roots, &imported.objects[0]);
            let sco = std::fs::read_dir(&object)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("sco")))
                .unwrap();
            let mesh = std::fs::read_dir(object.join("model"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("x")))
                .unwrap();
            let mesh_name = mesh.file_name().unwrap().to_string_lossy().into_owned();
            (
                source.as_bytes().to_vec(),
                std::fs::read(sco).unwrap(),
                std::fs::read(mesh).unwrap(),
                mesh_name,
            )
        }

        fn pack(
            content: &Path,
            signer: &omsi_pack::SigningKey,
            pack_id: &str,
            source: &[u8],
            sco: &[u8],
            mesh: &[u8],
            mesh_name: &str,
            length: u32,
        ) -> omsi_pack::Dependency {
            let dependency = omsi_pack::Dependency {
                publisher_id: "owned-map-scope-publisher".into(),
                pack_id: pack_id.into(),
                version: "1.0.0".into(),
            };
            let spline = format!("[length]\n{length}\n[texture]\nmissing.png\n[profile]\n0\n[profilepnt]\n-2 0 0 1\n[profilepnt]\n2 0 1 1\n");
            omsi_pack::create_pack(
                &content.join("Packs").join(format!("{pack_id}.oopp")),
                omsi_pack::PackMetadata {
                    publisher_id: dependency.publisher_id.clone(),
                    author: "Owned map-scope fixture".into(),
                    pack_id: dependency.pack_id.clone(),
                    version: dependency.version.clone(),
                    license: "CC0-1.0".into(),
                    redistribution: false,
                    key_id: None,
                    dependencies: Vec::new(),
                },
                &[
                    omsi_pack::AssetInput {
                        id: "object".into(),
                        path: "Sceneryobjects/Fixture/Objects.sco".into(),
                        source_sha256: omsi_pack::sha256_hex(source),
                        bytes: sco.to_vec(),
                    },
                    omsi_pack::AssetInput {
                        id: "mesh".into(),
                        path: format!("Sceneryobjects/Fixture/model/{mesh_name}"),
                        source_sha256: omsi_pack::sha256_hex(source),
                        bytes: mesh.to_vec(),
                    },
                    omsi_pack::AssetInput {
                        id: "spline".into(),
                        path: "Splines/Fixture/Road.sli".into(),
                        source_sha256: omsi_pack::sha256_hex(spline.as_bytes()),
                        bytes: spline.into_bytes(),
                    },
                ],
                signer,
                None,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            dependency
        }

        fn references(map: &Path, dependency: &omsi_pack::Dependency) {
            std::fs::create_dir_all(map).unwrap();
            let refs = omsi_cfg::publisher::MapReferences {
                format_version: 1,
                dependencies: vec![dependency.clone()],
                assets: vec![
                    omsi_cfg::publisher::AssetReference {
                        path: "Sceneryobjects/Fixture/Objects.sco".into(),
                        dependency: dependency.clone(),
                        asset_id: "object".into(),
                    },
                    omsi_cfg::publisher::AssetReference {
                        path: "Splines/Fixture/Road.sli".into(),
                        dependency: dependency.clone(),
                        asset_id: "spline".into(),
                    },
                ],
            };
            std::fs::write(map.join("dependencies.json"), serde_json::to_vec(&refs).unwrap()).unwrap();
        }

        let root = std::env::temp_dir().join(format!("openmapper-map-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let content = root.join("content");
        std::fs::create_dir_all(content.join("Packs")).unwrap();
        let signer = omsi_pack::SigningKey::generate(&ring::rand::SystemRandom::new()).unwrap();
        let mut trust = omsi_pack::TrustedPublishers::default();
        trust.insert("owned-map-scope-publisher", signer.key_id(), signer.public_key());
        trust.save_file(&content.join("Publishers.json")).unwrap();

        let source_a = root.join("source-a");
        let import_a = root.join("import-a");
        let (original_a, sco_a, mesh_a, mesh_name_a) = source_object(&source_a, &import_a, 1.0);
        let source_b = root.join("source-b");
        let import_b = root.join("import-b");
        let (original_b, sco_b, mesh_b, mesh_name_b) = source_object(&source_b, &import_b, 4.0);
        let a = pack(&content, &signer, "map-a-pack", &original_a, &sco_a, &mesh_a, &mesh_name_a, 10);
        let b = pack(&content, &signer, "map-b-pack", &original_b, &sco_b, &mesh_b, &mesh_name_b, 20);
        let map_a = root.join("maps/map-a");
        let map_b = root.join("maps/map-b");
        references(&map_a, &a);
        references(&map_b, &b);
        omsi_cfg::add_content_root(content.clone());

        // The two maps declare identical aliases with distinct signed bytes.
        let scope_a = Arc::new(omsi_cfg::publisher::validate_map(&map_a).unwrap());
        let scope_b = Arc::new(omsi_cfg::publisher::validate_map(&map_b).unwrap());
        let mut assets = Assets::new(PathBuf::new(), content.clone());
        let object_alias = "Sceneryobjects/Fixture/Objects.sco";
        let spline_alias = "Splines/Fixture/Road.sli";

        assets.set_map_scope(&map_a, scope_a.clone());
        assert!(assets.object(object_alias).is_none());
        assert!(assets.spline(spline_alias).is_none());
        // Switch before either queued response is consumed; neither old result may enter the
        // active map's cache even if the worker finishes it first.
        assets.set_map_scope(&map_b, scope_b.clone());
        let object_b = assets.object_wait(object_alias, 10_000).expect("map B object loads");
        let spline_b = assets.spline_wait(spline_alias, 10_000).expect("map B spline loads");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while assets.pending > 0 && std::time::Instant::now() < deadline {
            assets.poll();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(assets.pending, 0, "stale worker requests finish");
        assert!(assets.object_wait(object_alias, 100).unwrap().radius() > object_b.radius() * 0.99);
        assert_eq!(spline_b.def.length, 20.0);
        assert_eq!(assets.spline_wait(spline_alias, 100).unwrap().def.length, 20.0);

        assets.set_map_scope(&map_a, scope_a.clone());
        let object_a = assets.object_wait(object_alias, 10_000).expect("map A object loads");
        let spline_a = assets.spline_wait(spline_alias, 10_000).expect("map A spline loads");
        assert!(object_a.radius() < object_b.radius() * 0.5);
        assert_eq!(spline_a.def.length, 10.0);

        // Reopening the same directory creates a fresh publisher mount. Its aliases must not
        // leave the models from the previous mount in the path-keyed cache.
        drop(scope_a);
        let source_a_again = root.join("source-a-again");
        let import_a_again = root.join("import-a-again");
        let (original_a_again, sco_a_again, mesh_a_again, mesh_name_a_again) =
            source_object(&source_a_again, &import_a_again, 2.0);
        std::fs::remove_dir_all(content.join("Packs/map-a-pack.oopp")).unwrap();
        let reopened = pack(
            &content,
            &signer,
            "map-a-pack",
            &original_a_again,
            &sco_a_again,
            &mesh_a_again,
            &mesh_name_a_again,
            15,
        );
        assert_eq!(reopened, a);
        let scope_a_again = Arc::new(omsi_cfg::publisher::validate_map(&map_a).unwrap());
        assets.set_map_scope(&map_a, scope_a_again);
        let object_a_again = assets
            .object_wait(object_alias, 10_000)
            .expect("reopened map resolves through its fresh publisher mount");
        let spline_a_again = assets
            .spline_wait(spline_alias, 10_000)
            .expect("reopened spline resolves through its fresh publisher mount");
        assert!(object_a_again.radius() > object_a.radius() * 1.9);
        assert_eq!(spline_a_again.def.length, 15.0);
        drop(assets);
        drop(scope_b);
        omsi_cfg::remove_content_root(&content);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scoped_encrypted_texture_loads_from_memory_without_plaintext_file() {
        struct Mounted(PathBuf);
        impl Drop for Mounted {
            fn drop(&mut self) {
                omsi_cfg::vfs::unmount_sealed(&self.0);
            }
        }

        let root = std::env::temp_dir().join(format!(
            "openmapper-encrypted-map-texture-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let content = root.join("content");
        let map = root.join("maps/fixture");
        let pack_path = content.join("Packs/texture.oopp");
        std::fs::create_dir_all(content.join("Packs")).unwrap();
        std::fs::create_dir_all(&map).unwrap();
        let map = std::fs::canonicalize(&map).unwrap();

        let signer = omsi_pack::SigningKey::generate(&ring::rand::SystemRandom::new()).unwrap();
        let mut trusted = omsi_pack::TrustedPublishers::default();
        trusted.insert("encrypted-texture-fixture", signer.key_id(), signer.public_key());
        let key = omsi_pack::random_content_key().unwrap();
        let alias = "Sceneryobjects/Fixture/texture/wall.png";
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([24, 80, 160, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let texture = png.into_inner();
        omsi_pack::create_pack(
            &pack_path,
            omsi_pack::PackMetadata {
                publisher_id: "encrypted-texture-fixture".into(),
                author: "Owned texture fixture".into(),
                pack_id: "texture".into(),
                version: "1.0.0".into(),
                license: "CC0-1.0".into(),
                redistribution: false,
                key_id: Some(omsi_pack::sha256_hex(&key)),
                dependencies: Vec::new(),
            },
            &[omsi_pack::AssetInput {
                id: "wall".into(),
                path: alias.into(),
                source_sha256: omsi_pack::sha256_hex(&texture),
                bytes: texture,
            }],
            &signer,
            Some(&key),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let pack = std::sync::Arc::new(
            omsi_pack::VerifiedPack::open_for_authoring(&pack_path, &trusted, Some(key)).unwrap(),
        );
        let _mount = Mounted(
            omsi_cfg::vfs::mount_publisher(
                &map,
                pack,
                std::collections::BTreeMap::from([(alias.to_string(), alias.to_string())]),
            )
            .unwrap(),
        );

        let mut assets = Assets::new(PathBuf::new(), content);
        assets.set_map_scope(&map, Arc::new(Default::default()));
        let virtual_path = assets.resolve(alias);
        assert!(omsi_cfg::vfs::is_file(&virtual_path));
        assert!(!virtual_path.exists(), "protected texture has no plaintext file");
        assert!(assets.texture(&virtual_path).is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(assets.textures.get(&virtual_path), Some(Slot::Loading))
            && std::time::Instant::now() < deadline
        {
            assets.poll();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let decoded = assets
            .texture(&virtual_path)
            .expect("encrypted scoped texture decodes from the virtual filesystem");
        assert_eq!((decoded.image.width, decoded.image.height), (2, 2));
        assert!(!virtual_path.exists(), "decoding did not extract plaintext");

        drop(assets);
        drop(_mount);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clear_reloads_tree_mask_after_same_path_texture_replacement() {
        let root = std::env::temp_dir().join(format!(
            "openmapper-tree-mask-clear-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tree.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 0]))
            .save(&path)
            .unwrap();

        let mut assets = Assets::new(PathBuf::new(), PathBuf::new());
        let dirs = vec![root.clone()];
        let before = assets.tree_mask(&dirs, "tree.png").unwrap();
        assert!(!before.solid(0.0, 0.0));

        image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        omsi_cfg::content_changed();
        assets.refresh(Scope::All);

        let after = assets.tree_mask(&dirs, "tree.png").unwrap();
        assert!(after.solid(0.0, 0.0));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A wall, a fence or a hedge is drawn *up* from its line; a road and a marking lie on it.
    /// What a click is matched against is that drawn height: London's 4 m retaining walls were
    /// unclickable down their faces - a click two metres up was a click on the air above the
    /// line - until the pick went by it.
    #[test]
    fn a_spline_is_as_tall_as_it_is_drawn() {
        let dir = std::env::temp_dir().join(format!("om-sli-top-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let load = |name: &str, text: &str| {
            let path = dir.join(name);
            std::fs::write(&path, text).expect("the spline writes");
            let def = Spline::load(&path).expect("the spline reads");
            // (as `load_spline` measures it)
            let half_width = def.profiles.iter().flat_map(|p| p.points.iter()).map(|q| q.x.abs()).fold(0.0, f32::max);
            SplineModel { def, materials: Vec::new(), half_width }
        };
        // (3 m of wall on its line, nothing across)
        let wall = load("wall.sli", "[profile]\n0\n[profilepnt]\n0.0\n0.0\n0\n0.3\n[profilepnt]\n0.0\n3.0\n1\n0.3\n");
        assert_eq!(wall.top(), 3.0, "the wall stands up from its line");
        // (a road: 7 m across, flat on its line)
        let road = load("road.sli", "[profile]\n0\n[profilepnt]\n-3.5\n0.0\n0\n0.3\n[profilepnt]\n3.5\n0.0\n1\n0.3\n");
        assert_eq!(road.top(), 0.0, "a road lies on its line");
        assert_eq!(road.half_width, 3.5, "and is as wide as it is drawn");
        assert_eq!(road.surface_span(), (-3.5, 3.5, 0.0, false), "a click anywhere on the drawn road");
        let kerb_face = load("kerb_face.sli", "[profile]\n0\n[profilepnt]\n1.8\n0.0\n0\n0.3\n[profilepnt]\n2.1\n0.15\n1\n0.3\n");
        let (a, b, _, up) = kerb_face.surface_span();
        assert!(!up, "a kerb lies on the ground");
        assert!(a > 1.0 && b < 2.5 && a < 2.0 && b > 2.0, "its surface is beside the line, not on it: {a}..{b}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Both 2D `[tree]` billboards and 3D mesh trees/bushes are recognized by `is_tree_object`
    /// and hidden by `extras.hide[0]`, without false-matching `street` or `powerplant`.
    #[test]
    fn hide_trees_matches_3d_mesh_trees_without_false_positives() {
        assert!(is_tree_object(Path::new(r"Sceneryobjects\Trees_MC\tree_large_01.sco"), "", &[]));
        assert!(is_tree_object(Path::new(r"Sceneryobjects\HK_Nature\HKTree_Banyan_01.sco"), "", &[]));
        assert!(is_tree_object(Path::new(r"Sceneryobjects\Ruede\Busch_02.sco"), "", &[]));
        assert!(is_tree_object(Path::new(r"Sceneryobjects\Misc\foo.sco"), "Palm", &["Vegetation".into()]));
        assert!(is_tree_object(Path::new(r"Sceneryobjects\HK\榕樹.sco"), "", &[]));

        assert!(!is_tree_object(Path::new(r"Sceneryobjects\Streetobjects_RUE\streetlamp.sco"), "Street Lamp", &["Streets".into()]));
        assert!(!is_tree_object(Path::new(r"Sceneryobjects\Buildings_HK\ShekWaiKok_Block1.sco"), "Block 1", &["Buildings".into()]));
        assert!(!is_tree_object(Path::new(r"Sceneryobjects\Generic\PowerPlant.sco"), "Power Plant", &["Industry".into()]));
        assert!(!is_tree_object(Path::new(r"Sceneryobjects\Buildings\OakStreet_House.sco"), "Oak House", &["Houses".into()]));

        let mesh_tree = ObjectModel { is_tree: true, ..Default::default() };
        let building = ObjectModel { is_tree: false, ..Default::default() };
        let mut extras = crate::render::FrameExtras::default();
        extras.hide[0] = true;
        assert!(crate::render::hidden_layer(&mesh_tree, &extras));
        assert!(!crate::render::hidden_layer(&building, &extras));
    }
}
