//! A junction with a signal plan of its own ([`Options::plan`], see [`crate::signal_plan`]):
//! each way through it waits at the light of its movement's group, the pedestrians on a zebra
//! crossing at theirs, and the signal heads stand where each group's traffic comes in - an
//! arrow head for a protected turn - with pedestrian heads on both kerbs of each crossing.
//!
//! And a crossing piece ([`Options::mid_crossing`]): a plate of two arms of one road cut in
//! where a pedestrian crossing goes into it (see [`crate::crossing_insert`]), its footways
//! carried on along both sides and its kerbs lowered where the crossing meets them.

use super::*;
use crate::signal_plan::{GroupKind, Layout, Plan};

/// The vehicle head of a protected left turn (an arrow), and the pedestrians' head: OMSI 2's
/// own, in the same folder as [`LIGHT_HEAD`]. Their scripts show red for phases 0..5 and green
/// for 6..8, as the vehicle head's does.
pub const LIGHT_HEAD_LEFT: &str = "Sceneryobjects\\Verkehrszeichen_MC\\Ampel_KfzL_1.sco";
pub const LIGHT_HEAD_WALK: &str = "Sceneryobjects\\Verkehrszeichen_MC\\Ampel_Mensch_1.sco";

/// How high a vehicle head and a pedestrian head are put on their poles (m).
const HEAD_Z: f64 = 2.55;
const WALK_HEAD_Z: f64 = 2.1;

/// The plan of a junction with lights and a plan, laid on its arms as the plate has them.
pub(super) fn plan_of(opts: &Options, plate: &PlateFrame, chosen: &Option<Vec<lanes_conn::Way>>, left_hand: bool) -> Option<Plan> {
    let choice = opts.plan.as_ref().filter(|_| opts.lights)?;
    let layout = Layout {
        outs: plate.arms.iter().map(|g| roads::norm_deg(g.out + plate.turn)).collect(),
        ways: chosen.as_ref().map(|w| w.iter().map(|&(i, k, j, _)| (i, k, j)).collect()),
        walks: plate.arms.iter().enumerate().filter(|(_, g)| opts.crossing_at(roads::norm_deg(g.out + plate.turn))).map(|(n, g)| (n, g.left_w + g.right_w + 1.0)).collect(),
        left_hand,
    };
    crate::signal_plan::build(choice, &layout)
}

/// The vehicle paths through the junction, each waiting at its movement's light.
pub(super) fn paths(plan: &Plan, ways: Vec<(&LaneEnd, &LaneEnd, i32, usize)>) -> Vec<PathRec> {
    ways.into_iter().flat_map(|(a, b, blinker, i)| way(a, b, DVec3::ZERO, blinker, plan.light_of(i, b.arm))).collect()
}

/// The light of the pedestrians crossing arm `arm` on the piece of their footpath that crosses
/// the carriageway (the one nearest its middle `mid`).
pub(super) fn walk_light(recs: &mut [PathRec], plan: &Plan, arm: usize, mid: DVec2) {
    let Some(l) = plan.walk_light(arm) else { return };
    let mid_of = |p: &PathRec| p.seg.point(p.seg.length * 0.5);
    if let Some(p) = recs.iter_mut().min_by(|a, b| (mid_of(a) - mid).length().total_cmp(&(mid_of(b) - mid).length())) {
        p.light = Some(l);
    }
}

/// How far along the road the kerb is lowered each side of a crossing's middle, and how long
/// it takes to come back up (m).
const DROP_HALF: f64 = 1.75;
const DROP_RAMP: f64 = 1.0;
/// How far out from the kerb line the footway comes down with it (m), and how high the kerb
/// stays over the roadway (m).
const DROP_REACH: f64 = 0.8;
const DROP_LEFT: f64 = 0.03;

/// How much of the kerb's height is taken off at `along` m from the crossing's middle.
fn drop_at(along: f64) -> f64 {
    let a = along.abs();
    if a <= DROP_HALF {
        1.0
    } else {
        (1.0 - (a - DROP_HALF) / DROP_RAMP).max(0.0)
    }
}

/// One corner of a polygon being cut: place, normal, texture place.
type Corner = (DVec3, DVec3, DVec2);

/// The part of a polygon on the side of `cut` (along `d` from `mid`) that `keep_above` says.
fn clip(poly: &[Corner], mid: DVec2, d: DVec2, cut: f64, keep_above: bool) -> Vec<Corner> {
    let f = |c: &Corner| ((c.0.truncate() - mid).dot(d) - cut) * if keep_above { 1.0 } else { -1.0 };
    let mut out = Vec::with_capacity(poly.len() + 1);
    for k in 0..poly.len() {
        let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
        let (fa, fb) = (f(&a), f(&b));
        if fa >= 0.0 {
            out.push(a);
        }
        if (fa >= 0.0) != (fb >= 0.0) {
            let t = fa / (fa - fb);
            out.push((a.0 + (b.0 - a.0) * t, (a.1 + (b.1 - a.1) * t).normalize_or_zero(), a.2 + (b.2 - a.2) * t));
        }
    }
    out
}

