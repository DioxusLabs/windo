package dev.dioxus.windo.demo;

import android.app.Activity;
import android.graphics.Insets;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.WindowInsets;
import android.widget.FrameLayout;

import com.nicoburns.rustview.RustView;

public final class DemoActivity extends Activity {
    static {
         System.loadLibrary("main");
    }

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        View view = new RustView(this);
        view.setLayoutParams(
                new FrameLayout.LayoutParams(
                        FrameLayout.LayoutParams.MATCH_PARENT,
                        FrameLayout.LayoutParams.MATCH_PARENT));
        view.setFocusable(true);
        view.setFocusableInTouchMode(true);
        FrameLayout layout = new FrameLayout(this);
        layout.addView(view);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            // Lay the view out between the system bars, but not above the on-screen keyboard:
            // the application is told which part of the view the keyboard covers
            // (`ApplicationHandler::keyboard_visibility_changed`) and moves its content itself.
            getWindow().setDecorFitsSystemWindows(false);
            layout.setOnApplyWindowInsetsListener(
                    (v, insets) -> {
                        Insets bars = insets.getInsets(WindowInsets.Type.systemBars());
                        v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                        return insets;
                    });
        }
        setContentView(layout);
        view.requestFocus();
    }
}
