//! The window: winit for the OS window and input, egui to lay out the UI, and a CPU painter
//! (`soft`) whose pixels softbuffer copies to the screen. No OpenGL context means no graphics
//! driver in the process. Replaces eframe, which forces clipboard and link-opening crates the
//! launcher doesn't need (clipboard is a few Win32 calls here; links open through
//! `util::open_url`).

use anyhow::{Context as _, Result, anyhow};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use egui_winit::winit;
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::config::WindowPlacement;
use crate::soft;
use crate::ui::App;

pub struct Options {
    pub title: &'static str,
    /// Size of a window with no saved placement.
    pub size: [f32; 2],
    pub min_size: [f32; 2],
    pub icon: crate::icon_art::Rgba,
    /// Where the window was last time.
    pub placement: Option<WindowPlacement>,
}

/// Asks the event loop to paint, from any thread, after `Duration`.
struct Repaint(Duration);

/// Largest texture egui may ask for; the CPU painter has no limit of its own.
const MAX_TEXTURE_SIDE: usize = 8192;

struct Gfx {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    painter: soft::Painter,
    state: egui_winit::State,
    /// What the window shows: shapes, pixels per point and size. A frame that would draw the
    /// same (the mouse moving over empty space) isn't drawn again.
    on_screen: Option<(Vec<egui::epaint::ClippedShape>, f32, winit::dpi::PhysicalSize<u32>)>,
    /// The monitor the window is on, and the time between two of its screen refreshes.
    monitor: Option<winit::monitor::MonitorHandle>,
    refresh: Duration,
    last_frame: Option<Instant>,
}

struct Runner {
    options: Options,
    proxy: EventLoopProxy<Repaint>,
    ctx: egui::Context,
    app: Option<App>,
    gfx: Option<Gfx>,
    /// Earliest time a repaint was asked for.
    next_paint: Option<Instant>,
    /// Last text egui put on its clipboard, to notice copies.
    copied: String,
    /// The window's normal position and size, kept while it is neither maximized nor minimized
    /// (then Windows reports other values), and saved when the launcher closes.
    placement: Option<WindowPlacement>,
    shown: bool,
    error: Option<anyhow::Error>,
}

