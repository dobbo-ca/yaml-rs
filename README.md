# yaml-rs

A pure-Rust YAML 1.1 parser that reproduces the slice of [PyYAML](https://pyyaml.org/) that
[graphify](https://github.com/safishamsi/graphify)'s YAML extractor uses, so
[graphify-rs](https://github.com/dobbo-ca/graphify-rs) can port it without changing results.

No dependencies, no `unsafe`, no C. MIT licensed.

It is a port of PyYAML's `Reader`/`Scanner`/`Parser`/`Composer`/`Resolver`/`SafeConstructor`
rather than a new design, so quirks (YAML 1.1 booleans, `on` as `true`, exponent floats needing a
sign, tab errors, ...) match. Behaviour is checked against PyYAML 6.0.3 on 4,400+ inputs (see
[Testing](#testing)).

## API

Two layers, named after the PyYAML functions they mirror.

```rust
use yaml_rs::{compose_all, load_all_permissive, NodeKind, ScalarStyle, Value};

let text = "on:\n  push: {}\njobs:\n  b:\n    steps:\n      - run: |\n          echo hi\n";

// Node tree: resolved tags, marks (0-based line/column/char index), styles.
// = yaml.compose_all(text, Loader=yaml.SafeLoader)
for doc in compose_all(text)? {
    let (key, _) = &doc.pairs().unwrap()[0];
    assert_eq!(key.as_scalar(), Some("on"));      // keys as written ...
    assert_eq!(key.tag, "tag:yaml.org,2002:bool"); // ... even though YAML 1.1 resolves them to bool
    assert_eq!(key.start.line, 0);
}

// Values: = yaml.load_all(text, Loader=<SafeLoader that accepts any unknown !tag>)
let docs = load_all_permissive(text)?;
assert!(docs[0].as_map().unwrap().iter().any(|(k, _)| *k == Value::Bool(true)));
# Ok::<(), yaml_rs::Error>(())
```

| function | PyYAML |
| --- | --- |
| `compose_all(&str) -> Vec<Rc<Node>>` | `yaml.compose_all` |
| `compose(&str) -> Option<Rc<Node>>` | `yaml.compose` (errors on a second document) |
| `load_all` / `load` | `yaml.safe_load_all` / `yaml.safe_load` |
| `load_all_permissive` / `load_permissive` | `yaml.load_all(..., Loader=PermissiveSafeLoader)`: graphify's `SafeLoader` subclass with `add_multi_constructor("!", ...)`, so `!Ref`, `!Sub`, ... are built as if untagged. `!!python/...` still fails |
| `Node::to_value` / `to_value_permissive` | construct one node |
| `Node::flatten_mapping` | `SafeConstructor.flatten_mapping` (non-mutating): `<<` merges expanded, merged pairs first |

`Node` has `tag`, `kind` (`Scalar { value, style }`, `Sequence { items, flow }`,
`Mapping { pairs, flow }`), `start` and `end` (`Mark { index, line, column }`, all 0-based, in
characters), plus small accessors (`as_scalar`, `pairs`, `items`, `style`, `is_str`). An alias
yields the same `Rc<Node>` as its anchor, so marks point at the anchored definition (this is what
makes a merged key report the line of the anchor, as in graphify).

`Error` carries PyYAML's shape (`kind`, `context`, `context_mark`, `problem`, `problem_mark`) and
a `Display` like `could not find expected ':' (line 3, column 1)`.

`Value` is `Null | Bool | Int(i64) | BigInt(String) | Float | Str | Bytes | Timestamp | Seq |
Map(Vec<(Value, Value)>) | Set`. `Map` has `dict` semantics: insertion order, a repeated key keeps
its first position and takes the last value, and `1`, `1.0`, `true` are the same key.

## PyYAML behaviour graphify relies on (and this crate provides)

From `graphify/extractors/yaml_config.py`, `manifest_ingest.py` and `extractors/markdown.py`:

* `yaml.load_all(text, Loader=PermissiveSafeLoader)` and `yaml.compose_all(text, Loader=SafeLoader)`
  over the same text, zipped by document index: multi-document streams, `!tag`s of any shape
  built as plain scalar/sequence/mapping, `!!python/...` raising instead of executing.
* Compose-level node inspection: `ScalarNode` / `SequenceNode` / `MappingNode`, `node.tag` (the
  `tag:yaml.org,2002:str` / `:merge` checks), `node.value`, `node.style` (`|` and `>` shift the
  line offset of `run:` bodies), `start_mark.line` for every key and document.
* Merge keys `<<` (single map, sequence of maps with the earlier map winning, explicit keys
  overriding) and repeated keys (first position, last value and line).
* YAML 1.1 scalar resolution on the constructed side (`on` is `True`, `version: 1.0` is a float,
  `1.2.3` is a string).
* `yaml.safe_load(text)` for `apm.yml` and markdown frontmatter, with any parse error as an
  exception.
* PyYAML's input handling: a leading BOM is skipped, non-printable characters are a reader
  error, `\r\n`, `\r`, NEL, LS and PS are line breaks.

## Supported

* Block and flow styles; compact nested sequences and mappings; indentless sequences; explicit
  keys (`? k : v`), including complex keys; single-pair mappings inside flow sequences.
* Plain, single-quoted and double-quoted scalars with PyYAML's folding rules; all double-quoted
  escapes (`\0 \a \b \t \n \v \f \r \e \  \" \/ \\ \N \_ \L \P \xNN \uNNNN \UNNNNNNNN`, escaped
  line breaks).
* Block scalars `|` and `>` with chomping (`-`, `+`), indentation indicators, comments on the
  header line, keep/strip/clip semantics.
* Comments, `---` / `...` markers, multi-document streams, `%YAML` (any `1.x`) and `%TAG`
  directives, unknown directives ignored.
* Anchors and aliases (anchors are per document; a duplicate anchor name is an error, as in
  PyYAML), merge keys `<<` (also `!!merge`), `=` keys.
* Tags: `!`, `!!`, `!handle!suffix`, `!<verbatim>`, `%TAG` handles, URI escapes.
* Implicit resolution exactly as PyYAML's `Resolver`:
  * `bool`: `yes/Yes/YES/no/.../true/.../false/.../on/.../off/...` (the case variants PyYAML lists)
  * `int`: decimal, `_` separators, `0b101`, `0x1F`, leading-zero octal (`017`; **not** `0o17`),
    sexagesimal (`1:30`, `190:20:30`), arbitrary size (`BigInt` beyond `i64`; hex/binary/octal of any length). Decimal text, leading
    zeros included and each sexagesimal part counted separately, is limited to 4300 digits, as
    CPython's `sys.int_max_str_digits`
  * `float`: needs a dot (`1.`, `.5`, `1.5`); an exponent needs a sign (`1.5e+3`; `1e3` and
    `1.5e3` are strings); `.inf`, `-.inf`, `.nan`; sexagesimal floats
    (an error past about 174 parts, where `60^k` no longer fits a float, as Python's `OverflowError`)
  * `null`: `~`, `null`, `Null`, `NULL`, empty
  * `timestamp`: `2001-12-14`, `2001-12-14t21:59:43.10-05:00`, `2001-12-14 21:59:43.10 -5`, ...
    (dates are validated; an impossible date is an error, as in Python)
  * `merge` (`<<`) and `value` (`=`, an error as a plain value, like PyYAML)
    * Difference: PyYAML's `flatten_mapping` retags a `=` key node to `str` in place, so the same
      node reached by an alias elsewhere (`? &a =\n: *a`) also loads as `"="`. `flatten_mapping` here does
      not change nodes, so such an aliased `=` value is an error.
* `SafeConstructor` types for explicit tags: `!!str !!int !!float !!bool !!null !!timestamp
  !!binary !!seq !!map !!set !!omap !!pairs`.
* Node marks (`index`, `line`, `column` for both ends of every node) identical to PyYAML.
* A nesting limit: 489 levels of block mappings, 490 of flow sequences, flow mappings or block
  sequences are accepted; deeper input is an error. This never exceeds what PyYAML 6.0.3 accepts
  on CPython 3.15 when `safe_load` is called at the top of the stack (490 to 493, from its
  recursion limit of 1000). PyYAML's own limit drops by one level for every Python frame above
  the call, so a caller deeper in the stack sees a lower limit than this crate's fixed one.
  Parsing recurses, so at the limit it needs about 1 MiB of stack in a release build and up to
  about 6 MiB in a debug build; a 2 MiB thread can overflow in a debug build on input nested
  more than about 250 levels.

## Not supported / known differences

* Only what `SafeLoader` does. No `!!python/*` constructors, no `yaml.load` with the full loader,
  no dumping/emitting, no streaming events/tokens API, no round-tripping of comments.
* **YAML 1.2 is not a goal**: `0o17`, `1e3`, `yes`/`no`/`on`/`off` booleans etc. follow 1.1 like
  PyYAML. `%YAML 1.2` is accepted (as in PyYAML) but changes nothing.
* **Recursive aliases** (`&a [*a]`) are an error here; PyYAML builds a cyclic Python object.
* **Lone surrogate escapes** (`"\ud800"`) are an error; Python tolerates them in `str`.
* **Merge order is PyYAML 6.0.3's.** PyYAML 6.0.4 changed `<<: [*a, *b]` so the *later* map
  wins; this crate (and graphify's own tests) use the earlier-wins behaviour of 6.0.3 and
  before, which matches the YAML merge spec.
* Aliased nodes are shared in the node tree but copied when constructing a `Value` (PyYAML
  shares the Python object). To stop "billion laughs" documents, construction fails with
  "alias expansion too large" past 32x the number of distinct nodes (+1024), or past 32x the bytes
  of scalar text (+64 per node that the first limit allows); the nesting limit also counts through
  aliases. Merge keys are bounded by the same number of pairs ("merge expansion too large"), once
  for all the mappings of a document, and per call in `flatten_mapping`.
* A `%TAG` prefix is copied into every tag that uses it. Past 32x the size of the input (+1 MiB)
  these copies are an error ("tag prefix expansion too large"); PyYAML has no limit.
* `!!int`/`!!float` follow Python's `int()`/`float()` (surrounding whitespace, signs, `inf`,
  `nan`) except that non-ASCII Unicode digits are refused.
* Malformed explicit-tag scalars where Python's `int()`/`base64` are lenient in odd ways
  (`!!binary` with data after the padding) may differ.
* Input is `&str` (valid UTF-8); decoding bytes (graphify decodes with `errors="ignore"`) is the
  caller's job. Marks count `char`s, like Python string indexes.
* Not tuned for speed yet: the scanner works on a `Vec<char>` and allocates per token.

## Testing

`cargo test` runs:

* `tests/golden.rs`: ~4,400 inputs whose PyYAML 6.0.3 output (node tree with tags, styles and
  marks, constructed values, permissive values, or "error") is stored in `tests/golden.txt`.
  Inputs come from `tests/corpus.py` (resolver tables for every scalar type, every feature
  above, PyYAML-style error cases, the YAML 1.1 spec's constructs) and from every multi-line
  string in graphify 0.9.126's `tests/` that looks like YAML (workflows, compose files, k8s,
  CloudFormation, apm manifests, frontmatter).
* `tests/api.rs`: the behaviours from graphify's `tests/test_yaml_extraction.py` expressed
  against this API, plus the documented differences.

Regenerate the golden file (needs `pip install pyyaml==6.0.3`):

```sh
UPSTREAM_TESTS=/path/to/graphifyy-0.9.126/tests python tests/gen_golden.py
```

`cargo run --example canon -- <files or dirs>` prints the same canonical dump the golden test
compares, for differential fuzzing against `tests/canon.py` (random mutations of the corpus:
over 100,000 mutated inputs differed only in the documented cases above).
