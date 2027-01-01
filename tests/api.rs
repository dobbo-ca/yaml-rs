//! API-level tests, including the PyYAML behaviour graphify's `yaml_config.py` relies on
//! (ported from upstream `tests/test_yaml_extraction.py`).

use yaml_rs::*;

fn root(text: &str) -> std::rc::Rc<Node> {
    compose(text).unwrap().unwrap()
}

/// `(key text, key line)` of a top-level mapping, 1-based lines, like graphify's `_mapping_pairs`.
fn keys(text: &str) -> Vec<(String, usize)> {
    root(text)
        .flatten_mapping()
        .unwrap()
        .iter()
        .map(|(k, _)| (k.as_scalar().unwrap().to_string(), k.start.line + 1))
        .collect()
}

#[test]
fn empty_and_scalar_documents() {
    assert_eq!(load("").unwrap(), Value::Null);
    assert_eq!(load_all("").unwrap(), vec![]);
    assert_eq!(
        load("just-a-string\n").unwrap(),
        Value::Str("just-a-string".into())
    );
    assert_eq!(compose("").unwrap(), None);
    assert!(compose_all("  \n# c\n").unwrap().is_empty());
}

#[test]
fn multi_document_stream() {
    let text = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n---\nkind: Service\nmetadata:\n  name: web-svc\n";
    let docs = load_all(text).unwrap();
    assert_eq!(docs.len(), 2);
    assert_eq!(
        docs[0].get("kind").and_then(Value::as_str),
        Some("Deployment")
    );
    assert_eq!(
        docs[1]
            .get("metadata")
            .and_then(|m| m.get("name"))
            .and_then(Value::as_str),
        Some("web-svc")
    );
    let nodes = compose_all(text).unwrap();
    assert_eq!((nodes[0].start.line, nodes[1].start.line), (0, 5));
    // safe_load refuses a second document
    let e = load(text).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Composer);
    assert!(e.to_string().contains("expected a single document"), "{e}");
}

#[test]
fn keys_carry_their_own_line() {
    let k = keys("name: x\nimage:\n  repository: nginx\n\n  tag: '1.25'\nservice:\n  port: 80\n");
    assert_eq!(
        k,
        [
            ("name".into(), 1),
            ("image".into(), 2),
            ("service".into(), 6)
        ]
    );
    let r = root("name: x\nimage:\n  repository: nginx\n\n  tag: '1.25'\n");
    let (_, image) = &r.pairs().unwrap()[1];
    let inner: Vec<_> = image
        .pairs()
        .unwrap()
        .iter()
        .map(|(k, _)| k.start.line + 1)
        .collect();
    assert_eq!(inner, [3, 5]);
}

#[test]
fn on_key_keeps_its_spelling_but_constructs_as_true() {
    let text = "name: CI\non:\n  push:\n    branches: [main]\njobs: {}\n";
    let k = keys(text);
    assert_eq!(k[1], ("on".into(), 2));
    let v = load(text).unwrap();
    assert!(
        v.as_map()
            .unwrap()
            .iter()
            .any(|(k, _)| *k == Value::Bool(true))
    );
    assert!(v.get("on").is_none());
}

#[test]
fn merge_keys_expand_with_explicit_override() {
    let text = "x-base: &base\n  image: app\n  restart: always\nservices:\n  web:\n    <<: *base\n    restart: 'no'\n    ports: ['80:80']\n";
    let r = root(text);
    let (_, services) = &r.pairs().unwrap()[1];
    let (_, web) = &services.pairs().unwrap()[0];
    let flat = web.flatten_mapping().unwrap();
    let names: Vec<_> = flat
        .iter()
        .map(|(k, v)| (k.as_scalar().unwrap(), k.start.line + 1, v.start.line + 1))
        .collect();
    // merged pairs first (marks point at the anchor definition), then the explicit pairs
    assert_eq!(
        names,
        [
            ("image", 2, 2),
            ("restart", 3, 3),
            ("restart", 7, 7),
            ("ports", 8, 8)
        ]
    );
    let v = load(text).unwrap();
    let web = v.get("services").unwrap().get("web").unwrap();
    // dict semantics: first position, last value
    let order: Vec<_> = web
        .as_map()
        .unwrap()
        .iter()
        .map(|(k, _)| k.as_str().unwrap())
        .collect();
    assert_eq!(order, ["image", "restart", "ports"]);
    assert_eq!(web.get("restart"), Some(&Value::Str("no".into())));
}

