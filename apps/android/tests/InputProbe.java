package ai.chro.lab.test;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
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
        runOnMainSync(() -> {
            field = activity.findViewById(1);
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
