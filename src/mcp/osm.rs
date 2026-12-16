//! OpenStreetMap from the agent's side: `osm_download` fetches what the map generator reads
//! (the same Overpass query the Real place window sends, cached a week by `geo::fetch`) for
//! the map's tiles, a box or a circle, saves it and tells what is in it; `osm_import` does
//! that and runs `generate` on the file, so a real place is built in one call.
//!
//! Nothing here is new building: the download is the window's own, the build is `generate`.

use std::path::PathBuf;

use glam::DVec2;
use serde_json::{json, Value};

use super::{Args, Server};

/// A box bigger than this (km²) is refused unless `big: true`: Overpass takes minutes over a
/// whole city, and the answer can run past its 64 MB.
const MAX_KM2: f64 = 50.0;

/// What a download got: its box, where it was saved, what is in it.
pub(crate) struct Got {
    pub bbox: [f64; 4],
    pub file: PathBuf,
    pub summary: Value,
}

/// A box's area (km²), near enough at any latitude a map lies at.
pub(crate) fn km2(b: [f64; 4]) -> f64 {
    let mid = ((b[0] + b[2]) / 2.0).to_radians();
    ((b[2] - b[0]) * 111.32) * ((b[3] - b[1]) * 111.32 * mid.cos()).abs()
}

/// A box (south, west, north, east) given as an array, checked.
pub(crate) fn bbox_of(v: &Value) -> Result<[f64; 4], String> {
    let a = v.as_array().filter(|a| a.len() == 4).ok_or("`bbox` is [south, west, north, east] in degrees")?;
    let n: Vec<f64> = a.iter().filter_map(|x| x.as_f64()).collect();
    if n.len() != 4 {
        return Err("`bbox` is four numbers: [south, west, north, east]".into());
    }
    let b = [n[0], n[1], n[2], n[3]];
    if !(b[0] < b[2] && b[1] < b[3]) || b[0] < -90.0 || b[2] > 90.0 || b[1] < -180.0 || b[3] > 180.0 {
        return Err(format!("`bbox` {b:?} is not south < north, west < east in degrees"));
    }
    Ok(b)
}

/// What an OpenStreetMap answer holds, counted for an agent to decide what to build.
pub(crate) fn summary(o: &crate::mapgen::osm::OsmData) -> Value {
    let mut highways: std::collections::BTreeMap<String, usize> = Default::default();
    let mut railways: std::collections::BTreeMap<String, usize> = Default::default();
    for w in &o.ways {
        if !w.tag("highway").is_empty() {
            *highways.entry(w.tag("highway").to_string()).or_default() += 1;
        } else if !w.tag("railway").is_empty() {
            *railways.entry(w.tag("railway").to_string()).or_default() += 1;
        }
    }
    let buildings = o.areas.iter().filter(|a| !a.tag("building").is_empty()).count();
    let water = o.areas.iter().filter(|a| a.tag("natural") == "water" || !a.tag("water").is_empty()).count();
    let woods = o.areas.iter().filter(|a| matches!(a.tag("natural"), "wood") || a.tag("landuse") == "forest").count();
    let stops: Vec<&str> = o.points.iter().filter(|p| p.tag("highway") == "bus_stop" || p.tag("public_transport") == "platform").map(|p| p.tag("name")).collect();
    let trees = o.points.iter().filter(|p| p.tag("natural") == "tree").count();
    let mut names: Vec<&str> = stops.iter().copied().filter(|n| !n.is_empty()).collect();
    names.sort_unstable();
    names.dedup();
    json!({
        "ways": o.ways.len(), "areas": o.areas.len(), "points": o.points.len(),
        "highways": highways, "railways": railways,
        "buildings": buildings, "water_areas": water, "woods": woods, "trees": trees,
        "stops": stops.len(), "stop_names": names.into_iter().take(40).collect::<Vec<_>>(),
        "bus_lines": o.line_numbers(),
    })
}

