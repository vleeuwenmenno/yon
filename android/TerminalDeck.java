package sh.yon.terminal;

import static android.view.KeyEvent.*;

import android.app.*;
import android.content.*;
import android.graphics.*;
import android.graphics.drawable.GradientDrawable;
import android.text.*;
import android.view.*;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import com.termux.terminal.*;
import com.termux.view.TerminalView;
import java.util.*;

/** Shortcut strip and the panel that takes the place of the soft keyboard. */
final class TerminalDeck extends LinearLayout {
    private static final int PANEL = Ui.CARD, KEY = Ui.RAISED, TEXT = Ui.LIGHT, MUTED = Ui.MUTED,
                             ACTIVE = 0xff443d5e;
    private static final String[] TABS = {"Keypad", "Snippets", "History", "Themes"};
    private static final String[] DEFAULTS = {"⇧Tab", "?", "/", "Paste", "Esc", "Tab", "Ctrl", "Alt", "^C"};
    private static final String[][] ROWS = {{"←", "↑", "↓", "→", "Esc", "Tab", "Ctrl", "Alt"},
        {"⇧Tab", "^C", "^D", "^Z", "/", "|", "~", "-"}, {"Home", "PgUp", "PgDn", "End", "=", ":", ";", "!"},
        {"*", "$", "%", "^", "<", ">", "(", ")"}, {"{", "}", "[", "]", "Paste", "Del", "Ins", "@"},
        {"F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8"}, {"F9", "F10", "F11", "F12", "?", "_", "^L", "^R"}};
    private static final String[] NAV = {
        "Home", "End", "PgUp", "PgDn", "←", "↑", "↓", "→", "Esc", "Tab", "Del", "Ins"};
    private static final int[] CODES = {KEYCODE_MOVE_HOME, KEYCODE_MOVE_END, KEYCODE_PAGE_UP,
        KEYCODE_PAGE_DOWN, KEYCODE_DPAD_LEFT, KEYCODE_DPAD_UP, KEYCODE_DPAD_DOWN, KEYCODE_DPAD_RIGHT,
        KEYCODE_ESCAPE, KEYCODE_TAB, KEYCODE_FORWARD_DEL, KEYCODE_INSERT};
    private final MainActivity app;
    private final boolean local;
    private final TerminalView term;
    private final SharedPreferences prefs;
    private final ArrayList<TextView> modifiers = new ArrayList<>();
    private boolean ctrl, alt;
    private int tab = -1;
    private final String[] shortcuts = DEFAULTS.clone();
    private final ArrayList<String> snippets = new ArrayList<>();
    private ScrollView scroll;
    private int size, theme = -1;
    private Boolean bold;

