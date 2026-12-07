//! Parser + composer: a recursive-descent port of PyYAML's `Parser` state machine and `Composer`,
//! producing a [`Node`] tree directly (no event stream).

use crate::error::{Error, ErrorKind, Mark, Res};
use crate::node::*;
use crate::resolve::resolve_plain;
use crate::scanner::{Payload, Scanner, T, Token};
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

/// Deeper nesting is an error. At this limit the crate accepts 489..490 levels depending on the
/// construct, never more than PyYAML 6.0.3 on CPython 3.15 does at the top of the stack
/// (490..493). Parsing recurses: ~1 MiB of stack at the limit in release, ~6 MiB in debug.
const MAX_DEPTH: usize = 491;

/// Hashes a node address with one multiply (SipHash is wasted on pointer keys).
#[derive(Default)]
struct PtrHasher(u64);
impl Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    fn write_usize(&mut self, n: usize) {
        self.0 = (n as u64 >> 4).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

struct Anchor {
    start: Mark,
    /// `None` while the anchored collection is still being composed (a recursive alias).
    node: Option<Rc<Node>>,
}

pub(crate) struct Composer {
    sc: Scanner,
    handles: HashMap<String, String>,
    anchors: HashMap<String, Anchor>,
    /// Subtree height of each collection (aliases included), keyed by node address.
    heights: HashMap<*const Node, usize, BuildHasherDefault<PtrHasher>>,
}

fn perr(ctx: Option<&str>, cm: Option<Mark>, problem: impl Into<String>, at: Mark) -> Box<Error> {
    Box::new(Error::new(ErrorKind::Parser, ctx, cm, problem, Some(at)))
}

fn cerr(ctx: Option<&str>, cm: Option<Mark>, problem: impl Into<String>, at: Mark) -> Box<Error> {
    Box::new(Error::new(ErrorKind::Composer, ctx, cm, problem, Some(at)))
}

/// `compose_all`: every document of the stream.
pub(crate) fn compose_all(text: &str) -> Res<Vec<Rc<Node>>> {
    let mut c = Composer::new(text)?;
    let mut docs = Vec::new();
    let mut first = true;
    while let Some((_, explicit)) = c.begin_document(first)? {
        first = false;
        docs.push(c.document_body(explicit)?);
    }
    Ok(docs)
}

/// `compose`: the single document of the stream, `None` for an empty stream.
pub(crate) fn compose(text: &str) -> Res<Option<Rc<Node>>> {
    let mut c = Composer::new(text)?;
    let Some((_, explicit)) = c.begin_document(true)? else {
        return Ok(None);
    };
    let doc = c.document_body(explicit)?;
    if let Some((second, _)) = c.begin_document(false)? {
        return Err(cerr(
            Some("expected a single document in the stream"),
            Some(doc.start),
            "but found another document",
            second,
        ));
    }
    Ok(Some(doc))
}

impl Composer {
    fn new(text: &str) -> Res<Composer> {
        let mut sc = Scanner::new(text)?;
        sc.get_token()?; // stream start
        Ok(Composer {
            sc,
            handles: HashMap::new(),
            anchors: HashMap::new(),
            heights: HashMap::default(),
        })
    }

    fn peek_t(&mut self) -> Res<T> {
        Ok(self.sc.peek_token()?.t)
    }

    fn peek_start(&mut self) -> Res<Mark> {
        Ok(self.sc.peek_token()?.start)
    }

    fn default_handles(&mut self) {
        self.handles.clear();
        self.handles.insert("!".into(), "!".into());
        self.handles
            .insert("!!".into(), "tag:yaml.org,2002:".into());
    }

