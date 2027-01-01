package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.app.AlertDialog;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.drawable.*;
import android.os.SystemClock;
import android.util.TypedValue;
import android.view.*;
import android.widget.*;
import com.termux.view.TerminalView;
import java.util.*;
import java.util.function.Consumer;

/** Actions around a double tap on the terminal. It covers the app without moving focus or the keyboard. */
final class RadialMenu extends ViewGroup {
    private static final String ON = "radial", ITEMS = "radialItems";
    /** Stored id, label in the ring, name in the settings. */
    private static final String[][] ACTIONS = {{"Sudo", "Sudo", "Fill sudo password"},
        {"Paste", "Paste", "Paste"}, {"^C", "Ctrl-C", "Ctrl-C, interrupt"}, {"Esc", "Esc", "Escape"},
        {"Tab", "Tab", "Tab"}, {"⇧Tab", "⇧Tab", "Shift-Tab"}, {"↑", "↑", "Up, previous command"},
        {"↓", "↓", "Down, next command"}, {"^D", "Ctrl D", "Ctrl-D, end of input"},
        {"^Z", "Ctrl Z", "Ctrl-Z, suspend"}, {"^L", "Ctrl L", "Ctrl-L, redraw"},
        {"^R", "Ctrl R", "Ctrl-R, search history"}, {"Password", "Hidden", "Send hidden input"},
        {"Snippets", "Snippets", "Snippets"}, {"Keypad", "Keypad", "Keypad"},
        {"Keyboard", "Keyboard", "Show keyboard"}};
    private static final String DEFAULTS = "Sudo,Paste,Esc,^C";
    private static final int MOST = 8, ITEM = 64, STEP = 72, EDGE = 6, SETTLE_MS = 250;

    private final int tapX, tapY;
    private final Runnable close;
    private final long opened = SystemClock.uptimeMillis();
    private int top, bottom, left, right;

