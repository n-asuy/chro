package ai.chro.lab;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.RemoteInput;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.drawable.Icon;
import android.os.Build;
import android.os.Bundle;
import android.text.Editable;
import android.view.Choreographer;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.Toast;
import java.util.HashSet;
import java.util.Set;

/** Hosts the GPUI surface edge to edge. Android owns the text field (and so
 * the input method), the system bars, Back and the notifications; Rust owns
 * every pixel of the app and asks for the keyboard and notifications. */
public final class MainActivity extends Activity
        implements SurfaceHolder.Callback, Choreographer.FrameCallback {
    static { System.loadLibrary("chro_android"); }
    private static native boolean attach(Surface surface, int w, int h, float scale);
    private static native void detach();
    private static native void active(boolean value);
    private static native void frame();
    private static native void touch(int pointer, int phase, float x, float y);
    private static native void draft(String text, boolean composing);
    private static native void insets(float top, float bottom, float keyboard, float scale);
    private static native boolean back();
    private static native void answer(String session, String reply);
    private static native void openSession(String session);

    static final String CHANNEL_QUESTIONS = "questions";
    static final String CHANNEL_PROGRESS = "progress";
    static final String CHANNEL_RESULTS = "results";
    static final String EXTRA_SESSION = "session";
    static final String KEY_REPLY = "reply";

    private static MainActivity current;
    private boolean ready, resumed;
    private EditText input;
    private SurfaceView content;
    private Choreographer clock;
    private String lastText;
    private boolean lastComposing;
    private float top, bottom, keyboard;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        current = this;
        clock = Choreographer.getInstance();
        Window window = getWindow();
        window.setStatusBarColor(Color.TRANSPARENT);
        window.setNavigationBarColor(Color.TRANSPARENT);
        FrameLayout root = new FrameLayout(this);
        // Draw under the system bars; their sizes reach Rust as insets.
        root.setSystemUiVisibility(View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                | View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
                | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR);
        root.setOnApplyWindowInsetsListener((v, all) -> {
            float t, b, k;
            if (Build.VERSION.SDK_INT >= 30) {
                t = all.getInsets(WindowInsets.Type.systemBars()).top;
                b = all.getInsets(WindowInsets.Type.systemBars()).bottom;
                k = all.getInsets(WindowInsets.Type.ime()).bottom;
            } else {
                t = all.getSystemWindowInsetTop();
                b = all.getStableInsetBottom();
                k = Math.max(0, all.getSystemWindowInsetBottom() - b);
            }
            top = t;
            bottom = b;
            keyboard = k;
            sendInsets();
            return all;
        });
        // The field the input method types into. It stays invisible: Rust
        // draws its text in the composer or the answer it belongs to.
        input = new EditText(this);
        input.setId(1);
        input.setAlpha(0f);
        input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        input.setBackgroundColor(Color.TRANSPARENT);
        root.addView(input, new FrameLayout.LayoutParams(1, 1));
        // Keep focus off the field until Rust asks for the keyboard.
        root.setFocusableInTouchMode(true);
        content = new SurfaceView(this);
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
        root.addView(content, new FrameLayout.LayoutParams(-1, -1));
        setContentView(root);
        root.requestFocus();
        createChannels();
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(
                Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
        }
        handle(getIntent());
    }

    @Override protected void onDestroy() {
        if (current == this) current = null;
        super.onDestroy();
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handle(intent);
    }

    /** A notification opened the app on a session. */
    private void handle(Intent intent) {
        String session = intent == null ? null : intent.getStringExtra(EXTRA_SESSION);
        if (session != null) openSession(session);
    }

    private void sendInsets() {
        if (ready) insets(top, bottom, keyboard, getResources().getDisplayMetrics().density);
    }

    @Override public void onBackPressed() {
        if (!ready || !back()) super.onBackPressed();
    }

    @Override public void surfaceCreated(SurfaceHolder holder) {}
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {
        ready = attach(holder.getSurface(), w, h, getResources().getDisplayMetrics().density);
        if (!ready) {
            Toast.makeText(this, "GPUI could not start on this device", Toast.LENGTH_LONG).show();
            return;
        }
        lastText = null;
        sendInsets();
        syncLifecycle();
    }
    @Override public void surfaceDestroyed(SurfaceHolder holder) {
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

    // Called from Rust on the UI thread.

    static void edit(String text) {
        MainActivity activity = current;
        if (activity == null) return;
        EditText field = activity.input;
        field.setText(text);
        field.setSelection(text.length());
        activity.lastText = text;
        field.requestFocus();
        activity.getSystemService(InputMethodManager.class)
                .showSoftInput(field, InputMethodManager.SHOW_IMPLICIT);
    }

    static void dismissKeyboard() {
        MainActivity activity = current;
        if (activity == null) return;
        activity.getSystemService(InputMethodManager.class)
                .hideSoftInputFromWindow(activity.input.getWindowToken(), 0);
        activity.input.clearFocus();
        activity.input.setText("");
        activity.lastText = "";
    }

    private static final Set<Integer> posting = new HashSet<>();
    private static final Set<Integer> posted = new HashSet<>();

    static void beginNotices() {
        posting.clear();
    }

    static void endNotices() {
        Context context = current;
        if (context == null) return;
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        for (int id : posted) {
            if (!posting.contains(id)) manager.cancel(id);
        }
        posted.clear();
        posted.addAll(posting);
    }

    private static int id(String kind, String session) {
        return (kind + ":" + session).hashCode();
    }

    private static PendingIntent opening(Context context, String session) {
        Intent intent = new Intent(context, MainActivity.class)
                .putExtra(EXTRA_SESSION, session)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        return PendingIntent.getActivity(context, session.hashCode(), intent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    /** Each notification stands on its own: the system would otherwise
     * bundle four or more and fold their replies away. */
    private static Notification.Builder builder(Context context, String channel,
                                                String session) {
        return new Notification.Builder(context, channel)
                .setGroup(channel + ":" + session)
                .setSmallIcon(Icon.createWithResource(context, android.R.drawable.sym_action_chat))
                .setColor(0xff0c6cbe)
                .setContentIntent(opening(context, session))
                .setOnlyAlertOnce(true);
    }

    /** Delegated work in progress: an ongoing Live Update where the system
     * promotes it (Android 16), else an ongoing notification with progress. */
    static void postProgress(String session, String sessionTitle, String title, String text,
                             String chip, int done, int total) {
        Context context = current;
        if (context == null) return;
        Notification.Builder notification = builder(context, CHANNEL_PROGRESS, session)
                .setSubText(sessionTitle)
                .setContentTitle(title)
                .setContentText(text)
                .setStyle(new Notification.BigTextStyle().bigText(text))
                .setProgress(total, done, false)
                .setOngoing(true)
                .setShowWhen(true);
        if (Build.VERSION.SDK_INT >= 36) {
            // EXTRA_REQUEST_PROMOTED_ONGOING; SDK platform 36 r2 does not name it yet.
            Bundle promoted = new Bundle();
            promoted.putBoolean("android.requestPromotedOngoing", true);
            notification.setShortCriticalText(chip).addExtras(promoted);
        }
        int id = id("progress", session);
        context.getSystemService(NotificationManager.class).notify(id, notification.build());
        posting.add(id);
    }

    /** A question: its options as replies the system offers in place. */
    static void postQuestion(String session, String title, String heading, String question,
                             String[] choices, long timeoutAt) {
        Context context = current;
        if (context == null) return;
        Notification.Builder notification = builder(context, CHANNEL_QUESTIONS, session)
                .setContentTitle(title)
                .setContentText(heading)
                .setStyle(new Notification.BigTextStyle().bigText(heading + "\n" + question))
                .setCategory(Notification.CATEGORY_MESSAGE)
                .setTimeoutAfter(Math.max(0, timeoutAt - System.currentTimeMillis()));
        if (choices.length > 0) {
            RemoteInput reply = new RemoteInput.Builder(KEY_REPLY)
                    .setLabel("Reply")
                    .setChoices(choices)
                    .build();
            Intent intent = new Intent(context, Answer.class).putExtra(EXTRA_SESSION, session);
            PendingIntent pending = PendingIntent.getBroadcast(context, session.hashCode(),
                    intent, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE);
            notification.addAction(new Notification.Action.Builder(
                    Icon.createWithResource(context, android.R.drawable.ic_menu_send),
                    "Reply", pending).addRemoteInput(reply).build());
        }
        notification.addAction(new Notification.Action.Builder(
                Icon.createWithResource(context, android.R.drawable.ic_menu_view),
                "Open", opening(context, session)).build());
        int id = id("question", session);
        context.getSystemService(NotificationManager.class).notify(id, notification.build());
        posting.add(id);
    }

    /** A finished run the user has not read. */
    static void postResult(String session, String title, String text, long at) {
        Context context = current;
        if (context == null) return;
        Notification.Builder notification = builder(context, CHANNEL_RESULTS, session)
                .setContentTitle(title)
                .setContentText(text)
                .setStyle(new Notification.BigTextStyle().bigText(text))
                .setWhen(at)
                .setShowWhen(true)
                .setAutoCancel(true);
        int id = id("result", session);
        context.getSystemService(NotificationManager.class).notify(id, notification.build());
        posting.add(id);
    }

    private void createChannels() {
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(
                CHANNEL_QUESTIONS, "Questions", NotificationManager.IMPORTANCE_HIGH));
        manager.createNotificationChannel(new NotificationChannel(
                CHANNEL_PROGRESS, "Delegated work", NotificationManager.IMPORTANCE_DEFAULT));
        manager.createNotificationChannel(new NotificationChannel(
                CHANNEL_RESULTS, "Results", NotificationManager.IMPORTANCE_DEFAULT));
    }

    /** A reply typed or picked in a question's notification. */
    public static final class Answer extends BroadcastReceiver {
        @Override public void onReceive(Context context, Intent intent) {
            Bundle results = RemoteInput.getResultsFromIntent(intent);
            String session = intent.getStringExtra(EXTRA_SESSION);
            CharSequence reply = results == null ? null : results.getCharSequence(KEY_REPLY);
            if (session == null || reply == null) return;
            // Rust takes the answer now, or when the app next shows. The
            // answered question's notification goes either way.
            answer(session, reply.toString());
            context.getSystemService(NotificationManager.class).cancel(id("question", session));
        }
    }
}