    /// Start of the next document (`None` at stream end) and whether it is explicit (`---`).
    fn begin_document(&mut self, first: bool) -> Res<Option<(Mark, bool)>> {
        self.anchors.clear();
        self.heights.clear();
        if first && !matches!(self.peek_t()?, T::Directive | T::DocStart | T::StreamEnd) {
            self.default_handles();
            return Ok(Some((self.peek_start()?, false)));
        }
        while self.peek_t()? == T::DocEnd {
            self.sc.get_token()?;
        }
        if self.peek_t()? == T::StreamEnd {
            self.sc.get_token()?;
            return Ok(None);
        }
        let start = self.peek_start()?;
        self.process_directives()?;
        let tok = self.sc.peek_token()?;
        if tok.t != T::DocStart {
            return Err(perr(
                None,
                None,
                format!("expected '<document start>', but found {}", repr_id(tok.t)),
                tok.start,
            ));
        }
        self.sc.get_token()?;
        Ok(Some((start, true)))
    }

    fn process_directives(&mut self) -> Res<()> {
        let mut version = false;
        self.handles.clear();
        while self.peek_t()? == T::Directive {
            let tok = self.sc.get_token()?;
            let Payload::Directive { name, a, b } = tok.p else {
                unreachable!()
            };
            if name == "YAML" {
                if version {
                    return Err(perr(
                        None,
                        None,
                        "found duplicate YAML directive",
                        tok.start,
                    ));
                }
                if a.parse::<u64>() != Ok(1) {
                    return Err(perr(
                        None,
                        None,
                        "found incompatible YAML document (version 1.* is required)",
                        tok.start,
                    ));
                }
                version = true;
            } else if name == "TAG" {
                if self.handles.contains_key(&a) {
                    return Err(perr(
                        None,
                        None,
                        format!("duplicate tag handle '{a}'"),
                        tok.start,
                    ));
                }
                self.handles.insert(a, b);
            }
        }
        for (k, v) in [("!", "!"), ("!!", "tag:yaml.org,2002:")] {
            self.handles.entry(k.into()).or_insert_with(|| v.into());
        }
        Ok(())
    }

    fn document_body(&mut self, explicit: bool) -> Res<Rc<Node>> {
        let root = if explicit
            && matches!(
                self.peek_t()?,
                T::Directive | T::DocStart | T::DocEnd | T::StreamEnd
            ) {
            let m = self.peek_start()?;
            empty_scalar(m)
        } else {
            self.compose_node(true, false, 0)?
        };
        if self.peek_t()? == T::DocEnd {
            self.sc.get_token()?;
        }
        Ok(root)
    }

    fn compose_node(&mut self, block: bool, indentless: bool, depth: usize) -> Res<Rc<Node>> {
        if depth > MAX_DEPTH {
            let m = self.peek_start()?;
            return Err(cerr(None, None, "nesting too deep", m));
        }
        if self.peek_t()? == T::Alias {
            return self.alias_node();
        }
        let p = self.props()?;
        self.compose_content(p, block, indentless, depth)
    }

    /// Not inlined (like `scalar_node`): keeps cold code out of the recursive frames.
    #[inline(never)]
    fn alias_node(&mut self) -> Res<Rc<Node>> {
        let tok = self.sc.get_token()?;
        let Payload::Text(name) = tok.p else {
            unreachable!()
        };
        match self.anchors.get(&name) {
            None => Err(cerr(
                None,
                None,
                format!("found undefined alias '{name}'"),
                tok.start,
            )),
            Some(Anchor { node: None, .. }) => Err(cerr(
                None,
                None,
                format!("found recursive alias '{name}' (not supported)"),
                tok.start,
            )),
            Some(Anchor { node: Some(n), .. }) => Ok(n.clone()),
        }
    }

