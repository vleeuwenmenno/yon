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
    private static final int PANEL = 0xff252630, KEY = 0xff30323c, TEXT = 0xffe6e1ca, MUTED = 0xffaaaeb1,
                             ACTIVE = 0xff464953;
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
    private final TerminalView term;
    private final SharedPreferences prefs;
    private final ArrayList<TextView> modifiers = new ArrayList<>();
    private boolean ctrl, alt;
    private int tab = -1;
    private final String[] shortcuts = DEFAULTS.clone();
    private final ArrayList<String> snippets = new ArrayList<>();
    private ScrollView scroll;

    TerminalDeck(MainActivity app, TerminalView term, SharedPreferences prefs) {
        super(app);
        this.app = app;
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
        applyTheme();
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
    private void side(LinearLayout row, String label, String description, Runnable click) {
        TextView key = button(row, label, KEY, click);
        key.setTextSize(21);
        key.setContentDescription(description);
        LayoutParams p = (LayoutParams) key.getLayoutParams();
        p.weight = 0;
        p.width = dp(43);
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
        for (String name : shortcuts) key(row, name, true);
        side(row, "⊞", "Open tools", () -> show(0));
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
        side(header, "⌨", "Show keyboard", app::keyboard);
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
        button(actions, "Tunnel", KEY, app::startTunnel);
        button(actions, "Password", KEY, () -> editor(null, true));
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
            paint(t, active ? 0xffbfa5ff : expanded() ? KEY : PANEL, 9);
            t.setTextColor(active ? PANEL : TEXT);
        }
    }
    void sendKey(int code) {
        if (term.mEmulator == null)
            return;
        term.handleKeyCode(code, (ctrl ? KeyHandler.KEYMOD_CTRL : 0) | (alt ? KeyHandler.KEYMOD_ALT : 0));
        clearModifiers();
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

    private static final String[] NAMES = {"Midnight", "Paper", "Carbon", "Sand", "Wave", "Forest"};
    // Background, foreground, green, blue, amber, red, violet, cyan.
    private static final String[][] COLORS = {
        {"141729", "e0e5f1", "54dea1", "8fbaff", "ffcd7a", "ff8181", "be9fff", "76dae3"},
        {"e4e9ed", "283145", "15764b", "305aa4", "835900", "aa3742", "724695", "14686e"},
        {"101110", "dad9cf", "a4c34c", "86abdb", "ecba65", "f07968", "c897de", "6ac3b0"},
        {"fffaec", "282721", "677c19", "335c94", "8a5c1e", "b02f36", "874781", "226b69"},
        {"20202a", "ded9c1", "99ba72", "8caee4", "dfbc7d", "ed737c", "b89bd3", "87bbb1"},
        {"191e1c", "ced7cb", "97c58a", "93b5bc", "dbbd85", "dc8174", "bda9cb", "82c5b2"}};
    private int color(int n, int index) {
        return Color.parseColor("#" + COLORS[n][index]);
    }
    private void applyTheme() {
        int n = prefs.getInt("theme", 4);
        Properties p = new Properties();
        String[] c = COLORS[n];
        p.setProperty("background", "#" + c[0]);
        p.setProperty("foreground", "#" + c[1]);
        p.setProperty("cursor", "#" + c[4]);
        int[] ansi = {0, 5, 2, 4, 3, 6, 7, 1};
        for (int i = 0; i < 16; i++) {
            int value = color(n, ansi[i % 8]);
            if (i >= 8)
                value = Color.rgb((Color.red(value) * 3 + Color.red(color(n, 1))) / 4,
                    (Color.green(value) * 3 + Color.green(color(n, 1))) / 4,
                    (Color.blue(value) * 3 + Color.blue(color(n, 1))) / 4);
            p.setProperty("color" + i, String.format(Locale.ROOT, "#%06x", value & 0xffffff));
        }
        TerminalColors.COLOR_SCHEME.updateWith(p);
        if (term.mEmulator != null)
            term.mEmulator.mColors.reset();
        term.setBackgroundColor(color(n, 0));
        term.invalidate();
        term.setTypeface(Typeface.create(
            Typeface.MONOSPACE, prefs.getBoolean("bold", false) ? Typeface.BOLD : Typeface.NORMAL));
    }
    private void resize(int delta) {
        int size = Math.min(24, Math.max(8, prefs.getInt("size", 11) + delta));
        term.setTextSize(dp(size));
        prefs.edit().putInt("size", size).apply();
        show(3);
    }
    private void themes(LinearLayout body) {
        LinearLayout row = line(body);
        button(row, "A−", KEY, () -> resize(-1));
        button(row, "A+", KEY, () -> resize(1)).setTextSize(19);
        boolean bold = prefs.getBoolean("bold", false);
        TextView font =
            button(row, "Mono " + (bold ? "Bold " : "Regular ") + prefs.getInt("size", 11), KEY, () -> {
                prefs.edit().putBoolean("bold", !bold).apply();
                applyTheme();
                show(3);
            });
        ((LayoutParams) font.getLayoutParams()).weight = 2.6f;
        font.setTypeface(Typeface.MONOSPACE, bold ? Typeface.BOLD : Typeface.NORMAL);
        for (int i = 0; i < NAMES.length; i++) {
            if (i % 3 == 0)
                row = line(body);
            int n = i;
            LinearLayout tile = new LinearLayout(app);
            tile.setOrientation(VERTICAL);
            LayoutParams params = new LayoutParams(0, -2, 1);
            params.setMargins(dp(4), dp(8), dp(4), 0);
            row.addView(tile, params);
            boolean selected = prefs.getInt("theme", 4) == n;
            View sample = new View(app) {
                final Paint pen = new Paint(Paint.ANTI_ALIAS_FLAG);
                @Override
                protected void onDraw(Canvas canvas) {
                    float w = getWidth(), h = getHeight();
                    pen.setColor(color(n, 0));
                    canvas.drawRoundRect(0, 0, w, h, dp(10), dp(10), pen);
                    if (selected) {
                        pen.setStrokeWidth(dp(2));
                        pen.setStyle(Paint.Style.STROKE);
                        pen.setColor(0xffbea8ff);
                        canvas.drawRoundRect(dp(1), dp(1), w - dp(1), h - dp(1), dp(10), dp(10), pen);
                        pen.setStyle(Paint.Style.FILL);
                    }
                    pen.setStrokeWidth(dp(5));
                    pen.setStrokeCap(Paint.Cap.ROUND);
                    for (int j = 0; j < 3; j++) {
                        float y = h * (j + 1) / 4;
                        pen.setColor(color(n, j == 0 ? 1 : j == 1 ? 3 : 2));
                        canvas.drawLine(w * .11f, y, w * (j == 0 ? .86f : j == 1 ? .59f : .32f), y, pen);
                        if (j > 0) {
                            pen.setColor(color(n, j == 1 ? 4 : 1));
                            canvas.drawLine(
                                w * (j == 1 ? .71f : .45f), y, w * (j == 1 ? .86f : .65f), y, pen);
                        }
                    }
                }
            };
            tile.addView(sample, -1, dp(66));
            TextView title = new TextView(app);
            title.setGravity(Gravity.CENTER);
            title.setTextSize(12);
            title.setTextColor(selected ? TEXT : MUTED);
            title.setText(NAMES[i]);
            tile.addView(title, -1, dp(27));
            tile.setOnClickListener(v -> {
                prefs.edit().putInt("theme", n).apply();
                applyTheme();
                show(3);
            });
        }
    }
}
