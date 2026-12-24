//! Deployment-share update pipeline.
//!
//! Mirrors the parts of the `Update-DeploymentShare` and
//! `media update` that do not need ADK/DISM: refreshing the share
//! skeleton and replicating catalog folders according to a selection
//! profile. Boot-image and ISO generation build on this layout later.

pub mod boot;
pub mod boot_publish;
pub mod boot_size;
pub mod boot_slim;
pub mod csv;
pub mod drivers;
mod folder_owner;
pub mod leftovers;
pub mod media;
mod media_catalog;
mod media_copy;
pub mod mutation;
pub mod passwords;
pub mod progress;
pub mod pxe;
pub mod pxe_bcd;
pub mod pxe_dhcp;
pub mod pxe_loader;
pub mod pxe_tftp;
pub mod pxe_tuning;
pub mod settings;
pub mod share;
pub mod site;
pub mod sync;
pub mod time;
pub mod tools;
pub mod wim;
