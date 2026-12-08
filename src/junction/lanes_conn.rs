//! Which lane leads to which through a junction: turning lanes. Left alone, a junction joins
//! every lane coming in to the lanes going out of the other arms as [`auto_ways`] matches them
//! (straight on lane by lane, right turns from the right, left turns from the left). Its
//! [`Options::lanes`] may name the ways itself instead, one [`Link`] each; they are kept in the
//! options line of its `.sco` by the arms' headings out of the junction on the map and the
//! lanes' places counted from the right, so they outlast the plate being made again when a
//! road moves: an arm is found again by its heading (within 25°), and a way whose lane is no
//! longer there (its road given fewer lanes) is dropped, the others kept. The lanes coming in
//! then get painted arrows for the ways they lead.

use super::*;

/// A way through a junction chosen by hand: from a lane coming in by one arm to a lane going
/// out by another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    /// The arm it comes in by, as its heading out of the junction on the map (degrees).
    pub from: f64,
    /// The lane coming in, counted from the right as its traffic goes (0: the rightmost).
    pub lane_in: usize,
    /// The arm it leaves by (its heading out of the junction).
    pub to: f64,
    /// The lane going out, counted from the right as its traffic goes.
    pub lane_out: usize,
}

/// A way through by the lanes' places: (arm in, lane in, arm out, lane out), arms by their
/// place in the list, lanes counted from the right.
pub type Way = (usize, usize, usize, usize);

/// How far an arm may have turned and still be found by the heading a way keeps (degrees).
const ARM_MATCH: f64 = 25.0;
/// The longest and the shortest arrow painted on a lane (m): as long as in towns, or as the
/// room before the stop line allows.
const ARROW_LONGEST: f64 = 5.0;
const ARROW_SHORTEST: f64 = 1.2;

/// The options line's words for these ways and the lanes they leave without one:
/// ` lanes=90.0/0>180.0/1,... stopping=270.0/1` (none at all: `lanes=-`).
pub(super) fn words(links: &[Link], stopping: &[(f64, usize)]) -> String {
    let ways: Vec<String> = links.iter().map(|l| format!("{:.1}/{}>{:.1}/{}", l.from, l.lane_in, l.to, l.lane_out)).collect();
    let mut s = format!(" lanes={}", if ways.is_empty() { "-".to_string() } else { ways.join(",") });
    if !stopping.is_empty() {
        let v: Vec<String> = stopping.iter().map(|(h, k)| format!("{h:.1}/{k}")).collect();
        s.push_str(&format!(" stopping={}", v.join(",")));
    }
    s
}

/// The ways an options line names (`lanes=`).
pub(super) fn read_links(v: &str) -> Vec<Link> {
    v.split(',')
        .filter_map(|w| {
            let (a, b) = w.split_once('>')?;
            let ((from, lane_in), (to, lane_out)) = (lane(a)?, lane(b)?);
            Some(Link { from, lane_in, to, lane_out })
        })
        .collect()
}

/// The lanes an options line names (`stopping=`): an arm's heading, a lane.
pub(super) fn read_lanes(v: &str) -> Vec<(f64, usize)> {
    v.split(',').filter_map(lane).collect()
}

fn lane(w: &str) -> Option<(f64, usize)> {
    let (h, k) = w.split_once('/')?;
    Some((h.parse().ok()?, k.parse().ok()?))
}

/// The roadway lanes of arm `i` coming in (else going out), from the right as their traffic
/// goes: coming in, its right is the arm's right; going out, the arm's left.
pub(super) fn lanes_of(lanes: &[LaneEnd], i: usize, incoming: bool) -> Vec<&LaneEnd> {
    let mut v: Vec<&LaneEnd> = lanes.iter().filter(|l| l.arm == i && l.kind == 0 && l.incoming == incoming).collect();
    if incoming {
        v.sort_by(|a, b| b.side.total_cmp(&a.side));
    } else {
        v.sort_by(|a, b| a.side.total_cmp(&b.side));
    }
    v
}