pub fn run(options: Options) -> Result<()> {
    let event_loop = EventLoop::<Repaint>::with_user_event()
        .build()
        .context("can't open a window")?;
    let proxy = event_loop.create_proxy();
    let ctx = egui::Context::default();
    ctx.set_fonts(crate::fonts::definitions().map_err(anyhow::Error::msg)?);
    let wake = std::sync::Mutex::new(proxy.clone());
    // Job threads call request_repaint; this turns that into a wake-up of the event loop.
    ctx.set_request_repaint_callback(move |info| {
        let _ = wake.lock().unwrap().send_event(Repaint(info.delay));
    });
    let mut runner = Runner {
        options,
        proxy,
        ctx,
        app: None,
        gfx: None,
        next_paint: None,
        copied: String::new(),
        placement: None,
        shown: false,
        error: None,
    };
    event_loop.run_app(&mut runner)?;
    match runner.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

impl Runner {
    fn create(&mut self, event_loop: &ActiveEventLoop) -> Result<Gfx> {
        let o = &self.options;
        let icon =
            winit::window::Icon::from_rgba(o.icon.pixels.clone(), o.icon.width, o.icon.height).ok();
        let mut attrs = Window::default_attributes()
            .with_title(o.title)
            .with_inner_size(winit::dpi::LogicalSize::new(o.size[0], o.size[1]))
            .with_min_inner_size(winit::dpi::LogicalSize::new(o.min_size[0], o.min_size[1]))
            .with_window_icon(icon)
            // Shown after the first frame is drawn, so it doesn't flash white.
            .with_visible(false);
        // Only where it can still be seen: a monitor may have been unplugged since.
        if let Some(p) = o.placement.filter(|p| on_a_monitor(event_loop, p)) {
            attrs = attrs
                .with_position(winit::dpi::PhysicalPosition::new(p.x, p.y))
                .with_inner_size(winit::dpi::PhysicalSize::new(p.width, p.height))
                .with_maximized(p.maximized);
            self.placement = Some(p);
        }
        let window = Rc::new(
            event_loop
                .create_window(attrs)
                .context("creating the window")?,
        );
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| anyhow!("{e}"))
            .context("preparing the window for drawing")?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|e| anyhow!("{e}"))
            .context("creating the window surface")?;
        let state = egui_winit::State::new(
            self.ctx.clone(),
            egui::ViewportId::ROOT,
            event_loop,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(MAX_TEXTURE_SIDE),
        );
        Ok(Gfx {
            window,
            surface,
            painter: soft::Painter::default(),
            state,
            on_screen: None,
            monitor: None,
            refresh: Duration::ZERO,
            last_frame: None,
        })
    }

    fn paint(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(gfx), Some(app)) = (self.gfx.as_mut(), self.app.as_mut()) else {
            return;
        };
        self.next_paint = None;
        gfx.last_frame = Some(Instant::now());
        // Looked up again only when the window moves to another monitor.
        let monitor = gfx.window.current_monitor();
        if monitor != gfx.monitor {
            gfx.refresh = refresh_interval(monitor.as_ref());
            gfx.monitor = monitor;
        }
        let mut raw_input = gfx.state.take_egui_input(&gfx.window);
        let line = self.ctx.options(|o| o.input_options.line_scroll_speed);
        unsmooth_wheel(&mut raw_input, line);
        click_on_press(&mut raw_input, &self.ctx);
        #[cfg(debug_assertions)]
        test_drop(&mut raw_input);
        let output = self.ctx.run(raw_input, |ctx| {
            app.logic(ctx);
            // A frameless root panel, so the UI can place its own panels inside it.
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| app.ui(ui));
        });
        let close = output
            .viewport_output
            .values()
            .any(|v| v.commands.contains(&egui::ViewportCommand::Close));
        gfx.state
            .handle_platform_output(&gfx.window, output.platform_output);
        // egui-winit keeps copies in its own buffer; pass new ones on to the system clipboard.
        if let Some(text) = gfx.state.clipboard_text()
            && text != self.copied
        {
            clipboard::set(&text);
            self.copied = text;
        }

        gfx.painter.set_textures(&output.textures_delta.set);
        let size = gfx.window.inner_size();
        let ppp = output.pixels_per_point;
        // Where this frame differs from what the window shows, in points. Like Qt, only that is
        // painted and copied to the screen (a hovered row, not the whole window).
        let changed = match &gfx.on_screen {
            Some((shapes, p, s)) if output.textures_delta.is_empty() && *p == ppp && *s == size => {
                changed_area(shapes, &output.shapes)
            }
            _ => Some(egui::Rect::EVERYTHING),
        };
        // A minimized window has no pixels to draw.
        if let Some(changed) = changed
            && let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        {
            let drawn = (|| -> Result<()> {
                gfx.surface.resize(w, h).map_err(|e| anyhow!("{e}"))?;
                let mut buffer = gfx.surface.buffer_mut().map_err(|e| anyhow!("{e}"))?;
                // A new buffer (first frame, after a resize) holds no picture yet.
                let changed = if buffer.age() == 0 {
                    egui::Rect::EVERYTHING
                } else {
                    changed
                };
                let area = pixel_area(changed, ppp, w.get() as usize, h.get() as usize);
                let Some(damage) = damage_rect(area) else {
                    return Ok(());
                };
                // Only the shapes reaching the area are tessellated and painted.
                let area_points = egui::Rect::from_min_max(
                    egui::pos2(area.x0 as f32, area.y0 as f32) / ppp,
                    egui::pos2(area.x1 as f32, area.y1 as f32) / ppp,
                );
                let shapes = output
                    .shapes
                    .iter()
                    .filter(|s| reach(s).intersects(area_points))
                    .cloned()
                    .collect();
                let primitives = self.ctx.tessellate(shapes, ppp);
                gfx.painter
                    .paint(&mut buffer, w.get() as usize, ppp, &primitives, [0, 0, 0], area);
                buffer
                    .present_with_damage(&[damage])
                    .map_err(|e| anyhow!("{e}"))
            })();
            if let Err(e) = drawn {
                self.error = Some(e.context("drawing the window"));
                event_loop.exit();
                return;
            }
            gfx.on_screen = Some((output.shapes, ppp, size));
        }
        gfx.painter.free_textures(&output.textures_delta.free);
        if !self.shown {
            gfx.window.set_visible(true);
            self.shown = true;
        }
        if close {
            event_loop.exit();
        }
    }

    fn schedule(&mut self, delay: Duration) {
        let Some(gfx) = &self.gfx else { return };
        if delay.is_zero() {
            gfx.window.request_redraw();
        } else if let Some(at) = Instant::now().checked_add(delay) {
            self.next_paint = Some(self.next_paint.map_or(at, |t| t.min(at)));
        }
    }
}

