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
    // nesting limit
    let deep = format!("{}x{}", "[".repeat(1000), "]".repeat(1000));
    assert!(compose(&deep).is_err());
    let blocks: String = (0..1000)
        .map(|i| format!("{}- \n", " ".repeat(i)))
        .collect();
    assert!(compose(&blocks).is_err());
    let ok = format!("{}x{}", "[".repeat(100), "]".repeat(100));
    assert!(load(&ok).is_ok());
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
