//! Scratch lever (never merge): which (program, known) pairs the newest session's pipelines added to a record, and
//! how each differs from the nearest pair the record already held for the same program.
use std::collections::{BTreeMap, HashMap, HashSet};

use xsemu_gpu::xs::record::{Of, Record};
use xsemu_shader::translate::Known;

fn fields(a: &Known, b: &Known) -> Vec<&'static str> {
    let mut d = Vec::new();
    if a.buffer_word3 != b.buffer_word3 {
        let pa: Vec<_> = a.buffer_word3.iter().map(|x| x.0).collect();
        let pb: Vec<_> = b.buffer_word3.iter().map(|x| x.0).collect();
        d.push(if pa == pb { "buffer_word3(values)" } else { "buffer_word3(places)" });
    }
    if a.buffer_runs != b.buffer_runs {
        let pa: Vec<_> = a.buffer_runs.iter().map(|x| x.0).collect();
        let pb: Vec<_> = b.buffer_runs.iter().map(|x| x.0).collect();
        d.push(if pa == pb { "buffer_runs(indices)" } else { "buffer_runs(places)" });
    }
    if a.buffer_guarded != b.buffer_guarded {
        d.push("buffer_guarded");
    }
    if a.image_classes != b.image_classes {
        d.push("image_classes");
    }
    if a.image_guarded != b.image_guarded {
        d.push("image_guarded");
    }
    if a.table_runs != b.table_runs {
        let pa: Vec<_> = a.table_runs.iter().map(|x| x.0).collect();
        let pb: Vec<_> = b.table_runs.iter().map(|x| x.0).collect();
        d.push(if pa == pb { "table_runs(indices)" } else { "table_runs(params)" });
    }
    if a.images_apart != b.images_apart {
        d.push("images_apart");
    }
    if a.images_common != b.images_common {
        d.push("images_common");
    }
    d
}

#[test]
#[ignore]
fn record_diff() {
    let path = std::env::var("XSEMU_RECORD").expect("XSEMU_RECORD");
    let newest: usize = std::env::var("XSEMU_NEWEST").expect("XSEMU_NEWEST").parse().unwrap();
    let r = Record::read(std::path::Path::new(&path)).unwrap();
    let n = r.pipelines.len();
    eprintln!("pipelines {n}, programs {}, unreadable {}", r.programs.len(), r.unreadable);
    let (old, new) = r.pipelines.split_at(n - newest);
    let pairs = |ps: &[xsemu_gpu::xs::record::Pipeline]| {
        let mut out: Vec<([u8; 16], Known)> = Vec::new();
        for p in ps {
            for (k, d) in p.programs().into_iter().enumerate() {
                out.push((d, p.shape.get(k).cloned().unwrap_or_default()));
            }
        }
        out
    };
    let old_pairs = pairs(old);
    let old_set: HashSet<String> = old_pairs.iter().map(|(d, k)| format!("{d:?}{k:?}")).collect();
    let mut by_prog: HashMap<[u8; 16], Vec<Known>> = HashMap::new();
    for (d, k) in &old_pairs {
        by_prog.entry(*d).or_default().push(k.clone());
    }
    let old_ofs: Vec<&Of> = old.iter().map(|p| &p.of).collect();
    let new_of_known = new.iter().filter(|p| old_ofs.contains(&&p.of)).count();
    eprintln!("newest {newest} pipelines: {new_of_known} of pipelines the record held before with another shape");
    let mut seen = HashSet::new();
    let (mut fresh, mut same, mut unknown_prog, mut none) = (0, 0, 0, 0);
    let mut why: BTreeMap<String, usize> = BTreeMap::new();
    let mut shown = 0;
    for (d, k) in pairs(new) {
        let id = format!("{d:?}{k:?}");
        if !seen.insert(id.clone()) {
            continue;
        }
        if old_set.contains(&id) {
            same += 1;
            continue;
        }
        fresh += 1;
        if k == Known::default() {
            none += 1;
        }
        let Some(olds) = by_prog.get(&d) else {
            unknown_prog += 1;
            continue;
        };
        let best = olds.iter().map(|o| fields(o, &k)).min_by_key(|f| f.len()).unwrap();
        *why.entry(best.join("+")).or_default() += 1;
        if shown < 12 && best.len() <= 2 {
            shown += 1;
            let o = olds.iter().min_by_key(|o| fields(o, &k).len()).unwrap();
            eprintln!("example {}: old {o:?}\n        new {k:?}", best.join("+"));
        }
    }
    eprintln!("newest pairs: {same} already held, {fresh} new ({none} for none, {unknown_prog} of programs never held before)");
    for (w, c) in why.iter().rev() {
        eprintln!("  {c:6} differ from the nearest held by {w}");
    }
}