#[test]
fn merge_sequence_earlier_map_wins() {
    // PyYAML <= 6.0.3 reverses the sequence so the earlier map ends up last in the flattened
    // pairs... and therefore wins; the key node of the winner is *a*'s (line 2).
    let text = "x-a: &a\n  common:\n    from_a: 1\nx-b: &b\n  common:\n    from_b: 2\nservices:\n  web:\n    <<: [*a, *b]\n";
    let v = load(text).unwrap();
    let common = v
        .get("services")
        .unwrap()
        .get("web")
        .unwrap()
        .get("common")
        .unwrap();
    assert_eq!(common.as_map().unwrap().len(), 1);
    assert_eq!(common.get("from_a"), Some(&Value::Int(1)));
    let r = root(text);
    let (_, services) = &r.pairs().unwrap()[2];
    let (_, web) = &services.pairs().unwrap()[0];
    let flat = web.flatten_mapping().unwrap();
    let last = flat
        .iter()
        .rev()
        .find(|(k, _)| k.as_scalar() == Some("common"))
        .unwrap();
    assert_eq!(last.0.start.line + 1, 2);
}

#[test]
fn unsafe_python_tag_is_an_error_not_executed() {
    let text = "danger: !!python/object/apply:os.system ['touch /tmp/x']\n";
    assert!(compose(text).is_ok(), "composing never constructs");
    for r in [load(text), load_permissive(text)] {
        let e = r.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Constructor);
        assert!(
            e.problem.contains("could not determine a constructor"),
            "{e}"
        );
    }
}

#[test]
fn cloudformation_tags_need_the_permissive_loader() {
    let text = "Conditions:\n  IsProd: !Equals [ !Ref Environment, prod ]\nResources:\n  F:\n    Type: !Sub x\n    Props: !Foo {a: 1}\n";
    assert!(load(text).is_err());
    let v = load_permissive(text).unwrap();
    let eq = v.get("Conditions").unwrap().get("IsProd").unwrap();
    assert_eq!(
        eq,
        &Value::Seq(vec![
            Value::Str("Environment".into()),
            Value::Str("prod".into())
        ])
    );
    assert_eq!(
        v.get("Resources").unwrap().get("F").unwrap().get("Type"),
        Some(&Value::Str("x".into()))
    );
    let props = v
        .get("Resources")
        .unwrap()
        .get("F")
        .unwrap()
        .get("Props")
        .unwrap();
    assert_eq!(props.get("a"), Some(&Value::Int(1)));
    // the node keeps the tag
    let r = root(text);
    let (_, cond) = &r.pairs().unwrap()[0];
    let (_, is_prod) = &cond.pairs().unwrap()[0];
    assert_eq!(is_prod.tag, "!Equals");
    // a tag: URI that is not a `!` tag stays an error even permissively
    assert!(load_permissive("a: !<tag:example.com,2000:t> x\n").is_err());
}

