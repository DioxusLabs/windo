use std::borrow::Cow;
use std::ops::Range;

use crate::client::forward_document_methods;
use crate::{
    Caret, Movement, Point, RangeRect, Rect, Selection, TextAction, TextInputClient,
    TextInputTraits, TextInputUpdate, UpdateSink,
};

/// Places a [`TextInputClient`] that reports geometry in its own layout space into window space.
///
/// This is the thin toolkit-side adapter: a text library implements [`TextInputClient`] with
/// geometry relative to its layout, and the toolkit, which knows where that layout is drawn,
/// wraps it. A layout-space point `p` is drawn at `origin + p * scale`. Scrolling is part of
/// `origin`.
///
/// Everything that is not geometry is forwarded unchanged.
#[derive(Clone, Debug)]
pub struct WindowSpace<C> {
    inner: C,
    origin: Point,
    scale: f64,
    clip: Option<Rect>,
    updates: UpdateSink,
}

impl<C: TextInputClient> WindowSpace<C> {
    /// Wrap `inner`, with no offset and a scale of `1.0`.
    pub fn new(inner: C) -> Self {
        Self {
            inner,
            origin: Point::default(),
            scale: 1.0,
            clip: None,
            updates: UpdateSink::none(),
        }
    }

    /// The window-space position of the layout's origin (including any scroll offset).
    pub fn set_origin(&mut self, origin: Point) {
        if origin != self.origin {
            self.origin = origin;
            self.updates.send(TextInputUpdate::LayoutChanged);
        }
    }

    pub fn origin(&self) -> Point {
        self.origin
    }

    /// The factor from layout units to window-space pixels.
    pub fn set_scale(&mut self, scale: f64) {
        if scale != self.scale {
            self.scale = scale;
            self.updates.send(TextInputUpdate::LayoutChanged);
        }
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// The window-space rectangle the field is clipped to (its visible bounds).
    ///
    /// If set, this is what [`TextInputClient::bounds`] reports.
    pub fn set_clip(&mut self, clip: Option<Rect>) {
        if clip != self.clip {
            self.clip = clip;
            self.updates.send(TextInputUpdate::LayoutChanged);
        }
    }

    /// Report a change that neither the wrapped client nor this wrapper can see, such as focus
    /// moving to this field ([`TextInputUpdate::Reset`]).
    pub fn notify(&mut self, update: TextInputUpdate) {
        self.updates.send(update);
    }

    pub fn clip(&self) -> Option<Rect> {
        self.clip
    }

    pub fn inner(&self) -> &C {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut C {
        &mut self.inner
    }

    pub fn into_inner(self) -> C {
        self.inner
    }

    /// Convert a layout-space rectangle to window space.
    pub fn to_window(&self, rect: Rect) -> Rect {
        Rect {
            x0: self.origin.x + rect.x0 * self.scale,
            y0: self.origin.y + rect.y0 * self.scale,
            x1: self.origin.x + rect.x1 * self.scale,
            y1: self.origin.y + rect.y1 * self.scale,
        }
    }

    /// Convert a window-space point to layout space.
    pub fn to_layout(&self, point: Point) -> Point {
        Point {
            x: (point.x - self.origin.x) / self.scale,
            y: (point.y - self.origin.y) / self.scale,
        }
    }
}

#[deny(clippy::missing_trait_methods)]
impl<C: TextInputClient> TextInputClient for WindowSpace<C> {
    forward_document_methods!(self => self.inner);

    /// Both the wrapped client and the wrapper, which reports changes to the placement, report to
    /// `sink`.
    fn set_update_sink(&mut self, sink: UpdateSink) {
        self.updates = sink.clone();
        self.inner.set_update_sink(sink);
    }

    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
        let (origin, scale) = (self.origin, self.scale);
        self.inner.rects_for_range(range, &mut |mut r| {
            r.rect = Rect {
                x0: origin.x + r.rect.x0 * scale,
                y0: origin.y + r.rect.y0 * scale,
                x1: origin.x + r.rect.x1 * scale,
                y1: origin.y + r.rect.y1 * scale,
            };
            sink(r);
        });
    }

    fn rect_for_range(&mut self, range: Range<usize>) -> Option<Rect> {
        let rect = self.inner.rect_for_range(range)?;
        Some(self.to_window(rect))
    }

    fn caret_rect(&mut self, caret: Caret) -> Option<Rect> {
        let rect = self.inner.caret_rect(caret)?;
        Some(self.to_window(rect))
    }

    fn bounds(&mut self) -> Option<Rect> {
        if self.clip.is_some() {
            return self.clip;
        }
        let bounds = self.inner.bounds()?;
        Some(self.to_window(bounds))
    }

    fn hit_test(&mut self, point: Point) -> Option<Caret> {
        let point = self.to_layout(point);
        self.inner.hit_test(point)
    }
}
