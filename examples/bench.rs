//! Throughput bench: `cargo run --release --example bench [-- DIR] [--hash]`.
//! Generates a synthetic corpus (k8s, compose, GitHub Actions, OpenAPI, flat config, prose) plus any
//! `.yaml`/`.yml` files under DIR (default: none), and reports compose/load MB/s and allocations.
//! `--only=SUBSTR` filters entries, `--ms=N` sets the measuring time per phase (default 400). `--hash` prints an output fingerprint per corpus entry so before/after runs can be diffed.
#[path = "../tests/support/mod.rs"]
mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
// SAFETY: forwards every call unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        // SAFETY: caller upholds `GlobalAlloc::alloc` contract; passed through.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: `p`/`l` come from a matching `alloc` call above.
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Counting = Counting;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.next() as usize % xs.len()]
    }
}

const WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
    "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango",
];

fn k8s(r: &mut Rng, target: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < target {
        let n = format!("{}-{}", r.pick(WORDS), i);
        s += &format!(
            "---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {n}\n  namespace: prod\n  labels:\n    app: {n}\n    tier: backend\n  annotations:\n    description: \"Deployment for the {n} service, managed by the platform team\"\nspec:\n  replicas: {}\n  selector:\n    matchLabels:\n      app: {n}\n  template:\n    metadata:\n      labels:\n        app: {n}\n    spec:\n      containers:\n        - name: main\n          image: registry.example.com/team/{n}:v1.{}.{}\n          args: [\"--port\", \"8080\", \"--verbose\"]\n          ports:\n            - containerPort: 8080\n              protocol: TCP\n          env:\n            - name: LOG_LEVEL\n              value: info\n            - name: DB_URL\n              valueFrom:\n                secretKeyRef:\n                  name: db-{n}\n                  key: url\n          resources:\n            limits: {{cpu: 500m, memory: 256Mi}}\n            requests: {{cpu: 100m, memory: 128Mi}}\n          livenessProbe:\n            httpGet:\n              path: /healthz\n              port: 8080\n            initialDelaySeconds: 10\n",
            r.next() % 10,
            r.next() % 20,
            r.next() % 100
        );
        i += 1;
    }
    s
}

fn compose(r: &mut Rng, target: usize) -> String {
    let mut s = String::from("version: \"3.8\"\nservices:\n");
    let mut i = 0;
    while s.len() < target {
        let n = format!("{}{}", r.pick(WORDS), i);
        s += &format!(
            "  {n}:\n    image: \"example/{n}:latest\"\n    restart: unless-stopped\n    ports:\n      - \"{}:80\"\n    environment:\n      - KEY_{i}=value-{}\n      - DEBUG=false\n    volumes:\n      - ./data/{n}:/var/lib/{n}\n    command: >\n      sh -c \"echo starting {n}\n      && exec run --flag\"\n    healthcheck:\n      test: [\"CMD\", \"curl\", \"-f\", \"http://localhost\"]\n      interval: 30s\n",
            8000 + i % 1000,
            r.next() % 100000
        );
        i += 1;
    }
    s + "volumes:\n  data: {}\n"
}

fn gha(r: &mut Rng, target: usize) -> String {
    let mut s =
        String::from("name: CI\non:\n  push:\n    branches: [main]\n  pull_request:\njobs:\n");
    let mut i = 0;
    while s.len() < target {
        let n = format!("job_{}_{}", r.pick(WORDS), i);
        s += &format!(
            "  {n}:\n    runs-on: ${{{{ matrix.os }}}}\n    strategy:\n      matrix:\n        os: [ubuntu-latest, macos-latest, windows-latest]\n        rust: [stable, beta]\n    steps:\n      - uses: actions/checkout@v4\n      - name: Install toolchain\n        uses: dtolnay/rust-toolchain@master\n        with:\n          toolchain: ${{{{ matrix.rust }}}}\n      - name: Test {n}\n        run: |\n          cargo test --all --release\n          echo \"done {n}\"\n        env:\n          RUST_BACKTRACE: 1\n"
        );
        i += 1;
    }
    s
}

fn openapi(r: &mut Rng, target: usize) -> String {
    let mut s =
        String::from("openapi: 3.0.3\ninfo:\n  title: Example API\n  version: 1.0.0\npaths:\n");
    let mut i = 0;
    while s.len() < target {
        let n = r.pick(WORDS);
        s += &format!(
            "  /{n}/{i}/{{id}}:\n    get:\n      summary: Get a {n} by identifier number {i}\n      operationId: get_{n}_{i}\n      parameters:\n        - name: id\n          in: path\n          required: true\n          schema: {{type: integer, format: int64}}\n      responses:\n        '200':\n          description: OK\n          content:\n            application/json:\n              schema:\n                $ref: '#/components/schemas/{n}'\n        '404':\n          description: \"Not found: the {n} doesn't exist\"\n"
        );
        i += 1;
    }
    s
}

