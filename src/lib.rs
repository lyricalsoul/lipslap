//! lipslap generates images over HTTP. Implement `Template` for each theme,
//! add them to a `Registry` and pass it to `serve`.

mod ffmpeg;
pub mod fonts;
pub mod generator;
pub mod imaging;
pub mod logging;
pub mod overlay;
pub mod preview;
pub mod server;
pub mod template;
pub mod toolbox;

pub use inventory;

pub use generator::OutputFormat;
pub use overlay::{apply_overlays, OverlaySpec};
pub use server::{serve, ServeOptions};
pub use template::{Animation, Clip, Cover, Draw, GenerateData, Registry, Template};
