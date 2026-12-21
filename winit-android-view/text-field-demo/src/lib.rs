//! A Parley text field in a `WinitView`, edited through `TextInputClient` by Android's input
//! method. This is `text-input-parley`'s `text_field` example, as an Android library.
//!
//! The left half of the bar at the top of the view inserts text at the start of the document when
//! it is tapped, and the right half hides the on-screen keyboard while the field keeps focus,
//! as an edit that does not come from the input method. Every change is logged.

#![cfg(target_os = "android")]

use std::num::NonZeroU32;
use std::sync::Arc;

use parley::{
    FontContext, Generation, GenericFamily, LayoutContext, PlainEditor, PositionedLayoutItem,
    StyleProperty,
};
use text_input_client::{
    KeyboardState, Point, Selection, TextInputClient, TextInputTraits, TextInputUpdate, UpdateSink,
    WindowSpace,
};
use text_input_parley::PlainEditorClient;
use vello_cpu::kurbo::{Affine, Rect};
use vello_cpu::peniko::Color;
use vello_cpu::{Glyph, Pixmap, RenderContext, Resources};
use windo::text_input::apply_key_event;
use windo::{Handler, Window};
use winit_android_view::EventLoop;
use winit_core::application::ApplicationHandler;
use winit_core::event::{ButtonSource, ElementState, MouseButton, WindowEvent};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::keyboard::ModifiersState;
use winit_core::window::{WindowAttributes, WindowId};

/// Space around the text field, in logical pixels.
const PADDING: f64 = 16.0;
const FONT_SIZE: f32 = 20.0;
/// The height of the bar that makes an edit of the application's own, in logical pixels.
const BAR: f64 = 72.0;
const BAR_COLOR: Color = Color::from_rgb8(0x3b, 0x6e, 0xa5);
const HIDE_COLOR: Color = Color::from_rgb8(0x8a, 0x3b, 0x3b);

const BACKGROUND: Color = Color::from_rgb8(0xfb, 0xfa, 0xf7);
const SELECTION: Color = Color::from_rgb8(0xb5, 0xd5, 0xff);
const COMPOSITION: Color = Color::from_rgb8(0xff, 0xec, 0xb3);
const CARET: Color = Color::from_rgb8(0x1a, 0x1a, 0x1a);

/// The text colour, as Parley's brush.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ink(Color);

impl Default for Ink {
    fn default() -> Self {
        Self(Color::from_rgb8(0x1a, 0x1a, 0x1a))
    }
}

type Field = WindowSpace<PlainEditorClient<Ink>>;

struct Graphics {
    window: Arc<dyn Window>,
    surface: softbuffer::Surface<Arc<dyn Window>, Arc<dyn Window>>,
    renderer: RenderContext,
    pixmap: Pixmap,
}

struct App {
    field: Field,
    graphics: Option<Graphics>,
    resources: Resources,
    modifiers: ModifiersState,
    /// Where a pointer drag started, as a document offset.
    drag_anchor: Option<usize>,
    /// The only widget is the text field, so it has focus whenever the window does.
    focused: bool,
    /// The state of the editor that was last drawn.
    drawn: Option<Generation>,
    /// The top of the part of the surface that the on-screen keyboard covers.
    keyboard_top: Option<f64>,
    /// How far the text is scrolled up, in physical pixels.
    scroll: f64,
}

impl App {
    fn new() -> Self {
        let mut editor = PlainEditor::new(FONT_SIZE);
        editor.set_text("Zoë 日本語 😀 naïve ");
        let styles = editor.edit_styles();
        styles.insert(GenericFamily::SansSerif.into());
        styles.insert(StyleProperty::Brush(Ink::default()));
        let mut traits = TextInputTraits::default();
        traits.multiline = true;
        let mut client = PlainEditorClient::new(editor, FontContext::new(), LayoutContext::new())
            .with_traits(traits);
        let end = client.len();
        client.set_selection(Selection::caret(end));
        Self {
            field: WindowSpace::new(client),
            graphics: None,
            resources: Resources::new(),
            modifiers: ModifiersState::empty(),
            drag_anchor: None,
            focused: false,
            drawn: None,
            keyboard_top: None,
            scroll: 0.0,
        }
    }

    /// Fit the text field to the window.
    fn layout(&mut self) {
        let Some(graphics) = &mut self.graphics else {
            return;
        };
        let size = graphics.window.surface_size();
        let scale = graphics.window.scale_factor();
        let (width, height) = (size.width.max(1), size.height.max(1));
        let (width16, height16) =
            (width.min(u16::MAX as u32) as u16, height.min(u16::MAX as u32) as u16);
        graphics
            .surface
            .resize(NonZeroU32::new(width).unwrap(), NonZeroU32::new(height).unwrap())
            .expect("resizing the surface");
        graphics.renderer = RenderContext::new(width16, height16);
        graphics.pixmap = Pixmap::new(width16, height16);

        // The editor lays out in physical pixels, so all that is left for `WindowSpace` to do
        // is to move the field to its place in the window.
        let padding = PADDING * scale;
        let editor = self.field.inner_mut().editor_mut();
        editor.set_scale(scale as f32);
        editor.set_width(Some((width as f64 - 2.0 * padding).max(1.0) as f32));
        self.field.set_origin(Point::new(padding, BAR * scale + padding - self.scroll));

        // The editor was changed directly, so the client has to be told.
        self.field.inner_mut().notify(TextInputUpdate::LayoutChanged);
        graphics.window.request_redraw();
    }

