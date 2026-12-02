//! mfx: configure MobiFlight boards and X-Plane projects on Linux, producing files that
//! MobiFlight Connector on Windows can use. There is no live simulator connection.
//!
//! - [`board`]: everything that talks to a MobiFlight Arduino over serial
//! - [`config`]: the project model, `.mcc`/`.mfproj` import/export, authoring
//! - [`ui`]: board GUI and terminal project editor

pub mod board;
pub mod config;
pub mod ui;
pub mod xplane;
