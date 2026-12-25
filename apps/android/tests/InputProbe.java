package ai.chro.lab.test;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;

/** Separate test APK. Exercise Android's composing spans without downloading an IME. */
public final class InputProbe extends Instrumentation {
    private InputConnection connection;
    private EditText field;

    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        start();
    }
    @Override public void onStart() {
        Intent launch = new Intent().setClassName("ai.chro.lab", "ai.chro.lab.MainActivity")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TASK);
        Activity activity = startActivitySync(launch);
        waitForIdleSync();
        SystemClock.sleep(900);
        // The app types into the field the user chose: open the first
        // conversation and tap its composer (800x1640 at 320 dpi).
        tap(300, 328);
        tap(300, 1470);
        runOnMainSync(() -> {
            field = activity.findViewById(1);
            // Keep the composer in view at the bottom of the screen.
            activity.getSystemService(InputMethodManager.class)
                    .hideSoftInputFromWindow(field.getWindowToken(), 0);
            // Avoid a second (system IME) connection finishing our composition.
            field.setText("");
            connection = field.onCreateInputConnection(new EditorInfo());
            connection.beginBatchEdit();
        });
        step("にほんご", true);
        step("日本語入力", false);
        runOnMainSync(() -> connection.endBatchEdit());
        finish(Activity.RESULT_OK, new Bundle());
    }
    private void tap(float x, float y) {
        long at = SystemClock.uptimeMillis();
        sendPointerSync(MotionEvent.obtain(at, at, MotionEvent.ACTION_DOWN, x, y, 0));
        sendPointerSync(MotionEvent.obtain(at, at + 50, MotionEvent.ACTION_UP, x, y, 0));
        waitForIdleSync();
        SystemClock.sleep(1200);
    }
    private void step(String expected, boolean composing) {
        runOnMainSync(() -> {
            if (composing) connection.setComposingText(expected, 1);
            else connection.commitText(expected, 1);
            if (!expected.contentEquals(field.getText()) ||
                    composing != (BaseInputConnection.getComposingSpanStart(field.getText()) >= 0)) {
                throw new AssertionError("Android input connection state mismatch");
            }
        });
        waitForIdleSync();
        SystemClock.sleep(600);
        Bundle result = new Bundle();
        result.putString("stage", composing ? "composing" : "committed");
        sendStatus(1, result);
        SystemClock.sleep(1500);
    }
}