    /// The optional anchor and tag in front of a node.
    fn props(&mut self) -> Res<Props> {
        let mut anchor: Option<String> = None;
        let mut raw_tag: Option<(Option<String>, String)> = None;
        let mut start: Option<Mark> = None;
        let mut tag_mark = Mark::default();
        let mut end = Mark::default();
        if self.peek_t()? == T::Anchor {
            let t = self.sc.get_token()?;
            start = Some(t.start);
            end = t.end;
            if let Payload::Text(n) = t.p {
                anchor = Some(n);
            }
            if self.peek_t()? == T::Tag {
                let t = self.sc.get_token()?;
                tag_mark = t.start;
                end = t.end;
                raw_tag = tag_payload(t);
            }
        } else if self.peek_t()? == T::Tag {
            let t = self.sc.get_token()?;
            start = Some(t.start);
            tag_mark = t.start;
            end = t.end;
            raw_tag = tag_payload(t);
            if self.peek_t()? == T::Anchor {
                let t = self.sc.get_token()?;
                end = t.end;
                if let Payload::Text(n) = t.p {
                    anchor = Some(n);
                }
            }
        }
        let tag: Option<String> = match raw_tag {
            None => None,
            Some((None, suffix)) => Some(suffix),
            Some((Some(handle), suffix)) => match self.handles.get(&handle) {
                Some(prefix) => Some(format!("{prefix}{suffix}")),
                None => {
                    return Err(perr(
                        Some("while parsing a node"),
                        start,
                        format!("found undefined tag handle '{handle}'"),
                        tag_mark,
                    ));
                }
            },
        };
        let had_props = start.is_some();
        let start = match start {
            Some(s) => s,
            None => self.peek_start()?,
        };
        if !had_props {
            end = start;
        }
        let bang = tag.as_deref() == Some("!");
        Ok(Props {
            anchor,
            tag: tag.filter(|t| t != "!"),
            bang,
            had_props,
            start,
            end,
        })
    }

    fn compose_content(
        &mut self,
        p: Props,
        block: bool,
        indentless: bool,
        depth: usize,
    ) -> Res<Rc<Node>> {
        let t = self.peek_t()?;
        if indentless && t == T::BlockEntry {
            self.declare(&p.anchor, p.start)?;
            let (items, end) = self.indentless_sequence(depth)?;
            return self.seq(p, items, false, end);
        }
        match t {
            T::Scalar => self.scalar_node(p),
            T::FlowSeqStart => {
                self.declare(&p.anchor, p.start)?;
                let (items, end) = self.flow_sequence(depth)?;
                self.seq(p, items, true, end)
            }
            T::FlowMapStart => {
                self.declare(&p.anchor, p.start)?;
                let (pairs, end) = self.flow_mapping(depth)?;
                self.map(p, pairs, true, end)
            }
            T::BlockSeqStart if block => {
                self.declare(&p.anchor, p.start)?;
                let (items, end) = self.block_sequence(depth)?;
                self.seq(p, items, false, end)
            }
            T::BlockMapStart if block => {
                self.declare(&p.anchor, p.start)?;
                let (pairs, end) = self.block_mapping(depth)?;
                self.map(p, pairs, false, end)
            }
            _ if p.had_props => self.empty_node(p),
            _ => Err(self.content_expected(&p, block)),
        }
    }

    #[inline(never)]
    fn empty_node(&mut self, p: Props) -> Res<Rc<Node>> {
        // properties with no content: an empty scalar
        self.declare(&p.anchor, p.start)?;
        let tag = match &p.tag {
            Some(t) => Cow::Owned(t.clone()),
            None => Cow::Borrowed(resolve_plain("")),
        };
        let node = Node {
            tag,
            kind: NodeKind::Scalar {
                value: String::new(),
                style: ScalarStyle::Plain,
            },
            start: p.start,
            end: p.end,
        };
        self.finish(p.anchor, node)
    }