/// A crossing piece's kerbs and footways lowered where its crossings (`zebras`: middle, the
/// arm's heading out, the roadway's width left and right of it) meet them: the kerb's top
/// comes down to a few centimetres over the roadway, the footway sloping down to it, along
/// the crossing's width and a ramp either side. The kerbs' triangles are cut where the
/// lowering starts and ends first, so it comes down there and not over a whole triangle.
pub(super) fn lower_kerbs(mesh: &mut Mesh, zebras: &[(DVec2, f64, f64, f64)]) {
    for (mid, out, lw, rw) in zebras {
        let (d, r) = (roads::dir(*out), roads::right(*out));
        let cuts = [-DROP_HALF - DROP_RAMP, -DROP_HALF, DROP_HALF, DROP_HALF + DROP_RAMP];
        let along = |p: DVec3| (p.truncate() - *mid).dot(d);
        // (the roadway's own triangles are left whole: the kerbs and footways are cut)
        let tris = std::mem::take(&mut mesh.tris);
        for (idx, mat) in tris {
            let corners: Vec<Corner> = idx.iter().map(|i| { let v = mesh.verts[*i]; (DVec3::from(v.0), DVec3::from(v.1), DVec2::from(v.2)) }).collect();
            let slab = |a: f64| cuts.iter().filter(|c| a > **c).count();
            let whole = mat == 0 || corners.iter().all(|c| slab(along(c.0)) == slab(along(corners[0].0)));
            if whole {
                mesh.tris.push((idx, mat));
                continue;
            }
            for k in 0..=cuts.len() {
                let mut poly = corners.clone();
                if k > 0 {
                    poly = clip(&poly, *mid, d, cuts[k - 1], true);
                }
                if k < cuts.len() && poly.len() >= 3 {
                    poly = clip(&poly, *mid, d, cuts[k], false);
                }
                if poly.len() < 3 {
                    continue;
                }
                let base = mesh.verts.len();
                for c in &poly {
                    mesh.verts.push((c.0.to_array(), c.1.to_array(), c.2.to_array()));
                }
                for n in 1..poly.len() - 1 {
                    mesh.tris.push(([base, base + n, base + n + 1], mat));
                }
            }
        }
        // the kerb's top and the footway's edge brought down
        let side: Vec<usize> = mesh.tris.iter().filter(|t| t.1 != 0).flat_map(|t| t.0).collect();
        for i in side {
            let p = DVec3::from(mesh.verts[i].0);
            let f = drop_at(along(p));
            let x = (p.truncate() - *mid).dot(r);
            let past = if x >= 0.0 { x - rw } else { -lw - x };
            if f <= 0.0 || !(-0.05..=DROP_REACH).contains(&past) {
                continue;
            }
            // (the roadway beside it, a step in from the kerb line)
            let inward = if x >= 0.0 { -r } else { r };
            let Some(road) = mesh.roadway_z(p.truncate() + inward * (past.max(0.0) + 0.2)) else { continue };
            let over = p.z - road - DROP_LEFT;
            if over > 0.0 {
                mesh.verts[i].0[2] = p.z - over * f;
            }
        }
    }
}

/// Put up the signal heads of a junction with a plan (`parent`), on poles, bound to their
/// lights by `[varparent]`: where each vehicle group's traffic comes in, on its kerb, facing
/// it (a second group of the same arm - a protected turn - a step further out, on an arrow
/// head), and a pedestrian head on each kerb of each crossing facing the other kerb.
pub(super) fn heads(doc: &mut Document, parent: i64, plate: &PlateFrame, centre: DVec3, plan: &Plan, zebras: &[(DVec2, f64, f64, f64)], left_hand: bool) {
    let on_map = |q: DVec2| centre.truncate() + crate::selection::turn_point(q, DVec2::ZERO, plate.turn);
    let heading = |h: f64| roads::norm_deg(h + plate.turn);
    let mut put: Vec<(DVec2, f64, &str, f64, usize)> = Vec::new();
    for (n, g) in plate.arms.iter().enumerate() {
        if !plate.lanes.iter().any(|l| l.arm == n && l.kind == 0 && l.incoming) {
            continue;
        }
        // (traffic coming in keeps to the left of the way out where it keeps right)
        let side = if left_hand { roads::right(g.out) * (g.right_w + 1.2) } else { -roads::right(g.out) * (g.left_w + 1.2) };
        let at = g.end.truncate() + side - roads::dir(g.out) * 1.0;
        for (k, gi) in plan.groups_at(n).into_iter().enumerate() {
            let file = if plan.groups[gi].kind == GroupKind::Turn && !left_hand { LIGHT_HEAD_LEFT } else { LIGHT_HEAD };
            put.push((at + roads::dir(g.out) * (1.5 * k as f64), g.out, file, HEAD_Z, gi));
        }
    }
    for (mid, out, lw, rw) in zebras {
        let Some(arm) = plate.arms.iter().position(|g| (g.out - out).abs() < 1e-9) else { continue };
        let Some(l) = plan.walk_light(arm) else { continue };
        let (d, r) = (roads::dir(*out), roads::right(*out));
        // (each seen from the kerb across: it faces that way)
        put.push((*mid - r * (lw + 0.6) + d * 1.8, out + 90.0, LIGHT_HEAD_WALK, WALK_HEAD_Z, l));
        put.push((*mid + r * (rw + 0.6) + d * 1.8, out + 270.0, LIGHT_HEAD_WALK, WALK_HEAD_Z, l));
    }
    for (q, h, file, z, light) in put {
        let p = on_map(q);
        let hk = tile_of(p);
        if !doc.tiles.contains_key(&hk) {
            continue;
        }
        let org = tile_origin(hk);
        for (f, z, extra) in [(LIGHT_POLE, 0.0, Vec::new()), (file, z, vec![light.to_string()])] {
            let oid = doc.new_id();
            let t = doc.tiles.get_mut(&hk).unwrap();
            let flag = extra.len() as i32;
            t.tile.objects.push(MapObject { file: f.to_string(), id: oid, pos: [p.x - org.x, p.y - org.y, z], rot: [heading(h), 0.0, 0.0], flag, extra, var_parent: Some(parent), ..Default::default() });
            t.touch_content();
        }
    }
}
