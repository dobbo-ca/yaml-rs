use crate::error::Mark;
pub use crate::scanner::ScalarStyle;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

pub const TAG_STR: &str = "tag:yaml.org,2002:str";
pub const TAG_SEQ: &str = "tag:yaml.org,2002:seq";
pub const TAG_MAP: &str = "tag:yaml.org,2002:map";
pub const TAG_NULL: &str = "tag:yaml.org,2002:null";
pub const TAG_BOOL: &str = "tag:yaml.org,2002:bool";
pub const TAG_INT: &str = "tag:yaml.org,2002:int";
pub const TAG_FLOAT: &str = "tag:yaml.org,2002:float";
pub const TAG_MERGE: &str = "tag:yaml.org,2002:merge";
pub const TAG_VALUE: &str = "tag:yaml.org,2002:value";
pub const TAG_TIMESTAMP: &str = "tag:yaml.org,2002:timestamp";
pub const TAG_BINARY: &str = "tag:yaml.org,2002:binary";
pub const TAG_SET: &str = "tag:yaml.org,2002:set";
pub const TAG_OMAP: &str = "tag:yaml.org,2002:omap";
pub const TAG_PAIRS: &str = "tag:yaml.org,2002:pairs";

/// Hashes a node address with one multiply (SipHash is wasted on pointer keys).
#[derive(Default)]
pub(crate) struct PtrHasher(u64);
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
pub(crate) type PtrBuild = BuildHasherDefault<PtrHasher>;

/// A composed YAML node, like PyYAML's `compose` output: resolved tag, marks and presentation
/// style are kept. An alias yields the *same* `Rc<Node>` as its anchor (marks point at the
/// anchored definition), so a merge key's source keys keep their original lines.
/// `{:?}` prints such a shared node once in full, then as `Node { start: .., .. }`.
#[derive(Clone)]
pub struct Node {
    /// Resolved tag (`tag:yaml.org,2002:str`, `!Ref`, ...), never empty.
    pub tag: Cow<'static, str>,
    pub kind: NodeKind,
    pub start: Mark,
    pub end: Mark,
}

/// Key/value node pairs of a mapping.
pub type Pairs = Vec<(Rc<Node>, Rc<Node>)>;

#[derive(Clone)]
pub enum NodeKind {
    Scalar {
        value: String,
        style: ScalarStyle,
    },
    /// `flow` is true for `[a, b]`.
    Sequence {
        items: Vec<Rc<Node>>,
        flow: bool,
    },
    /// Pairs in source order (duplicate keys and `<<` are not interpreted here).
    Mapping {
        pairs: Vec<(Rc<Node>, Rc<Node>)>,
        flow: bool,
    },
}

impl Node {
    pub fn is_scalar(&self) -> bool {
        matches!(self.kind, NodeKind::Scalar { .. })
    }
    pub fn is_sequence(&self) -> bool {
        matches!(self.kind, NodeKind::Sequence { .. })
    }
    pub fn is_mapping(&self) -> bool {
        matches!(self.kind, NodeKind::Mapping { .. })
    }
    /// The scalar text, if this is a scalar node.
    pub fn as_scalar(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Scalar { value, .. } => Some(value),
            _ => None,
        }
    }
    /// Scalar style (`None` for collections).
    pub fn style(&self) -> Option<ScalarStyle> {
        match &self.kind {
            NodeKind::Scalar { style, .. } => Some(*style),
            _ => None,
        }
    }
    pub fn items(&self) -> Option<&[Rc<Node>]> {
        match &self.kind {
            NodeKind::Sequence { items, .. } => Some(items),
            _ => None,
        }
    }
    pub fn pairs(&self) -> Option<&[(Rc<Node>, Rc<Node>)]> {
        match &self.kind {
            NodeKind::Mapping { pairs, .. } => Some(pairs),
            _ => None,
        }
    }
    /// Whether this node is a plain `str` scalar (`node.tag == "tag:yaml.org,2002:str"`).
    pub fn is_str(&self) -> bool {
        self.is_scalar() && self.tag == TAG_STR
    }
}

