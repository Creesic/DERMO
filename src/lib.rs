//! DERMO library: CAN log ingestion, DBC parsing, and decode — shared by the GUI and `dermo-mcp`.

pub mod core;
pub mod decode;
pub mod hardware;
pub mod input;
pub mod logging;
pub mod mcp;
pub mod playback;
pub mod plugins;
pub mod savestate;
pub mod ui;