impl Server {
    /// The box asked for: `bbox`, or `center` + `radius` (metres), or the map's tiles.
    fn osm_box(&self, a: Args) -> Result<[f64; 4], String> {
        if let Some(b) = a.get("bbox") {
            return bbox_of(b);
        }
        let g = self.georef().ok_or("the map is not placed on the Earth: give `bbox` [south, west, north, east], or place it (`osm_import` with `lat` and `lon`, or Real place in the window)")?;
        if let Some(c) = a.get("center") {
            let c = self.point(c)?;
            let r = a.f64("radius").unwrap_or(500.0).clamp(10.0, 20_000.0);
            let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for d in [DVec2::new(-r, -r), DVec2::new(r, -r), DVec2::new(-r, r), DVec2::new(r, r)] {
                let (la, lo) = g.lat_lon(c + d);
                b = [b[0].min(la), b[1].min(lo), b[2].max(la), b[3].max(lo)];
            }
            return Ok(b);
        }
        crate::ui_osm::bbox(&self.ed, &g).ok_or_else(|| "the map has no tiles: give `bbox` or `center`".to_string())
    }

    /// Where a download is saved: the map's own `openMapper` folder when edits are allowed,
    /// else a temporary folder (a read-only server writes nothing into the map).
    fn osm_file(&self, b: [f64; 4]) -> PathBuf {
        let name = format!("osm_{:.5}_{:.5}_{:.5}_{:.5}.json", b[0], b[1], b[2], b[3]).replace('-', "m");
        match self.ed.doc.as_ref().filter(|_| self.allow_edit) {
            Some(d) => d.dir.join("openMapper").join(name),
            None => std::env::temp_dir().join("openmapper-osm").join(name),
        }
    }

    /// Download, save, count.
    pub(crate) fn osm_fetch(&self, a: Args) -> Result<Got, String> {
        let bbox = self.osm_box(a)?;
        let area = km2(bbox);
        if area > MAX_KM2 && !a.bool("big").unwrap_or(false) {
            return Err(format!("the box is {area:.1} km², more than {MAX_KM2} km²: Overpass may refuse it or take minutes. Give a smaller one, or `big: true` to ask anyway"));
        }
        let body = crate::geo::fetch::overpass(&crate::mapgen::osm::query(bbox))?;
        let data = crate::mapgen::osm::parse_json(&body)?;
        let file = self.osm_file(bbox);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&file, &body).map_err(|e| format!("{}: {e}", file.display()))?;
        let mut summary = summary(&data);
        summary["km2"] = json!((area * 100.0).round() / 100.0);
        summary["bytes"] = json!(body.len());
        Ok(Got { bbox, file, summary })
    }

    /// `osm_download`: the place's OpenStreetMap, saved, and what is in it. Changes nothing on
    /// the map.
    pub fn osm_download(&mut self, a: Args) -> Result<Value, String> {
        let got = self.osm_fetch(a)?;
        Ok(json!({
            "bbox": got.bbox,
            "file": got.file.display().to_string(),
            "found": got.summary,
            "next": "build it with `generate` {file: ...} (or `osm_import` in one call)",
            "attribution": "© OpenStreetMap contributors (ODbL)",
        }))
    }

    /// `osm_import`: placed on the Earth if `lat` / `lon` are given, downloaded for the map's
    /// tiles (or `bbox` / `center`), and built by the map generator with `generate`'s switches.
    pub fn osm_import(&mut self, a: Args) -> Result<Value, String> {
        // (placed first, as `generate` does it: the map's tiles give the box)
        if let (Some(lat), Some(lon)) = (a.f64("lat"), a.f64("lon")) {
            let dir = self.ed.doc.as_ref().ok_or("no map is open: use `open_map` or `new_map`")?.dir.clone();
            let mut g = crate::geo::GeoFile::load(&dir);
            g.anchor = Some(crate::geo::Anchor::new([0, 0], lat, lon));
            std::fs::create_dir_all(dir.join("openMapper")).map_err(|e| e.to_string())?;
            g.save(&dir).map_err(|e| e.to_string())?;
        }
        let got = self.osm_fetch(a)?;
        let mut args = a.0.as_object().cloned().unwrap_or_default();
        for k in ["lat", "lon", "bbox", "center", "radius", "big"] {
            args.remove(k);
        }
        args.insert("file".into(), json!(got.file.display().to_string()));
        let built = self.generate(Args(&Value::Object(args)))?;
        Ok(json!({
            "bbox": got.bbox,
            "file": got.file.display().to_string(),
            "found": got.summary,
            "built": built,
            "attribution": "© OpenStreetMap contributors (ODbL)",
        }))
    }
}
