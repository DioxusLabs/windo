//! A plain windo `ApplicationHandler`, rendered with softbuffer, running inside a `RustView`
//! through `windo-android-view`.
//!
//! Nothing in `App` is Android-specific, and there is no JNI here: the Java `RustView` calls
//! `main`, at the bottom of this file.

#![cfg(target_os = "android")]

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use font8x8::UnicodeFonts;
use windo_android_view::{EventLoop, Plain};
use windo_core::application::ApplicationHandler;
use windo_core::event::{
    ElementState, FingerId, PointerKind, PointerSource, StartCause, WindowEvent,
};
use windo_core::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use windo_core::keyboard::{Key, NamedKey};
use windo_core::window::{
    ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData, Theme, Window, WindowAttributes,
    WindowId,
};

const TICK: Duration = Duration::from_millis(500);
const DARK_BACKGROUND: u32 = 0x10_14_1c;
const LIGHT_BACKGROUND: u32 = 0xf4_f6_fa;
const PALETTE: [u32; 6] = [0xff5c5c, 0x5cd65c, 0x5c9cff, 0xffd24d, 0xd66cff, 0x4dd2d2];

type Surface = softbuffer::Surface<Arc<dyn Window>, Arc<dyn Window>>;

struct App {
    proxy: EventLoopProxy,
    /// Number of wake-ups sent by the background thread.
    proxy_sent: Arc<AtomicU32>,
    proxy_received: u32,
    window: Option<Arc<dyn Window>>,
    surface: Option<Surface>,
    surfaces_created: u32,
    surfaces_destroyed: u32,
    resumed: u32,
    suspended: u32,
    focused: bool,
    next_tick: Instant,
    ticks: u32,
    frames: u32,
    touches_down: u32,
    touch_moves: u32,
    active_touches: Vec<(FingerId, f64, f64)>,
    /// Painted dots: x, y, colour.
    dots: Vec<(i32, i32, u32)>,
    keys: u32,
    last_key: String,
    text: String,
    keyboard_shown: bool,
    /// The keyboard button, in physical pixels: x, y, width, height.
    button: (i32, i32, i32, i32),
}

