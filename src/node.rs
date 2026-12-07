use crate::error::Mark;
pub use crate::scanner::ScalarStyle;
use std::borrow::Cow;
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
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Resolved tag (`tag:yaml.org,2002:str`, `!Ref`, ...), never empty.
    pub tag: Cow<'static, str>,
    pub kind: NodeKind,
    pub start: Mark,
    pub end: Mark,
}

/// Key/value node pairs of a mapping.
pub type Pairs = Vec<(Rc<Node>, Rc<Node>)>;

#[derive(Debug, Clone, PartialEq)]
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
