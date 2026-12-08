use super::*;

/// A road 15 m wide with two lanes each way (at 1.75 and 5.25 m either side), or (`one`) one
/// lane each way at 2 m.
fn road(one: bool) -> SplineModel {
    let lane = |x: f32, direction: i32| omsi_scenery::PathDef { kind: 0, start: [x, 0.0, 0.0], width: 3.0, direction, ..Default::default() };
    let paths = if one { vec![lane(2.0, 0), lane(-2.0, 1)] } else { vec![lane(1.75, 0), lane(5.25, 0), lane(-1.75, 1), lane(-5.25, 1)] };
    let half = if one { 4.0 } else { 7.5 };
    SplineModel {
        def: omsi_scenery::Spline {
            profiles: vec![omsi_scenery::SplineProfile {
                texture: 0,
                points: vec![omsi_scenery::SplineProfilePoint { x: -half, z: 0.0, ..Default::default() }, omsi_scenery::SplineProfilePoint { x: half, z: 0.0, ..Default::default() }],
            }],
            paths,
            ..Default::default()
        },
        materials: Vec::new(),
        half_width: half,
    }
}

/// Roads of these types running out of the origin along `outs`, their splines starting 14 m out:
/// the arms and their lanes, as a plate (in its own frame) has them.
fn junction(roads_out: &[(&SplineModel, f64)]) -> (Vec<ArmGeo>, Vec<LaneEnd>) {
    let (mut geo, mut lanes) = (Vec::new(), Vec::new());
    for (i, (m, out)) in roads_out.iter().enumerate() {
        let end = (roads::dir(*out) * 14.0).extend(0.0);
        let r = roads::right(*out);
        geo.push(arm_geo_of(m, false, false, end, *out, 0.0));
        lanes.extend(lanes_at(m, 1.0, i, false, |x, z| end + DVec3::new(r.x * x, r.y * x, z), *out));
    }
    (geo, lanes)
}

/// A crossroads of two-lane roads, its arms running out north, east, south and west.
fn crossroads(m: &SplineModel) -> (Vec<ArmGeo>, Vec<LaneEnd>) {
    junction(&[(m, 0.0), (m, 90.0), (m, 180.0), (m, 270.0)])
}

/// From the south: the right lane turns right only, the left one goes straight on and left.
fn turning_lanes() -> Vec<Link> {
    vec![
        Link { from: 180.0, lane_in: 0, to: 90.0, lane_out: 0 },
        Link { from: 180.0, lane_in: 1, to: 0.0, lane_out: 1 },
        Link { from: 180.0, lane_in: 1, to: 270.0, lane_out: 1 },
    ]
}

fn records(recs: &[PathRec]) -> Vec<String> {
    let mut v: Vec<String> = recs.iter().map(|p| format!("{:.3} {:.3} {:.3} {:.3} {:.3} {} {}", p.seg.start.x, p.seg.start.y, p.seg.heading, p.seg.radius, p.seg.length, p.kind, p.blinker)).collect();
    v.sort();
    v
}

/// A junction's own ways, named as links and chosen by hand, make the very paths it makes by
/// itself, each signalled the same.
#[test]
fn the_junctions_own_ways_chosen_by_hand_make_the_same_paths() {
    let m = road(false);
    let (geo, lanes) = crossroads(&m);
    let outs: Vec<f64> = geo.iter().map(|g| g.out).collect();
    let links = auto_links(&lanes, &outs, false);
    // (each lane to the lanes beside it straight on, the right one right, the left one left)
    assert_eq!(links.len(), 4 * (2 + 1 + 1), "{links:?}");
    let ways = resolve(&lanes, &outs, &links);
    assert_eq!(ways.len(), links.len());
    let own = paths_of(&lanes, DVec3::ZERO, &[None; 4], auto_ways(&lanes, outs.len(), false));
    let chosen = paths_of(&lanes, DVec3::ZERO, &[None; 4], chosen_ways(&lanes, outs.len(), &ways, false));
    assert_eq!(records(&own), records(&chosen));
    assert!(stopping(&lanes, 4, &ways).is_empty());
}