impl ApplicationHandler<Repaint> for Runner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        match self.create(event_loop) {
            Ok(gfx) => {
                self.gfx = Some(gfx);
                if self.app.is_none() {
                    self.app = Some(App::new(&self.ctx));
                }
                // Draw the first frame right away: Windows sends no paint message to a hidden
                // window, and the window stays hidden until something was drawn.
                self.paint(event_loop);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        match &event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            }
            WindowEvent::RedrawRequested => {
                // One frame per screen refresh at most: the mouse sends far more events, and
                // frames the screen can't show only burn CPU. The rest wait for the next refresh.
                if let Some(at) = gfx.last_frame.map(|t| t + gfx.refresh)
                    && at > Instant::now()
                {
                    self.next_paint = Some(self.next_paint.map_or(at, |t| t.min(at)));
                    return;
                }
                self.paint(event_loop);
                return;
            }
            // Moving keeps the window's pixels; egui-winit would redraw the whole frame on every step.
            WindowEvent::Moved(_) => {
                self.placement = normal_placement(&gfx.window).or(self.placement);
                return;
            }
            WindowEvent::Resized(_) => {
                self.placement = normal_placement(&gfx.window).or(self.placement);
                // The window's pixels may be gone, so the next frame is drawn even if unchanged.
                gfx.on_screen = None;
            }
            WindowEvent::Occluded(_) | WindowEvent::ScaleFactorChanged { .. } => gfx.on_screen = None,
            // Paste reads egui-winit's buffer, so load the system clipboard into it first.
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state.is_pressed() && clipboard::is_paste(gfx.state.egui_input(), key) =>
            {
                if let Some(text) = clipboard::get() {
                    self.copied = text.clone();
                    gfx.state.set_clipboard_text(text);
                }
            }
            _ => {}
        }
        if gfx.state.on_window_event(&gfx.window, &event).repaint {
            gfx.window.request_redraw();
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: Repaint) {
        self.schedule(event.0);
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause
            && let Some(gfx) = &self.gfx
        {
            gfx.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Sleep until the next timed repaint, or until an event arrives.
        event_loop.set_control_flow(match self.next_paint {
            Some(at) if at <= Instant::now() => {
                if let Some(gfx) = &self.gfx {
                    gfx.window.request_redraw();
                }
                ControlFlow::Wait
            }
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        let _ = &self.proxy;
        let Some(app) = &mut self.app else { return };
        if let (Some(gfx), Some(p)) = (&self.gfx, self.placement) {
            let placement = WindowPlacement {
                maximized: shown_as(&gfx.window).0,
                ..p
            };
            if app.cfg.window != Some(placement) {
                app.cfg.window = Some(placement);
                app.save_config();
            }
        }
        // Closing in the middle of a drag must not lose the change.
        app.write_changes();
    }
}

/// Whether the window is (maximized, minimized), asked from Windows itself: winit updates its own
/// copy only after it has reported the move and resize that maximizing makes, which would then be
/// taken for the normal position and size.
#[cfg(windows)]
fn shown_as(window: &Window) -> (bool, bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsZoomed};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let hwnd = match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(w)) => w.hwnd.get() as windows_sys::Win32::Foundation::HWND,
        _ => unreachable!("a window on Windows has a Win32 handle"),
    };
    // SAFETY: the handle belongs to this live window.
    unsafe { (IsZoomed(hwnd) != 0, IsIconic(hwnd) != 0) }
}

#[cfg(not(windows))]
fn shown_as(window: &Window) -> (bool, bool) {
    (window.is_maximized(), window.is_minimized() == Some(true))
}

