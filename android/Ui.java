package sh.yon.terminal;

import android.app.*;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.*;
import android.graphics.drawable.*;
import android.text.TextUtils;
import android.view.*;
import android.widget.*;

/** Colors and controls shared by every screen. */
final class Ui {
    static final int BG = 0xff121119, CARD = 0xff1d1b27, RAISED = 0xff2b2838, LINE = 0xff353144,
                     LIGHT = 0xfff4f2fc, MUTED = 0xffaea9c0, ACCENT = 0xffbfa5ff, TINT = 0xff322b49,
                     LIVE = 0xff7fd9a8, WARN = 0xfff2c27b, DANGER = 0xffff8f95;
    static final Typeface MEDIUM = Typeface.create("sans-serif-medium", Typeface.NORMAL);
    private Ui() {}

    static int dp(View v, float n) {
        return Math.round(n * v.getResources().getDisplayMetrics().density);
    }
    static LinearLayout column(Context c) {
        LinearLayout l = new LinearLayout(c);
        l.setOrientation(LinearLayout.VERTICAL);
        return l;
    }
    static LinearLayout row(LinearLayout parent) {
        LinearLayout l = new LinearLayout(parent.getContext());
        l.setGravity(Gravity.CENTER_VERTICAL);
        parent.addView(l, -1, -2);
        return l;
    }
    static void gap(LinearLayout parent, int size) {
        parent.addView(new Space(parent.getContext()), dp(parent, size), dp(parent, size));
    }
    /** Take the space left over in a row. */
    static <T extends View> T fill(T v) {
        v.setLayoutParams(new LinearLayout.LayoutParams(0, -2, 1));
        return v;
    }
    static GradientDrawable shape(View v, int color, int radius, int line) {
        GradientDrawable shape = new GradientDrawable();
        shape.setCornerRadius(dp(v, radius));
        shape.setColor(color);
        if (line != 0)
            shape.setStroke(dp(v, 1), line);
        return shape;
    }
    static void panel(View v, int color, int radius, int line) {
        v.setBackground(new RippleDrawable(ColorStateList.valueOf(0x30ffffff), shape(v, color, radius, line),
            shape(v, Color.WHITE, radius, 0)));
    }
    static TextView text(LinearLayout parent, String value, float size, int color) {
        TextView t = new TextView(parent.getContext());
        t.setText(value);
        t.setTextSize(size);
        t.setTextColor(color);
        parent.addView(t);
        return t;
    }
    static TextView strong(LinearLayout parent, String value, float size) {
        TextView t = text(parent, value, size, LIGHT);
        t.setTypeface(MEDIUM);
        return t;
    }
    static void oneLine(TextView t, TextUtils.TruncateAt where) {
        t.setSingleLine();
        t.setEllipsize(where);
    }
    static void heading(LinearLayout body, String value) {
        gap(body, body.getChildCount() == 0 ? 4 : 28);
        TextView t = text(body, value, 14, ACCENT);
        t.setTypeface(MEDIUM);
        t.setPadding(dp(t, 4), 0, 0, 0);
        if (android.os.Build.VERSION.SDK_INT >= 28)
            t.setAccessibilityHeading(true);
        gap(body, 10);
    }
    static TextView button(LinearLayout parent, String value, boolean primary, Runnable click) {
        TextView t = new TextView(parent.getContext()) {
            @Override
            public void setEnabled(boolean on) {
                super.setEnabled(on);
                setAlpha(on ? 1 : .45f);
            }
            @Override
            public CharSequence getAccessibilityClassName() {
                return Button.class.getName();
            }
        };
        t.setText(value);
        t.setTextSize(15);
        t.setTypeface(MEDIUM);
        t.setTextColor(primary ? BG : ACCENT);
        t.setGravity(Gravity.CENTER);
        t.setMinHeight(dp(t, 52));
        t.setPadding(dp(t, 14), dp(t, 8), dp(t, 14), dp(t, 8));
        t.setFocusable(true);
        t.setOnClickListener(v -> click.run());
        panel(t, primary ? ACCENT : CARD, 16, primary ? 0 : LINE);
        parent.addView(t, parent.getOrientation() == LinearLayout.HORIZONTAL
                ? new LinearLayout.LayoutParams(0, -2, 1)
                : new LinearLayout.LayoutParams(-1, -2));
        return t;
    }
    static ImageView image(LinearLayout parent, int drawable, int color, int size) {
        ImageView i = new ImageView(parent.getContext());
        i.setImageResource(drawable);
        i.setImageTintList(ColorStateList.valueOf(color));
        parent.addView(i, dp(i, size), dp(i, size));
        return i;
    }
    /** A 48 dp target. The pressed state stays inside a smaller rounded square. */
    static ImageView icon(LinearLayout parent, int drawable, String hint, Runnable click) {
        ImageView i = new ImageButton(parent.getContext());
        i.setImageResource(drawable);
        i.setImageTintList(ColorStateList.valueOf(LIGHT));
        i.setScaleType(ImageView.ScaleType.CENTER);
        i.setContentDescription(hint);
        i.setTooltipText(hint);
        i.setOnClickListener(v -> click.run());
        iconBack(i, 0);
        parent.addView(i, dp(i, 48), dp(i, 48));
        return i;
    }
    static void iconBack(ImageView i, int color) {
        int in = dp(i, 5);
        i.setPadding(0, 0, 0, 0);
        i.setBackground(new InsetDrawable(
            new RippleDrawable(ColorStateList.valueOf(0x30ffffff), color == 0 ? null : shape(i, color, 12, 0),
                shape(i, Color.WHITE, 12, 0)),
            in));
        i.setPadding(0, 0, 0, 0);
    }
    /** A tappable line with an icon, a title and an optional explanation. */
    static LinearLayout item(LinearLayout parent, int drawable, String title, String detail, Runnable click) {
        LinearLayout r = row(parent);
        r.setMinimumHeight(dp(r, 60));
        r.setPadding(dp(r, 16), dp(r, 10), dp(r, 12), dp(r, 10));
        image(r, drawable, ACCENT, 22);
        gap(r, 16);
        LinearLayout words = fill(column(parent.getContext()));
        r.addView(words);
        strong(words, title, 15);
        if (detail != null)
            text(words, detail, 13, MUTED);
        if (click != null) {
            panel(r, 0, 18, 0);
            r.setFocusable(true);
            r.setOnClickListener(v -> click.run());
        }
        return r;
    }
    static LinearLayout card(LinearLayout parent) {
        LinearLayout c = column(parent.getContext());
        c.setBackground(shape(c, CARD, 18, 0));
        c.setClipToOutline(true);
        parent.addView(c, -1, -2);
        return c;
    }
    static void confirm(
        Activity app, String title, String message, String verb, boolean danger, Runnable accept) {
        AlertDialog d = new AlertDialog.Builder(app)
                            .setTitle(title)
                            .setMessage(message)
                            .setNegativeButton("Cancel", null)
                            .setPositiveButton(verb, (dialog, w) -> accept.run())
                            .show();
        if (danger)
            d.getButton(AlertDialog.BUTTON_POSITIVE).setTextColor(DANGER);
    }

    /** A scrolling screen that keeps a readable width on tablets and in landscape. */
    static class Page extends ScrollView {
        final LinearLayout body;
        final String title;
        Page(Context c, String title) {
            super(c);
            this.title = title;
            body = column(c);
            addView(body, -1, -2);
            setFillViewport(true);
            setVerticalScrollBarEnabled(false);
        }
        @Override
        protected void onMeasure(int w, int h) {
            int side = Math.max(dp(this, 20), (MeasureSpec.getSize(w) - dp(this, 600)) / 2);
            if (body.getPaddingLeft() != side)
                body.setPadding(side, dp(this, 12), side, dp(this, 28));
            super.onMeasure(w, h);
        }
    }
}