/// The ways chosen are the paths made, and no others: turning lanes from the south.
#[test]
fn chosen_ways_make_their_paths_and_no_others() {
    let m = road(false);
    let (geo, lanes) = crossroads(&m);
    let outs: Vec<f64> = geo.iter().map(|g| g.out).collect();
    let ways = resolve(&lanes, &outs, &turning_lanes());
    assert_eq!(ways, vec![(2, 0, 1, 0), (2, 1, 0, 1), (2, 1, 3, 1)]);
    let chosen = chosen_ways(&lanes, outs.len(), &ways, false);
    let ins = lanes_of(&lanes, 2, true);
    let seen: Vec<(f64, usize, i32)> = chosen.iter().map(|(a, b, k, _)| (a.side, b.arm, *k)).collect();
    // (the right lane right, blinking right; the left one straight on and left, blinking left)
    assert_eq!(seen, vec![(ins[0].side, 1, 3), (ins[1].side, 0, 0), (ins[1].side, 3, 2)]);
    let recs = paths_of(&lanes, DVec3::ZERO, &[None; 4], chosen);
    let starts: std::collections::BTreeSet<String> = recs.iter().filter(|r| r.kind == 0).map(|r| format!("{:.2}", r.seg.start)).collect();
    assert!(recs.iter().filter(|r| r.kind == 0).all(|r| r.blinker == 3 || r.blinker == 0 || r.blinker == 2));
    // (each way starts at its lane, one piece or two: nothing from the other arms)
    let lane_starts: Vec<DVec2> = ins.iter().map(|l| l.pos.truncate()).collect();
    let firsts: Vec<&PathRec> = recs.iter().filter(|r| r.kind == 0 && lane_starts.iter().any(|p| (r.seg.start - *p).length() < 1e-6)).collect();
    assert_eq!(firsts.len(), 3, "{starts:?}");
    assert_eq!(turns_of(&lanes, &ways, 2, 0), Turns { right: true, ..Default::default() });
    assert_eq!(turns_of(&lanes, &ways, 2, 1), Turns { left: true, straight: true, right: false });
    // the lanes coming in by the other arms lead nowhere now
    assert_eq!(stopping(&lanes, 4, &ways), vec![(0, 0), (0, 1), (1, 0), (1, 1), (3, 0), (3, 1)]);
}

/// The ways are found again on arms turned a little (a road moved), and a way to a lane no
/// longer there (its road given one lane each way) is dropped, the others kept.
#[test]
fn chosen_ways_are_found_again_and_those_that_no_longer_fit_dropped() {
    let (two, one) = (road(false), road(true));
    let (geo, lanes) = junction(&[(&two, 8.0), (&two, 95.0), (&two, 176.0), (&two, 270.0)]);
    let outs: Vec<f64> = geo.iter().map(|g| g.out).collect();
    assert_eq!(resolve(&lanes, &outs, &turning_lanes()), vec![(2, 0, 1, 0), (2, 1, 0, 1), (2, 1, 3, 1)]);
    // (the west road now one lane each way: the left turn into its second lane goes)
    let (geo, lanes) = junction(&[(&two, 0.0), (&two, 90.0), (&two, 180.0), (&one, 270.0)]);
    let outs: Vec<f64> = geo.iter().map(|g| g.out).collect();
    assert_eq!(resolve(&lanes, &outs, &turning_lanes()), vec![(2, 0, 1, 0), (2, 1, 0, 1)]);
    // (an arm turned too far to be the same road is not found)
    let (geo, lanes) = junction(&[(&two, 0.0), (&two, 130.0), (&two, 180.0), (&two, 270.0)]);
    let outs: Vec<f64> = geo.iter().map(|g| g.out).collect();
    assert_eq!(resolve(&lanes, &outs, &turning_lanes()), vec![(2, 1, 0, 1), (2, 1, 3, 1)]);
}