impl App {
    fn new(proxy: EventLoopProxy) -> Self {
        Self {
            proxy,
            proxy_sent: Arc::new(AtomicU32::new(0)),
            proxy_received: 0,
            window: None,
            surface: None,
            surfaces_created: 0,
            surfaces_destroyed: 0,
            resumed: 0,
            suspended: 0,
            focused: false,
            next_tick: Instant::now() + TICK,
            ticks: 0,
            frames: 0,
            touches_down: 0,
            touch_moves: 0,
            active_touches: Vec::new(),
            dots: Vec::new(),
            keys: 0,
            last_key: String::from("-"),
            text: String::new(),
            keyboard_shown: false,
            button: (0, 0, 0, 0),
        }
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn toggle_keyboard(&mut self) {
        let Some(window) = &self.window else { return };
        let request = if self.keyboard_shown {
            ImeRequest::Disable
        } else {
            let enable = ImeEnableRequest::new(ImeCapabilities::new(), ImeRequestData::default());
            ImeRequest::Enable(enable.unwrap())
        };
        match window.request_ime_update(request) {
            Ok(()) => self.keyboard_shown = !self.keyboard_shown,
            Err(err) => log::warn!("request_ime_update failed: {err}"),
        }
    }

    fn in_button(&self, x: f64, y: f64) -> bool {
        let (bx, by, bw, bh) = self.button;
        (bx..bx + bw).contains(&(x as i32)) && (by..by + bh).contains(&(y as i32))
    }

    fn paint(&mut self, finger_id: FingerId, x: f64, y: f64) {
        let colour = PALETTE[finger_id.into_raw() % PALETTE.len()];
        if self.dots.len() >= 20_000 {
            self.dots.remove(0);
        }
        self.dots.push((x as i32, y as i32, colour));
    }

    fn draw(&mut self) {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else { return };
        let size = window.surface_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        self.frames += 1;
        let scale_factor = window.scale_factor();
        let scale = (scale_factor.round() as i32).max(1);
        let theme = window.theme();
        let light = theme == Some(Theme::Light);
        let background = if light { LIGHT_BACKGROUND } else { DARK_BACKGROUND };
        // The colours are chosen for a dark background: darken them on a light one.
        let foreground = |colour: u32| if light { (colour >> 1) & 0x7f7f7f } else { colour };

        surface.resize(width, height).unwrap();
        let mut buffer = surface.buffer_mut().unwrap();
        let mut canvas =
            Canvas { pixels: &mut buffer, width: size.width as i32, height: size.height as i32 };
        canvas.pixels.fill(background);

        for &(x, y, colour) in &self.dots {
            canvas.disc(x, y, 5 * scale, colour);
        }
        for &(_, x, y) in &self.active_touches {
            canvas.disc(x as i32, y as i32, 22 * scale, foreground(0xffffff));
            canvas.disc(x as i32, y as i32, 18 * scale, background);
        }

        let blink = if self.ticks.is_multiple_of(2) { '*' } else { ' ' };
        let lines = [
            (0xffffff, format!("WINDO-ANDROID-VIEW DEMO {blink}")),
            (0xaab4c8, format!("surface {}x{} scale {scale_factor:.2}", size.width, size.height)),
            (0xaab4c8, format!("theme {theme:?}")),
            (
                0xaab4c8,
                format!(
                    "  created {} destroyed {}",
                    self.surfaces_created, self.surfaces_destroyed
                ),
            ),
            (
                0xaab4c8,
                format!(
                    "resumed {} suspended {} focused {}",
                    self.resumed, self.suspended, self.focused
                ),
            ),
            (
                0x5cd65c,
                format!(
                    "touch: down {} moves {} active {}",
                    self.touches_down,
                    self.touch_moves,
                    self.active_touches.len()
                ),
            ),
            (0xffd24d, format!("keys: {} last {}", self.keys, self.last_key)),
            (0xffd24d, format!("text: {}_", self.text)),
            (
                0x5c9cff,
                format!(
                    "proxy wake-ups: {} (sent {} by thread)",
                    self.proxy_received,
                    self.proxy_sent.load(Ordering::Relaxed)
                ),
            ),
            (0xd66cff, format!("timer ticks: {} frames: {}", self.ticks, self.frames)),
        ];
        let line_height = 12 * scale;
        let margin = 8 * scale;
        let mut y = 40 * scale;
        for (colour, line) in &lines {
            canvas.text(margin, y, scale, foreground(*colour), line);
            y += line_height;
        }

        let label = if self.keyboard_shown { "HIDE KEYBOARD" } else { "SHOW KEYBOARD" };
        let button =
            (margin, y + 4 * scale, (label.len() as i32 * 8 + 16) * scale * 3 / 2, 36 * scale);
        canvas.rect(button.0, button.1, button.2, button.3, 0x2d6cdf);
        canvas.text(button.0 + 12 * scale, button.1 + 12 * scale, scale * 3 / 2, 0xffffff, label);
        y += button.3 + 12 * scale;
        canvas.text(margin, y, scale, foreground(0x6b7385), "touch below to paint");
        self.button = button;

        window.pre_present_notify();
        buffer.present().unwrap();
    }
}

impl ApplicationHandler for App {
    fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
        match cause {
            StartCause::Init => {
                log::info!("new_events: Init");
                // Wake the event loop up from another thread once a second.
                let proxy = self.proxy.clone();
                let sent = self.proxy_sent.clone();
                std::thread::Builder::new()
                    .name("proxy-waker".into())
                    .spawn(move || {
                        loop {
                            std::thread::sleep(Duration::from_secs(1));
                            sent.fetch_add(1, Ordering::Relaxed);
                            proxy.wake_up();
                        }
                    })
                    .unwrap();
            },
            StartCause::ResumeTimeReached { .. } => {
                self.ticks += 1;
                self.next_tick += TICK;
                // Don't try to catch up after having been in the background.
                let now = Instant::now();
                if self.next_tick < now {
                    self.next_tick = now + TICK;
                }
                self.request_redraw();
            },
            _ => {},
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_tick));
    }

    fn resumed(&mut self, _event_loop: &dyn ActiveEventLoop) {
        log::info!("resumed");
        self.resumed += 1;
    }

    fn suspended(&mut self, _event_loop: &dyn ActiveEventLoop) {
        log::info!("suspended");
        self.suspended += 1;
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        log::info!("can_create_surfaces");
        self.surfaces_created += 1;
        let window = match &self.window {
            Some(window) => window.clone(),
            None => {
                let window: Arc<dyn Window> =
                    Arc::from(event_loop.create_window(WindowAttributes::default()).unwrap());
                log::info!("created window {:?}", window.id());
                self.window = Some(window.clone());
                window
            },
        };
        let context = softbuffer::Context::new(window.clone()).unwrap();
        self.surface = Some(softbuffer::Surface::new(&context, window).unwrap());
    }

    fn destroy_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {
        log::info!("destroy_surfaces");
        self.surfaces_destroyed += 1;
        self.surface = None;
    }

    fn proxy_wake_up(&mut self, _event_loop: &dyn ActiveEventLoop) {
        self.proxy_received += 1;
        log::info!(
            "proxy_wake_up #{} on thread {:?}",
            self.proxy_received,
            std::thread::current().id()
        );
        self.request_redraw();
    }

    fn window_event(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.window.as_ref().is_some_and(|window| window.id() != window_id) {
            log::warn!("event for unknown window {window_id:?}: {event:?}");
            return;
        }
        match event {
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::SurfaceResized(size) => {
                log::info!("SurfaceResized: {size:?}");
            },
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                log::info!("ScaleFactorChanged: {scale_factor}");
            },
            WindowEvent::ThemeChanged(theme) => {
                log::info!("ThemeChanged: {theme:?}");
                self.request_redraw();
            },
            WindowEvent::Focused(focused) => {
                log::info!("Focused: {focused}");
                self.focused = focused;
                self.request_redraw();
            },
            WindowEvent::PointerButton {
                state: ElementState::Pressed, position, button, ..
            } => {
                log::info!("PointerButton pressed at {position:?}: {button:?}");
                self.touches_down += 1;
                if self.in_button(position.x, position.y) {
                    self.toggle_keyboard();
                }
                self.request_redraw();
            },
            WindowEvent::PointerEntered {
                position, kind: PointerKind::Touch(finger_id), ..
            } => {
                self.active_touches.push((finger_id, position.x, position.y));
                if !self.in_button(position.x, position.y) {
                    self.paint(finger_id, position.x, position.y);
                }
            },
            WindowEvent::PointerMoved {
                position,
                source: PointerSource::Touch { finger_id, .. },
                ..
            } => {
                self.touch_moves += 1;
                if let Some(touch) = self.active_touches.iter_mut().find(|t| t.0 == finger_id) {
                    // Interpolate, so that fast moves leave a continuous line.
                    let (x0, y0) = (touch.1, touch.2);
                    (touch.1, touch.2) = (position.x, position.y);
                    let steps = ((position.x - x0).hypot(position.y - y0) / 6.0).ceil().max(1.0);
                    for i in 1..=steps as u32 {
                        let t = i as f64 / steps;
                        self.paint(
                            finger_id,
                            x0 + (position.x - x0) * t,
                            y0 + (position.y - y0) * t,
                        );
                    }
                }
                self.request_redraw();
            },
            WindowEvent::PointerLeft { kind: PointerKind::Touch(finger_id), .. } => {
                self.active_touches.retain(|t| t.0 != finger_id);
                self.request_redraw();
            },
            WindowEvent::KeyboardInput { event, .. } => {
                log::info!("KeyboardInput: {event:?}");
                self.keys += 1;
                self.last_key = format!("{:?} {:?}", event.logical_key, event.state);
                if event.state == ElementState::Pressed {
                    match (&event.logical_key, &event.text) {
                        (Key::Named(NamedKey::Backspace), _) => {
                            self.text.pop();
                        },
                        (Key::Named(NamedKey::Enter), _) => self.text.clear(),
                        (_, Some(text)) => self.text.push_str(text),
                        _ => {},
                    }
                }
                self.request_redraw();
            },
            _ => {},
        }
    }
}

struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
}

impl Canvas<'_> {
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, colour: u32) {
        let (x0, x1) = (x.clamp(0, self.width), (x + w).clamp(0, self.width));
        let (y0, y1) = (y.clamp(0, self.height), (y + h).clamp(0, self.height));
        for row in y0..y1 {
            let start = (row * self.width) as usize;
            self.pixels[start + x0 as usize..start + x1 as usize].fill(colour);
        }
    }

    fn disc(&mut self, cx: i32, cy: i32, radius: i32, colour: u32) {
        for dy in -radius..=radius {
            let half = ((radius * radius - dy * dy) as f64).sqrt() as i32;
            self.rect(cx - half, cy + dy, 2 * half + 1, 1, colour);
        }
    }

    fn text(&mut self, x: i32, y: i32, scale: i32, colour: u32, text: &str) {
        let mut x = x;
        for c in text.chars() {
            let glyph = font8x8::BASIC_FONTS.get(c).or_else(|| font8x8::BASIC_FONTS.get('?'));
            for (row, bits) in glyph.into_iter().flatten().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        self.rect(x + col * scale, y + row as i32 * scale, scale, scale, colour);
                    }
                }
            }
            x += 8 * scale;
        }
    }
}

pub fn main() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Debug)
            .with_tag("windo-demo"),
    );
    // `RustView` installs the view's event loop before calling `main`.
    let event_loop = EventLoop::current().expect("main was not called by a RustView");
    let app = App::new(event_loop.create_proxy());
    // Register and return: `App` is driven from the view's callbacks on the UI thread.
    event_loop.register_app(Plain(app));
}

windo_android_view::android_view_main!(main);
