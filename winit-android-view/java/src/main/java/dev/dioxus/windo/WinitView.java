package dev.dioxus.windo;

import android.content.Context;

import org.linebender.android.rustview.RustView;

/**
 * A {@link RustView} that runs a winit application through the {@code winit-android-view} Rust
 * crate.
 *
 * <p>The native library containing the application must be loaded (with {@code
 * System.loadLibrary}) before the first instance is created. Creating an instance calls the
 * library's entry point (see the crate's documentation), which registers the application with the view's event loop.
 * Subclasses inherit that binding, so they need no native code of their own.
 */
public class WinitView extends RustView {
    @Override
    protected native long newViewPeer(Context context);

    public WinitView(Context context) {
        super(context);
    }
}