#[test]
fn the_options_line_keeps_the_ways() {
    let o = Options { lanes: Some(turning_lanes()), stopping: vec![(0.0, 1), (90.0, 0)], ..Options::default() };
    let back = Options::parse(&format!("{}\r\n\r\n[friendlyname]\r\nJunction 1\r\n", o.line()));
    assert_eq!(back, o);
    // none at all is not the junction's own ways
    let none = Options { lanes: Some(Vec::new()), ..Options::default() };
    assert_eq!(Options::parse(&none.line()).lanes, Some(Vec::new()));
    // and a junction whose ways are its own says nothing of them: its file is as it was
    assert!(!Options::default().line().contains("lanes") && !Options::default().line().contains("stopping"));
    assert_eq!(Options::default().line(), "openMapper junction: lights=0 main=30 side=20 crossings= helpers=omsi");
}

/// Arrows on the lanes coming in show the ways each leads: the right lane's turns right, the
/// left one's goes straight on with a branch to the left; between the arm's mouth and its stop
/// line, on the roadway. The arms whose lanes lead nowhere get none.
#[test]
fn the_arrows_show_the_ways_each_lane_leads() {
    let m = road(false);
    let (geo, lanes) = crossroads(&m);
    let outs: Vec<f64> = geo.iter().map(|g| g.out).collect();
    let ways = resolve(&lanes, &outs, &turning_lanes());
    let mesh = junction_mesh(&geo, DVec3::ZERO, None, 8.0, 0.0);
    let paint: Vec<Option<ArmPaint>> = (0..4).map(|_| Some(ArmPaint { lines: Vec::new(), rgb: [232, 232, 224] })).collect();
    let arrows = arrows(&mesh, &geo, &lanes, &paint, &[], &ways);
    assert_eq!(arrows.iter().map(|a| (a.arm, a.lane, a.turns)).collect::<Vec<_>>(), vec![(2, 0, turns_of(&lanes, &ways, 2, 0)), (2, 1, turns_of(&lanes, &ways, 2, 1))]);
    let ins = lanes_of(&lanes, 2, true);
    for (a, l) in arrows.iter().zip(&ins) {
        // (the south arm: traffic comes in going north, its right is east)
        let xs: Vec<f64> = a.parts.iter().flatten().map(|p| p.x - l.pos.x).collect();
        let ys: Vec<f64> = a.parts.iter().flatten().map(|p| p.y).collect();
        let (lo, hi) = (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max));
        if a.turns.right {
            assert!(hi > 0.8 && lo > -0.2, "right only: {lo} {hi}");
        } else {
            assert!(lo < -0.8 && hi < 0.4, "straight and left: {lo} {hi}");
        }
        // (in from the mouth, at -14 m, by at most the lines' run; and a few metres long)
        let (y0, y1) = (ys.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MIN, f64::max));
        assert!(y0 > -14.0 + 0.2 && y1 < -14.0 + LINE_RUN && y1 - y0 >= ARROW_SHORTEST, "{y0} {y1}");
        assert!(a.parts.iter().flatten().all(|p| mesh.roadway_z(*p).is_some()));
    }
    // (no paint on the road: no arrows)
    assert!(super::arrows(&mesh, &geo, &lanes, &[None, None, None, None], &[], &ways).is_empty());
}

#[test]
fn an_arrow_has_a_head_for_each_way() {
    let t = |left, straight, right| Turns { left, straight, right };
    assert!(arrow_shape(t(false, false, false), 4.0, 1.5).is_empty());
    // a shaft and its head; and a branch with its head for each turn
    assert_eq!(arrow_shape(t(false, true, false), 4.0, 1.5).len(), 2);
    assert_eq!(arrow_shape(t(true, false, false), 4.0, 1.5).len(), 3);
    assert_eq!(arrow_shape(t(true, true, true), 4.0, 1.5).len(), 6);
    // (within its lane, and its length long)
    for parts in [arrow_shape(t(true, true, true), 4.0, 1.5), arrow_shape(t(false, false, true), 2.0, 1.2)] {
        let pts: Vec<DVec2> = parts.iter().flatten().copied().collect();
        assert!(pts.iter().all(|p| p.x.abs() < 1.5 && p.y >= 0.0 && p.y <= 4.0 + 1e-9), "{pts:?}");
    }
}

