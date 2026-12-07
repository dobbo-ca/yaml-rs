//! Dev tool: print the canonical dump of each file (or every file in each directory) given;
//! used to diff against PyYAML (`tests/canon.py`).
#[path = "../tests/support/mod.rs"]
mod support;

fn main() {
    let mut paths = Vec::new();
    for a in std::env::args().skip(1) {
        if std::path::Path::new(&a).is_dir() {
            for e in std::fs::read_dir(&a).unwrap() {
                paths.push(e.unwrap().path().display().to_string());
            }
        } else {
            paths.push(a);
        }
    }
    for p in paths {
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        println!("@@@ {p}");
        print!("{}", support::canon_all(&text));
    }
}
