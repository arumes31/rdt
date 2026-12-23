//! Site agents: a small box at a remote site that boots and deploys PCs there.
//!
//! - [`master`] runs beside the deployment share. It indexes the share, admits agents and hands
//!   them the files they ask for.
//! - [`site`] runs on the box. It keeps rules, scripts and boot files current, fetches content for a
//!   deployment when a PC asks for it, and removes what no new deployment used for 30 days.
//!
//! The engine on the PC decides what a deployment needs. An agent only fetches the paths it is given.

pub mod cert;
pub mod https;
pub mod master;
pub mod protocol;
pub mod release;
pub mod site;
pub mod util;