/// The window's position and size, unless it is maximized or minimized.
fn normal_placement(window: &Window) -> Option<WindowPlacement> {
    if shown_as(window) != (false, false) {
        return None;
    }
    let at = window.outer_position().ok()?;
    let size = window.inner_size();
    Some(WindowPlacement {
        x: at.x,
        y: at.y,
        width: size.width,
        height: size.height,
        maximized: false,
    })
}

/// Whether enough of the window's title bar would be on some monitor to grab it.
fn on_a_monitor(event_loop: &ActiveEventLoop, p: &WindowPlacement) -> bool {
    const GRAB: i32 = 60;
    event_loop.available_monitors().any(|m| {
        let (at, size) = (m.position(), m.size());
        let (left, right) = (at.x.max(p.x), (at.x + size.width as i32).min(p.x + p.width as i32));
        let top_visible = p.y >= at.y && p.y + GRAB <= at.y + size.height as i32;
        right - left >= GRAB && top_visible
    })
}

/// Where a shape can put pixels, in points.
fn reach(s: &egui::epaint::ClippedShape) -> egui::Rect {
    s.clip_rect.intersect(s.shape.visual_bounding_rect())
}

/// The part of the window whose shapes differ between two frames, in points, or None when the
/// frames are the same. Shapes are drawn in order, so everything between the first and the last
/// difference counts as changed.
fn changed_area(
    old: &[egui::epaint::ClippedShape],
    new: &[egui::epaint::ClippedShape],
) -> Option<egui::Rect> {
    let same_start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[same_start..], &new[same_start..]);
    let same_end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old, new) = (&old[..old.len() - same_end], &new[..new.len() - same_end]);
    if old.is_empty() && new.is_empty() {
        return None;
    }
    Some(
        old.iter()
            .chain(new)
            .map(reach)
            .fold(egui::Rect::NOTHING, |a, r| a.union(r)),
    )
}

/// Pixels covering `rect` (points) inside a `width` x `height` window, with a 2-pixel margin
/// for the soft edges egui draws around shapes.
fn pixel_area(rect: egui::Rect, ppp: f32, width: usize, height: usize) -> soft::Area {
    let edge = |v: f32, round: fn(f32) -> f32, margin: f32, max: usize| {
        (round(v * ppp) + margin).clamp(0.0, max as f32) as usize
    };
    soft::Area {
        x0: edge(rect.min.x, f32::floor, -2.0, width),
        y0: edge(rect.min.y, f32::floor, -2.0, height),
        x1: edge(rect.max.x, f32::ceil, 2.0, width),
        y1: edge(rect.max.y, f32::ceil, 2.0, height),
    }
}

/// The area as a rectangle to copy to the screen, or None when it holds no pixels.
fn damage_rect(area: soft::Area) -> Option<softbuffer::Rect> {
    Some(softbuffer::Rect {
        x: area.x0 as u32,
        y: area.y0 as u32,
        width: NonZeroU32::new(area.x1.checked_sub(area.x0)? as u32)?,
        height: NonZeroU32::new(area.y1.checked_sub(area.y0)? as u32)?,
    })
}

/// Time between two refreshes of `monitor`; zero (no limit) when Windows doesn't say.
fn refresh_interval(monitor: Option<&winit::monitor::MonitorHandle>) -> Duration {
    monitor
        .and_then(|m| m.refresh_rate_millihertz())
        .filter(|&mhz| mhz > 0)
        .map_or(Duration::ZERO, |mhz| {
            Duration::from_secs_f64(1000.0 / f64::from(mhz))
        })
}

/// egui clicks a widget when the mouse button comes back up; Prism reacts to the press. A press
/// on a widget that can only be clicked (buttons, rows, checkboxes, menus) is followed by its
/// release right away, so it acts in this frame. The real release later finds no press and does
/// nothing. Widgets that can also be dragged (text boxes, sliders, the instance list) are left
/// alone. The widget under the pointer is egui's hit test from the last frame.
fn click_on_press(raw: &mut egui::RawInput, ctx: &egui::Context) {
    use egui::{Event, PointerButton};
    let Some(target) = ctx.viewport(|v| v.hits.click) else {
        return;
    };
    if target.sense.senses_drag() {
        return;
    }
    let mut i = 0;
    while i < raw.events.len() {
        if let Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers,
        } = raw.events[i]
            && target.interact_rect.contains(pos)
        {
            i += 1;
            raw.events.insert(
                i,
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                },
            );
        }
        i += 1;
    }
}

