//! RDT core library.
//!
//! Modules:
//! - [`settings`]: Deployment CustomSettings.ini / Bootstrap.ini rules engine.
//! - [`ts`]: task-sequence model and TS XML v3.00 parser/serializer.

pub mod profile;
pub mod settings;
pub mod ts;

pub mod prelude {
    pub use crate::settings::engine::{
        Engine, ExitKind, ExitOutcome, ExitWhen, PropertyDef, Resolution, TraceEvent, UserExit,
    };
    pub use crate::settings::ini::Ini;
    pub use crate::settings::variable::VariableStore;
    pub use crate::ts::model::TaskSequence;
    pub use crate::ts::xml::{parse, write, TsError};
}