// `Debug` and `PartialEq` are written by hand because the derived ones visit an aliased node once
// per alias, which is exponential in the length of a chain of aliases.

/// Shared nodes that were already printed.
type Printed = RefCell<HashSet<*const Node, PtrBuild>>;

struct DebugNode<'a>(&'a Node, &'a Printed);
struct DebugKind<'a>(&'a NodeKind, &'a Printed);

impl fmt::Debug for DebugNode<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.0;
        f.debug_struct("Node")
            .field("tag", &n.tag)
            .field("kind", &DebugKind(&n.kind, self.1))
            .field("start", &n.start)
            .field("end", &n.end)
            .finish()
    }
}

impl fmt::Debug for DebugKind<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let child = |n| DebugChild(n, self.1);
        match self.0 {
            NodeKind::Scalar { value, style } => f
                .debug_struct("Scalar")
                .field("value", value)
                .field("style", style)
                .finish(),
            NodeKind::Sequence { items, flow } => f
                .debug_struct("Sequence")
                .field("items", &items.iter().map(child).collect::<Vec<_>>())
                .field("flow", flow)
                .finish(),
            NodeKind::Mapping { pairs, flow } => f
                .debug_struct("Mapping")
                .field(
                    "pairs",
                    &pairs
                        .iter()
                        .map(|(k, v)| (child(k), child(v)))
                        .collect::<Vec<_>>(),
                )
                .field("flow", flow)
                .finish(),
        }
    }
}

struct DebugChild<'a>(&'a Rc<Node>, &'a Printed);

impl fmt::Debug for DebugChild<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let DebugChild(n, printed) = *self;
        if Rc::strong_count(n) > 1 && !printed.borrow_mut().insert(Rc::as_ptr(n)) {
            return f
                .debug_struct("Node")
                .field("start", &n.start)
                .finish_non_exhaustive();
        }
        DebugNode(n, printed).fmt(f)
    }
}

impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        DebugNode(self, &Printed::default()).fmt(f)
    }
}

impl fmt::Debug for NodeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        DebugKind(self, &Printed::default()).fmt(f)
    }
}

/// Pairs of nodes that were already compared (one unequal pair ends the whole comparison).
type Compared = HashSet<(*const Node, *const Node)>;

fn same_node(a: &Node, b: &Node, done: &mut Compared) -> bool {
    a.start == b.start && a.end == b.end && a.tag == b.tag && same_kind(&a.kind, &b.kind, done)
}

fn same_kind(a: &NodeKind, b: &NodeKind, done: &mut Compared) -> bool {
    let mut same = |a: &Rc<Node>, b: &Rc<Node>| {
        let shared = Rc::strong_count(a) > 1 || Rc::strong_count(b) > 1;
        Rc::ptr_eq(a, b)
            || shared && !done.insert((Rc::as_ptr(a), Rc::as_ptr(b)))
            || same_node(a, b, done)
    };
    match (a, b) {
        (
            NodeKind::Scalar { value, style },
            NodeKind::Scalar {
                value: value_b,
                style: style_b,
            },
        ) => value == value_b && style == style_b,
        (
            NodeKind::Sequence { items, flow },
            NodeKind::Sequence {
                items: items_b,
                flow: flow_b,
            },
        ) => {
            flow == flow_b
                && items.len() == items_b.len()
                && items.iter().zip(items_b).all(|(a, b)| same(a, b))
        }
        (
            NodeKind::Mapping { pairs, flow },
            NodeKind::Mapping {
                pairs: pairs_b,
                flow: flow_b,
            },
        ) => {
            flow == flow_b
                && pairs.len() == pairs_b.len()
                && pairs
                    .iter()
                    .zip(pairs_b)
                    .all(|((k, v), (kb, vb))| same(k, kb) && same(v, vb))
        }
        _ => false,
    }
}

impl PartialEq for Node {
    fn eq(&self, other: &Node) -> bool {
        same_node(self, other, &mut Compared::new())
    }
}

impl PartialEq for NodeKind {
    fn eq(&self, other: &NodeKind) -> bool {
        same_kind(self, other, &mut Compared::new())
    }
}