/// egui spreads each mouse-wheel notch over ~0.1 s, but applies small precise steps (under
/// 8 points, what touchpads send) at once. Each notch becomes such steps, all in this frame,
/// so lists move the moment the wheel turns.
fn unsmooth_wheel(raw: &mut egui::RawInput, line_scroll_speed: f32) {
    use egui::{Event, MouseWheelUnit};
    let page = raw.screen_rect.map_or(600.0, |r| r.height());
    let mut events = Vec::with_capacity(raw.events.len());
    for e in raw.events.drain(..) {
        let Event::MouseWheel {
            unit,
            delta,
            modifiers,
        } = e
        else {
            events.push(e);
            continue;
        };
        let points = match unit {
            MouseWheelUnit::Point => delta,
            MouseWheelUnit::Line => delta * line_scroll_speed,
            MouseWheelUnit::Page => delta * page,
        };
        let steps = (points.x.abs().max(points.y.abs()) / 7.5)
            .ceil()
            .clamp(1.0, 1000.0);
        for _ in 0..steps as usize {
            events.push(Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: points / steps,
                modifiers,
            });
        }
    }
    raw.events = events;
}

/// Debug builds: simulate Explorer drag and drop for UI tests. `TXLAUNCHER_TEST_DROP` names a
/// file; while `<file>.hover` exists the window shows files hovering, and when `<file>` appears
/// its lines are dropped as paths (the file is then removed).
#[cfg(debug_assertions)]
fn test_drop(raw: &mut egui::RawInput) {
    let Ok(trigger) = std::env::var("TXLAUNCHER_TEST_DROP") else {
        return;
    };
    if std::path::Path::new(&format!("{trigger}.hover")).exists() {
        raw.hovered_files.push(egui::HoveredFile::default());
    }
    if let Ok(list) = std::fs::read_to_string(&trigger) {
        let _ = std::fs::remove_file(&trigger);
        for line in list.lines().filter(|l| !l.is_empty()) {
            raw.dropped_files.push(egui::DroppedFile {
                path: Some(line.into()),
                ..Default::default()
            });
        }
    }
}

/// Text clipboard. Windows uses the system clipboard; elsewhere (only used for development)
/// copy and paste stay inside the launcher.
mod clipboard {
    use super::winit;

    pub fn is_paste(input: &egui::RawInput, key: &winit::event::KeyEvent) -> bool {
        use winit::keyboard::{KeyCode, PhysicalKey};
        let m = input.modifiers;
        matches!(key.physical_key, PhysicalKey::Code(KeyCode::KeyV)) && m.command
            || matches!(key.physical_key, PhysicalKey::Code(KeyCode::Insert)) && m.shift
    }

