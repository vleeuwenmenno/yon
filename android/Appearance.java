package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.content.SharedPreferences;
import android.graphics.*;
import android.view.*;
import android.widget.*;
import com.termux.terminal.TerminalColors;
import com.termux.view.TerminalView;
import java.util.*;

/** Terminal look, changed from the settings or the tools panel and shared by every tab. */
final class Appearance {
    private static final String[] NAMES = {"Midnight", "Paper", "Carbon", "Sand", "Wave", "Forest"};
    // Background, foreground, green, blue, amber, red, violet, cyan.
    private static final String[][] COLORS = {
        {"141729", "e0e5f1", "54dea1", "8fbaff", "ffcd7a", "ff8181", "be9fff", "76dae3"},
        {"e4e9ed", "283145", "15764b", "305aa4", "835900", "aa3742", "724695", "14686e"},
        {"101110", "dad9cf", "a4c34c", "86abdb", "ecba65", "f07968", "c897de", "6ac3b0"},
        {"fffaec", "282721", "677c19", "335c94", "8a5c1e", "b02f36", "874781", "226b69"},
        {"20202a", "ded9c1", "99ba72", "8caee4", "dfbc7d", "ed737c", "b89bd3", "87bbb1"},
        {"191e1c", "ced7cb", "97c58a", "93b5bc", "dbbd85", "dc8174", "bda9cb", "82c5b2"}};
    private Appearance() {}

    static int theme(SharedPreferences prefs) {
        return prefs.getInt("theme", 4);
    }
    static int size(SharedPreferences prefs) {
        return prefs.getInt("size", 11);
    }
    static boolean bold(SharedPreferences prefs) {
        return prefs.getBoolean("bold", false);
    }
    static int resize(SharedPreferences prefs, int delta) {
        int size = Math.max(8, Math.min(24, size(prefs) + delta));
        prefs.edit().putInt("size", size).apply();
        return size;
    }
    private static int color(int n, int index) {
        return Color.parseColor("#" + COLORS[n][index]);
    }
    static void paint(TerminalView term, int n) {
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
    }

    private static TextView option(LinearLayout row, String text, String hint, Runnable click) {
        TextView t = button(row, text, false, click);
        t.setTextColor(LIGHT);
        t.setMinHeight(dp(t, 48));
        t.setPadding(0, 0, 0, 0);
        t.setContentDescription(hint);
        panel(t, RAISED, 12, 0);
        return t;
    }
    /** Rebuild the controls and apply the choice through changed. */
    static void controls(LinearLayout body, SharedPreferences prefs, Runnable changed) {
        int size = size(prefs);
        boolean bold = bold(prefs);
        LinearLayout row = row(body);
        row.setPadding(dp(row, 4), dp(row, 4), dp(row, 4), 0);
        option(row, "A−", "Smaller text", () -> {
            resize(prefs, -1);
            changed.run();
        }).setEnabled(size > 8);
        gap(row, 6);
        TextView larger = option(row, "A+", "Larger text", () -> {
            resize(prefs, 1);
            changed.run();
        });
        larger.setTextSize(19);
        larger.setEnabled(size < 24);
        gap(row, 6);
        String weight = bold ? "Bold" : "Regular";
        TextView font = option(row, weight + " · " + size,
            weight + " font, size " + size + ". Tap to change the weight.", () -> {
                prefs.edit().putBoolean("bold", !bold).apply();
                changed.run();
            });
        ((LinearLayout.LayoutParams) font.getLayoutParams()).weight = 2;
        font.setTypeface(Typeface.MONOSPACE, bold ? Typeface.BOLD : Typeface.NORMAL);
        for (int i = 0; i < NAMES.length; i++) {
            if (i % 3 == 0)
                row = row(body);
            tile(row, prefs, i, changed);
        }
    }
    private static void tile(LinearLayout row, SharedPreferences prefs, int n, Runnable changed) {
        boolean selected = theme(prefs) == n;
        LinearLayout tile = column(row.getContext());
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(0, -2, 1);
        params.setMargins(dp(row, 4), dp(row, 8), dp(row, 4), 0);
        row.addView(tile, params);
        View sample = new View(row.getContext()) {
            final Paint pen = new Paint(Paint.ANTI_ALIAS_FLAG);
            @Override
            protected void onDraw(Canvas canvas) {
                float w = getWidth(), h = getHeight(), edge = dp(this, 1), r = dp(this, 12);
                pen.setStyle(Paint.Style.FILL);
                pen.setColor(color(n, 0));
                canvas.drawRoundRect(edge, edge, w - edge, h - edge, r, r, pen);
                pen.setStyle(Paint.Style.STROKE);
                pen.setStrokeWidth(dp(this, selected ? 2 : 1));
                pen.setColor(selected ? ACCENT : LINE);
                canvas.drawRoundRect(edge, edge, w - edge, h - edge, r, r, pen);
                pen.setStrokeWidth(dp(this, 5));
                pen.setStrokeCap(Paint.Cap.ROUND);
                for (int j = 0; j < 3; j++) {
                    float y = h * (j + 1) / 4;
                    pen.setColor(color(n, j == 0 ? 1 : j == 1 ? 3 : 2));
                    canvas.drawLine(w * .14f, y, w * (j == 0 ? .86f : j == 1 ? .59f : .32f), y, pen);
                    if (j > 0) {
                        pen.setColor(color(n, j == 1 ? 4 : 1));
                        canvas.drawLine(w * (j == 1 ? .71f : .45f), y, w * (j == 1 ? .86f : .65f), y, pen);
                    }
                }
            }
        };
        tile.addView(sample, -1, dp(row, 66));
        TextView title = text(tile, NAMES[n], 12, selected ? LIGHT : MUTED);
        title.setGravity(Gravity.CENTER);
        title.setMinHeight(dp(row, 28));
        title.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        tile.setContentDescription(NAMES[n] + " theme");
        tile.setSelected(selected);
        tile.setFocusable(true);
        tile.setOnClickListener(v -> {
            prefs.edit().putInt("theme", n).apply();
            changed.run();
        });
    }
}
