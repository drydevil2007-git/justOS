//! Packages installed only because others needed them, as apt keeps them
//! in `/var/lib/apt/extended_states` (`Auto-Installed: 1`), and the ones
//! of them nothing needs any more once a package goes (apt's autoremove).

use crate::control;
use crate::index::Pkg;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

/// The names `extended_states` marks as installed automatically.
pub fn marked(states: &str) -> BTreeSet<String> {
    control::paragraphs(states)
        .filter(|p| control::field(p, "Auto-Installed").is_some_and(|v| v.trim() == "1"))
        .filter_map(|p| control::field(p, "Package").map(|n| String::from(n.trim())))
        .collect()
}

/// `extended_states` with `names` marked as installed automatically
/// (`auto`) or not: a package with no mark has no paragraph, as apt
/// writes it.
pub fn mark(states: &str, names: &[&str], auto: bool) -> String {
    let mut set = marked(states);
    for n in names {
        if auto {
            set.insert(String::from(*n));
        } else {
            set.remove(*n);
        }
    }
    let mut out = String::new();
    for n in &set {
        out.push_str("Package: ");
        out.push_str(n);
        out.push_str("\nArchitecture: amd64\nAuto-Installed: 1\n\n");
    }
    out
}

/// The packages marked automatic (`auto`) that nothing installed needs
/// once `removing` goes: every package kept (not automatic, not going)
/// keeps what it depends on, through any alternative that is installed.
pub fn orphans(installed: &[Pkg], auto: &BTreeSet<String>, removing: &[&str]) -> Vec<String> {
    let going = |n: &str| removing.contains(&n);
    let mut kept: BTreeSet<&str> = BTreeSet::new();
    let mut todo: Vec<&Pkg> = installed.iter().filter(|p| !auto.contains(&p.name) && !going(&p.name)).collect();
    while let Some(p) = todo.pop() {
        if !kept.insert(&p.name) {
            continue;
        }
        for (group, _) in p.all_depends() {
            for dep in group {
                for q in installed.iter().filter(|q| !going(&q.name) && q.meets(dep)) {
                    if !kept.contains(q.name.as_str()) {
                        todo.push(q);
                    }
                }
            }
        }
    }
    installed.iter().filter(|p| auto.contains(&p.name) && !going(&p.name) && !kept.contains(p.name.as_str())).map(|p| p.name.clone()).collect()
}
