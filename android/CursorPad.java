package sh.yon.terminal;

import android.content.Context;
import android.graphics.drawable.GradientDrawable;
import android.view.*;
import android.widget.Button;
import java.util.function.IntConsumer;

/** Drag relative to the finger. Lock to one axis so editing a line never recalls history by accident. */
final class CursorPad extends Button {
    private final IntConsumer send;
    private final float step;
    private final GradientDrawable surface = new GradientDrawable();
    private float startX, startY, origin;
    private boolean moving, horizontal;
    private int count;

    CursorPad(Context context, IntConsumer send) {
        super(context);
        this.send = send;
        step = 12 * getResources().getDisplayMetrics().density;
        surface.setCornerRadius(step);
        setBackground(surface);
        setAllCaps(false);
        setTextSize(13);
        setPadding(0, 0, 0, 0);
        setContentDescription("Drag to move cursor. Tap to toggle navigation keys.");
        reset();
    }

    private void reset() {
        moving = false;
        count = 0;
        setPressed(false);
        setTextColor(0xffddd3ff);
        surface.setColor(0xff302942);
        setText("↔  Cursor  ↕");
    }

    private void move(float x, float y) {
        if (!moving) {
            float dx = Math.abs(x - startX), dy = Math.abs(y - startY);
            if (Math.max(dx, dy) < step)
                return;
            horizontal = dx >= dy;
            origin = horizontal ? startX : startY;
            moving = true;
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
        }
        float delta = (horizontal ? x : y) - origin;
        int steps = (int) (delta / step);
        if (steps == 0)
            return;
        origin += steps * step;
        int key = horizontal ? (steps < 0 ? KeyEvent.KEYCODE_DPAD_LEFT : KeyEvent.KEYCODE_DPAD_RIGHT)
                             : (steps < 0 ? KeyEvent.KEYCODE_DPAD_UP : KeyEvent.KEYCODE_DPAD_DOWN);
        for (int i = 0; i < Math.abs(steps); i++) send.accept(key);
        count += steps;
        String arrow = horizontal ? (count < 0 ? "←" : "→") : (count < 0 ? "↑" : "↓");
        setText(count == 0 ? "•" : arrow + "  " + Math.abs(count));
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                startX = event.getX();
                startY = event.getY();
                setPressed(true);
                surface.setColor(0xffbfa5ff);
                setTextColor(0xff121119);
                return true;
            case MotionEvent.ACTION_POINTER_DOWN:
            case MotionEvent.ACTION_CANCEL:
                reset();
                return true;
            case MotionEvent.ACTION_MOVE:
            case MotionEvent.ACTION_UP:
                if (!isPressed())
                    return true;
                for (int i = 0; i < event.getHistorySize(); i++)
                    move(event.getHistoricalX(i), event.getHistoricalY(i));
                move(event.getX(), event.getY());
                if (event.getActionMasked() == MotionEvent.ACTION_UP) {
                    if (!moving)
                        performClick();
                    reset();
                }
                return true;
            default:
                return true;
        }
    }

    @Override
    public boolean performClick() {
        return super.performClick();
    }
}
