//! The window: winit for the OS window and input, glutin for the OpenGL context, egui_glow to
//! draw. Replaces eframe, which forces clipboard and link-opening crates the launcher doesn't
//! need (clipboard is a few Win32 calls here; links open through `util::open_url`).

use anyhow::{Context as _, Result, anyhow};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui_winit::winit;
use glutin::context::{NotCurrentGlContext, PossiblyCurrentContext};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::surface::{GlSurface, Surface, WindowSurface};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Window, WindowId};

use crate::ui::App;

pub struct Options {
    pub title: &'static str,
    pub size: [f32; 2],
    pub min_size: [f32; 2],
    pub icon: crate::icon_art::Rgba,
}

/// Asks the event loop to paint, from any thread, after `Duration`.
struct Repaint(Duration);

struct Gl {
    window: Window,
    context: PossiblyCurrentContext,
    surface: Surface<WindowSurface>,
    painter: egui_glow::Painter,
    state: egui_winit::State,
}

struct Runner {
    options: Options,
    proxy: EventLoopProxy<Repaint>,
    ctx: egui::Context,
    app: Option<App>,
    gl: Option<Gl>,
    /// Earliest time a repaint was asked for.
    next_paint: Option<Instant>,
    /// Last text egui put on its clipboard, to notice copies.
    copied: String,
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
        gl: None,
        next_paint: None,
        copied: String::new(),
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
    fn create(&mut self, event_loop: &ActiveEventLoop) -> Result<Gl> {
        let o = &self.options;
        let icon =
            winit::window::Icon::from_rgba(o.icon.pixels.clone(), o.icon.width, o.icon.height).ok();
        let attrs = Window::default_attributes()
            .with_title(o.title)
            .with_inner_size(winit::dpi::LogicalSize::new(o.size[0], o.size[1]))
            .with_min_inner_size(winit::dpi::LogicalSize::new(o.min_size[0], o.min_size[1]))
            .with_window_icon(icon)
            // Shown after the first frame is drawn, so it doesn't flash white.
            .with_visible(false);
        let template = glutin::config::ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(None)
            .with_depth_size(0)
            .with_stencil_size(0)
            .with_transparency(false);
        let (window, config) = glutin_winit::DisplayBuilder::new()
            .with_window_attributes(Some(attrs.clone()))
            .build(event_loop, template, |mut configs| {
                configs
                    .next()
                    .expect("glutin always offers at least one config")
            })
            .map_err(|e| anyhow!("{e}"))
            .context("OpenGL isn't available")?;
        let window = match window {
            Some(w) => w,
            None => glutin_winit::finalize_window(event_loop, attrs, &config)
                .context("creating the window")?,
        };
        let raw = window.window_handle().context("window handle")?.as_raw();
        let display = config.display();
        // SAFETY: the window handle is valid for as long as `window`, which outlives the context.
        let context = unsafe {
            display
                .create_context(
                    &config,
                    &glutin::context::ContextAttributesBuilder::new().build(Some(raw)),
                )
                .or_else(|_| {
                    display.create_context(
                        &config,
                        &glutin::context::ContextAttributesBuilder::new()
                            .with_context_api(glutin::context::ContextApi::Gles(None))
                            .build(Some(raw)),
                    )
                })
                .context("creating an OpenGL context")?
        };
        let (w, h): (u32, u32) = window.inner_size().into();
        let attrs = glutin::surface::SurfaceAttributesBuilder::<WindowSurface>::new().build(
            raw,
            NonZeroU32::new(w).unwrap_or(NonZeroU32::MIN),
            NonZeroU32::new(h).unwrap_or(NonZeroU32::MIN),
        );
        // SAFETY: as above, the window outlives the surface.
        let surface = unsafe { display.create_window_surface(&config, &attrs) }
            .context("creating the window surface")?;
        let context = context
            .make_current(&surface)
            .context("activating the OpenGL context")?;
        // Vsync; failing to set it only costs smoothness.
        let _ = surface.set_swap_interval(
            &context,
            glutin::surface::SwapInterval::Wait(NonZeroU32::MIN),
        );
        // SAFETY: the context is current on this thread.
        let gl = unsafe {
            glow::Context::from_loader_function(|s| {
                let s = std::ffi::CString::new(s).expect("GL function names have no NUL");
                display.get_proc_address(&s)
            })
        };
        let painter = egui_glow::Painter::new(Arc::new(gl), "", None, true).map_err(|e| {
            anyhow!(
                "{e}. The graphics driver needs OpenGL 2.0 or newer; updating it usually helps."
            )
        })?;
        let state = egui_winit::State::new(
            self.ctx.clone(),
            egui::ViewportId::ROOT,
            event_loop,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(painter.max_texture_side()),
        );
        Ok(Gl {
            window,
            context,
            surface,
            painter,
            state,
        })
    }