#[test]
fn run_block_scalar_style_and_line() {
    // graphify offsets `run: |` bodies by the scalar's start line + 1 for block styles.
    let text =
        "steps:\n  - run: |\n      echo a\n      echo b\n  - run: >\n      x\n  - run: plain\n";
    let r = root(text);
    let (_, steps) = &r.pairs().unwrap()[0];
    let runs: Vec<_> = steps
        .items()
        .unwrap()
        .iter()
        .map(|s| {
            let (_, v) = &s.pairs().unwrap()[0];
            (
                v.style().unwrap(),
                v.start.line,
                v.as_scalar().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        runs,
        [
            (ScalarStyle::Literal, 1, "echo a\necho b\n".to_string()),
            (ScalarStyle::Folded, 4, "x\n".to_string()),
            (ScalarStyle::Plain, 6, "plain".to_string()),
        ]
    );
}

#[test]
fn str_tag_check_matches_scalar_str() {
    let r = root("a: 'x'\nb: 1\nc: yes\nd: !!str 1\ne: !foo x\n");
    let tags: Vec<_> = r.pairs().unwrap().iter().map(|(_, v)| v.is_str()).collect();
    assert_eq!(tags, [true, false, false, true, false]);
}

#[test]
fn unsupported_or_deliberate_differences() {
    // lone surrogate escapes cannot be a Rust String
    assert!(compose("\"\\ud800\"\n").is_err());
    // recursive aliases are an error (PyYAML builds a cyclic structure)
    let e = compose("&a [*a]\n").unwrap_err();
    assert!(e.problem.contains("recursive"), "{e}");
    // nesting limit (deep inputs need more than a 2 MiB test thread's stack in debug builds)
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let deep = format!("{}x{}", "[".repeat(1000), "]".repeat(1000));
            assert!(compose(&deep).is_err());
            let blocks: String = (0..1000)
                .map(|i| format!("{}- \n", " ".repeat(i)))
                .collect();
            assert!(compose(&blocks).is_err());
            let ok = format!("{}x{}", "[".repeat(100), "]".repeat(100));
            assert!(load(&ok).is_ok());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn error_positions() {
    let e = compose("a: [1, 2\nb: 3\n").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Parser);
    assert!(e.problem_mark.is_some() && e.context_mark.is_some());
    assert_eq!(compose("a:\tb\n").unwrap_err().kind, ErrorKind::Scanner);
    assert_eq!(compose("a: \x07\n").unwrap_err().kind, ErrorKind::Reader);
}

#[test]
fn values() {
    let v = load("i: [0x1f, 0b11, 017, 1_000, 1:30, -5]\nf: [1.5, .inf, -.inf, 1:30.5]\nb: [yes, No, on, OFF]\nn: [~, null, '']\n").unwrap();
    assert_eq!(
        v.get("i").unwrap(),
        &Value::Seq(
            vec![31, 3, 15, 1000, 90, -5]
                .into_iter()
                .map(Value::Int)
                .collect()
        )
    );
    let f = v.get("f").unwrap().as_seq().unwrap();
    assert_eq!(f[0], Value::Float(1.5));
    assert_eq!(f[1], Value::Float(f64::INFINITY));
    assert_eq!(f[3], Value::Float(90.5));
    assert_eq!(
        v.get("b").unwrap(),
        &Value::Seq([true, false, true, false].map(Value::Bool).to_vec())
    );
    assert_eq!(v.get("n").unwrap().as_seq().unwrap()[0], Value::Null);
    assert_eq!(
        v.get("n").unwrap().as_seq().unwrap()[2],
        Value::Str(String::new())
    );
    // PyYAML is YAML 1.1: no 0o prefix, exponent needs a sign
    let v = load("[0o17, 1e3, 1.0e3, 1.0e+3]\n").unwrap();
    assert_eq!(
        v,
        Value::Seq(vec![
            Value::Str("0o17".into()),
            Value::Str("1e3".into()),
            Value::Str("1.0e3".into()),
            Value::Float(1000.0)
        ])
    );
    assert_eq!(
        load("12345678901234567890\n").unwrap(),
        Value::BigInt("12345678901234567890".into())
    );
}

#[test]
fn alias_chain_depth_is_bounded() {
    // Each link nests 120 levels and aliases the previous anchor: the node graph gets
    // arbitrarily deep although each nesting is under the composer's limit.
    let mut doc = String::new();
    for i in 0..2000 {
        let inner = if i == 0 {
            "x".to_string()
        } else {
            format!("*a{}", i - 1)
        };
        doc += &format!(
            "a{i}: &a{i} {}{inner}{}\n",
            "[".repeat(120),
            "]".repeat(120)
        );
    }
    assert!(compose_all(&doc).is_err());
    assert!(load_all(&doc).is_err());
    doc += "--- [";
    assert!(compose_all(&doc).is_err());
}

#[test]
fn billion_laughs_is_rejected() {
    let mut doc = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
    for i in 1..7 {
        let p = format!("*a{}", i - 1);
        let items = vec![p; 10].join(", ");
        doc += &format!("a{i}: &a{i} [{items}]\n");
    }
    assert!(load(&doc).is_err());
    // modest reuse still works
    let ok = load("a: &x {k: 1}\nb: *x\nc: *x\n").unwrap();
    assert_eq!(ok.get("c").unwrap().get("k"), Some(&Value::Int(1)));
}

#[test]
fn radix_ints_beyond_i64() {
    let v = |t: &str| {
        load(&format!("v: {t}\n"))
            .unwrap()
            .get("v")
            .unwrap()
            .clone()
    };
    assert_eq!(
        v("0xFFFFFFFFFFFFFFFF"),
        Value::BigInt("18446744073709551615".into())
    );
    assert_eq!(v("-0x8000000000000000"), Value::Int(i64::MIN));
    assert_eq!(
        v("-0x8000000000000001"),
        Value::BigInt("-9223372036854775809".into())
    );
    assert_eq!(v("-9223372036854775808"), Value::Int(i64::MIN));
    assert_eq!(
        v(&format!("0b1{}", "0".repeat(64))),
        Value::BigInt("18446744073709551616".into())
    );
    assert_eq!(
        v("01777777777777777777777"),
        Value::BigInt("18446744073709551615".into())
    );
    assert_eq!(v("0x1F"), Value::Int(31));
}

#[test]
fn merge_chain_flatten_is_bounded() {
    // Each level merges the previous anchor twice: 2^40 pairs if expanded naively.
    let mut doc = String::from("a0: &a0 {x: 1}\n");
    for i in 1..40 {
        doc += &format!("a{i}: &a{i} {{<<: [*a{}, *a{}]}}\n", i - 1, i - 1);
    }
    doc += "z: {<<: *a39}\n";
    let r = root(&doc);
    assert!(r.flatten_mapping().is_ok());
    let z = &r.pairs().unwrap().last().unwrap().1;
    assert!(z.flatten_mapping().is_err());
    assert!(load(&doc).is_err());
}

#[test]
fn sexagesimal_int_beyond_i64() {
    let v = |t: &str| {
        load(&format!("v: {t}\n"))
            .unwrap()
            .get("v")
            .unwrap()
            .clone()
    };
    assert_eq!(
        v("1:00:00:00:00:00:00:00:00:00:00:00"),
        Value::BigInt("36279705600000000000".into())
    );
    assert_eq!(
        v("-1:00:00:00:00:00:00:00:00:00:00:00"),
        Value::BigInt("-36279705600000000000".into())
    );
    assert_eq!(v("1:30"), Value::Int(90));
    assert_eq!(v("1:30:45"), Value::Int(5445));
    assert_eq!(v("1_0:30"), Value::Int(630));
    assert_eq!(
        v("123456789012345678901234:59:59"),
        Value::BigInt("444444440444444444044445999".into())
    );
    assert_eq!(v("!!int \" 12\""), Value::Int(12));
    assert_eq!(v("1:0:0"), Value::Int(3600));
    assert_eq!(
        v("123456789012345678901234:30"),
        Value::BigInt("7407407340740740734074070".into())
    );
}

#[test]
#[allow(clippy::type_complexity)]
fn nesting_limit_never_exceeds_pyyaml() {
    // PyYAML 6.0.3 on CPython 3.15 called at the top of the stack (recursion limit 1000) accepts
    // at most flow seq 493, flow map 492, block map 490, block seq 491 levels (measured; it is
    // lower when called from deeper frames). Each case is `(input, levels accepted here,
    // PyYAML's top-level limit)`; one more level must be rejected. Debug builds need ~6 MiB of
    // stack at the limit (release ~1 MiB), more than a 2 MiB test thread, hence the explicit
    // thread.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let flow = |n: usize| format!("{}x{}", "[".repeat(n), "]".repeat(n));
            let map = |n: usize| format!("{}x{}", "{a: ".repeat(n), "}".repeat(n));
            let block = |n: usize| -> String {
                (0..n)
                    .map(|i| format!("{}a:\n", " ".repeat(i)))
                    .collect::<String>()
                    + &" ".repeat(n)
                    + "a: 1\n"
            };
            let seq = |n: usize| "- ".repeat(n) + "1\n";
            let cases: [(&dyn Fn(usize) -> String, usize, usize); 4] = [
                (&flow, 490, 493),
                (&map, 490, 492),
                (&block, 489, 490),
                (&seq, 490, 491),
            ];
            for (gen_, ours, pyyaml) in cases {
                assert!(ours <= pyyaml);
                assert!(load(&gen_(ours)).is_ok(), "{ours} accepted");
                assert!(load(&gen_(ours + 1)).is_err(), "{} rejected", ours + 1);
            }
            assert!(compose(&flow(450)).is_ok());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn bang_tag_resolves_with_trailing_newline() {
    let tag = |t: &str| root(t).items().unwrap()[0].tag.to_string();
    assert_eq!(tag("- ! |\n  123\n"), "tag:yaml.org,2002:int");
    assert_eq!(tag("- ! >\n  1.5\n"), "tag:yaml.org,2002:float");
    assert_eq!(tag("- ! |\n  2001-12-14\n"), "tag:yaml.org,2002:timestamp");
    assert_eq!(tag("- ! |+\n  123\n\n\n"), "tag:yaml.org,2002:str");
    assert_eq!(tag("- ! |\n  abc\n"), "tag:yaml.org,2002:str");
    assert_eq!(
        load("- ! |\n  123\n").unwrap(),
        Value::Seq(vec![Value::Int(123)])
    );
    assert_eq!(load("!!int |\n  12\n").unwrap(), Value::Int(12));
    assert_eq!(load("!!float |\n  1.5\n").unwrap(), Value::Float(1.5));
}

#[test]
fn timestamp_keys_compare_by_utc_instant() {
    let m = load("2001-12-14t21:59:43-05:00: a\n2001-12-15t02:59:43Z: b\n").unwrap();
    assert_eq!(m.as_map().unwrap().len(), 1);
    assert_eq!(m.as_map().unwrap()[0].1, Value::Str("b".into()));
    // naive and aware stay distinct, as do dates
    let m = load("2001-12-15t02:59:43: a\n2001-12-15t02:59:43Z: b\n2001-12-15: c\n").unwrap();
    assert_eq!(m.as_map().unwrap().len(), 3);
}

#[test]
fn repeated_keys_in_small_and_large_maps() {
    // Maps of up to 8 pairs and larger ones deduplicate differently; both follow `dict`.
    for filler in [0, 20] {
        let pad: String = (0..filler).map(|i| format!("p{i}: 0\n")).collect();
        let v = load(&format!(
            "a: 1\n1: x\n'1': s\n1.0: y\ntrue: z\n.nan: 1\n.NaN: 2\na: 2\n{pad}"
        ))
        .unwrap();
        let m = v.as_map().unwrap();
        assert_eq!(m.len(), 4 + filler);
        assert_eq!(m[0], (Value::Str("a".into()), Value::Int(2)));
        assert_eq!(m[1], (Value::Int(1), Value::Str("z".into())));
        assert_eq!(m[2], (Value::Str("1".into()), Value::Str("s".into())));
        assert_eq!(m[3].1, Value::Int(2));
        let err = load(&format!("{pad}? [a]\n: 1\n")).unwrap_err();
        assert_eq!(err.problem, "found unhashable key");
    }
}

#[test]
fn merge_work_is_bounded_across_aliased_maps() {
    // Each `*b` merges 50 empty maps: no pairs come out, but every copy repeats the work.
    let doc = format!(
        "- &b {{<<: [{}]}}\n- &m {{<<: [{}]}}\n- [{}]\n",
        vec!["{}"; 50].join(","),
        vec!["*b"; 30].join(","),
        vec!["*m"; 1000].join(",")
    );
    let e = load(&doc).unwrap_err();
    assert!(e.problem.contains("expansion too large"), "{e}");
}

#[test]
fn value_key_lookup_is_charged_to_the_alias_budget() {
    // `!!str {..., =: x}` is read through its `=` key, here the last of 1000 pairs ...
    let last = format!("- &m !!str {{{}, =: x}}\n", vec!["a"; 1000].join(","));
    // ... and here the first one, through 400 levels.
    let mut chain = String::from("- &c0 x\n");
    for i in 1..400 {
        chain += &format!("- &c{i} !!str {{=: *c{}}}\n", i - 1);
    }
    for (doc, alias) in [(last, "*m"), (chain, "*c399")] {
        let e = load(&format!("{doc}- [{}]\n", vec![alias; 2000].join(","))).unwrap_err();
        assert!(e.problem.contains("expansion too large"), "{e}");
    }
}

#[test]
fn aliased_scalar_text_does_not_multiply() {
    fn text(v: &Value) -> usize {
        match v {
            Value::Str(s) | Value::BigInt(s) => s.len(),
            Value::Bytes(b) => b.len(),
            Value::Seq(v) => v.iter().map(text).sum(),
            _ => 0,
        }
    }
    for scalar in [
        "x".repeat(200_000),
        format!("0x{}", "f".repeat(100_000)),
        format!("!!binary {}", "A".repeat(200_000)),
    ] {
        let doc = format!("- &s {scalar}\n- [{}]\n", vec!["*s"; 1000].join(","));
        // Refusing the document is fine too.
        if let Ok(v) = load(&doc) {
            let (got, max) = (text(&v), (64 << 20) + 32 * doc.len());
            assert!(got <= max, "{got} bytes from a {} byte document", doc.len());
        }
    }
    // 40 MB in each document: the spare bytes are for the whole stream.
    let doc = format!(
        "---\n- &s {}\n- [{}]\n",
        "x".repeat(200_000),
        vec!["*s"; 200].join(",")
    );
    assert_eq!(load_all(&doc).unwrap().len(), 1);
    for load_all in [load_all, load_all_permissive] {
        let e = load_all(&doc.repeat(3)).unwrap_err();
        assert!(e.problem.contains("expansion too large"), "{e}");
    }
}

#[test]
fn long_text_with_many_aliases_loads() {
    // Such as one CA bundle in every ConfigMap of a file.
    for (size, uses) in [(10_000, 300), (220_000, 100)] {
        let text = format!("{}\n", "x".repeat(size));
        let mut doc = format!("t: &t |\n  {text}");
        for i in 0..uses {
            doc += &format!("svc{i}: {{ca: *t}}\n");
        }
        let v = load(&doc).unwrap();
        let m = v.as_map().unwrap();
        assert_eq!(m.len(), uses + 1);
        assert_eq!(m[uses].1.as_map().unwrap()[0].1.as_str(), Some(&*text));
    }
}

#[test]
fn value_key_text_is_not_copied_per_merge() {
    let doc = format!(
        "- &m {{? !!value \"{}\" : 1}}\n- {{<<: [{}]}}\n",
        "x".repeat(20_000),
        vec!["*m"; 500].join(",")
    );
    if let Ok(pairs) = root(&doc).items().unwrap()[1].flatten_mapping() {
        // Key nodes may be shared; count each one once.
        let keys: std::collections::HashMap<_, _> = pairs
            .iter()
            .map(|(k, _)| (std::rc::Rc::as_ptr(k), k.as_scalar().unwrap().len()))
            .collect();
        let (got, max) = (keys.values().sum::<usize>(), 64 * doc.len());
        assert!(got <= max, "{got} bytes from a {} byte document", doc.len());
    }
}

#[test]
fn tag_prefix_does_not_multiply() {
    let doc = format!(
        "%TAG !a! {}\n---\n{}",
        "x".repeat(20_000),
        "- !a!x\n".repeat(1000)
    );
    if let Ok(Some(r)) = compose(&doc) {
        let got: usize = r.items().unwrap().iter().map(|n| n.tag.len()).sum();
        assert!(
            got <= 64 * doc.len(),
            "{got} tag bytes from a {} byte document",
            doc.len()
        );
    }
}

#[test]
fn long_integers_convert_exactly() {
    // Digit by digit, to check the conversion in halves.
    fn sum(digits: &[u32], base: u32) -> String {
        const TEN9: u64 = 1_000_000_000;
        let mut dec = vec![0u64];
        for &d in digits {
            let mut carry = d as u64;
            for x in dec.iter_mut() {
                carry += *x * base as u64;
                *x = carry % TEN9;
                carry /= TEN9;
            }
            if carry > 0 {
                dec.push(carry);
            }
        }
        let text: String = dec.iter().rev().map(|d| format!("{d:09}")).collect();
        text.trim_start_matches('0').to_string()
    }
    let mut seed = 1u32;
    // Base 60 is split over 2048 digits, base 16 over 7 times as many.
    for n in [
        2, 9, 10, 11, 12, 16, 17, 32, 33, 449, 2048, 2049, 3073, 4097, 14_400,
    ] {
        for (base, prefix, sep) in [(16, "0x", ""), (8, "0", ""), (2, "0b", ""), (60, "", ":")] {
            for top in [true, false] {
                if n == 14_400 && (base != 16 || top) {
                    continue;
                }
                let digits: Vec<u32> = (0..n)
                    .map(|i| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let d = if top { base - 1 } else { (seed >> 16) % base };
                        if i == 0 { d.max(1) } else { d }
                    })
                    .collect();
                let text: Vec<String> = digits
                    .iter()
                    .map(|d| {
                        if base == 60 {
                            d.to_string()
                        } else {
                            format!("{d:x}")
                        }
                    })
                    .collect();
                let got = match load(&format!("!!int {prefix}{}", text.join(sep))).unwrap() {
                    Value::BigInt(s) => s,
                    Value::Int(i) => i.to_string(),
                    v => panic!("{v:?}"),
                };
                assert_eq!(got, sum(&digits, base), "{n} digits in base {base}");
            }
        }
    }
    let hex = format!("0x{}", "f".repeat(2500));
    let v = load(&format!("[&a {hex}, *a, !!int {{=: *a}}, {hex}]")).unwrap();
    let v = v.as_seq().unwrap();
    assert!(v.iter().all(|i| *i == v[0]) && matches!(v[0], Value::BigInt(_)));
}

#[test]
fn aliased_long_numbers_convert_once() {
    // The same text as an integer and as a float.
    let text = vec!["1"; 20].join(":");
    let v = load(&format!(
        "[&a !!int {text}, !!float {{=: *a}}, *a, !!int {{=: *a}}, !!float {{=: *a}}]"
    ))
    .unwrap();
    let v = v.as_seq().unwrap();
    assert!(matches!(v[0], Value::BigInt(_)) && matches!(v[1], Value::Float(_)));
    assert!(v[2] == v[0] && v[3] == v[0] && v[4] == v[1]);

    // Converting these costs far more than reading an alias.
    for number in [
        format!("0x{}", "f".repeat(990)),
        vec!["1"; 490].join(":"),
        format!("{}.5", vec!["1"; 160].join(":")),
    ] {
        let doc = format!("- &f {number}\n- [{}]\n", vec!["*f"; 1000].join(","));
        let once = format!("- {number}\n- [{}]\n", vec!["a"; 1000].join(","));
        let (aliased, once) = (time(&doc), time(&once));
        assert!(aliased < once * 10, "{aliased:?} against {once:?}");
    }
}

/// The best of two runs of `load`.
fn time(doc: &str) -> std::time::Duration {
    (0..2)
        .map(|_| {
            let t = std::time::Instant::now();
            let _ = load(doc);
            t.elapsed()
        })
        .min()
        .unwrap()
}

#[test]
fn long_integers_do_not_take_quadratic_time() {
    // The same number of digits in one integer and in 20.
    for (prefix, digits) in [("0x", "ffffffffff"), ("1", ":1:1")] {
        let int = |n: usize| format!("- {prefix}{}\n", digits.repeat(n));
        let (one, many) = (time(&int(10_000)), time(&int(500).repeat(20)));
        assert!(one < many * 12, "{prefix}: {one:?} against {many:?}");
    }
}

/// 40 levels, each using the previous one twice: 2^40 paths through 81 nodes.
fn alias_dag() -> std::rc::Rc<Node> {
    let mut doc = String::from("- &a0 x\n");
    for i in 1..=40 {
        doc += &format!("- &a{i} [*a{}, *a{}]\n", i - 1, i - 1);
    }
    root(&doc)
}

#[test]
fn node_debug_output_is_bounded_with_shared_aliases() {
    struct Limit(usize);
    impl std::fmt::Write for Limit {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0 = self.0.checked_sub(s.len()).ok_or(std::fmt::Error)?;
            Ok(())
        }
    }
    let r = std::fmt::write(&mut Limit(10 << 20), format_args!("{:?}", alias_dag()));
    assert!(r.is_ok(), "more than 10 MiB from a 1 KB document");
}

#[test]
fn node_debug_and_equality_see_the_whole_tree() {
    let a = root("- &k {x: 'y'}\n- *k\n");
    let NodeKind::Sequence { items, .. } = &a.kind else {
        panic!("{a:?}")
    };
    let text = format!("{:?}", items[0]);
    assert!(text.starts_with(
        "Node { tag: \"tag:yaml.org,2002:map\", kind: Mapping { pairs: [(Node { tag: \
         \"tag:yaml.org,2002:str\", kind: Scalar { value: \"x\", style: Plain }, start: Mark {"
    ));
    // The alias is printed as a reference to the anchored node.
    let alias = format!("Node {{ start: {:?}, .. }}", items[0].start);
    assert!(format!("{a:?}").contains(&format!("[{text}, {alias}]")));

    assert_eq!(a, root("- &k {x: 'y'}\n- *k\n"));
    assert_ne!(a, root("- &k {x: 'z'}\n- *k\n"));
    assert_ne!(a, root("- &k {x: \"y\"}\n- *k\n"));
    assert_ne!(a, root("- &k {x: 'y'}\n- k\n"));
    assert_ne!(a, root("- &k ['x', y]\n- *k\n"));
}

#[test]
fn node_equality_terminates_with_shared_aliases() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(alias_dag() == alias_dag()));
    let equal = rx.recv_timeout(std::time::Duration::from_secs(10));
    assert_eq!(equal, Ok(true));
}

#[test]
fn large_integral_float_keys_equal_integer_keys() {
    for (int, float) in [
        ("18446744073709551616", "1.8446744073709551616e+19"),
        ("-18446744073709551616", "-1.8446744073709551616e+19"),
        ("9223372036854774784", "9.223372036854774784e+18"),
        ("9223372036854775808", "9.223372036854775808e+18"),
    ] {
        for pad in ["", ", a, b, c, d, e, f, g, h"] {
            let v = load(&format!("{{{int}: first, {float}: last{pad}}}")).unwrap();
            let m = v.as_map().unwrap();
            assert_eq!(m[0].1, Value::Str("last".into()), "{int} and {float}");
            assert!(m.iter().all(|(k, _)| !matches!(k, Value::Float(_))));
        }
    }
}
