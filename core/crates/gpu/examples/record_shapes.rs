//! Scratch (never merge): how the recorded shapes of each program differ between two pipeline records, by Known field.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use xsemu_gpu::xs::record::{Digest, Record};
use xsemu_shader::translate::Known;

type Shapes = HashMap<Digest, BTreeSet<String>>;

fn shapes(r: &Record, part: &dyn Fn(&Known) -> String) -> Shapes {
    let mut out: Shapes = HashMap::new();
    for p in &r.pipelines {
        for (k, d) in p.shape.iter().zip(p.programs()) {
            out.entry(d).or_default().insert(part(k));
        }
        if p.shape.is_empty() {
            for d in p.programs() {
                out.entry(d).or_default().insert(part(&Known::default()));
            }
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut a = Record::read(args[1].as_ref()).unwrap();
    let mut b = Record::read(args[2].as_ref()).unwrap();
    if std::env::var_os("NORMALIZE").is_some() {
        for r in [&mut a, &mut b] {
            let tagged: std::collections::HashSet<Digest> =
                r.programs.iter().filter(|(_, p)| xsemu_shader::translate::report_tag(&p.native).is_some()).map(|(&d, _)| d).collect();
            for p in &mut r.pipelines {
                let programs = p.programs();
                if p.shape.is_empty() && programs.iter().any(|d| tagged.contains(d)) {
                    p.shape = vec![Known::default(); programs.len()];
                }
                for (k, d) in p.shape.iter_mut().zip(&programs) {
                    k.images_common = tagged.contains(d);
                }
            }
        }
        println!("shapes normalized as a run and a warm-up build them (images_common on every tagged program)");
    }
    let mask: u32 = args.get(3).and_then(|m| u32::from_str_radix(m.trim_start_matches("0x"), 16).ok()).unwrap_or(!0);
    println!("A: {} pipelines, {} programs; B: {} pipelines, {} programs", a.pipelines.len(), a.programs.len(), b.pipelines.len(), b.programs.len());
    let parts: Vec<(&str, Box<dyn Fn(&Known) -> String>)> = vec![
        ("whole", Box::new(|k: &Known| format!("{k:?}"))),
        ("word3", Box::new(|k: &Known| format!("{:?}", k.buffer_word3))),
        ("word3 masked", Box::new(move |k: &Known| format!("{:?}", k.buffer_word3.iter().map(|(p, w)| (p, w & mask)).collect::<Vec<_>>()))),
        ("word3 places", Box::new(|k: &Known| format!("{:?}", k.buffer_word3.iter().map(|(p, _)| p).collect::<Vec<_>>()))),
        ("runs (place, k)", Box::new(|k: &Known| format!("{:?}", k.buffer_runs))),
        ("runs places", Box::new(|k: &Known| format!("{:?}", k.buffer_runs.iter().map(|(p, _)| p).collect::<Vec<_>>()))),
        ("guarded", Box::new(|k: &Known| format!("{:?}", k.buffer_guarded))),
        ("image classes", Box::new(|k: &Known| format!("{:?} {:?}", k.image_classes, k.image_guarded))),
        ("table runs", Box::new(|k: &Known| format!("{:?}", k.table_runs))),
        ("images apart/common", Box::new(|k: &Known| format!("{} {}", k.images_apart, k.images_common))),
        ("whole, null V#s dropped", Box::new(|k: &Known| {
            let nulls: Vec<_> = k.buffer_word3.iter().filter(|(_, w)| *w == 0).map(|(p, _)| *p).collect();
            let mut k = k.clone();
            k.buffer_word3.retain(|(_, w)| *w != 0);
            k.buffer_guarded.retain(|p| !nulls.contains(p));
            format!("{k:?}")
        })),
        ("whole, null V#s and runs dropped", Box::new(|k: &Known| {
            let nulls: Vec<_> = k.buffer_word3.iter().filter(|(_, w)| *w == 0).map(|(p, _)| *p).collect();
            let mut k = k.clone();
            k.buffer_word3.retain(|(_, w)| *w != 0);
            k.buffer_guarded.retain(|p| !nulls.contains(p));
            k.buffer_runs.clear();
            k.table_runs.clear();
            format!("{k:?}")
        })),
        ("all but runs", Box::new(|k: &Known| format!("{:?} {:?} {:?} {:?} {}", k.buffer_word3, k.buffer_guarded, k.image_classes, k.image_guarded, k.images_apart))),
        ("all but runs, word3 masked", Box::new(move |k: &Known| format!("{:?} {:?} {:?} {:?} {}", k.buffer_word3.iter().map(|(p, w)| (p, w & mask)).collect::<Vec<_>>(), k.buffer_guarded, k.image_classes, k.image_guarded, k.images_apart))),
    ];
    for (name, part) in &parts {
        let (sa, sb) = (shapes(&a, part), shapes(&b, part));
        let both: Vec<_> = sa.keys().filter(|d| sb.contains_key(*d)).collect();
        let same = both.iter().filter(|d| sa[**d] == sb[**d]).count();
        let b_new: usize = both.iter().map(|d| sb[*d].difference(&sa[*d]).count()).sum();
        let b_all: usize = both.iter().map(|d| sb[*d].len()).sum();
        let va: usize = sa.values().map(|s| s.len()).sum();
        let vb: usize = sb.values().map(|s| s.len()).sum();
        println!(
            "{name:28}: programs in both {:5}, same set {:5}; B's shapes of those {:5}, not in A {:5}; variants per program A {:.2} B {:.2}",
            both.len(), same, b_all, b_new, va as f64 / sa.len().max(1) as f64, vb as f64 / sb.len().max(1) as f64
        );
    }
    let mut bits: BTreeMap<String, usize> = BTreeMap::new();
    let field = |x: u32| {
        let mut f = Vec::new();
        for (n, lo, hi) in [("dst_sel", 0, 11), ("format", 12, 18), ("rsvd19_20", 19, 20), ("index_stride", 21, 22), ("add_tid", 23, 23), ("resource_level", 24, 24), ("rsvd25_27", 25, 27), ("oob_select", 28, 29), ("type", 30, 31)] {
            if x >> lo & ((1u64 << (hi - lo + 1)) - 1) as u32 != 0 {
                f.push(n);
            }
        }
        f.join("+")
    };
    let words = |r: &Record| {
        let mut m: HashMap<(Digest, u32, u32), BTreeSet<u32>> = HashMap::new();
        for p in &r.pipelines {
            for (k, d) in p.shape.iter().zip(p.programs()) {
                for (pl, w) in &k.buffer_word3 {
                    m.entry((d, pl.param, pl.offset)).or_default().insert(*w);
                }
            }
        }
        m
    };
    let (wa, wb) = (words(&a), words(&b));
    for (key, vb) in &wb {
        let Some(va) = wa.get(key) else { continue };
        for x in vb.difference(va) {
            let nearest = va.iter().map(|y| x ^ y).min_by_key(|d| d.count_ones()).unwrap();
            *bits.entry(field(nearest)).or_default() += 1;
        }
    }
    println!("word3 values in B not in A at a place both have, by the fields that differ from A's nearest: {bits:?}");
    let mut within: BTreeMap<String, usize> = BTreeMap::new();
    for vs in wb.values() {
        let vs: Vec<_> = vs.iter().collect();
        for i in 1..vs.len() {
            *within.entry(field(vs[0] ^ vs[i])).or_default() += 1;
        }
    }
    println!("word3 values at one place within B, fields differing from the first: {within:?}");
    let pairs = |r: &Record| r.pipelines.iter().map(|p| (p.programs(), p.shape.clone())).collect::<Vec<_>>();
    let (pa, pb) = (pairs(&a), pairs(&b));
    let set_a: BTreeSet<String> = pa.iter().map(|x| format!("{x:?}")).collect();
    let new = pb.iter().filter(|x| !set_a.contains(&format!("{x:?}"))).count();
    let progs_a: BTreeSet<_> = pa.iter().map(|(d, _)| d.clone()).collect();
    let new_programs = pb.iter().filter(|(d, _)| !progs_a.contains(d)).count();
    println!("B pipelines not in A: {new} of {}; of them with programs A never bound together: {new_programs}", pb.len());
    let cats: Vec<(&str, Box<dyn Fn(&Known) -> String>)> = vec![
        ("images_common", Box::new(|k: &Known| format!("{}", k.images_common))),
        ("images_apart", Box::new(|k: &Known| format!("{}", k.images_apart))),
        ("word3 places", Box::new(|k: &Known| format!("{:?}", k.buffer_word3.iter().map(|(p, _)| p).collect::<Vec<_>>()))),
        ("guarded", Box::new(|k: &Known| format!("{:?}", k.buffer_guarded))),
        ("word3 values", Box::new(|k: &Known| format!("{:?}", k.buffer_word3))),
        ("image classes", Box::new(|k: &Known| format!("{:?} {:?}", k.image_classes, k.image_guarded))),
        ("table runs places", Box::new(|k: &Known| format!("{:?}", k.table_runs.iter().map(|(p, _)| p).collect::<Vec<_>>()))),
        ("buffer runs places", Box::new(|k: &Known| format!("{:?}", k.buffer_runs.iter().map(|(p, _)| p).collect::<Vec<_>>()))),
        ("run indices", Box::new(|k: &Known| format!("{:?} {:?}", k.table_runs, k.buffer_runs))),
    ];
    let mut by_cat: BTreeMap<String, usize> = BTreeMap::new();
    let mut a_by_of: HashMap<String, Vec<&Vec<Known>>> = HashMap::new();
    for p in &a.pipelines {
        a_by_of.entry(format!("{:?}", p.of)).or_default().push(&p.shape);
    }
    for p in &b.pipelines {
        let key = format!("{:?}", p.of);
        let Some(shapes) = a_by_of.get(&key) else {
            *by_cat.entry("a pipeline A never recorded".into()).or_default() += 1;
            continue;
        };
        if shapes.iter().any(|s| **s == p.shape) {
            continue;
        }
        let first = |s: &Vec<Known>| {
            for (name, f) in &cats {
                let ours: Vec<String> = p.shape.iter().map(|k| f(k)).collect();
                let theirs: Vec<String> = s.iter().map(|k| f(k)).collect();
                if s.is_empty() || p.shape.is_empty() {
                    return "an empty shape on one side".to_string();
                }
                if ours != theirs {
                    return name.to_string();
                }
            }
            "same".to_string()
        };
        let best = shapes.iter().map(|s| first(s)).max_by_key(|c| cats.iter().position(|(n, _)| n == c).map_or(if c == "same" { 99 } else { -1 }, |i| i as i64)).unwrap();
        *by_cat.entry(best).or_default() += 1;
    }
    println!("B pipelines whose shape A never recorded, by the first field (in this order) that differs from A's closest: {by_cat:?}");
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for vs in wb.values().filter(|v| v.len() > 1) {
        let zero = vs.contains(&0);
        *kinds.entry(if zero { "one of them 0 (a null V#)".into() } else { format!("{} non-zero values", vs.len()) }).or_default() += 1;
    }
    println!("places within B with several word3 values: {kinds:?}");
    let strip = |k: &Known, runs: bool| {
        let nulls: Vec<_> = k.buffer_word3.iter().filter(|(_, w)| *w == 0).map(|(p, _)| *p).collect();
        let mut k = k.clone();
        k.buffer_word3.retain(|(_, w)| *w != 0);
        k.buffer_guarded.retain(|p| !nulls.contains(p));
        if runs {
            k.buffer_runs.clear();
            k.table_runs.clear();
        }
        k
    };
    for (name, f) in [("as recorded", 0), ("null V#s dropped", 1), ("null V#s and runs dropped", 2)] {
        let mut per: HashMap<String, BTreeSet<String>> = HashMap::new();
        for p in &b.pipelines {
            let shape: Vec<Known> = p.shape.iter().map(|k| if f == 0 { k.clone() } else { strip(k, f == 2) }).collect();
            per.entry(format!("{:?}", p.of)).or_default().insert(format!("{shape:?}"));
        }
        let builds: usize = per.values().map(|s| s.len()).sum();
        println!("B {name}: {} pipelines, {builds} builds, {} beyond one per pipeline", per.len(), builds - per.len());
    }
    // the variant lookup in first-bind order, a null V# served by any variant equal elsewhere (runs exact)
    let serves = |v: &Vec<Known>, s: &Vec<Known>| {
        v.len() == s.len()
            && v.iter().zip(s).all(|(v, s)| {
                let nulls: Vec<_> = s.buffer_word3.iter().filter(|(_, w)| *w == 0).map(|(p, _)| *p).collect();
                let vw: Vec<_> = v.buffer_word3.iter().filter(|(p, _)| !nulls.contains(p)).collect();
                let sw: Vec<_> = s.buffer_word3.iter().filter(|(_, w)| *w != 0).collect();
                let vg: Vec<_> = v.buffer_guarded.iter().filter(|p| !nulls.contains(p)).collect();
                let sg: Vec<_> = s.buffer_guarded.iter().filter(|p| !nulls.contains(p)).collect();
                vw == sw
                    && vg == sg
                    && v.buffer_runs == s.buffer_runs
                    && v.table_runs == s.table_runs
                    && v.image_classes == s.image_classes
                    && v.image_guarded == s.image_guarded
                    && v.images_apart == s.images_apart
                    && v.images_common == s.images_common
            })
    };
    let mut vars: HashMap<String, Vec<Vec<Known>>> = HashMap::new();
    let (mut exact, mut built) = (0usize, 0usize);
    let mut seen: HashMap<String, BTreeSet<String>> = HashMap::new();
    for p in &b.pipelines {
        let key = format!("{:?}", p.of);
        if seen.entry(key.clone()).or_default().insert(format!("{:?}", p.shape)) {
            exact += 1;
        }
        let vs = vars.entry(key).or_default();
        if !vs.iter().any(|v| serves(v, &p.shape)) {
            vs.push(p.shape.iter().map(|k| strip(k, false)).collect());
            built += 1;
        }
    }
    println!("B variant lookup in bind order: {exact} builds as now, {built} with a null V# served by any variant equal elsewhere (runs exact), {} pipelines", vars.len());
    let projections: Vec<(&str, Box<dyn Fn(&Known) -> String>)> = vec![
        ("guarded places", Box::new(|k: &Known| format!("{:?}", k.buffer_guarded))),
        ("null V#s", Box::new(|k: &Known| format!("{:?}", k.buffer_word3.iter().filter(|(_, w)| *w == 0).map(|(p, _)| p).collect::<Vec<_>>()))),
        ("other word3 places", Box::new(|k: &Known| format!("{:?}", k.buffer_word3.iter().filter(|(p, w)| *w != 0 && !k.buffer_guarded.contains(p)).map(|(p, _)| p).collect::<Vec<_>>()))),
        ("word3 values", Box::new(|k: &Known| format!("{:?}", k.buffer_word3.iter().filter(|(_, w)| *w != 0).collect::<Vec<_>>()))),
        ("buffer runs", Box::new(|k: &Known| format!("{:?}", k.buffer_runs))),
        ("table runs", Box::new(|k: &Known| format!("{:?}", k.table_runs))),
        ("image classes", Box::new(|k: &Known| format!("{:?} {:?}", k.image_classes, k.image_guarded))),
        ("images apart", Box::new(|k: &Known| format!("{}", k.images_apart))),
        ("images common", Box::new(|k: &Known| format!("{}", k.images_common))),
    ];
    let mut per: HashMap<String, Vec<&Vec<Known>>> = HashMap::new();
    for p in &b.pipelines {
        per.entry(format!("{:?}", p.of)).or_default().push(&p.shape);
    }
    let mut diff: BTreeMap<String, usize> = BTreeMap::new();
    let mut hist: BTreeMap<usize, usize> = BTreeMap::new();
    for shapes in per.values() {
        *hist.entry(shapes.len().min(10)).or_default() += 1;
        let first = shapes[0];
        for s in &shapes[1..] {
            let cats: Vec<&str> = if s.len() != first.len() || s.is_empty() || first.is_empty() {
                vec!["empty shape"]
            } else {
                projections
                    .iter()
                    .filter(|(_, f)| s.iter().zip(first.iter()).any(|(a, b)| f(a) != f(b)))
                    .map(|(n, _)| *n)
                    .collect()
            };
            *diff.entry(cats.join(" + ")).or_default() += 1;
        }
    }
    println!("B shapes per pipeline (10 = 10 or more): {hist:?}");
    let mut diff: Vec<_> = diff.into_iter().collect();
    diff.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    println!("B pipelines' later shapes against their first, by the fields that differ:");
    for (d, n) in diff.iter().take(15) {
        println!("  {n:5} {d}");
    }
    let variants: Vec<(&str, Box<dyn Fn(&Known) -> Known>)> = vec![
        ("runs at guarded places dropped", Box::new(|k: &Known| {
            let mut k = k.clone();
            let g = k.buffer_guarded.clone();
            k.buffer_runs.retain(|(p, _)| !g.contains(p));
            k
        })),
        ("guarded places dropped (no volatile V#s)", Box::new(|k: &Known| {
            let mut k = k.clone();
            let g = k.buffer_guarded.clone();
            k.buffer_runs.retain(|(p, _)| !g.contains(p));
            k.buffer_word3.retain(|(p, _)| !g.contains(p));
            k.buffer_guarded.clear();
            k
        })),
        ("all runs dropped", Box::new(|k: &Known| {
            let mut k = k.clone();
            k.buffer_runs.clear();
            k.table_runs.clear();
            k
        })),
        ("guarded places and all runs dropped", Box::new(|k: &Known| {
            let mut k = k.clone();
            let g = k.buffer_guarded.clone();
            k.buffer_word3.retain(|(p, _)| !g.contains(p));
            k.buffer_guarded.clear();
            k.buffer_runs.clear();
            k.table_runs.clear();
            k
        })),
    ];
    for (name, f) in &variants {
        let mut per: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut prog: HashMap<Digest, BTreeSet<String>> = HashMap::new();
        for p in &b.pipelines {
            let shape: Vec<Known> = p.shape.iter().map(|k| f(k)).collect();
            for (k, d) in shape.iter().zip(p.programs()) {
                prog.entry(d).or_default().insert(format!("{k:?}"));
            }
            per.entry(format!("{:?}", p.of)).or_default().insert(format!("{shape:?}"));
        }
        let builds: usize = per.values().map(|s| s.len()).sum();
        let translations: usize = prog.values().map(|s| s.len()).sum();
        println!("B with {name}: {builds} builds for {} pipelines, {translations} translations for {} programs", per.len(), prog.len());
    }
    for cap in [2usize, 4, 8] {
        let mut seen: HashMap<Digest, Vec<Known>> = HashMap::new();
        let mut per: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut prog: HashMap<Digest, BTreeSet<String>> = HashMap::new();
        for p in &b.pipelines {
            let mut shape = p.shape.clone();
            for (k, d) in shape.iter_mut().zip(p.programs()) {
                let s = seen.entry(d).or_default();
                if *k == Known::default() || s.contains(k) {
                } else if s.len() < cap {
                    s.push(k.clone());
                } else {
                    *k = Known::default();
                }
                prog.entry(d).or_default().insert(format!("{k:?}"));
            }
            per.entry(format!("{:?}", p.of)).or_default().insert(format!("{shape:?}"));
        }
        let builds: usize = per.values().map(|s| s.len()).sum();
        let translations: usize = prog.values().map(|s| s.len()).sum();
        println!("B with at most {cap} shapes a program: {builds} builds for {} pipelines, {translations} translations", per.len());
    }
    let empty = b.pipelines.iter().filter(|p| p.shape.is_empty()).count();
    println!("B pipelines recorded with no shape: {empty}");
}