    /// Not inlined: keeps the scalar temporaries out of the recursive frames.
    #[inline(never)]
    fn scalar_node(&mut self, p: Props) -> Res<Rc<Node>> {
        self.declare(&p.anchor, p.start)?;
        let tok = self.sc.get_token()?;
        let Payload::Scalar {
            value,
            plain,
            style,
        } = tok.p
        else {
            unreachable!()
        };
        let implicit = (plain && p.tag.is_none()) || p.bang;
        let tag = match &p.tag {
            Some(t) => Cow::Owned(t.clone()),
            None if implicit => Cow::Borrowed(resolve_plain(&value)),
            None => Cow::Borrowed(TAG_STR),
        };
        let node = Node {
            tag,
            kind: NodeKind::Scalar { value, style },
            start: p.start,
            end: tok.end,
        };
        self.finish(p.anchor, node)
    }

    /// Not inlined, like `scalar_node`.
    #[inline(never)]
    fn single_pair(&mut self, start: Mark, key: Rc<Node>, value: Rc<Node>) -> Res<Rc<Node>> {
        let end = self.peek_start()?;
        let pair = Rc::new(Node {
            tag: Cow::Borrowed(TAG_MAP),
            kind: NodeKind::Mapping {
                pairs: vec![(key, value)],
                flow: true,
            },
            start,
            end,
        });
        self.register(&pair)?;
        Ok(pair)
    }

    #[inline(never)]
    fn content_expected(&mut self, p: &Props, block: bool) -> Box<Error> {
        let tok = match self.sc.peek_token() {
            Ok(t) => t,
            Err(e) => return e,
        };
        perr(
            Some(if block {
                "while parsing a block node"
            } else {
                "while parsing a flow node"
            }),
            Some(p.start),
            format!("expected the node content, but found {}", repr_id(tok.t)),
            tok.start,
        )
    }

    fn seq(&mut self, p: Props, items: Vec<Rc<Node>>, flow: bool, end: Mark) -> Res<Rc<Node>> {
        let tag = explicit_or(&p.tag, TAG_SEQ);
        let node = Node {
            tag,
            kind: NodeKind::Sequence { items, flow },
            start: p.start,
            end,
        };
        self.finish(p.anchor, node)
    }

    fn map(&mut self, p: Props, pairs: Pairs, flow: bool, end: Mark) -> Res<Rc<Node>> {
        let tag = explicit_or(&p.tag, TAG_MAP);
        let node = Node {
            tag,
            kind: NodeKind::Mapping { pairs, flow },
            start: p.start,
            end,
        };
        self.finish(p.anchor, node)
    }

    fn indentless_sequence(&mut self, depth: usize) -> Res<(Vec<Rc<Node>>, Mark)> {
        let mut items = Vec::new();
        while self.peek_t()? == T::BlockEntry {
            let tok = self.sc.get_token()?;
            if !matches!(
                self.peek_t()?,
                T::BlockEntry | T::Key | T::Value | T::BlockEnd
            ) {
                items.push(self.compose_node(true, false, depth + 1)?);
            } else {
                items.push(empty_scalar(tok.end));
            }
        }
        Ok((items, self.peek_start()?))
    }

    /// Register an anchor before composing its content (so a self-reference is detected).
    fn declare(&mut self, anchor: &Option<String>, start: Mark) -> Res<()> {
        if let Some(name) = anchor {
            if let Some(first) = self.anchors.get(name) {
                return Err(cerr(
                    Some(&format!(
                        "found duplicate anchor '{name}'; first occurrence"
                    )),
                    Some(first.start),
                    "second occurrence",
                    start,
                ));
            }
            self.anchors
                .insert(name.clone(), Anchor { start, node: None });
        }
        Ok(())
    }

    /// Record a collection's height; aliases make the node graph deeper than the nesting
    /// `compose_node` sees, so cap the real height (construct and Drop recurse on it).
    fn register(&mut self, rc: &Rc<Node>) -> Res<()> {
        // Scalars and empty collections have height 1 and are not stored (the default below).
        let h = |n: &Rc<Node>| match n.kind {
            NodeKind::Scalar { .. } => 1,
            _ => self.heights.get(&Rc::as_ptr(n)).copied().unwrap_or(1),
        };
        let max = match &rc.kind {
            NodeKind::Scalar { .. } => return Ok(()),
            NodeKind::Sequence { items, .. } => items.iter().map(h).max().unwrap_or(0),
            NodeKind::Mapping { pairs, .. } => {
                pairs.iter().map(|(k, v)| h(k).max(h(v))).max().unwrap_or(0)
            }
        };
        if max + 1 > MAX_DEPTH {
            return Err(cerr(None, None, "nesting too deep", rc.start));
        }
        if max > 0 {
            self.heights.insert(Rc::as_ptr(rc), max + 1);
        }
        Ok(())
    }

