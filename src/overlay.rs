//! Named overlays, drawn on top of a theme when a request asks for them in
//! `overlays`. Register one from anywhere with
//! `lipslap::overlay!("name", |canvas, w, h, data| ...)`.
//! These also work in release builds, unlike previews.
use serde::Deserialize;
use skia_safe::Canvas;

pub struct Overlay {
    pub name: &'static str,
    pub draw: fn(&Canvas, i32, i32, &serde_json::Value),
}

inventory::collect!(Overlay);

/// Either a name (`"grid"`) or a name with data for the overlay
/// (`{"name": "duotone", "data": {"colors": [...]}}`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum OverlaySpec {
    Name(String),
    WithData {
        name: String,
        #[serde(default)]
        data: serde_json::Value,
    },
}

impl OverlaySpec {
    pub fn new(name: impl Into<String>, data: serde_json::Value) -> Self {
        OverlaySpec::WithData { name: name.into(), data }
    }

    fn name(&self) -> &str {
        match self {
            OverlaySpec::Name(name) => name,
            OverlaySpec::WithData { name, .. } => name,
        }
    }

    fn data(&self) -> &serde_json::Value {
        static NULL: serde_json::Value = serde_json::Value::Null;
        match self {
            OverlaySpec::Name(_) => &NULL,
            OverlaySpec::WithData { data, .. } => data,
        }
    }
}

impl From<&str> for OverlaySpec {
    fn from(name: &str) -> Self {
        OverlaySpec::Name(name.to_string())
    }
}

/// Registers an overlay. `draw(canvas, width, height, data)` runs after the
/// theme has drawn. `data` is null if the request didn't send any.
#[macro_export]
macro_rules! overlay {
    ($name:expr, $draw:expr) => {
        $crate::inventory::submit! {
            $crate::overlay::Overlay { name: $name, draw: $draw }
        }
    };
}

/// Draws the requested overlays in order. Unknown names are ignored.
pub fn apply_overlays(canvas: &Canvas, width: i32, height: i32, specs: &[OverlaySpec]) {
    for spec in specs {
        if let Some(overlay) = inventory::iter::<Overlay>().find(|o| o.name == spec.name()) {
            (overlay.draw)(canvas, width, height, spec.data());
        }
    }
}