    static boolean on(SharedPreferences prefs) {
        return prefs.getBoolean(ON, true);
    }
    static void set(SharedPreferences prefs, boolean on) {
        prefs.edit().putBoolean(ON, on).apply();
    }
    private static List<String[]> chosen(SharedPreferences prefs) {
        List<String> ids = Arrays.asList(prefs.getString(ITEMS, DEFAULTS).split(","));
        List<String[]> found = new ArrayList<>();
        for (String[] action : ACTIONS)
            if (ids.contains(action[0]) && found.size() < MOST)
                found.add(action);
        return found;
    }
    static String summary(SharedPreferences prefs) {
        StringJoiner names = new StringJoiner(", ");
        for (String[] action : chosen(prefs)) names.add(action[1]);
        return names.toString();
    }
    static void customize(MainActivity app, Runnable changed) {
        String[] names = new String[ACTIONS.length];
        boolean[] on = new boolean[ACTIONS.length];
        List<String[]> chosen = chosen(app.prefs);
        for (int i = 0; i < names.length; i++) {
            names[i] = ACTIONS[i][2];
            on[i] = chosen.contains(ACTIONS[i]);
        }
        AlertDialog dialog =
            new AlertDialog.Builder(app)
                .setTitle("Menu actions (1 to " + MOST + ")")
                .setMultiChoiceItems(names, on, (d, n, checked) -> {
                    int count = 0;
                    for (boolean b : on) count += b ? 1 : 0;
                    ((AlertDialog) d).getButton(AlertDialog.BUTTON_POSITIVE)
                        .setEnabled(count > 0 && count <= MOST);
                })
                .setNeutralButton("Reset", (d, w) -> {
                    app.prefs.edit().remove(ITEMS).apply();
                    changed.run();
                })
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Save", (d, w) -> {
                    StringJoiner ids = new StringJoiner(",");
                    for (int i = 0; i < on.length; i++)
                        if (on[i])
                            ids.add(ACTIONS[i][0]);
                    app.prefs.edit().putString(ITEMS, ids.toString()).apply();
                    changed.run();
                })
                .create();
        dialog.show();
    }

    /**
     * Watches a terminal for a double tap without taking events from it. Holding or moving the second
     * tap belongs to the cursor pad, the selection and scrolling. A program that tracks the mouse keeps
     * its double click.
     */
    static View.OnTouchListener watch(
        MainActivity app, TerminalView terminal, CursorPad pad, Consumer<MotionEvent> open) {
        int slop = ViewConfiguration.get(app).getScaledTouchSlop();
        GestureDetector detector = new GestureDetector(app, new GestureDetector.SimpleOnGestureListener() {
            private boolean armed;
            private float x, y;
            private boolean usable(MotionEvent e) {
                return on(app.prefs) && e.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER
                    && terminal.mEmulator != null && !terminal.mEmulator.isMouseTrackingActive()
                    && !terminal.isSelectingText() && pad.getVisibility() != VISIBLE;
            }
            @Override
            public boolean onDoubleTap(MotionEvent e) {
                armed = usable(e);
                x = e.getX();
                y = e.getY();
                return false;
            }
            @Override
            public void onLongPress(MotionEvent e) {
                armed = false;
            }
            @Override
            public boolean onDoubleTapEvent(MotionEvent e) {
                if (Math.hypot(e.getX() - x, e.getY() - y) > slop)
                    armed = false;
                if (e.getActionMasked() == MotionEvent.ACTION_UP && armed) {
                    armed = false;
                    if (usable(e))
                        open.accept(e);
                }
                return false;
            }
        });
        return (v, e) -> {
            detector.onTouchEvent(e);
            return pad.onTouch(v, e);
        };
    }

    /** Insets are the parts of the window under system bars and the keyboard. */
    RadialMenu(MainActivity app, View insets, MotionEvent tap, boolean sudo, Consumer<String> run, Runnable close) {
        super(app);
        this.close = close;
        int[] at = new int[2];
        insets.getLocationOnScreen(at);
        tapX = Math.round(tap.getRawX()) - at[0];
        tapY = Math.round(tap.getRawY()) - at[1];
        left = insets.getPaddingLeft();
        top = insets.getPaddingTop();
        right = insets.getPaddingRight();
        bottom = insets.getPaddingBottom();
        setBackgroundColor(0x80000000);
        setOnClickListener(v -> close.run());
        setContentDescription("Close menu");
        if (android.os.Build.VERSION.SDK_INT >= 28)
            setAccessibilityPaneTitle("Terminal actions");
        ImageView hub = new ImageView(app);
        hub.setImageResource(R.drawable.ic_close);
        hub.setImageTintList(ColorStateList.valueOf(MUTED));
        hub.setScaleType(ImageView.ScaleType.CENTER);
        hub.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        addView(hub);
        for (String[] action : chosen(app.prefs)) {
            boolean usable = sudo || !action[0].equals("Sudo");
            TextView t = new TextView(app);
            t.setText(action[1]);
            t.setContentDescription(usable ? action[2] : action[2] + ", remote shells only");
            t.setTextColor(usable ? LIGHT : MUTED);
            t.setTypeface(MEDIUM);
            t.setGravity(Gravity.CENTER);
            t.setMaxLines(1);
            t.setPadding(dp(t, 6), 0, dp(t, 6), 0);
            t.setAutoSizeTextTypeUniformWithConfiguration(8, 15, 1, TypedValue.COMPLEX_UNIT_SP);
            t.setBackground(new RippleDrawable(ColorStateList.valueOf(0x40ffffff),
                shape(t, usable ? RAISED : CARD, ITEM / 2, usable ? ACCENT : LINE), shape(t, Color.WHITE, ITEM / 2, 0)));
            t.setFocusable(true);
            t.setOnClickListener(v -> {
                close.run();
                run.accept(action[0]);
            });
            addView(t);
        }
    }
    /** A third quick tap must not pick an action. */
    @Override
    public boolean onInterceptTouchEvent(MotionEvent e) {
        return e.getActionMasked() == MotionEvent.ACTION_DOWN && SystemClock.uptimeMillis() - opened < SETTLE_MS;
    }
    @Override
    public boolean onTouchEvent(MotionEvent e) {
        if (e.getDownTime() - opened < SETTLE_MS)
            return true;
        return super.onTouchEvent(e);
    }
    @Override
    protected void onMeasure(int w, int h) {
        int size = MeasureSpec.makeMeasureSpec(dp(this, ITEM), MeasureSpec.EXACTLY);
        for (int i = 0; i < getChildCount(); i++) getChildAt(i).measure(size, size);
        setMeasuredDimension(MeasureSpec.getSize(w), MeasureSpec.getSize(h));
    }
    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        int n = getChildCount() - 1, half = dp(this, ITEM) / 2, step = dp(this, STEP);
        double radius = Math.max(dp(this, 84), n < 2 ? 0 : step / (2 * Math.sin(Math.PI / n)));
        int reach = (int) Math.ceil(radius) + half + dp(this, EDGE);
        int width = getWidth() - left - right, height = getHeight() - top - bottom;
        View hub = getChildAt(0);
        boolean ring = width >= 2 * reach && height >= 2 * reach;
        hub.setVisibility(ring ? VISIBLE : INVISIBLE);
        if (ring) {
            int x = Math.max(left + reach, Math.min(getWidth() - right - reach, tapX));
            int y = Math.max(top + reach, Math.min(getHeight() - bottom - reach, tapY));
            place(hub, x, y, half);
            for (int i = 0; i < n; i++) {
                double angle = 2 * Math.PI * i / n - Math.PI / 2;
                place(getChildAt(i + 1), x + (int) Math.round(radius * Math.cos(angle)),
                    y + (int) Math.round(radius * Math.sin(angle)), half);
            }
            return;
        }
        // No room for a ring, such as in landscape above the keyboard. Use centered rows.
        int columns = Math.max(1, Math.min(n, width / step)), rows = (n + columns - 1) / columns;
        for (int i = 0; i < n; i++) {
            int row = i / columns, count = Math.min(columns, n - row * columns);
            place(getChildAt(i + 1), left + width / 2 + (2 * (i % columns) - count + 1) * step / 2,
                top + height / 2 + (2 * row - rows + 1) * step / 2, half);
        }
    }
    private static void place(View v, int x, int y, int half) {
        v.layout(x - half, y - half, x + half, y + half);
    }
    /** The keyboard or the window changed, so the ring no longer belongs to the tap. */
    @Override
    protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        super.onSizeChanged(w, h, oldW, oldH);
        if (oldW != 0)
            post(close);
    }
}
