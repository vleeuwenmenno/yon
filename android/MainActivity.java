package sh.yon.terminal;

import android.app.*;
import android.content.*;
import android.content.res.ColorStateList;
import android.graphics.*;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.*;
import android.text.InputType;
import android.view.*;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import com.termux.terminal.*;
import com.termux.view.*;
import java.io.*;
import java.util.concurrent.TimeUnit;

/** One interactive yon client, running on a private PTY. */
public final class MainActivity extends Activity implements TerminalViewClient, TerminalSessionClient {
    private static final int BG = 0xff121119, CARD = 0xff201e2b, LIGHT = 0xfff6f5ff, MUTED = 0xffb7b2c9,
                             ACCENT = 0xffbfa5ff;
    private LinearLayout root;
    private SharedPreferences prefs;
    private String executable, home, publicKey;
    private TerminalSession session;
    private TerminalView terminal;
    private TextView ctrl, close, copy, connect, keyLabel;
    private boolean control;

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        prefs = getPreferences(MODE_PRIVATE);
        executable = getApplicationInfo().nativeLibraryDir + "/libyon.so";
        home = getNoBackupFilesDir().getAbsolutePath();
        root = column();
        root.setBackgroundColor(BG);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets i = insets.getInsets(WindowInsets.Type.systemBars()
                    | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                v.setPadding(i.left, i.top, i.right, i.bottom);
                return insets;
            });
        }
        setContentView(root);
        form();
        new Thread(this::loadKey).start();
    }

    private void loadKey() {
        try {
            ProcessBuilder builder = new ProcessBuilder(executable, "--device-key");
            builder.environment().put("HOME", home);
            java.lang.Process process = builder.start();
            if (!process.waitFor(10, TimeUnit.SECONDS)) {
                process.destroyForcibly();
                throw new IOException("Timeout");
            }
            String key = new BufferedReader(new InputStreamReader(process.getInputStream())).readLine();
            if (process.exitValue() != 0 || key == null || !key.startsWith("ssh-ed25519 "))
                throw new IOException();
            runOnUiThread(() -> {
                publicKey = key;
                keyLabel.setText(key);
                copy.setEnabled(true);
                connect.setEnabled(true);
            });
        } catch (Exception e) {
            runOnUiThread(() -> keyLabel.setText("Could not open the device key. Restart yon to try again."));
        }
    }

    private int dp(float n) {
        return Math.round(n * getResources().getDisplayMetrics().density);
    }
    private LinearLayout column() {
        LinearLayout l = new LinearLayout(this);
        l.setOrientation(LinearLayout.VERTICAL);
        return l;
    }
    private LinearLayout row(LinearLayout parent) {
        LinearLayout l = new LinearLayout(this);
        l.setGravity(Gravity.CENTER_VERTICAL);
        parent.addView(l, -1, -2);
        return l;
    }
    private void gap(LinearLayout parent, int size) {
        parent.addView(new Space(this), dp(size), dp(size));
    }
    private void panel(View v, int color, int radius) {
        GradientDrawable shape = new GradientDrawable();
        shape.setCornerRadius(dp(radius));
        shape.setColor(color);
        if (v instanceof EditText) {
            shape.setStroke(dp(1),
                new ColorStateList(
                    new int[][] {{android.R.attr.state_focused}, {}}, new int[] {ACCENT, CARD}));
            v.setBackground(shape);
        } else {
            v.setBackground(new RippleDrawable(ColorStateList.valueOf(0x33ffffff), shape, null));
        }
    }
    private TextView label(LinearLayout parent, String value, int size, int color) {
        TextView t = new TextView(this);
        t.setText(value);
        t.setTextSize(size);
        t.setTextColor(color);
        parent.addView(t);
        return t;
    }
    private TextView action(LinearLayout parent, String text, View.OnClickListener click) {
        TextView v = label(parent, text, 15, ACCENT);
        v.setGravity(Gravity.CENTER);
        v.setTypeface(Typeface.DEFAULT_BOLD);
        v.setMinHeight(dp(48));
        v.setPadding(dp(6), 0, dp(6), 0);
        v.setOnClickListener(click);
        v.setFocusable(true);
        v.setLayoutParams(parent.getOrientation() == LinearLayout.HORIZONTAL
                ? new LinearLayout.LayoutParams(0, dp(48), 1)
                : new LinearLayout.LayoutParams(-1, dp(52)));
        panel(v, CARD, 12);
        return v;
    }
    private EditText field(LinearLayout parent, String name, String hint, String initial) {
        label(parent, name, 14, MUTED);
        gap(parent, 6);
        EditText e = new EditText(this);
        e.setSingleLine();
        e.setInputType(name.equals("Port")
                ? InputType.TYPE_CLASS_NUMBER
                : InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        e.setTextSize(16);
        e.setHint(hint);
        e.setText(prefs.getString(name, initial));
        e.setHintTextColor(0xff898399);
        e.setTextColor(LIGHT);
        e.setContentDescription(name);
        panel(e, CARD, 12);
        e.setPadding(dp(14), 0, dp(14), 0);
        parent.addView(e, -1, dp(54));
        return e;
    }
    private void form() {
        root.removeAllViews();
        ScrollView scroll = new ScrollView(this);
        root.addView(scroll, -1, -1);
        LinearLayout body = column();
        body.setPadding(dp(24), dp(26), dp(24), dp(24));
        scroll.addView(body);
        TextView brand = label(body, ">_  yon", 23, ACCENT);
        brand.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        gap(body, 30);
        label(body, "Connect to a server", 27, LIGHT).setTypeface(Typeface.DEFAULT_BOLD);
        gap(body, 22);
        EditText host = field(body, "Host", "Hostname or IP address", "");
        gap(body, 16);
        LinearLayout pair = row(body);
        LinearLayout left = column(), right = column();
        pair.addView(left, new LinearLayout.LayoutParams(0, -2, 2));
        gap(pair, 12);
        pair.addView(right, new LinearLayout.LayoutParams(0, -2, 1));
        EditText user = field(left, "User", "Username", "");
        EditText port = field(right, "Port", "444", "444");
        gap(body, 24);
        connect = action(body, "Connect", v -> {
            String h = host.getText().toString().trim(), u = user.getText().toString().trim();
            String p = port.getText().toString().trim();
            if (!h.matches("[a-zA-Z0-9:][a-zA-Z0-9.:%_-]*")) {
                host.setError("Enter a host without a port");
                return;
            }
            if (u.isEmpty() || u.contains("\n")) {
                user.setError("Enter a user");
                return;
            }
            if (!p.matches("[0-9]{1,5}") || Integer.parseInt(p) < 1 || Integer.parseInt(p) > 65535) {
                port.setError("Use 1 to 65535");
                return;
            }
            prefs.edit().putString("Host", h).putString("User", u).putString("Port", p).apply();
            open(h, u, p);
        });
        connect.setTextColor(BG);
        panel(connect, ACCENT, 14);
        connect.setEnabled(publicKey != null);
        gap(body, 32);
        label(body, "Device key", 18, LIGHT).setTypeface(Typeface.DEFAULT_BOLD);
        gap(body, 8);
        label(body, "Add this public key to ~/.ssh/authorized_keys on the server before connecting.", 14,
            MUTED);
        gap(body, 14);
        keyLabel = label(body, publicKey == null ? "Opening key…" : publicKey, 13, LIGHT);
        keyLabel.setTypeface(Typeface.MONOSPACE);
        keyLabel.setTextIsSelectable(true);
        gap(body, 12);
        copy = action(body, "Copy public key", v -> {
            getSystemService(ClipboardManager.class)
                .setPrimaryClip(ClipData.newPlainText("yon public key", publicKey));
            copy.setText("Copied");
            v.postDelayed(() -> copy.setText("Copy public key"), 1800);
        });
        copy.setEnabled(publicKey != null);
    }

    private void open(String host, String user, String port) {
        root.removeAllViews();
        LinearLayout bar = row(root);
        bar.setPadding(dp(10), 0, dp(6), 0);
        TextView title = label(bar, user + "@" + host, 14, LIGHT);
        title.setSingleLine();
        title.setLayoutParams(new LinearLayout.LayoutParams(0, -2, 1));
        close = action(bar, "Disconnect", v -> leave());
        close.setLayoutParams(new LinearLayout.LayoutParams(-2, dp(44)));
        terminal = new TerminalView(this, null);
        terminal.setTerminalViewClient(this);
        terminal.setTextSize(dp(prefs.getInt("size", 11)));
        terminal.setTypeface(Typeface.MONOSPACE);
        terminal.setFocusableInTouchMode(true);
        root.addView(terminal, new LinearLayout.LayoutParams(-1, 0, 1));
        toolbar();
        String[] args = {"yon", "-t", "-p", port, "-i", home + "/device_key", "-l", user, "--", host};
        String[] env = {"HOME=" + home, "USER=" + user, "TERM=xterm-256color", "LANG=C.UTF-8",
            "PATH=/system/bin", "XDG_RUNTIME_DIR=" + home};
        session = new TerminalSession(executable, home, args, env, 4000, this);
        terminal.attachSession(session);
        terminal.requestFocus();
        terminal.post(this::keyboard);
    }
    private void sendKey(int code) {
        if (session == null || !session.isRunning() || session.getEmulator() == null)
            return;
        terminal.handleKeyCode(code, control ? KeyHandler.KEYMOD_CTRL : 0);
        if (control)
            toggleControl();
    }

    private void navigationKey(LinearLayout row, String name, int code) {
        if (row.getChildCount() > 0)
            gap(row, 2);
        TextView key = action(row, name, v -> sendKey(code));
        key.setPadding(0, 0, 0, 0);
        key.setTextSize(name.length() > 1 ? 12 : 20);
        key.setOnTouchListener(new View.OnTouchListener() {
            private final Runnable repeat = new Runnable() {
                public void run() {
                    if (!key.isPressed() || !key.isShown() || !key.hasWindowFocus())
                        return;
                    sendKey(code);
                    key.postDelayed(this, 75);
                }
            };
            public boolean onTouch(View v, MotionEvent event) {
                switch (event.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        key.setPressed(true);

                        key.performClick();
                        key.postDelayed(repeat, 380);
                        break;
                    case MotionEvent.ACTION_MOVE:
                        if (event.getX() >= 0 && event.getX() < key.getWidth() && event.getY() >= 0
                            && event.getY() < key.getHeight())
                            break;
                        // Moving off the key cancels repeat.
                    case MotionEvent.ACTION_UP:
                    case MotionEvent.ACTION_CANCEL:
                        key.removeCallbacks(repeat);
                        key.setPressed(false);

                        break;
                }
                return true;
            }
        });
    }

    private void toolbar() {
        LinearLayout navigation = row(root);
        navigation.setVisibility(prefs.getBoolean("navigation", true) ? View.VISIBLE : View.GONE);
        String[] names = {"Home", "End", "PgUp", "PgDn", "←", "↑", "↓", "→"};
        int[] codes = {KeyEvent.KEYCODE_MOVE_HOME, KeyEvent.KEYCODE_MOVE_END, KeyEvent.KEYCODE_PAGE_UP,
            KeyEvent.KEYCODE_PAGE_DOWN, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_UP,
            KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_RIGHT};
        for (int i = 0; i < codes.length; i++) navigationKey(navigation, names[i], codes[i]);
        gap(root, 3);
        LinearLayout keys = row(root);
        control = false;
        action(keys, "Esc", v -> sendKey(KeyEvent.KEYCODE_ESCAPE));
        gap(keys, 2);
        ctrl = action(keys, "Ctrl", v -> toggleControl());
        gap(keys, 2);
        action(keys, "Tab", v -> sendKey(KeyEvent.KEYCODE_TAB));
        gap(keys, 3);
        CursorPad pad = new CursorPad(this, this::sendKey);
        keys.addView(pad, new LinearLayout.LayoutParams(0, dp(48), 2.6f));
        pad.setOnClickListener(v -> {
            boolean show = navigation.getVisibility() != View.VISIBLE;
            navigation.setVisibility(show ? View.VISIBLE : View.GONE);
            prefs.edit().putBoolean("navigation", show).apply();
        });
        gap(keys, 3);
        action(keys, "⌨", v -> {
            if (Build.VERSION.SDK_INT >= 30 && root.getRootWindowInsets().isVisible(WindowInsets.Type.ime()))
                getSystemService(InputMethodManager.class)
                    .hideSoftInputFromWindow(terminal.getWindowToken(), 0);
            else
                keyboard();
        }).setContentDescription("Keyboard");
    }

    private void keyboard() {
        if (terminal == null)
            return;
        terminal.requestFocus();
        getSystemService(InputMethodManager.class).showSoftInput(terminal, 0);
    }
    private void toggleControl() {
        control = !control;
        panel(ctrl, control ? ACCENT : CARD, 12);
        ctrl.setTextColor(control ? BG : ACCENT);
    }
    @Override
    public void onBackPressed() {
        if (session == null)
            super.onBackPressed();
        else
            leave();
    }
    private void leave() {
        if (session != null && session.isRunning()) {
            new AlertDialog.Builder(this)
                .setTitle("End this session?")
                .setMessage("This closes the remote shell and can stop running commands.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Disconnect",
                    (d, w) -> {
                        if (session != null && session.getPid() > 0)
                            android.os.Process.sendSignal(session.getPid(), 15);
                    })
                .show();
        } else {
            session = null;
            terminal = null;
            form();
        }
    }
    @Override
    protected void onDestroy() {
        if (session != null && session.getPid() > 0)
            android.os.Process.sendSignal(session.getPid(), 15);
        super.onDestroy();
    }
    public void onSessionFinished(TerminalSession s) {
        if (s == session) {
            close.setText("Back");
            getSystemService(InputMethodManager.class).hideSoftInputFromWindow(terminal.getWindowToken(), 0);
        }
    }
    public void onTextChanged(TerminalSession s) {
        if (s == session)
            terminal.onScreenUpdated();
    }
    public void onColorsChanged(TerminalSession s) {
        if (s == session)
            terminal.invalidate();
    }
    public void onTitleChanged(TerminalSession s) {}
    public void onSingleTapUp(MotionEvent e) {
        keyboard();
    }
    public float onScale(float factor) {
        if (factor > 1.1f || factor < 0.9f) {
            int size = prefs.getInt("size", 11);
            size = Math.max(8, Math.min(24, size + (factor > 1 ? 1 : -1)));
            prefs.edit().putInt("size", size).apply();
            terminal.setTextSize(dp(size));
            return 1f;
        }
        return factor;
    }
    public boolean onCodePoint(int cp, boolean down, TerminalSession s) {
        if (control)
            toggleControl();
        return false;
    }
    public boolean readControlKey() {
        return control;
    }
    public boolean readAltKey() {
        return false;
    }
    public boolean readFnKey() {
        return false;
    }
    public boolean readShiftKey() {
        return false;
    }
    public boolean onKeyDown(int code, KeyEvent e, TerminalSession s) {
        if (code == KeyEvent.KEYCODE_ENTER && !s.isRunning()) {
            leave();
            return true;
        }
        return false;
    }
    public boolean onLongPress(MotionEvent e) {
        return false;
    }
    public boolean isTerminalViewSelected() {
        return terminal != null;
    }
    public boolean shouldBackButtonBeMappedToEscape() {
        return false;
    }
    public boolean shouldEnforceCharBasedInput() {
        return true;
    }
    public boolean shouldUseCtrlSpaceWorkaround() {
        return false;
    }
    public void copyModeChanged(boolean value) {}
    public void onEmulatorSet() {}
    public void onBell(TerminalSession s) {}
    public Integer getTerminalCursorStyle() {
        return null;
    }
    public void onTerminalCursorStateChange(boolean state) {}
    public void setTerminalShellPid(TerminalSession s, int pid) {}
    // The emulator also calls copy for OSC 52. Only copy a user selection.
    public void onCopyTextToClipboard(TerminalSession s, String text) {
        if (s == session && text != null && text.equals(terminal.getSelectedText()))
            getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("yon", text));
    }
    public void onPasteTextFromClipboard(TerminalSession s) {
        if (session == null || s != session || !s.isRunning())
            return;
        ClipData clip = getSystemService(ClipboardManager.class).getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0)
            return;
        CharSequence text = clip.getItemAt(0).getText();
        if (text == null || text.length() == 0)
            return;
        if (text.length() > 8192) {
            Toast.makeText(this, "Paste up to 8192 characters at once", Toast.LENGTH_SHORT).show();
            return;
        }
        new AlertDialog.Builder(this)
            .setTitle("Paste into this session?")
            .setMessage("Pasting can run commands on the remote host.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Paste",
                (d, w) -> {
                    if (s == session && s.isRunning())
                        s.getEmulator().paste(text.toString());
                })
            .show();
    }
    public boolean hasLogLevelDebug() {
        return false;
    }
    public boolean hasLogLevelVerbose() {
        return false;
    }
    public void logError(String tag, String message) {}
    public void logWarn(String tag, String message) {}
    public void logInfo(String tag, String message) {}
    public void logDebug(String tag, String message) {}
    public void logVerbose(String tag, String message) {}
    public void logStackTraceWithMessage(String tag, String message, Exception e) {}
    public void logStackTrace(String tag, Exception e) {}
}