    fn paint(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(gl), Some(app)) = (self.gl.as_mut(), self.app.as_mut()) else {
            return;
        };
        self.next_paint = None;
        let mut raw_input = gl.state.take_egui_input(&gl.window);
        let line = self.ctx.options(|o| o.input_options.line_scroll_speed);
        unsmooth_wheel(&mut raw_input, line);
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
        gl.state
            .handle_platform_output(&gl.window, output.platform_output);
        // egui-winit keeps copies in its own buffer; pass new ones on to the system clipboard.
        if let Some(text) = gl.state.clipboard_text()
            && text != self.copied
        {
            clipboard::set(&text);
            self.copied = text;
        }

        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let size: [u32; 2] = gl.window.inner_size().into();
        gl.painter.clear(size, [0.0, 0.0, 0.0, 1.0]);
        gl.painter.paint_and_update_textures(
            size,
            output.pixels_per_point,
            &primitives,
            &output.textures_delta,
        );
        if let Err(e) = gl.surface.swap_buffers(&gl.context) {
            eprintln!("swap_buffers: {e}");
        }
        if !self.shown {
            gl.window.set_visible(true);
            self.shown = true;
        }
        if close {
            event_loop.exit();
        }
    }

    fn schedule(&mut self, delay: Duration) {
        let Some(gl) = &self.gl else { return };
        if delay.is_zero() {
            gl.window.request_redraw();
        } else if let Some(at) = Instant::now().checked_add(delay) {
            self.next_paint = Some(self.next_paint.map_or(at, |t| t.min(at)));
        }
    }
}

impl ApplicationHandler<Repaint> for Runner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gl.is_some() {
            return;
        }
        match self.create(event_loop) {
            Ok(gl) => {
                self.gl = Some(gl);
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
        let Some(gl) = self.gl.as_mut() else { return };
        match &event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            }
            WindowEvent::RedrawRequested => {
                self.paint(event_loop);
                return;
            }
            WindowEvent::Resized(size) => {
                if let (Some(w), Some(h)) =
                    (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
                {
                    gl.surface.resize(&gl.context, w, h);
                }
            }
            // Paste reads egui-winit's buffer, so load the system clipboard into it first.
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state.is_pressed() && clipboard::is_paste(gl.state.egui_input(), key) =>
            {
                if let Some(text) = clipboard::get() {
                    self.copied = text.clone();
                    gl.state.set_clipboard_text(text);
                }
            }
            _ => {}
        }
        if gl.state.on_window_event(&gl.window, &event).repaint {
            gl.window.request_redraw();
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: Repaint) {
        self.schedule(event.0);
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause
            && let Some(gl) = &self.gl
        {
            gl.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Sleep until the next timed repaint, or until an event arrives.
        event_loop.set_control_flow(match self.next_paint {
            Some(at) if at <= Instant::now() => {
                if let Some(gl) = &self.gl {
                    gl.window.request_redraw();
                }
                ControlFlow::Wait
            }
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(gl) = self.gl.as_mut() {
            gl.painter.destroy();
        }
        let _ = &self.proxy;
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
}
