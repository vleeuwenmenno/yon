package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.app.*;
import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.net.*;
import android.os.SystemClock;
import android.text.*;
import android.view.*;
import android.view.autofill.AutofillManager;
import android.view.inputmethod.EditorInfo;
import android.widget.*;
import com.termux.terminal.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.function.BooleanSupplier;
import org.json.*;

/**
 * One password from Android's autofill service into one remote terminal, each time the user asks.
 * The local client vouches for the login. Nothing vouches for the prompt, so nothing starts from it.
 */
final class SudoAssist {
    private static final String SETTING = "sudoAssist";
    static final String ABOUT = "Type or autofill a secret in a remote session. You approve "
        + "each use. If hidden input is unconfirmed, yon asks again before inserting.";
    /** The client reports twice a second. While watched it asks the server for an answer every 3 s. */
    private static final int REPORTS = 4, FRESH_MS = 2000, SILENT_MS = 3000, ANSWER_MS = 6000,
                             LIMIT_MS = 120_000, MAX_LENGTH = 512;
    private static final String CHANGED = "The session changed. Check the prompt and try again.";
    private final MainActivity app;
    private final Profiles.Entry entry;
    private final TerminalSession session;
    private final BooleanSupplier front;
    private final Runnable before;
    private final int pid;
    private final String prompt;
    private final long started = SystemClock.elapsedRealtime();
    private long seen, heard = started, connections, packets = -1;
    private int moved;
    private volatile boolean done;
    private AlertDialog checking, dialog, warning;
    private boolean concealed;
    private EditText field;

    static boolean on(SharedPreferences prefs) {
        return prefs.getBoolean(SETTING, false);
    }
    static void set(SharedPreferences prefs, boolean on) {
        prefs.edit().putBoolean(SETTING, on).apply();
    }

