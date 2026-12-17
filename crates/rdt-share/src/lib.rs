//! Deployment-share update pipeline.
//!
//! Mirrors the parts of the `Update-DeploymentShare` and
//! `media update` that do not need ADK/DISM: refreshing the share
//! skeleton and replicating catalog folders according to a selection
//! profile. Boot-image and ISO generation build on this layout later.

pub mod boot;
pub mod content;
pub mod drivers;
pub mod media;
pub mod pxe;
pub mod settings;
pub mod share;