fn apart(a: f64, b: f64) -> f64 {
    (roads::norm_deg(a - b + 180.0) - 180.0).abs()
}

/// The arm running out along `h` of those running out along `outs`: the nearest, within
/// [`ARM_MATCH`].
pub(super) fn arm_along(outs: &[f64], h: f64) -> Option<usize> {
    (0..outs.len()).filter(|i| apart(outs[*i], h) < ARM_MATCH).min_by(|a, b| apart(outs[*a], h).total_cmp(&apart(outs[*b], h)))
}

/// The ways `links` name, found on these arms (running out along `outs`) and lanes: those whose
/// arm or lane is not there any more left out, each once, in order.
pub(super) fn resolve(lanes: &[LaneEnd], outs: &[f64], links: &[Link]) -> Vec<Way> {
    let mut v: Vec<Way> = links
        .iter()
        .filter_map(|l| {
            let (i, j) = (arm_along(outs, l.from)?, arm_along(outs, l.to)?);
            (i != j && l.lane_in < lanes_of(lanes, i, true).len() && l.lane_out < lanes_of(lanes, j, false).len()).then_some((i, l.lane_in, j, l.lane_out))
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The lanes coming in that none of `ways` leads on from: (arm, lane).
fn stopping(lanes: &[LaneEnd], arms: usize, ways: &[Way]) -> Vec<(usize, usize)> {
    (0..arms).flat_map(|i| (0..lanes_of(lanes, i, true).len()).map(move |k| (i, k))).filter(|(i, k)| !ways.iter().any(|w| w.0 == *i && w.1 == *k)).collect()
}

/// The options a plate is made with as its file keeps them, and the ways chosen by hand on
/// its arms (None: the junction's own): the ways named by the arms as they now run, so an arm
/// turned a little at a time goes on being found, less those that no longer fit, and the lanes
/// coming in they leave without a way on.
pub(super) fn fit(opts: &Options, plate: &PlateFrame) -> (Options, Option<Vec<Way>>) {
    let Some(links) = &opts.lanes else { return (opts.clone(), None) };
    let outs: Vec<f64> = plate.arms.iter().map(|g| roads::norm_deg(g.out + plate.turn)).collect();
    let ways = resolve(&plate.lanes, &outs, links);
    let lanes = ways.iter().map(|&(i, k, j, l)| Link { from: outs[i], lane_in: k, to: outs[j], lane_out: l }).collect();
    let stop = stopping(&plate.lanes, outs.len(), &ways).into_iter().map(|(i, k)| (outs[i], k)).collect();
    (Options { lanes: Some(lanes), stopping: stop, ..opts.clone() }, Some(ways))
}

/// The ways chosen as the paths are made from them (lane in, lane out, blinker, arm in): each
/// signalled as the junction's own way between the same two arms is (a fork's branches as the
/// fork signals them), else by the way it turns.
pub(super) fn chosen_ways<'a>(lanes: &'a [LaneEnd], arms: usize, ways: &[Way], fork: bool) -> Vec<(&'a LaneEnd, &'a LaneEnd, i32, usize)> {
    let auto = auto_ways(lanes, arms, fork);
    ways.iter()
        .filter_map(|&(i, k, j, l)| {
            let a = *lanes_of(lanes, i, true).get(k)?;
            let b = *lanes_of(lanes, j, false).get(l)?;
            let blinker = auto.iter().find(|w| w.3 == i && w.1.arm == j).map(|w| w.2).unwrap_or_else(|| blinker_of(signed_turn(a.flow, b.flow)));
            Some((a, b, blinker, i))
        })
        .collect()
}

/// The ways the junction makes by itself, as links between arms running out along `outs`.
fn auto_links(lanes: &[LaneEnd], outs: &[f64], fork: bool) -> Vec<Link> {
    auto_ways(lanes, outs.len(), fork)
        .into_iter()
        .filter_map(|(a, b, _, i)| {
            let lane_in = lanes_of(lanes, i, true).iter().position(|x| std::ptr::eq(*x, a))?;
            let lane_out = lanes_of(lanes, b.arm, false).iter().position(|x| std::ptr::eq(*x, b))?;
            Some(Link { from: outs[i], lane_in, to: outs[b.arm], lane_out })
        })
        .collect()
}

/// Which ways a lane leads, as its arrow shows them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Turns {
    pub left: bool,
    pub straight: bool,
    pub right: bool,
}

/// The ways lane `k` coming in by arm `i` leads, by how they turn.
pub(super) fn turns_of(lanes: &[LaneEnd], ways: &[Way], i: usize, k: usize) -> Turns {
    let mut t = Turns::default();
    let ins = lanes_of(lanes, i, true);
    let Some(a) = ins.get(k) else { return t };
    for &(_, _, j, l) in ways.iter().filter(|w| w.0 == i && w.1 == k) {
        let Some(b) = lanes_of(lanes, j, false).get(l).copied() else { continue };
        match blinker_of(signed_turn(a.flow, b.flow)) {
            3 => t.right = true,
            2 => t.left = true,
            _ => t.straight = true,
        }
    }
    t
}

/// A direction arrow `len` long, its tail at the origin pointing along +y (x to the right),
/// on a lane leaving `room` metres either side of its middle: its parts, each a convex polygon.
/// A shaft with a head where it goes straight on, and a branch out to each side it turns to,
/// with a head pointing that way. None for a lane that leads nowhere.
pub(super) fn arrow_shape(t: Turns, len: f64, room: f64) -> Vec<Vec<DVec2>> {
    if !(t.left || t.straight || t.right) {
        return Vec::new();
    }
    let p = DVec2::new;
    // (half the shaft's width, the heads' half width and length)
    let (w, hw) = (0.09, 0.3);
    let head = (len * 0.3).clamp(0.6, 1.2);
    let side_head = 0.5;
    let reach = (room - side_head - 0.1).min(len * 0.3).max(0.2);
    // (the branches leave the shaft below the straight head, or turn off at its top)
    let branch = if t.straight { len * 0.45 } else { len - hw - 0.1 };
    let top = if t.straight { len - head } else { branch + w };
    let mut parts = vec![vec![p(-w, 0.0), p(w, 0.0), p(w, top), p(-w, top)]];
    if t.straight {
        parts.push(vec![p(-hw, top), p(hw, top), p(0.0, len)]);
    }
    for (on, s) in [(t.left, -1.0), (t.right, 1.0)] {
        if on {
            parts.push(vec![p(0.0, branch - w), p(s * reach, branch - w), p(s * reach, branch + w), p(0.0, branch + w)]);
            parts.push(vec![p(s * reach, branch - hw), p(s * (reach + side_head), branch), p(s * reach, branch + hw)]);
        }
    }
    parts
}

/// An arrow painted on a lane coming in: the lane (arm, counted from the right), which ways it
/// shows, its paint and its parts (the plate's frame).
pub(super) struct Arrow {
    #[cfg_attr(not(test), allow(dead_code))]
    pub arm: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub lane: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub turns: Turns,
    pub rgb: [u8; 3],
    pub parts: Vec<Vec<DVec2>>,
}

/// The arrows on the lanes coming in, for the ways chosen: in each lane's middle between the
/// arm's mouth and its stop line (where the road's lines carried on in end), as long as there
/// is room for, up to [`ARROW_LONGEST`]; on the arms whose road has paint and that are not
/// `skip`ped (a zebra crossing's), and only where all of an arrow lies on the roadway.
pub(super) fn arrows(mesh: &Mesh, arms: &[ArmGeo], lanes: &[LaneEnd], paint: &[Option<ArmPaint>], skip: &[bool], ways: &[Way]) -> Vec<Arrow> {
    let roadway = |j: usize| (-arms[j].left_w - 0.5, arms[j].right_w + 0.5);
    let mut out = Vec::new();
    for (i, g) in arms.iter().enumerate() {
        let Some(p) = paint.get(i).and_then(|p| p.as_ref()) else { continue };
        if skip.get(i).copied().unwrap_or(false) {
            continue;
        }
        // (the room the lines run on in over, as `plate_marks` finds it)
        let clear = room(arms, i, DVec2::ZERO, LINE_RUN + 3.0, &roadway);
        let run = if clear - 1.5 >= 1.0 { (clear - 1.5).min(LINE_RUN) } else { 0.0 };
        let len = (run - 0.5).min(ARROW_LONGEST);
        if len < ARROW_SHORTEST {
            continue;
        }
        let (d, r) = (roads::dir(g.out), roads::right(g.out));
        // (pointing in, its right the right of the traffic coming in)
        let (fwd, rt) = (-d, -r);
        let tail_in = run - 0.2 - len;
        for (k, l) in lanes_of(lanes, i, true).into_iter().enumerate() {
            let turns = turns_of(lanes, ways, i, k);
            let tail = l.pos.truncate() + fwd * tail_in;
            let parts: Vec<Vec<DVec2>> = arrow_shape(turns, len, l.width * 0.5).into_iter().map(|part| part.into_iter().map(|q| tail + rt * q.x + fwd * q.y).collect()).collect();
            if parts.is_empty() || !parts.iter().flatten().all(|q| mesh.roadway_z(*q).is_some()) {
                continue;
            }
            out.push(Arrow { arm: i, lane: k, turns, rgb: p.rgb, parts });
        }
    }
    out
}

/// The arrows laid on the plate's roadway as decals, in its roads' paint.
pub(super) fn add_arrows(mesh: &mut Mesh, plate: &PlateFrame, paint: &[Option<ArmPaint>], skip: &[bool], ways: &[Way], tex_dir: &Path) {
    for a in arrows(mesh, &plate.arms, &plate.lanes, paint, skip, ways) {
        let Some(tex) = marking_texture(tex_dir, a.rgb) else { continue };
        let mat = mesh.material(Some(tex));
        for part in &a.parts {
            mesh.paint_poly(part, mat);
        }
    }
}

/// A junction's lanes as the lane connector shows them (on the map).
#[derive(Debug, Clone, Default)]
pub struct LaneView {
    pub arms: Vec<ArmView>,
    /// The ways the junction makes by itself.
    pub auto: Vec<Link>,
}

/// One arm of a junction as the lane connector shows it.
#[derive(Debug, Clone)]
pub struct ArmView {
    /// Its heading out of the junction (degrees), where its road ends, and its roadway either
    /// side of the way out (m).
    pub out: f64,
    pub end: DVec2,
    pub right_w: f64,
    pub left_w: f64,
    /// Its lanes coming in and going out, from the right as their traffic goes: where each
    /// meets the junction and the heading its traffic moves with there.
    pub ins: Vec<(DVec2, f64)>,
    pub outs: Vec<(DVec2, f64)>,
    /// Whether its road can have a turning lane, or its median end as an island.
    pub turning: super::ArmTurning,
}

/// The lanes of the junction between `arms` with `opts` (its fork and turning lanes; None while a
/// road's model is not loaded).
pub fn lane_view(doc: &Document, assets: &mut Assets, arms: &[Arm], opts: &Options) -> Option<LaneView> {
    let (_, lanes) = arm_ends(doc, assets, arms)?;
    let geo: Vec<ArmGeo> = arms.iter().map(|a| arm_geometry(doc, assets, a)).collect::<Option<_>>()?;
    let turning: Vec<super::ArmTurning> = arms.iter().zip(&geo).map(|(a, g)| super::turn_lane::arm_turning(doc, assets, a, g)).collect();
    // (the arms with a turning lane as the plate lays them: their mouths in from their roads'
    // ends, the turning lane one more lane coming in)
    let centre = (geo.iter().map(|g| g.end).sum::<DVec3>() / geo.len().max(1) as f64).truncate().extend(0.0);
    let mut frame = PlateFrame { order: (0..arms.len()).collect(), turn: 0.0, arms: geo, lanes };
    super::turn_lane::approaches(doc, assets, arms, &mut frame, centre, &opts.turns);
    let PlateFrame { arms: geo, lanes, .. } = frame;
    let outs: Vec<f64> = geo.iter().map(|g| g.out).collect();
    let ends = |i: usize, incoming: bool| lanes_of(&lanes, i, incoming).iter().map(|l| (l.pos.truncate(), l.flow)).collect();
    let views = geo.iter().enumerate().map(|(i, g)| ArmView { out: g.out, end: g.end.truncate(), right_w: g.right_w, left_w: g.left_w, ins: ends(i, true), outs: ends(i, false), turning: turning[i] }).collect();
    Some(LaneView { arms: views, auto: auto_links(&lanes, &outs, opts.fork) })
}

impl LaneView {
    fn outs(&self) -> Vec<f64> {
        self.arms.iter().map(|a| a.out).collect()
    }

    /// The ways through as `chosen` names them (None: the junction's own), on these arms.
    pub fn ways(&self, chosen: Option<&[Link]>) -> Vec<Way> {
        let outs = self.outs();
        let mut v: Vec<Way> = chosen
            .unwrap_or(&self.auto)
            .iter()
            .filter_map(|l| {
                let (i, j) = (arm_along(&outs, l.from)?, arm_along(&outs, l.to)?);
                (i != j && l.lane_in < self.arms[i].ins.len() && l.lane_out < self.arms[j].outs.len()).then_some((i, l.lane_in, j, l.lane_out))
            })
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// The ways chosen once the way from lane `lane_in` of arm `from` to lane `lane_out` of
    /// arm `to` is put in, or taken away if it was there (starting from the junction's own
    /// ways where none were chosen).
    pub fn toggle(&self, chosen: Option<&[Link]>, from: usize, lane_in: usize, to: usize, lane_out: usize) -> Vec<Link> {
        let mut ways = self.ways(chosen);
        let w = (from, lane_in, to, lane_out);
        match ways.iter().position(|x| *x == w) {
            Some(n) => {
                ways.remove(n);
            }
            None => ways.push(w),
        }
        ways.sort();
        ways.iter().map(|&(i, k, j, l)| Link { from: self.arms[i].out, lane_in: k, to: self.arms[j].out, lane_out: l }).collect()
    }

    /// The lanes coming in that none of `ways` leads on from: (arm, lane).
    pub fn stopping(&self, ways: &[Way]) -> Vec<(usize, usize)> {
        (0..self.arms.len()).flat_map(|i| (0..self.arms[i].ins.len()).map(move |k| (i, k))).filter(|(i, k)| !ways.iter().any(|w| w.0 == *i && w.1 == *k)).collect()
    }
}

/// The line a way through takes on the map, from a lane end (its point, the heading traffic
/// moves with there) to another: as the junction's path is laid, every half metre.
pub fn lane_curve(a: (DVec2, f64), b: (DVec2, f64)) -> Vec<DVec2> {
    let segs = roads::biarc(a.0, a.1, b.0, b.1).or_else(|| roads::straight(a.0, b.0).map(|s| vec![s])).unwrap_or_default();
    let mut pts = vec![a.0];
    for s in &segs {
        let n = (s.length / 0.5).ceil().max(1.0) as usize;
        pts.extend((1..=n).map(|i| s.point(s.length * i as f64 / n as f64)));
    }
    if segs.is_empty() {
        pts.push(b.0);
    }
    pts
}

#[cfg(test)]
mod tests;