    #[cfg(windows)]
    pub fn get() -> Option<String> {
        use windows_sys::Win32::System::DataExchange::*;
        use windows_sys::Win32::System::Memory::*;
        const CF_UNICODETEXT: u32 = 13;
        // SAFETY: standard clipboard sequence; the handle is only read while locked and the
        // clipboard is closed on every path.
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let mut out = None;
            let h = GetClipboardData(CF_UNICODETEXT);
            if !h.is_null() {
                let p = GlobalLock(h) as *const u16;
                if !p.is_null() {
                    let max = GlobalSize(h) / 2;
                    let len = (0..max).take_while(|&i| *p.add(i) != 0).count();
                    out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
                    GlobalUnlock(h);
                }
            }
            CloseClipboard();
            out
        }
    }

    #[cfg(windows)]
    pub fn set(text: &str) {
        use windows_sys::Win32::System::DataExchange::*;
        use windows_sys::Win32::System::Memory::*;
        const CF_UNICODETEXT: u32 = 13;
        let wide: Vec<u16> = text
            .replace("\r\n", "\n")
            .replace('\n', "\r\n")
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: the allocation is sized for `wide`; after SetClipboardData succeeds the system
        // owns it, otherwise it is freed here.
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return;
            }
            EmptyClipboard();
            let h = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
            if !h.is_null() {
                let p = GlobalLock(h) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                    GlobalUnlock(h);
                    if SetClipboardData(CF_UNICODETEXT, h).is_null() {
                        windows_sys::Win32::Foundation::GlobalFree(h);
                    }
                } else {
                    windows_sys::Win32::Foundation::GlobalFree(h);
                }
            }
            CloseClipboard();
        }
    }

    #[cfg(not(windows))]
    pub fn get() -> Option<String> {
        None
    }

    #[cfg(not(windows))]
    pub fn set(_: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scroll that egui applies in the first frame after one wheel notch (3 lines).
    fn first_frame_scroll(unsmooth: bool) -> f32 {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput {
            events: vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -3.0),
                modifiers: Default::default(),
            }],
            ..Default::default()
        };
        let line = ctx.options(|o| o.input_options.line_scroll_speed);
        if unsmooth {
            unsmooth_wheel(&mut raw, line);
        }
        let mut got = 0.0;
        let _ = ctx.run(raw, |ctx| got = ctx.input(|i| i.smooth_scroll_delta.y));
        got
    }

    #[test]
    fn wheel_scrolls_at_once() {
        let line = egui::Context::default().options(|o| o.input_options.line_scroll_speed);
        assert_eq!(first_frame_scroll(true), -3.0 * line);
        // egui on its own applies only part of it in the first frame.
        assert!(first_frame_scroll(false).abs() < 3.0 * line);
    }

    /// What `press_frames` saw in each frame.
    #[derive(Debug, PartialEq)]
    struct Frame {
        /// A release was added after a press.
        released: bool,
        clicked: bool,
    }

    /// Runs frames of a window holding a button and a number field (which can be dragged), after
    /// one frame without input. Returns each frame and the widgets' centres.
    fn press_frames(frames: Vec<Vec<egui::Event>>) -> (Vec<Frame>, egui::Pos2, egui::Pos2) {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        let (mut button, mut field, mut value) = (egui::Pos2::ZERO, egui::Pos2::ZERO, 5.0);
        let mut seen = Vec::new();
        for events in std::iter::once(Vec::new()).chain(frames) {
            let mut raw = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let before = raw.events.len();
            click_on_press(&mut raw, &ctx);
            let released = raw.events.len() > before;
            let mut clicked = false;
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let b = ui.button("Go");
                    clicked = b.clicked();
                    button = b.rect.center();
                    field = ui.add(egui::DragValue::new(&mut value)).rect.center();
                });
            });
            seen.push(Frame { released, clicked });
        }
        seen.remove(0);
        (seen, button, field)
    }

    /// Hovers `at`, presses there, then releases.
    fn click_frames(at: egui::Pos2) -> Vec<Vec<egui::Event>> {
        vec![
            vec![egui::Event::PointerMoved(at)],
            vec![pointer(at, true)],
            vec![pointer(at, false)],
        ]
    }

    fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn only_the_changed_shape_is_redrawn() {
        let rect = |x: f32, color| egui::epaint::ClippedShape {
            clip_rect: egui::Rect::EVERYTHING,
            shape: egui::Shape::rect_filled(
                egui::Rect::from_min_size(egui::pos2(x, 0.0), egui::vec2(10.0, 10.0)),
                0.0,
                color,
            ),
        };
        let old = [rect(0.0, egui::Color32::RED), rect(50.0, egui::Color32::RED)];
        assert_eq!(changed_area(&old, &old), None);
        let new = [rect(0.0, egui::Color32::RED), rect(50.0, egui::Color32::BLUE)];
        let area = changed_area(&old, &new).unwrap();
        assert!(area.min.x >= 50.0 && area.max.x <= 61.0, "{area:?}");
    }

    const fn frame(released: bool, clicked: bool) -> Frame {
        Frame { released, clicked }
    }

    #[test]
    fn a_press_clicks_a_button_once() {
        // Layout doesn't depend on input, so a run without input tells where the widgets are.
        let (_, button, _) = press_frames(Vec::new());
        let (seen, _, _) = press_frames(click_frames(button));
        assert_eq!(seen, [frame(false, false), frame(true, true), frame(false, false)]);
    }

    #[test]
    fn a_press_leaves_draggable_widgets_alone() {
        let (_, _, field) = press_frames(Vec::new());
        let (seen, _, _) = press_frames(click_frames(field));
        assert!(seen.iter().all(|f| !f.released), "{seen:?}");
    }
}
