#[allow(dead_code)]
fn needs_send<T: Send + ?Sized>() {}

#[test]
fn event_loop_proxy_send() {
    needs_send::<windo::event_loop::EventLoopProxy>();
}

#[test]
fn window_send() {
    needs_send::<dyn windo::window::Window>();
}

#[test]
fn window_builder_send() {
    needs_send::<windo::window::WindowAttributes>();
}

#[test]
fn ids_send() {
    needs_send::<windo::window::WindowId>();
    needs_send::<windo::event::DeviceId>();
    needs_send::<windo::monitor::MonitorHandle>();
}

#[test]
fn custom_cursor_send() {
    needs_send::<windo::cursor::CustomCursorSource>();
    needs_send::<windo::cursor::CustomCursor>();
}

#[test]
fn owned_display_handle_send() {
    needs_send::<windo::event_loop::OwnedDisplayHandle>();
}
