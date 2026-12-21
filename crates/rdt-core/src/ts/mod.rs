//! Task-sequence model and TS XML v3.00 parser/serializer.

pub mod model;
pub mod xml;

pub use model::TaskSequence;
pub use xml::{parse, write, TsError};