fn flat(r: &mut Rng, target: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < target {
        s += &format!(
            "key_{i}_{}: value for entry number {i} with some words {}\n",
            r.pick(WORDS),
            r.next() % 1000000
        );
        i += 1;
    }
    s
}

/// Long text values: quoted strings, block scalars and comments (descriptions, docs, scripts).
fn prose(r: &mut Rng, target: usize) -> String {
    let line = |r: &mut Rng, n: usize| (0..n).map(|_| r.pick(WORDS)).collect::<Vec<_>>().join(" ");
    let mut s = String::new();
    let mut i = 0;
    while s.len() < target {
        let (a, b, c) = (line(r, 30), line(r, 25), line(r, 40));
        s += &format!(
            "# {a}
entry_{i}:
  summary: \"{a}\"
  note: '{b}'
  body: |
    {c}
    {b}
    {a}
  text: {c}
"
        );
        i += 1;
    }
    s
}

fn bench<T>(f: impl Fn() -> T, bytes: usize, ms: u64) -> (f64, usize) {
    let a0 = ALLOCS.load(Relaxed);
    drop(f());
    let allocs = ALLOCS.load(Relaxed) - a0;
    let (mut n, t0) = (0u32, Instant::now());
    while t0.elapsed() < Duration::from_millis(ms) || n < 3 {
        drop(std::hint::black_box(f()));
        n += 1;
    }
    (
        bytes as f64 * n as f64 / t0.elapsed().as_secs_f64() / 1e6,
        allocs,
    )
}

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if !p.is_symlink()
                && !matches!(
                    e.file_name().to_str(),
                    Some("target" | "node_modules" | ".git")
                )
            {
                walk(&p, out);
            }
        } else if matches!(p.extension().and_then(|x| x.to_str()), Some("yaml" | "yml")) {
            out.push(p);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let hash = args.iter().any(|a| a == "--hash");
    let mut corpus: Vec<(String, String)> = Vec::new();
    let mut r = Rng(42);
    for (label, sz) in [
        ("1KiB", 1 << 10),
        ("64KiB", 64 << 10),
        ("1MiB", 1 << 20),
        ("5MiB", 5 << 20),
    ] {
        corpus.push((format!("k8s-{label}"), k8s(&mut r, sz)));
        corpus.push((format!("compose-{label}"), compose(&mut r, sz)));
        corpus.push((format!("gha-{label}"), gha(&mut r, sz)));
        corpus.push((format!("openapi-{label}"), openapi(&mut r, sz)));
        corpus.push((format!("flat-{label}"), flat(&mut r, sz)));
        corpus.push((format!("prose-{label}"), prose(&mut r, sz)));
    }
    // Real files: concatenated into one entry per size class so small files are measurable.
    let mut files = Vec::new();
    for d in args.iter().filter(|a| !a.starts_with("--")) {
        walk(std::path::Path::new(d), &mut files);
    }
    files.sort();
    let mut disk = String::new();
    let mut n = 0;
    for p in &files {
        if let Ok(t) = std::fs::read_to_string(p)
            && yaml_rs::compose_all(&t).is_ok()
        {
            disk += &t;
            if !t.ends_with('\n') {
                disk.push('\n');
            }
            disk += "---\n";
            n += 1;
        }
    }
    if n > 0 {
        corpus.push((format!("disk-{n}files"), disk));
    }
    println!(
        "{:<22}{:>10}{:>14}{:>12}{:>14}{:>12}",
        "corpus", "bytes", "compose MB/s", "allocs", "load MB/s", "allocs"
    );
    let ms = args
        .iter()
        .find_map(|a| a.strip_prefix("--ms="))
        .map_or(400, |v| v.parse().unwrap());
    let only = args.iter().find_map(|a| a.strip_prefix("--only="));
    for (name, text) in &corpus {
        if only.is_some_and(|o| !name.contains(o)) {
            continue;
        }
        if hash {
            let mut h = DefaultHasher::new();
            support::canon_all(text).hash(&mut h);
            println!("{name} {:016x}", h.finish());
            continue;
        }
        let (c, ca) = bench(|| yaml_rs::compose_all(text).unwrap(), text.len(), ms);
        let (l, la) = bench(|| yaml_rs::load_all(text).unwrap(), text.len(), ms);
        println!(
            "{name:<22}{:>10}{c:>14.1}{ca:>12}{l:>14.1}{la:>12}",
            text.len()
        );
    }
}
