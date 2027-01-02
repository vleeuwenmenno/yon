package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.app.AlertDialog;
import android.content.SharedPreferences;
import android.graphics.*;
import org.json.*;
import java.io.*;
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
    private static final String[] ACTIONS = {"Sudo", "Paste", "Esc", "Ctrl-C", "Tab", "Keyboard", "Copy", "Ctrl-D"};
    private static final String[] POSITIONS = {"Top", "Right", "Bottom", "Left"};
    private static final String[] DEFAULTS = {"Sudo", "Paste", "Ctrl-C", "Esc"};
    private static final int SETTLE_MS = 250;
    private final int tapX, tapY;
    private final Runnable close;
    private final long opened = SystemClock.uptimeMillis();
    private final Paint ink = new Paint(Paint.ANTI_ALIAS_FLAG);
    private float radius, cx, cy;
    private boolean ring;

    static boolean on(SharedPreferences prefs) {
        return prefs.getBoolean(ON, true);
    }
    static void set(SharedPreferences prefs, boolean on) {
        prefs.edit().putBoolean(ON, on).apply();
    }
    // Keep old preference values and the shared icon identifier stable.
    private static String title(String name) { return name.equals("Sudo") ? "Secret" : name; }
    private static String[] chosen(SharedPreferences prefs) {
        String[] result = DEFAULTS.clone();
        String old = prefs.getString(ITEMS, "");
        if (!old.isEmpty() && !old.equals("Sudo,Paste,Esc,^C")) {
            int n = 0;
            for (String value : old.split(",")) {
                String name = value.equals("^C") ? "Ctrl-C" : value.equals("^D") ? "Ctrl-D" : value;
                if (Arrays.asList(ACTIONS).contains(name) && n < 4) result[n++] = name;
            }
        }
        for (int i = 0; i < 4; i++) result[i] = prefs.getString("quick." + POSITIONS[i], result[i]);
        return result;
    }

    static void settings(LinearLayout card, MainActivity app) {
        LinearLayout slots = column(app);
        TextView header = button(card, "Customize shortcuts  ▾", false, () -> {
            slots.setVisibility(slots.getVisibility() == GONE ? VISIBLE : GONE);
        });
        header.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        slots.setPadding(dp(card, 14), 0, dp(card, 14), dp(card, 6));
        slots.setVisibility(GONE);
        card.addView(slots, -1, -2);
        String[] names = chosen(app.prefs);
        for (int i = 0; i < 4; i++) {
            int slot = i;
            LinearLayout row = row(slots);
            fill(text(row, POSITIONS[i], 15, LIGHT));
            TextView value = text(row, title(names[i]) + "  ▾", 15, ACCENT);
            row.setMinimumHeight(dp(card, 48));
            row.setOnClickListener(v -> new AlertDialog.Builder(app).setTitle(POSITIONS[slot])
                .setSingleChoiceItems(Arrays.stream(ACTIONS).map(RadialMenu::title).toArray(String[]::new), Arrays.asList(ACTIONS).indexOf(names[slot]), (dialog, index) -> {
                    names[slot] = ACTIONS[index];
                    app.prefs.edit().putString("quick." + POSITIONS[slot], names[slot]).apply();
                    value.setText(title(names[slot]) + "  ▾");
                    dialog.dismiss();
                }).show());
        }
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

    private static JSONObject icons;
    private static Drawable icon(MainActivity app, String name, int color) {
        int size = dp(app.getWindow().getDecorView(), 20);
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        canvas.scale(size / 24f, size / 24f);
        Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        paint.setColor(color);
        paint.setStrokeWidth(2.04f);
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeCap(Paint.Cap.ROUND);
        paint.setStrokeJoin(Paint.Join.ROUND);
        try {
            if (icons == null) {
                try (BufferedReader in = new BufferedReader(new InputStreamReader(app.getAssets().open("quick.json")))) {
                    StringBuilder data = new StringBuilder();
                    for (String s; (s = in.readLine()) != null;) data.append(s);
                    icons = new JSONObject(data.toString());
                }
            }
            JSONArray lines = icons.getJSONArray(name);
            Path path = new Path();
            for (int j = 0; j < lines.length(); j++) {
                JSONArray line = lines.getJSONArray(j);
                path.moveTo(line.getInt(0), line.getInt(1));
                for (int i = 2; i < line.length(); i += 2) path.lineTo(line.getInt(i), line.getInt(i+1));
            }
            canvas.drawPath(path, paint);
        } catch (IOException | JSONException e) {
            return null;
        }
        Drawable image = new BitmapDrawable(app.getResources(), bitmap);
        image.setBounds(0, 0, size, size);
        return image;
    }

    RadialMenu(MainActivity app, MotionEvent tap, boolean remote, Consumer<String> run, Runnable close) {
        super(app);
        this.close = close;
        tapX = Math.round(tap.getX());
        tapY = Math.round(tap.getY());
        setBackgroundColor(0x40000000);
        setOnClickListener(v -> close.run());
        if (android.os.Build.VERSION.SDK_INT >= 28) setAccessibilityPaneTitle("Terminal actions");
        ImageView hub = new ImageView(app);
        hub.setScaleType(ImageView.ScaleType.CENTER);
        hub.setImageDrawable(icon(app, "Dismiss", LIGHT));
        hub.setBackground(shape(hub, RAISED, 22, 0));
        hub.setContentDescription("Dismiss");
        hub.setOnClickListener(v -> close.run());
        addView(hub);
        for (String name : chosen(app.prefs)) {
            boolean usable = remote || !name.equals("Sudo");
            int color = name.equals("Ctrl-C") ? DANGER : ACCENT;
            TextView t = new TextView(app);
            t.setText(title(name));
            t.setTextColor(color);
            t.setTypeface(MEDIUM);
            t.setGravity(Gravity.CENTER);
            t.setMaxLines(1);
            t.setIncludeFontPadding(false);
            t.setAutoSizeTextTypeUniformWithConfiguration(8, 11, 1, TypedValue.COMPLEX_UNIT_DIP);
            t.setCompoundDrawables(null, icon(app, name, color), null, null);
            t.setCompoundDrawablePadding(dp(t, 3));
            t.setPadding(0, dp(t, 9), 0, dp(t, 9));
            t.setFocusable(true);
            t.setOnClickListener(v -> {
                close.run();
                run.accept(name.equals("Ctrl-C") ? "^C" : name.equals("Ctrl-D") ? "^D" : name);
            });
            t.setEnabled(usable);
            if (!usable) t.setAlpha(.4f);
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
        for (int i = 0; i < getChildCount(); i++)
            getChildAt(i).measure(MeasureSpec.makeMeasureSpec(dp(this, i == 0 ? 44 : 60), MeasureSpec.EXACTLY),
                MeasureSpec.makeMeasureSpec(dp(this, i == 0 ? 44 : 56), MeasureSpec.EXACTLY));
        setMeasuredDimension(MeasureSpec.getSize(w), MeasureSpec.getSize(h));
    }
    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        int w = getWidth(), h = getHeight();
        radius = Math.min(dp(this, 106), Math.min(w, h) / 2f);
        ring = radius >= dp(this, 82);
        cx = ring ? Math.max(radius, Math.min(w - radius, tapX)) : w / 2f;
        cy = ring ? Math.max(radius, Math.min(h - radius, tapY)) : h / 2f;
        getChildAt(0).setVisibility(ring ? VISIBLE : INVISIBLE);
        place(0, cx, cy);
        float d = radius - dp(this, 32);
        if (ring) {
            place(1, cx, cy - d);
            place(2, cx + d, cy);
            place(3, cx, cy + d);
            place(4, cx - d, cy);
        } else {
            int[] order = {4, 1, 2, 3};
            for (int i = 0; i < 4; i++) place(order[i], cx + (i - 1.5f) * dp(this, 60), cy);
        }
    }
    private void place(int index, float x, float y) {
        View v = getChildAt(index);
        int w = v.getMeasuredWidth(), h = v.getMeasuredHeight();
        int a = Math.round(x - w/2f), b = Math.round(y - h/2f);
        v.layout(a, b, a + w, b + h);
    }
    @Override
    protected void dispatchDraw(Canvas canvas) {
        ink.setStyle(Paint.Style.FILL);
        ink.setColor(CARD);
        if (ring) {
            canvas.drawCircle(cx, cy, radius, ink);
            ink.setColor(LINE);
            ink.setStyle(Paint.Style.STROKE);
            ink.setStrokeWidth(dp(this, 1));
            canvas.drawCircle(cx, cy, radius, ink);
        } else {
            int x = dp(this, 120), y = dp(this, 28);
            canvas.drawRoundRect(cx - x, cy - y, cx + x, cy + y, y, y, ink);
        }
        super.dispatchDraw(canvas);
    }
    /** The keyboard or the window changed, so the ring no longer belongs to the tap. */
    @Override
    protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        super.onSizeChanged(w, h, oldW, oldH);
        if (oldW != 0)
            post(close);
    }
}
