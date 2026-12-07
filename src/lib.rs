#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

mod composer;
mod error;
mod node;
mod resolve;
mod scanner;
#[allow(unsafe_code)]
mod simd;
mod value;

pub use error::{Error, ErrorKind, Mark};
pub use node::*;
pub use value::{Time, Timestamp, Value};

use std::rc::Rc;

/// Compose every document of a stream (`yaml.compose_all`).
pub fn compose_all(text: &str) -> Result<Vec<Rc<Node>>, Error> {
    composer::compose_all(text).map_err(|e| *e)
}

/// Compose a single-document stream (`yaml.compose`); `None` for an empty stream, an error if
/// there is more than one document.
pub fn compose(text: &str) -> Result<Option<Rc<Node>>, Error> {
    composer::compose(text).map_err(|e| *e)
}

/// `yaml.safe_load_all`.
pub fn load_all(text: &str) -> Result<Vec<Value>, Error> {
    compose_all(text)?.iter().map(|n| n.to_value()).collect()
}

/// `yaml.safe_load`: `Value::Null` for an empty stream.
pub fn load(text: &str) -> Result<Value, Error> {
    match compose(text)? {
        Some(n) => n.to_value(),
        None => Ok(Value::Null),
    }
}

/// `yaml.load_all` with a `SafeLoader` that accepts any unknown `!tag` (graphify's loader).
pub fn load_all_permissive(text: &str) -> Result<Vec<Value>, Error> {
    compose_all(text)?
        .iter()
        .map(|n| n.to_value_permissive())
        .collect()
}

/// Single-document variant of [`load_all_permissive`].
pub fn load_permissive(text: &str) -> Result<Value, Error> {
    match compose(text)? {
        Some(n) => n.to_value_permissive(),
        None => Ok(Value::Null),
    }
}
