//! mfx: Linux-native, X-Plane-only replacement for MobiFlight Connector.
//!
//! - [`board`]: everything that talks to a MobiFlight Arduino over serial
//! - [`config`]: the project model, `.mcc`/`.mfproj` import/export, authoring
//! - [`sim`]: simulator interfaces (X-Plane UDP)
//! - [`engine`]: maps board events to sim actions and sim values to board outputs
//! - [`app`]: wires boards and the sim into the engine
//! - [`ui`]: terminal UI

pub mod app;
pub mod board;
pub mod config;
pub mod engine;
pub mod sim;
pub mod ui;