    /// Scroll the text so that the caret is below the bar and above the on-screen keyboard.
    fn scroll_to_caret(&mut self) {
        let Some(graphics) = &self.graphics else {
            return;
        };
        let scale = graphics.window.scale_factor();
        let padding = PADDING * scale;
        let top = BAR * scale + padding;
        let height = graphics.window.surface_size().height as f64;
        let bottom = self.keyboard_top.unwrap_or(height).min(height) - padding;
        let focus = self.field.selection().focus;
        let Some(caret) = self.field.rect_for_range(focus..focus) else {
            return;
        };
        let mut scroll = self.scroll;
        if caret.y1 > bottom {
            scroll += caret.y1 - bottom;
        }
        if caret.y0 + self.scroll - scroll < top {
            scroll -= top - (caret.y0 + self.scroll - scroll);
        }
        let scroll = scroll.max(0.0).round();
        if scroll != self.scroll {
            self.scroll = scroll;
            self.field.set_origin(Point::new(padding, top - scroll));
            // The text moved in the window, which the input method is told like any other
            // change of layout.
            self.field.inner_mut().notify(TextInputUpdate::LayoutChanged);
            graphics.window.request_redraw();
        }
    }

    fn draw(&mut self) {
        let Some(graphics) = &mut self.graphics else {
            return;
        };
        let field = &mut self.field;
        let renderer = &mut graphics.renderer;
        let (width, height) = (graphics.pixmap.width(), graphics.pixmap.height());
        let scale = graphics.window.scale_factor();

        renderer.reset();
        renderer.set_paint(BACKGROUND);
        renderer.fill_rect(&Rect::new(0.0, 0.0, width as f64, height as f64));

        // Selection, composition and caret, in window space, straight from the trait.
        let selection = field.selection();
        let composition = field.composition();
        let mut fill = |field: &mut Field, range, color: Color| {
            renderer.set_paint(color);
            field.rects_for_range(range, &mut |line| {
                let r = line.rect;
                renderer.fill_rect(&Rect::new(r.x0, r.y0, r.x1, r.y1));
            });
        };
        if let Some(composition) = composition {
            fill(field, composition, COMPOSITION);
        }
        if !selection.is_collapsed() {
            fill(field, selection.range(), SELECTION);
        }
        if let Some(caret) = field.rect_for_range(selection.focus..selection.focus) {
            renderer.set_paint(CARET);
            let width = (1.5 * scale).round().max(1.0);
            renderer.fill_rect(&Rect::new(caret.x0, caret.y0, caret.x0 + width, caret.y1));
        }

        // The text, in the editor's own space.
        let origin = field.origin();
        renderer.set_transform(Affine::translate((origin.x, origin.y)));
        let client = field.inner_mut();
        let _ = client.bounds(); // Brings the layout up to date.
        if let Some(layout) = client.editor().try_layout() {
            for line in layout.lines() {
                for item in line.items() {
                    let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                        continue;
                    };
                    let run = glyph_run.run();
                    let style = glyph_run.style();
                    renderer.set_paint(style.brush.0);
                    let glyphs = glyph_run.positioned_glyphs().map(|glyph| Glyph {
                        id: glyph.id,
                        x: glyph.x,
                        y: glyph.y,
                    });
                    let _ = renderer
                        .glyph_run(&mut self.resources, run.font())
                        .font_size(run.font_size())
                        .hint(true)
                        .normalized_coords(bytemuck::cast_slice(run.normalized_coords()))
                        .fill_glyphs(glyphs);
                    // Parley underlines the text being composed.
                    if let Some(underline) = &style.underline {
                        let metrics = run.font_metrics();
                        let y = glyph_run.baseline()
                            - underline.offset.unwrap_or(metrics.underline_offset);
                        let size = underline.size.unwrap_or(metrics.underline_size).max(1.0);
                        let x = glyph_run.offset();
                        renderer.set_paint(underline.brush.0);
                        renderer.fill_rect(&Rect::new(
                            x as f64,
                            y as f64,
                            (x + glyph_run.advance()) as f64,
                            (y + size) as f64,
                        ));
                    }
                }
            }
        }
        renderer.set_transform(Affine::IDENTITY);

        // The bar, over whatever text is scrolled under it. Its right half hides the keyboard.
        renderer.set_paint(BAR_COLOR);
        renderer.fill_rect(&Rect::new(0.0, 0.0, width as f64 / 2.0, BAR * scale));
        renderer.set_paint(HIDE_COLOR);
        renderer.fill_rect(&Rect::new(width as f64 / 2.0, 0.0, width as f64, BAR * scale));

