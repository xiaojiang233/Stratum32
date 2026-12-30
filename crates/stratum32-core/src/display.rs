//! Single virtual monitor shared by USER, GDI and DirectX. In Auto mode only
//! the visible windows are composed, retaining the compact fixture frames.
use crate::{gui::WM_DISPLAYCHANGE, Machine, Result, DEFAULT_DESKTOP};

const SIZES: &[(u32, u32)] = &[
    (640, 480),
    (800, 600),
    (1024, 768),
    (1280, 720),
    (1280, 960),
    (1280, 1024),
    (1366, 768),
    (1600, 900),
    (1920, 1080),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mode {
    pub w: u32,
    pub h: u32,
    pub bpp: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Display {
    pub current: Mode,
    pub saved: Mode,
    pub fixed: bool,
}

impl Display {
    pub fn new((w, h): (i32, i32)) -> Self {
        let mode = Mode {
            w: w.clamp(320, 3840) as u32,
            h: h.clamp(200, 2160) as u32,
            bpp: 32,
        };
        Self {
            current: mode,
            saved: mode,
            fixed: (w, h) != DEFAULT_DESKTOP,
        }
    }

    pub fn sizes(self) -> impl Iterator<Item = (u32, u32)> {
        let saved = (self.saved.w, self.saved.h);
        let current = (self.current.w, self.current.h);
        SIZES
            .iter()
            .copied()
            .chain((!SIZES.contains(&saved)).then_some(saved))
            .chain((current != saved && !SIZES.contains(&current)).then_some(current))
    }

    pub fn modes(self) -> impl Iterator<Item = Mode> {
        [32, 16]
            .into_iter()
            .flat_map(move |bpp| self.sizes().map(move |(w, h)| Mode { w, h, bpp }))
    }
}

impl Machine {
    pub fn desktop_size(&self) -> (i32, i32) {
        (self.display.current.w as i32, self.display.current.h as i32)
    }

    /// Set the actual desktop framebuffer, including when the VM is paused.
    pub fn set_resolution(&mut self, width: i32, height: i32) -> Result<()> {
        let display = Display::new((width, height));
        self.change_mode(display.saved)?;
        self.display.saved = display.saved;
        self.display.fixed = true;
        self.compose_frame()
    }

    pub fn set_auto_resolution(&mut self) -> Result<()> {
        let mode = Display::new(DEFAULT_DESKTOP).saved;
        self.change_mode(mode)?;
        self.display.saved = mode;
        self.display.fixed = false;
        self.restore_compact_screen()?;
        self.compose_frame()
    }

    pub(crate) fn change_mode(&mut self, mode: Mode) -> Result<()> {
        self.classic.dirty = true;
        if self.display.current == mode {
            return Ok(());
        }
        self.resize_ddraw(mode)?;
        self.resize_fullscreen_device(mode)?;
        self.display.current = mode;
        self.sync_ddraw_popup();
        let size = mode.w | (mode.h << 16);
        let now = (self.clock_us / 1000) as u32;
        let windows: Vec<_> = self
            .gui
            .window
            .iter()
            .chain(self.gui.secondary.values())
            .filter(|w| !w.destroying && w.style & 0x4000_0000 == 0)
            .map(|w| w.hwnd)
            .collect();
        for hwnd in windows {
            self.gui.post([hwnd, WM_DISPLAYCHANGE, mode.bpp, size], now);
        }
        Ok(())
    }
}
