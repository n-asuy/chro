package ai.chro.lab;

import android.app.Activity;
import android.os.Bundle;
import android.text.Editable;
import android.view.Choreographer;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.inputmethod.BaseInputConnection;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Toast;

/** The platform owns the input connection. Rust receives complete drafts,
 * including pre-edit text, without reimplementing UTF-16 cursor arithmetic. */
public final class MainActivity extends Activity
        implements SurfaceHolder.Callback, Choreographer.FrameCallback {
    static { System.loadLibrary("chro_android"); }
    private static native boolean attach(Surface surface, int w, int h, float scale,
                                         boolean japanese, float offset);
    private static native boolean isJapanese();
    private static native float scrollOffset();
    private static native void detach();
    private static native void active(boolean value);
    private static native void frame();
    private static native void touch(int pointer, int phase, float x, float y);
    private static native void draft(String text, boolean composing);

    private boolean ready, resumed;
    private boolean japanese = true;
    private float offset;
    private EditText input;
    private Choreographer clock;
    private String lastText;
    private boolean lastComposing;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state != null) {
            japanese = state.getBoolean("japanese", true);
            offset = state.getFloat("offset");
        }
        clock = Choreographer.getInstance();
        LinearLayout root = new LinearLayout(this);
        // Keep focus off the draft until an explicit tap, even with a hardware keyboard.
        root.setFocusableInTouchMode(true);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(0xffffffff);
        root.setOnApplyWindowInsetsListener((v, insets) -> {
            v.setPadding(insets.getSystemWindowInsetLeft(), insets.getSystemWindowInsetTop(),
                insets.getSystemWindowInsetRight(), insets.getSystemWindowInsetBottom());
            return insets.consumeSystemWindowInsets();
        });
        SurfaceView content = new SurfaceView(this);
        content.getHolder().addCallback(this);
        content.setOnTouchListener((v, e) -> {
            if (!ready) return false;
            int action = e.getActionMasked();
            for (int i = 0; i < e.getPointerCount(); ++i) {
                if (action == MotionEvent.ACTION_MOVE || action == MotionEvent.ACTION_CANCEL
                        || e.getActionIndex() == i) {
                    touch(e.getPointerId(i), action, e.getX(i), e.getY(i));
                }
            }
            return true;
        });
        root.addView(content, new LinearLayout.LayoutParams(-1, 0, 1f));
        input = new EditText(this);
        input.setId(1);
        input.setHint("Type a local draft");
        input.setSingleLine();
        input.setTextSize(17);
        int pad = Math.round(16 * getResources().getDisplayMetrics().density);
        input.setPadding(pad, pad, pad, pad);
        input.setBackgroundColor(0xffffffff);
        input.setImportantForAutofill(EditText.IMPORTANT_FOR_AUTOFILL_NO);
        root.addView(input, new LinearLayout.LayoutParams(-1, -2));
        setContentView(root);
    }

    @Override public void surfaceCreated(SurfaceHolder holder) {}
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {
        ready = attach(holder.getSurface(), w, h, getResources().getDisplayMetrics().density,
                       japanese, offset);
        if (!ready) {
            Toast.makeText(this, "GPUI could not start on this device", Toast.LENGTH_LONG).show();
            return;
        }
        lastText = null;
        syncLifecycle();
    }
    private void rememberPosition() {
        if (ready) {
            offset = scrollOffset();
            japanese = isJapanese();
        }
    }
    @Override protected void onSaveInstanceState(Bundle state) {
        rememberPosition();
        state.putFloat("offset", offset);
        state.putBoolean("japanese", japanese);
        super.onSaveInstanceState(state);
    }
    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        rememberPosition();
        clock.removeFrameCallback(this);
        if (ready) {
            active(false);
            detach();
            ready = false;
        }
    }
    private void syncLifecycle() {
        clock.removeFrameCallback(this);
        if (ready) {
            active(resumed);
            if (resumed) clock.postFrameCallback(this);
        }
    }
    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        syncLifecycle();
    }
    @Override protected void onPause() {
        resumed = false;
        syncLifecycle();
        super.onPause();
    }
    @Override public void doFrame(long timeNanos) {
        if (!ready || !resumed) return;
        // Span-only changes (finishComposingText) can arrive without a text change.
        Editable value = input.getText();
        boolean composing = BaseInputConnection.getComposingSpanStart(value) >= 0;
        if (lastComposing != composing || lastText == null || !lastText.contentEquals(value)) {
            lastComposing = composing;
            lastText = value.toString();
            draft(lastText, composing);
        }
        frame();
        clock.postFrameCallback(this);
    }
}
