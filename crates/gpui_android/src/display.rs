use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use gpui::{Bounds, DisplayId, Pixels, PlatformDisplay, point, px, size};
use uuid::Uuid;

pub(crate) const MIN_OVERRIDE_DPI: u32 = 80;
pub(crate) const MAX_OVERRIDE_DPI: u32 = 640;

static DISPLAY_DPI_OVERRIDE: AtomicU32 = AtomicU32::new(0);
static DISPLAY_DPI_CHANGED: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_display_dpi_override(dpi: u32) {
    let normalized = if dpi < MIN_OVERRIDE_DPI {
        0
    } else {
        dpi.min(MAX_OVERRIDE_DPI)
    };
    let previous = DISPLAY_DPI_OVERRIDE.swap(normalized, Ordering::AcqRel);
    if previous != normalized {
        DISPLAY_DPI_CHANGED.store(true, Ordering::Release);
        crate::platform::wake_run_loop();
    }
}

pub(crate) fn display_dpi_override() -> Option<u32> {
    let dpi = DISPLAY_DPI_OVERRIDE.load(Ordering::Acquire);
    (dpi >= MIN_OVERRIDE_DPI).then_some(dpi.min(MAX_OVERRIDE_DPI))
}

pub(crate) fn take_display_dpi_changed() -> bool {
    DISPLAY_DPI_CHANGED.swap(false, Ordering::AcqRel)
}

pub(crate) struct AndroidDisplay;

impl AndroidDisplay {
    pub fn new() -> Self {
        Self
    }
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        DisplayId::new(0)
    }

    fn uuid(&self) -> anyhow::Result<Uuid> {
        Ok(Uuid::nil())
    }

    fn bounds(&self) -> Bounds<Pixels> {
        // A nominal size: gpui only uses it to center new windows, and
        // `MainActivity.launchExtraWindow` centers extra windows itself.
        Bounds::new(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0)))
    }

    fn refresh_interval(&self) -> Option<Duration> {
        None
    }
}

impl fmt::Debug for AndroidDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AndroidDisplay").finish()
    }
}