/// The plate made with ways chosen keeps them in its file, made again from that file (as when a
/// road moves) it has the same ways, and the lanes they leave without a way on are written down
/// for the map check. A plate whose ways are its own is written as before.
#[test]
fn chosen_ways_outlast_the_plate_being_made_again() {
    let roots = crate::doc::tests::scratch("junction-lanes");
    let content = roots.content.clone();
    std::fs::create_dir_all(content.join("Sceneryobjects")).unwrap();
    let mut doc = crate::selection::tests::flat_map(1);
    doc.dir = content.join("maps").join("lanes");
    let mut assets = Assets::new(roots.omsi.clone(), content.clone());
    assets.splines.insert("splines\\road.sli".into(), crate::assets::Slot::Ready(std::sync::Arc::new(road(false))));
    let mut make = |doc: &mut Document, centre: DVec2, turn: f64, first_id: i64, opts: &Options| -> String {
        let mut arms = Vec::new();
        for (n, rel) in [0.0, 90.0, 180.0, 270.0].into_iter().enumerate() {
            let out = roads::norm_deg(turn + rel);
            let p = centre + roads::dir(out) * 14.0;
            crate::selection::tests::add_spline(doc, (0, 0), first_id + n as i64, p.x, p.y, out, 20.0, 0, 0);
            arms.push(Arm { key: (0, 0), id: first_id + n as i64, at_end: false });
        }
        let id = make_with(doc, &mut assets, &content, None, DVec3::new(centre.x, centre.y, 0.0), &arms, opts).unwrap();
        let file = doc.tiles[&(0, 0)].tile.objects.iter().find(|o| o.id == id).unwrap().file.clone();
        omsi_cfg::decode_text(&std::fs::read(omsi_cfg::resolve_path(&content, &file)).unwrap())
    };
    let street = |sco: &str| sco.split("[path]").skip(1).filter(|b| b.lines().nth(9).map(str::trim) == Some("0")).count();
    let own = make(&mut doc, DVec2::new(60.0, 150.0), 0.0, 1, &Options::default());
    assert!(!own.contains("lanes="));
    let opts = Options { lanes: Some(turning_lanes()), ..Options::default() };
    let first = make(&mut doc, DVec2::new(150.0, 150.0), 0.0, 11, &opts);
    let kept = Options::parse(&first);
    assert_eq!(kept.lanes.as_ref().map(Vec::len), Some(3), "{first}");
    assert_eq!(kept.stopping.len(), 6);
    assert!(street(&first) < street(&own) && street(&first) >= 3);
    // made again from its file with its roads moved a little: the same ways
    let again = make(&mut doc, DVec2::new(240.0, 150.0), 6.0, 21, &kept);
    let back = Options::parse(&again);
    assert_eq!(street(&again), street(&first));
    let pairs = |o: &Options, turn: i64| {
        let mut v: Vec<_> = o.lanes.clone().unwrap().iter().map(|l| ((l.from.round() as i64 + 360 - turn) % 360, l.lane_in, (l.to.round() as i64 + 360 - turn) % 360, l.lane_out)).collect();
        v.sort();
        v
    };
    assert_eq!(pairs(&back, 6), pairs(&kept, 0));
    assert_eq!(pairs(&kept, 0), vec![(180, 0, 90, 0), (180, 1, 0, 1), (180, 1, 270, 1)]);
    let _ = std::fs::remove_dir_all(&content);
}