    fn finish(&mut self, anchor: Option<String>, node: Node) -> Res<Rc<Node>> {
        let rc = Rc::new(node);
        self.register(&rc)?;
        if let Some(name) = anchor
            && let Some(a) = self.anchors.get_mut(&name)
        {
            a.node = Some(rc.clone());
        }
        Ok(rc)
    }

    fn block_sequence(&mut self, depth: usize) -> Res<(Vec<Rc<Node>>, Mark)> {
        let open = self.sc.get_token()?.start;
        let mut items = Vec::new();
        loop {
            if self.peek_t()? == T::BlockEntry {
                let tok = self.sc.get_token()?;
                if !matches!(self.peek_t()?, T::BlockEntry | T::BlockEnd) {
                    items.push(self.compose_node(true, false, depth + 1)?);
                } else {
                    items.push(empty_scalar(tok.end));
                }
                continue;
            }
            let tok = self.sc.peek_token()?;
            if tok.t != T::BlockEnd {
                return Err(perr(
                    Some("while parsing a block collection"),
                    Some(open),
                    format!("expected <block end>, but found {}", repr_id(tok.t)),
                    tok.start,
                ));
            }
            let end = self.sc.get_token()?.end;
            return Ok((items, end));
        }
    }

    fn block_mapping(&mut self, depth: usize) -> Res<(Pairs, Mark)> {
        let open = self.sc.get_token()?.start;
        let mut pairs = Vec::new();
        loop {
            if self.peek_t()? == T::Key {
                let tok = self.sc.get_token()?;
                let key = if !matches!(self.peek_t()?, T::Key | T::Value | T::BlockEnd) {
                    self.compose_node(true, true, depth + 1)?
                } else {
                    empty_scalar(tok.end)
                };
                let value = if self.peek_t()? == T::Value {
                    let tok = self.sc.get_token()?;
                    if !matches!(self.peek_t()?, T::Key | T::Value | T::BlockEnd) {
                        self.compose_node(true, true, depth + 1)?
                    } else {
                        empty_scalar(tok.end)
                    }
                } else {
                    let m = self.peek_start()?;
                    empty_scalar(m)
                };
                pairs.push((key, value));
                continue;
            }
            let tok = self.sc.peek_token()?;
            if tok.t != T::BlockEnd {
                return Err(perr(
                    Some("while parsing a block mapping"),
                    Some(open),
                    format!("expected <block end>, but found {}", repr_id(tok.t)),
                    tok.start,
                ));
            }
            let end = self.sc.get_token()?.end;
            return Ok((pairs, end));
        }
    }