    /** Front tells whether the session is still the visible one. Before runs just before the input. */
    SudoAssist(MainActivity app, Profiles.Entry entry, TerminalSession session, File runtime,
        BooleanSupplier front, Runnable before) {
        this.app = app;
        this.entry = entry;
        this.session = session;
        this.front = front;
        this.before = before;
        pid = session.getPid();
        prompt = screen();
        checking = new AlertDialog.Builder(app)
            .setTitle("Secret")
            .setMessage("Checking the connection…")
            .setNegativeButton("Cancel", (d, which) -> cancel())
            .setOnCancelListener(d -> cancel())
            .create();
        checking.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_UNCHANGED);
        checking.setCanceledOnTouchOutside(false);
        checking.show();
        File socket = new File(runtime, "yon/" + pid);
        new Thread(() -> watch(socket.getPath()), "SudoAssist").start();
    }
    boolean active() {
        return !done;
    }

    /** Follow the client's own numbers. Anything unexpected ends the request. */
    private void watch(String path) {
        try {
            // Each new reader keeps the client asking, which shows that the server still answers.
            while (!done) read(path);
        } catch (IOException e) {
            app.runOnUiThread(() -> stop("Could not verify this session. Nothing was sent."));
        }
    }
    private void read(String path) throws IOException {
        try (LocalSocket socket = new LocalSocket()) {
            socket.connect(new LocalSocketAddress(path, LocalSocketAddress.Namespace.FILESYSTEM));
            Credentials peer = socket.getPeerCredentials();
            if (peer.getPid() != pid || peer.getUid() != android.os.Process.myUid())
                throw new IOException();
            socket.setSoTimeout(SILENT_MS);
            BufferedReader in =
                new BufferedReader(new InputStreamReader(socket.getInputStream(), StandardCharsets.UTF_8));
            for (int i = 0; i < REPORTS && !done; i++) {
                String line = in.readLine();
                if (line == null)
                    throw new IOException();
                long[] report = report(line, pid);
                app.runOnUiThread(() -> update(report));
            }
        }
    }
    /**
     * Logins the server accepted after the host key check, and packets heard from it. Null when the
     * session is not usable now.
     */
    static long[] report(String json, int pid) {
        try {
            JSONObject o = new JSONObject(json);
            boolean live = o.getInt("kind") == 0 && o.getInt("pid") == pid && o.getBoolean("connected")
                && o.getLong("connections") > 0 && o.getDouble("first_screen_ms") > 0
                && o.getLong("waiting_ms") < SILENT_MS;
            return live ? new long[] {o.getLong("connections"), o.getLong("packets_received"), o.getBoolean("echo_suppressed") ? 1 : 0} : null;
        } catch (JSONException e) {
            return null;
        }
    }
    private void update(long[] report) {
        if (done)
            return;
        if (report == null) {
            stop("Wait for a live connection. Nothing was sent.");
            return;
        }
        // The socket delivers a cached report first. Bind to its connection,
        // but require a new report and server traffic before offering a field.
        boolean first = packets < 0;
        if (first) {
            connections = report[0];
            packets = report[1];
        }
        if (report[0] != connections || !current()) {
            stop(CHANGED);
            return;
        }
        long now = SystemClock.elapsedRealtime();
        if (now - started > LIMIT_MS) {
            stop("Timed out. Nothing was sent.");
            return;
        }
        if (first)
            return;
        if (dialog != null && concealed != (report[2] != 0)) {
            stop(CHANGED);
            return;
        }
        concealed = report[2] != 0;
        seen = now;
        boolean answered = report[1] > packets;
        if (answered) {
            packets = report[1];
            heard = now;
        } else if (now - heard > ANSWER_MS) {
            stop("The server does not answer. Nothing was sent.");
            return;
        }
        // A keyboard resize may briefly move the prompt during either dialog.
        // Never show a field or insert while the prompt differs.
        moved = prompt.equals(screen()) ? 0 : moved + 1;
        if (moved > 2)
            stop(CHANGED);
        else if (dialog == null && moved == 0 && answered)
            show();
    }
    private boolean current() {
        return !app.isDestroyed() && front.getAsBoolean() && session.isRunning();
    }
    /** The cursor's line and the one above. A change can only cancel, a match proves nothing. */
    private String screen() {
        TerminalEmulator e = session.getEmulator();
        if (e == null)
            return "";
        int row = e.getCursorRow();
        return e.isAlternateBufferActive() + "\n" + e.getCursorCol() + "\n"
            + e.getScreen().getSelectedText(0, row - 1, e.getColumns(), row);
    }

    private void show() {
        checking.dismiss();
        LinearLayout body = column(app);
        body.setPadding(dp(body, 24), dp(body, 12), dp(body, 24), 0);
        fact(body, "Account", entry.user);
        fact(body, "Server", entry.host + "  ·  port " + entry.port);
        text(body,
            concealed ? "The server reports hidden input. Any program can imitate a prompt. Press Enter separately."
                      : "Hidden input is unconfirmed. Your secret may appear on screen, in history or in logs.",
            13, WARN);
        gap(body, 10);
        field = new EditText(app);
        field.setSingleLine();
        field.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD
            | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        field.setHint("Secret");
        field.setContentDescription("Secret");
        field.setImeOptions(EditorInfo.IME_ACTION_DONE | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            | EditorInfo.IME_FLAG_NO_EXTRACT_UI);
        field.setSaveEnabled(false);
        field.setFilters(new InputFilter[] {new InputFilter.LengthFilter(MAX_LENGTH + 1)});
        field.setAutofillHints(View.AUTOFILL_HINT_PASSWORD);
        field.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_YES);
        body.addView(field, -1, -2);
        gap(body, 8);
        AutofillManager autofill = app.getSystemService(AutofillManager.class);
        if (autofill != null && autofill.isEnabled())
            button(body, "Use password manager", false, () -> {
                field.requestFocus();
                autofill.requestAutofill(field);
            });
        else
            text(body, "No password manager is set up in Android's autofill settings.", 13, MUTED);
        gap(body, 8);
        text(body, "Insert does not press Enter.", 13, MUTED);
        ScrollView scroll = new ScrollView(app);
        scroll.addView(body);
        dialog = new AlertDialog.Builder(app)
                     .setTitle("Secret")
                     .setView(scroll)
                     .setNegativeButton("Cancel", null)
                     .setPositiveButton("Insert", null)
                     .create();
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.setCanceledOnTouchOutside(false);
        dialog.setOnDismissListener(d -> stop(null));
        dialog.show();
        field.requestFocus();
        if (autofill != null && autofill.isEnabled())
            offer(autofill);
        Button insert = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        insert.setFilterTouchesWhenObscured(true);
        insert.setOnClickListener(v -> {
            if (done || field.length() == 0) return;
            if (concealed) {
                insert();
                return;
            }
            warning = new AlertDialog.Builder(app)
                .setTitle("Insert into possibly visible input?")
                .setMessage("The secret may appear on screen, in history or in logs on "
                    + entry.user + "@" + entry.host + ". Enter stays manual.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Insert anyway", (d, which) -> insert())
                .create();
            warning.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            warning.setCanceledOnTouchOutside(false);
            warning.show();
            warning.getButton(AlertDialog.BUTTON_POSITIVE).setFilterTouchesWhenObscured(true);
        });
    }
    /** Open the password manager's choices once. The user still picks an entry and taps Insert. */
    private void offer(AutofillManager autofill) {
        field.getViewTreeObserver().addOnWindowFocusChangeListener(
            new ViewTreeObserver.OnWindowFocusChangeListener() {
                @Override
                public void onWindowFocusChanged(boolean focused) {
                    if (!focused)
                        return;
                    field.getViewTreeObserver().removeOnWindowFocusChangeListener(this);
                    field.requestFocus();
                    field.post(() -> {
                        if (!done)
                            autofill.requestAutofill(field);
                    });
                }
            });
    }
    private static void fact(LinearLayout body, String label, String value) {
        text(body, label, 13, MUTED);
        TextView t = text(body, value, 16, LIGHT);
        t.setTypeface(Typeface.MONOSPACE);
        gap(body, 8);
    }

    private void insert() {
        if (done || field.length() == 0)
            return;
        long now = SystemClock.elapsedRealtime();
        if (!current() || now - seen > FRESH_MS || now - heard > ANSWER_MS || !prompt.equals(screen())) {
            stop(CHANGED);
            return;
        }
        char[] secret = new char[field.length()];
        try {
            field.getText().getChars(0, secret.length, secret, 0);
            if (!sendable(secret)) {
                app.message(secret[0] == '~'
                        ? "yon reads this start as a command. Type it in the terminal with one extra ~ first."
                        : "yon cannot insert this password. Type it in the terminal.");
                return;
            }
            stop(null);
            before.run();
            for (int i = 0, c; i < secret.length; i += Character.charCount(c)) {
                c = Character.codePointAt(secret, i);
                session.writeCodePoint(false, c);
            }
        } finally {
            Arrays.fill(secret, '\0');
        }
        app.keyboard();
    }
    /** After Enter the client takes a leading ~. as leave and ~~ as one ~. Control characters can submit. */
    static boolean sendable(char[] text) {
        if (text.length == 0 || text.length > MAX_LENGTH
            || text.length > 1 && text[0] == '~' && (text[1] == '.' || text[1] == '~'))
            return false;
        for (int i = 0, c; i < text.length; i += Character.charCount(c)) {
            c = Character.codePointAt(text, i);
            if (Character.isISOControl(c) || c >= 0xd800 && c <= 0xdfff)
                return false;
        }
        return true;
    }

    void cancel() {
        stop(null);
    }
    private void stop(String why) {
        if (done)
            return;
        done = true;
        if (field != null) {
            // Without this Android may offer to save what was entered.
            AutofillManager autofill = app.getSystemService(AutofillManager.class);
            if (autofill != null)
                autofill.cancel();
            field.getText().clear();
        }
        if (app.isDestroyed())
            return;
        checking.dismiss();
        if (warning != null) warning.dismiss();
        if (dialog != null)
            dialog.dismiss();
        if (why != null && !app.isFinishing() && front.getAsBoolean())
            new AlertDialog.Builder(app).setTitle("Secret unavailable")
                .setMessage(why).setPositiveButton("OK", null).show();
    }
}