    TerminalDeck(MainActivity app, TerminalView term, SharedPreferences prefs, boolean local) {
        super(app);
        this.app = app;
        this.local = local;
        this.term = term;
        this.prefs = prefs;
        setOrientation(VERTICAL);
        setPadding(dp(6), dp(5), dp(6), dp(5));
        GradientDrawable surface = new GradientDrawable();
        float r = dp(21);
        surface.setCornerRadii(new float[] {r, r, r, r, 0, 0, 0, 0});
        surface.setColor(PANEL);
        setBackground(surface);
        for (int i = 0; i < shortcuts.length; i++)
            shortcuts[i] = prefs.getString("shortcut" + i, DEFAULTS[i]);
        for (int i = 0; i < prefs.getInt("snippetCount", 0); i++)
            snippets.add(prefs.getString("snippet" + i, ""));
        applyLook();
        compact();
    }
    private int dp(int n) {
        return Math.round(n * getResources().getDisplayMetrics().density);
    }
    private LinearLayout line(LinearLayout parent) {
        LinearLayout row = new LinearLayout(app);
        row.setGravity(Gravity.CENTER_VERTICAL);
        parent.addView(row, -1, -2);
        return row;
    }
    private void paint(View view, int color, int radius) {
        GradientDrawable shape = new GradientDrawable();
        shape.setCornerRadius(dp(radius));
        shape.setColor(color);
        view.setBackground(shape);
    }
    private TextView button(LinearLayout row, String text, int color, Runnable click) {
        TextView t = new TextView(app);
        t.setGravity(Gravity.CENTER);
        t.setText(text);
        t.setTextColor(TEXT);
        t.setTextSize(13);
        t.setFocusable(true);
        t.setOnClickListener(v -> click.run());
        t.setOnTouchListener((v, e) -> {
            v.setAlpha(e.getActionMasked() == MotionEvent.ACTION_DOWN ? .58f : 1f);
            return false;
        });
        LayoutParams p = new LayoutParams(0, dp(42), 1);
        p.setMargins(dp(2), dp(2), dp(2), dp(2));
        row.addView(t, p);
        paint(t, color, 9);
        return t;
    }
    private void side(LinearLayout row, int icon, String description, Runnable click) {
        LayoutParams p = (LayoutParams) Ui.icon(row, icon, description, click).getLayoutParams();
        p.width = dp(46);
        p.height = dp(46);
    }
    boolean expanded() {
        return tab >= 0;
    }
    void compact() {
        tab = -1;
        scroll = null;
        removeAllViews();
        modifiers.clear();
        LinearLayout row = line(this);
        if (local) {
            for (String name : new String[] {"^C", "Tab", "Home", "End", "←", "↑", "↓", "→"})
                key(row, name, true);
            side(row, R.drawable.ic_keyboard, "Toggle keyboard", () -> {
                InputMethodManager keyboard = app.getSystemService(InputMethodManager.class);
                if (android.os.Build.VERSION.SDK_INT >= 30 && getRootWindowInsets() != null
                    && getRootWindowInsets().isVisible(WindowInsets.Type.ime()))
                    keyboard.hideSoftInputFromWindow(getWindowToken(), 0);
                else app.keyboard();
            });
            return;
        }
        for (String name : shortcuts) key(row, name, true);
        side(row, R.drawable.ic_grid, "Open tools", () -> show(0));
        updateModifiers();
    }
    private void show(int index) {
        app.getSystemService(InputMethodManager.class).hideSoftInputFromWindow(getWindowToken(), 0);
        term.requestFocus();
        tab = index;
        removeAllViews();
        modifiers.clear();
        LinearLayout header = line(this), tabs = new LinearLayout(app);
        header.addView(tabs, new LayoutParams(0, dp(42), 1));
        paint(tabs, KEY, 22);
        for (int i = 0; i < TABS.length; i++) {
            int n = i;
            TextView t = button(tabs, TABS[i], 0, () -> show(n));
            t.setTextSize(12);
            t.getLayoutParams().height = dp(38);
            t.setTextColor(i == index ? TEXT : MUTED);
            if (i == index) {
                paint(t, ACTIVE, 20);
                t.setTypeface(Typeface.DEFAULT_BOLD);
            }
        }
        side(header, R.drawable.ic_keyboard, "Show keyboard", app::keyboard);
        scroll = new ScrollView(app);
        LinearLayout body = new LinearLayout(app);
        body.setOrientation(VERTICAL);
        scroll.addView(body);
        addView(scroll, -1, dp(278));
        switch (index) {
            case 0:
                keypad(body);
                break;
            case 1:
                snippets(body);
                break;
            case 2:
                history(body);
                break;
            case 3:
                themes(body);
                break;
        }
        updateModifiers();
    }
    @Override
    protected void onMeasure(int width, int height) {
        if (scroll != null)
            scroll.getLayoutParams().height =
                Math.min(dp(278), Math.max(dp(46), MeasureSpec.getSize(height) - dp(160)));
        super.onMeasure(width, height);
    }
    private void key(LinearLayout row, String name, boolean compact) {
        TextView t = button(row, name, compact ? PANEL : KEY, () -> press(name));
        if (compact)
            t.setTextSize(name.length() >= 4 ? 11 : 14);
        if ("Ctrl".equals(name) || "Alt".equals(name))
            modifiers.add(t);
        if ("←↑↓→".contains(name) || name.startsWith("Pg") || name.equals("Del")) {
            t.setTextSize(name.length() == 1 ? 20 : 12);
            t.setOnTouchListener(new View.OnTouchListener() {
                boolean repeated;
                final Runnable repeat = new Runnable() {
                    public void run() {
                        if (t.isPressed() && t.isShown() && t.hasWindowFocus()) {
                            repeated = true;
                            press(name);
                            t.postDelayed(this, 75);
                        }
                    }
                };
                public boolean onTouch(View v, MotionEvent e) {
                    if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                        t.setPressed(true);
                        t.setAlpha(.6f);
                        repeated = false;
                        t.postDelayed(repeat, 380);
                    } else if (e.getActionMasked() != MotionEvent.ACTION_MOVE || e.getX() < 0
                        || e.getX() > t.getWidth() || e.getY() < 0 || e.getY() > t.getHeight()) {
                        // Wait for release so scrolling over Delete never edits the command.
                        if (e.getActionMasked() == MotionEvent.ACTION_UP && t.isPressed() && !repeated
                            && e.getX() >= 0 && e.getX() < t.getWidth() && e.getY() >= 0
                            && e.getY() < t.getHeight())
                            t.performClick();
                        t.removeCallbacks(repeat);
                        t.setPressed(false);
                        t.setAlpha(1f);
                    }
                    return true;
                }
            });
        }
    }
    private void keypad(LinearLayout body) {
        LinearLayout actions = line(body);
        button(actions, "⚙  Customize", KEY, this::customize);
        if (app.localActive())
            button(actions, "Profiles", KEY, () -> term.mTermSession.write("yon --profiles"));
        else
            button(actions, "Tunnel", KEY, app::startTunnel);
        button(actions, "Password", KEY, () -> editor(null, true));
        if (app.sudoOffered())
            button(actions, "Sudo", KEY, app::askSudo).setContentDescription("Fill sudo password");
        for (String[] names : ROWS) {
            LinearLayout row = line(body);
            for (String name : names) {
                if (row.getChildCount() == 4)
                    row.addView(new Space(app), dp(9), 1);
                key(row, name, false);
            }
        }
    }
    private void customize() {
        new AlertDialog.Builder(app)
            .setTitle("Replace a shortcut")
            .setItems(shortcuts,
                (dialog, pos) -> {
                    ArrayList<String> choices = new ArrayList<>();
                    for (String[] names : ROWS) Collections.addAll(choices, names);
                    new AlertDialog.Builder(app)
                        .setTitle("Shortcut " + (pos + 1))
                        .setItems(choices.toArray(new String[0]),
                            (d, n) -> {
                                shortcuts[pos] = choices.get(n);
                                prefs.edit().putString("shortcut" + pos, shortcuts[pos]).apply();
                                app.keyboard();
                            })
                        .show();
                })
            .setNeutralButton("Reset",
                (d, w) -> {
                    SharedPreferences.Editor edit = prefs.edit();
                    for (int i = 0; i < shortcuts.length; i++) {
                        shortcuts[i] = DEFAULTS[i];
                        edit.remove("shortcut" + i);
                    }
                    edit.apply();
                    app.keyboard();
                })
            .show();
    }
    boolean control() {
        return ctrl;
    }
    boolean alt() {
        return alt;
    }
    void clearModifiers() {
        if (ctrl || alt) {
            ctrl = alt = false;
            updateModifiers();
        }
    }
    private void updateModifiers() {
        for (TextView t : modifiers) {
            boolean active = "Ctrl".contentEquals(t.getText()) ? ctrl : alt;
            paint(t, active ? Ui.ACCENT : expanded() ? KEY : PANEL, 9);
            t.setTextColor(active ? PANEL : TEXT);
        }
    }
    void sendKey(int code) {
        if (term.mEmulator == null)
            return;
        term.handleKeyCode(code, (ctrl ? KeyHandler.KEYMOD_CTRL : 0) | (alt ? KeyHandler.KEYMOD_ALT : 0));
        clearModifiers();
    }
    /** An action from the double tap menu. */
    void run(String action) {
        switch (action) {
            case "Password":
                editor(null, true);
                break;
            case "Keypad":
                show(0);
                break;
            case "Snippets":
                show(1);
                break;
            case "Keyboard":
                app.keyboard();
                break;
            default:
                press(action);
        }
    }
    private void press(String key) {
        if (term.mEmulator == null)
            return;
        switch (key) {
            case "Ctrl":
                ctrl = !ctrl;
                updateModifiers();
                return;
            case "Alt":
                alt = !alt;
                updateModifiers();
                return;
            case "Paste":
                app.onPasteTextFromClipboard(term.mTermSession);
                return;
            case "⇧Tab":
                term.handleKeyCode(KEYCODE_TAB, KeyHandler.KEYMOD_SHIFT);
                break;
            default:
                int i = Arrays.asList(NAV).indexOf(key);
                if (i >= 0)
                    sendKey(CODES[i]);
                else if (key.startsWith("F"))
                    sendKey(KEYCODE_F1 + Integer.parseInt(key.substring(1)) - 1);
                else if (key.startsWith("^") && key.length() == 2)
                    term.mTermSession.writeCodePoint(false, key.charAt(1) - 64);
                else
                    term.inputCodePoint(InputDevice.SOURCE_KEYBOARD, key.charAt(0), false, false);
        }
        clearModifiers();
    }
    private void note(LinearLayout parent, String message) {
        TextView t = new TextView(app);
        t.setText(message);
        t.setTextSize(13);
        t.setTextColor(MUTED);
        t.setPadding(dp(9), dp(10), dp(9), dp(8));
        parent.addView(t);
    }
    private void insert(String text) {
        if (term.mEmulator == null || !term.mTermSession.isRunning())
            return;
        clearModifiers();
        term.mEmulator.paste(text);
        app.keyboard();
    }
    private void editor(String previous, boolean secret) {
        EditText field = new EditText(app);
        field.setSingleLine();
        field.setInputType(InputType.TYPE_CLASS_TEXT
            | (secret ? InputType.TYPE_TEXT_VARIATION_PASSWORD
                      : InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD)
            | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        field.setImportantForAutofill(IMPORTANT_FOR_AUTOFILL_NO);
        field.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        field.setSaveEnabled(false);
        field.setFilters(new InputFilter[] {new InputFilter.LengthFilter(2048)});
        if (previous != null)
            field.setText(previous);
        AlertDialog.Builder builder = new AlertDialog.Builder(app)
                                          .setTitle(secret ? "Send hidden input" : "Snippet")
                                          .setMessage(secret ? "Check the remote prompt first. This masks "
                                                      + "local input only. Press Enter separately."
                                                             : "Saved on this device. Do not save passwords.")
                                          .setView(field)
                                          .setNegativeButton("Cancel", null)
                                          .setPositiveButton(secret ? "Insert" : "Save", (d, w) -> {
                                              String text = field.getText().toString();
                                              if (text.isEmpty() || text.matches("(?s).*\\p{Cntrl}.*"))
                                                  return;
                                              if (secret) {
                                                  insert(text);
                                                  return;
                                              }
                                              snippets.remove(previous);
                                              snippets.remove(text);
                                              snippets.add(0, text);
                                              saveSnippets();
                                          });
        if (previous != null)
            builder.setNeutralButton("Delete", (d, w) -> {
                snippets.remove(previous);
                saveSnippets();
            });
        AlertDialog dialog = builder.create();
        if (secret)
            dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.setOnDismissListener(d -> field.getText().clear());
        dialog.show();
    }
    private void saveSnippets() {
        SharedPreferences.Editor edit = prefs.edit();
        int old = prefs.getInt("snippetCount", 0);
        for (int i = 0; i < snippets.size(); i++) edit.putString("snippet" + i, snippets.get(i));
        for (int i = snippets.size(); i < old; i++) edit.remove("snippet" + i);
        edit.putInt("snippetCount", snippets.size()).apply();
        show(1);
    }
    private void snippets(LinearLayout body) {
        button(line(body), "+  New snippet", KEY, () -> editor(null, false));
        note(body, "Tap to insert. Hold to edit or delete.");
        for (String text : snippets) {
            TextView t = entry(body, text, () -> insert(text));
            t.setOnLongClickListener(v -> {
                editor(text, false);
                return true;
            });
        }
    }
    private TextView entry(LinearLayout body, String text, Runnable click) {
        TextView t = button(line(body), text, PANEL, click);
        t.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        t.setPadding(dp(12), 0, dp(8), 0);
        t.setTypeface(Typeface.MONOSPACE);
        t.setSingleLine();
        t.setEllipsize(TextUtils.TruncateAt.END);
        return t;
    }
    private void history(LinearLayout body) {
        LinearLayout row = line(body);
        button(row, "↑  Previous", KEY, () -> sendKey(KEYCODE_DPAD_UP));
        button(row, "↓  Next", KEY, () -> sendKey(KEYCODE_DPAD_DOWN));
        button(row, "Ctrl R", KEY, () -> {
            press("^R");
            app.keyboard();
        });
        EditText query = new EditText(app);
        query.setHint("Search screen & scrollback");
        query.setSingleLine();
        query.setTextSize(15);
        query.setTextColor(TEXT);
        query.setHintTextColor(MUTED);
        query.setPadding(dp(12), 0, dp(12), 0);
        paint(query, KEY, 10);
        query.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        query.setImportantForAutofill(IMPORTANT_FOR_AUTOFILL_NO);
        body.addView(query, -1, dp(44));
        LinearLayout results = new LinearLayout(app);
        results.setOrientation(VERTICAL);
        body.addView(results);
        String[] lines = term.mEmulator == null ? new String[0]
                                                : term.mEmulator.getScreen().getTranscriptText().split("\n");
        query.addTextChangedListener(new TextWatcher() {
            public void beforeTextChanged(CharSequence s, int a, int b, int c) {}
            public void afterTextChanged(Editable s) {}
            public void onTextChanged(CharSequence s, int a, int b, int c) {
                results.removeAllViews();
                String q = s.toString().toLowerCase(Locale.ROOT);
                for (int i = lines.length - 1; i >= 0 && results.getChildCount() < 50; i--) {
                    String text = lines[i].trim();
                    if (text.isEmpty() || !text.toLowerCase(Locale.ROOT).contains(q))
                        continue;
                    entry(results, "◷  " + text,
                        ()
                            -> new AlertDialog.Builder(app)
                                .setTitle("Insert screen text?")
                                .setMessage(text)
                                .setNegativeButton("Cancel", null)
                                .setPositiveButton("Insert", (d, w) -> insert(text))
                                .show());
                }
                if (results.getChildCount() == 0)
                    note(results, "No matching lines");
            }
        });
        query.setText("");
    }

    /** Catch up with settings changed elsewhere. Leave colors set by the remote program alone otherwise. */
    void applyLook() {
        if (size != Appearance.size(prefs)) {
            size = Appearance.size(prefs);
            term.setTextSize(dp(size));
        }
        if (theme != Appearance.theme(prefs)) {
            theme = Appearance.theme(prefs);
            Appearance.paint(term, theme);
        }
        if (bold == null || bold != Appearance.bold(prefs)) {
            bold = Appearance.bold(prefs);
            term.setTypeface(Typeface.create(Typeface.MONOSPACE, bold ? Typeface.BOLD : Typeface.NORMAL));
        }
    }
    private void themes(LinearLayout body) {
        Appearance.controls(body, prefs, () -> {
            applyLook();
            show(3);
        });
    }
}
