//! A winit window with a Parley text field, edited only through `TextInputClient`.
//!
//! Keyboard, pointer and input method all go through the trait: `windo` applies the backend's
//! input method events to the client and keeps the input method informed, `apply_key_event`
//! turns key presses into `TextAction`s, and the pointer uses `hit_test` and `set_selection`.
//! Rendering reads the selection and composition geometry back through the trait as well.
//!
//! Set `TEXT_FIELD_ON_DEMAND=1` to run through `windo::App` and `run_app_on_demand` instead of
//! `windo::run_app`.
//!
//! ```sh
//! cargo run --example text_field
//! ```

#![allow(clippy::disallowed_macros)]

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
use windo::{Handler, Plain, Window};
use winit::application::ApplicationHandler;
use winit::event::{ButtonSource, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::ModifiersState;
use winit::window::{WindowAttributes, WindowId};

/// Space around the text field, in logical pixels.
const PADDING: f64 = 24.0;
const FONT_SIZE: f32 = 24.0;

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
    /// The top of what the on-screen keyboard covers of the window.
    keyboard_top: Option<f64>,
    /// How far the field is scrolled up to keep the caret above the keyboard.
    scroll: f64,
}

impl App {
    fn new() -> Self {
        let mut editor = PlainEditor::new(FONT_SIZE);
        editor.set_text("Type here, with an input method: ");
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
        // The safe area keeps it clear of what covers the window on a phone.
        let padding = PADDING * scale;
        let insets = graphics.window.safe_area();
        let (left, top) = (insets.left as f64 + padding, insets.top as f64 + padding);
        let right = insets.right as f64 + padding;
        let editor = self.field.inner_mut().editor_mut();
        editor.set_scale(scale as f32);
        editor.set_width(Some((width as f64 - left - right).max(1.0) as f32));
        self.field.set_origin(Point::new(left, top - self.scroll));

        // The editor was changed directly, so the client has to be told.
        self.field.inner_mut().notify(TextInputUpdate::LayoutChanged);
        graphics.window.request_redraw();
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
        let attributes = WindowAttributes::default().with_title("TextInputClient over winit");
        // On iOS the window fills the screen.
        #[cfg(not(target_os = "ios"))]
        let attributes = attributes.with_surface_size(winit::dpi::LogicalSize::new(640.0, 360.0));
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
                    // A tap on the field brings back a keyboard that the user dismissed.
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
    /// Scroll the field so that the caret is in the part of the window that neither the safe
    /// area nor the on-screen keyboard covers.
    fn scroll_caret_into_view(&mut self) {
        let Some(graphics) = &self.graphics else {
            return;
        };
        let padding = PADDING * graphics.window.scale_factor();
        let top = graphics.window.safe_area().top as f64 + padding;
        let height = graphics.window.surface_size().height as f64;
        let bottom = self.keyboard_top.unwrap_or(height) - padding;
        let focus = self.field.selection().focus;
        let Some(caret) = self.field.rect_for_range(focus..focus) else {
            return;
        };
        let scroll = if caret.y1 > bottom {
            self.scroll + caret.y1 - bottom
        } else if caret.y0 < top {
            (self.scroll - (top - caret.y0)).max(0.0)
        } else {
            return;
        };
        let origin = self.field.origin();
        // Moving the field reports `LayoutChanged`, as scrolling has to.
        self.field.set_origin(Point::new(origin.x, origin.y + self.scroll - scroll));
        self.scroll = scroll;
        graphics.window.request_redraw();
    }

    /// Redraw if the editor changed, whoever changed it: this, or the input method.
    fn redraw_if_changed(&mut self) {
        let generation = self.field.inner().editor().generation();
        if self.drawn == Some(generation) {
            return;
        }
        self.drawn = Some(generation);
        self.scroll_caret_into_view();
        if std::env::var_os("TEXT_FIELD_LOG").is_some() {
            let text = self.field.text(0..self.field.len());
            let (selection, composition) = (self.field.selection(), self.field.composition());
            eprintln!("{text:?} {selection:?} composition {composition:?}");
        }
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
        if std::env::var_os("TEXT_FIELD_LOG").is_some() {
            eprintln!("keyboard {keyboard:?}");
        }
        self.keyboard_top = keyboard.occluded.map(|occluded| occluded.y0);
        self.scroll_caret_into_view();
    }

    // How `windo` reaches the window on backends without text input of their own.
    fn window(&self, _: WindowId) -> Option<&dyn Window> {
        self.graphics.as_ref().map(|graphics| &*graphics.window)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // An application without text input runs the same way, as `Plain(app)`.
    let _ = Plain::<App>;
    let mut event_loop = EventLoop::new()?;
    if std::env::var_os("TEXT_FIELD_ON_DEMAND").is_some() {
        // `windo::App` is an ordinary `ApplicationHandler`.
        let mut app = windo::App::new(App::new());
        event_loop.run_on_demand_ext().expect("not supported here").run_app_on_demand(&mut app)?;
    } else {
        windo::run_app(event_loop.into_backend(), Box::new(App::new()))?;
    }
    Ok(())
}