    fn flow_sequence(&mut self, depth: usize) -> Res<(Vec<Rc<Node>>, Mark)> {
        let open = self.sc.get_token()?.start;
        let mut items = Vec::new();
        let mut first = true;
        loop {
            if self.peek_t()? != T::FlowSeqEnd {
                if !first {
                    if self.peek_t()? == T::FlowEntry {
                        self.sc.get_token()?;
                    } else {
                        let tok = self.sc.peek_token()?;
                        return Err(perr(
                            Some("while parsing a flow sequence"),
                            Some(open),
                            format!("expected ',' or ']', but got {}", repr_id(tok.t)),
                            tok.start,
                        ));
                    }
                }
                first = false;
                if self.peek_t()? == T::Key {
                    // a single-pair mapping inside a flow sequence
                    let ks = self.peek_start()?;
                    let tok = self.sc.get_token()?;
                    let key = if !matches!(self.peek_t()?, T::Value | T::FlowEntry | T::FlowSeqEnd)
                    {
                        self.compose_node(false, false, depth + 1)?
                    } else {
                        empty_scalar(tok.end)
                    };
                    let value = if self.peek_t()? == T::Value {
                        let tok = self.sc.get_token()?;
                        if !matches!(self.peek_t()?, T::FlowEntry | T::FlowSeqEnd) {
                            self.compose_node(false, false, depth + 1)?
                        } else {
                            empty_scalar(tok.end)
                        }
                    } else {
                        let m = self.peek_start()?;
                        empty_scalar(m)
                    };
                    items.push(self.single_pair(ks, key, value)?);
                    continue;
                } else if self.peek_t()? != T::FlowSeqEnd {
                    items.push(self.compose_node(false, false, depth + 1)?);
                    continue;
                }
            }
            let end = self.sc.get_token()?.end;
            return Ok((items, end));
        }
    }

    fn flow_mapping(&mut self, depth: usize) -> Res<(Pairs, Mark)> {
        let open = self.sc.get_token()?.start;
        let mut pairs = Vec::new();
        let mut first = true;
        loop {
            if self.peek_t()? != T::FlowMapEnd {
                if !first {
                    if self.peek_t()? == T::FlowEntry {
                        self.sc.get_token()?;
                    } else {
                        let tok = self.sc.peek_token()?;
                        return Err(perr(
                            Some("while parsing a flow mapping"),
                            Some(open),
                            format!("expected ',' or '}}', but got {}", repr_id(tok.t)),
                            tok.start,
                        ));
                    }
                }
                first = false;
                if self.peek_t()? == T::Key {
                    let tok = self.sc.get_token()?;
                    let key = if !matches!(self.peek_t()?, T::Value | T::FlowEntry | T::FlowMapEnd)
                    {
                        self.compose_node(false, false, depth + 1)?
                    } else {
                        empty_scalar(tok.end)
                    };
                    let value = if self.peek_t()? == T::Value {
                        let tok = self.sc.get_token()?;
                        if !matches!(self.peek_t()?, T::FlowEntry | T::FlowMapEnd) {
                            self.compose_node(false, false, depth + 1)?
                        } else {
                            empty_scalar(tok.end)
                        }
                    } else {
                        let m = self.peek_start()?;
                        empty_scalar(m)
                    };
                    pairs.push((key, value));
                    continue;
                } else if self.peek_t()? != T::FlowMapEnd {
                    let key = self.compose_node(false, false, depth + 1)?;
                    let m = self.peek_start()?;
                    pairs.push((key, empty_scalar(m)));
                    continue;
                }
            }
            let end = self.sc.get_token()?.end;
            return Ok((pairs, end));
        }
    }
}

struct Props {
    anchor: Option<String>,
    /// Explicit tag (a bare `!` is not one).
    tag: Option<String>,
    bang: bool,
    had_props: bool,
    start: Mark,
    end: Mark,
}

fn explicit_or(tag: &Option<String>, default: &'static str) -> Cow<'static, str> {
    match tag {
        Some(t) => Cow::Owned(t.clone()),
        None => Cow::Borrowed(default),
    }
}

fn tag_payload(t: Token) -> Option<(Option<String>, String)> {
    match t.p {
        Payload::Tag { handle, suffix } => Some((handle, suffix)),
        _ => None,
    }
}

fn empty_scalar(m: Mark) -> Rc<Node> {
    Rc::new(Node {
        tag: Cow::Borrowed(resolve_plain("")),
        kind: NodeKind::Scalar {
            value: String::new(),
            style: ScalarStyle::Plain,
        },
        start: m,
        end: m,
    })
}

fn repr_id(t: T) -> String {
    format!("'{}'", t.id())
}
