#[allow(dead_code)]
fn needs_sync<T: Sync + ?Sized>() {}

#[test]
fn event_loop_proxy_send() {
    needs_sync::<windo::event_loop::EventLoopProxy>();
}

#[test]
fn window_sync() {
    needs_sync::<dyn windo::window::Window>();
}

#[test]
fn window_builder_sync() {
    needs_sync::<windo::window::WindowAttributes>();
}

#[test]
fn custom_cursor_sync() {
    needs_sync::<windo::cursor::CustomCursorSource>();
    needs_sync::<windo::cursor::CustomCursor>();
}

#[test]
fn owned_display_handle_sync() {
    needs_sync::<windo::event_loop::OwnedDisplayHandle>();
}