        renderer.flush();
        renderer.render(&mut graphics.pixmap, &mut self.resources);
        let mut buffer = graphics.surface.buffer_mut().expect("the surface's buffer");
        for (dst, src) in buffer.iter_mut().zip(graphics.pixmap.data()) {
            *dst = (src.r as u32) << 16 | (src.g as u32) << 8 | src.b as u32;
        }
        graphics.window.pre_present_notify();
        buffer.present().expect("presenting");
    }
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        let attributes = WindowAttributes::default();
        let window: Arc<dyn Window> =
            Arc::from(windo::create_window(event_loop, attributes).expect("creating a window"));
        // From here on the field tells the window, and so the input method, what changes in it.
        let sink = UpdateSink::new({
            let window = window.clone();
            move |update| window.send_ime_update(update)
        });
        self.field.inner_mut().set_update_sink(sink.clone());
        self.field.set_update_sink(sink);
        let context = softbuffer::Context::new(window.clone()).expect("a softbuffer context");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("a surface");
        self.graphics = Some(Graphics {
            window,
            surface,
            renderer: RenderContext::new(1, 1),
            pixmap: Pixmap::new(1, 1),
        });
        self.layout();
    }

    fn destroy_surfaces(&mut self, _: &dyn ActiveEventLoop) {
        self.graphics = None;
    }

    fn about_to_wait(&mut self, _: &dyn ActiveEventLoop) {
        self.redraw_if_changed();
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if self.graphics.is_none() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::SurfaceResized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.layout()
            },
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Focused(focused) => self.focused = focused,
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                // The client reports what the key changed; nothing to do here.
                apply_key_event(&mut self.field, &event, self.modifiers);
            },
            WindowEvent::PointerButton {
                state,
                position,
                button: ButtonSource::Mouse(MouseButton::Left) | ButtonSource::Touch { .. },
                ..
            } => match state {
                ElementState::Pressed => {
                    let scale = self.graphics.as_ref().map_or(1.0, |g| g.window.scale_factor());
                    let width = self.graphics.as_ref().map_or(0, |g| g.window.surface_size().width);
                    if position.y < BAR * scale {
                        if position.x < width as f64 / 2.0 {
                            // An edit that the input method did not make. The client reports
                            // it.
                            self.field.replace(0..0, "[app] ");
                        } else {
                            // The field keeps focus, and keys of a hardware keyboard still
                            // edit it.
                            if let Some(graphics) = &self.graphics {
                                graphics.window.hide_keyboard();
                            }
                        }
                        return;
                    }
                    // A tap on the field brings back a keyboard that was dismissed.
                    if let Some(graphics) = &self.graphics {
                        graphics.window.show_keyboard();
                    }
                    let Some(offset) = self.field.hit_test(Point::new(position.x, position.y))
                    else {
                        return;
                    };
                    let anchor = if self.modifiers.shift_key() {
                        self.field.selection().anchor
                    } else {
                        offset
                    };
                    self.drag_anchor = Some(anchor);
                    self.field.set_selection(Selection::new(anchor, offset));
                    // A click ends whatever was being composed.
                    self.field.finish_composition();
                    self.field.notify(TextInputUpdate::Reset);
                },
                ElementState::Released => self.drag_anchor = None,
            },
            WindowEvent::PointerMoved { position, .. } => {
                let Some(anchor) = self.drag_anchor else {
                    return;
                };
                if let Some(offset) = self.field.hit_test(Point::new(position.x, position.y)) {
                    let selection = Selection::new(anchor, offset);
                    self.field.set_selection(selection);
                }
            },
            _ => {},
        }
    }
}

impl App {
    /// Redraw if the editor changed, whoever changed it: this, or the input method.
    fn redraw_if_changed(&mut self) {
        let generation = self.field.inner().editor().generation();
        if self.drawn == Some(generation) {
            return;
        }
        self.drawn = Some(generation);
        let text = self.field.text(0..self.field.len());
        let (selection, composition) = (self.field.selection(), self.field.composition());
        log::info!("{text:?} {selection:?} composition {composition:?}");
        self.scroll_to_caret();
        if let Some(graphics) = &self.graphics {
            graphics.window.request_redraw();
        }
    }
}

impl Handler for App {
    fn text_input(&mut self, _: WindowId) -> Option<&mut dyn TextInputClient> {
        // Returning the document is what turns the input method on.
        self.focused.then_some(&mut self.field as &mut dyn TextInputClient)
    }

    fn keyboard_visibility_changed(
        &mut self,
        _: &dyn ActiveEventLoop,
        _: WindowId,
        keyboard: KeyboardState,
    ) {
        log::info!("keyboard {keyboard:?}");
        self.keyboard_top = keyboard.occluded.map(|occluded| occluded.y0);
        self.scroll_to_caret();
    }

    // How `windo` reaches the window on backends without text input of their own.
    fn window(&self, _: WindowId) -> Option<&dyn Window> {
        self.graphics.as_ref().map(|graphics| &*graphics.window)
    }
}

fn main() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Debug)
            .with_tag("text-field-demo"),
    );
    let event_loop = EventLoop::current().expect("main was not called by a WinitView");
    windo::run_app(Box::new(event_loop), Box::new(App::new())).expect("registering the app");
}

winit_android_view::android_view_main!(main);
