package sh.yon.terminal;

import android.content.Context;
import android.graphics.*;
import android.view.*;
import com.termux.view.TerminalView;
import java.util.function.IntConsumer;

/** Feedback for a relative joystick anchored at the long press, not at the indicator. */
final class CursorPad extends View implements View.OnTouchListener {
    private final IntConsumer send;
    private final Paint ink = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final float unit;
    private float x, y;
    private int direction = -1, delay;
    private boolean cancelGesture;
    private static final int[] KEYS = {KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_DPAD_DOWN,
        KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_UP};
    private final Runnable repeat = new Runnable() {
        public void run() {
            if (direction < 0 || !isShown() || !hasWindowFocus())
                return;
            send.accept(KEYS[direction]);
            postDelayed(this, delay);
        }
    };
    CursorPad(Context context, IntConsumer send) {
        super(context);
        this.send = send;
        unit = getResources().getDisplayMetrics().density;
        setVisibility(GONE);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
    }
    boolean start(TerminalView terminal, MotionEvent event) {
        if (terminal.isSelectingText() || terminal.mEmulator == null
            || event.getToolType(0) != MotionEvent.TOOL_TYPE_FINGER)
            return false;
        int[] cell = terminal.getColumnAndRow(event, true);
        int col = Math.min(terminal.mEmulator.mColumns - 1, Math.max(0, cell[0]));
        int row = Math.min(terminal.mEmulator.mRows - 1, cell[1]);
        if (!terminal.mEmulator.getScreen().getSelectedText(col, row, col, row).trim().isEmpty())
            return false;
        x = event.getX();
        y = event.getY();
        cancelGesture = true;
        setVisibility(VISIBLE);
        terminal.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
        return true;
    }
    void stop() {
        direction = -1;
        removeCallbacks(repeat);
        setVisibility(GONE);
    }
    @Override
    public boolean onTouch(View view, MotionEvent event) {
        if (getVisibility() != VISIBLE)
            return false;
        if (cancelGesture) {
            // End the terminal's gesture recognizers without sending a tap or mouse click.
            MotionEvent cancel = MotionEvent.obtain(event);
            cancel.setAction(MotionEvent.ACTION_CANCEL);
            view.onTouchEvent(cancel);
            cancel.recycle();
            cancelGesture = false;
        }
        if (event.getActionMasked() != MotionEvent.ACTION_MOVE || event.getPointerCount() != 1) {
            stop();
            return event.getActionMasked() != MotionEvent.ACTION_DOWN;
        }
        float dx = (event.getX() - x) / unit, dy = (event.getY() - y) / unit;
        float distance = Math.max(Math.abs(dx), Math.abs(dy));
        int next = -1;
        if (distance >= (direction < 0 ? 10 : 6)) {
            boolean sideways = Math.abs(dx) > Math.abs(dy);
            if (direction >= 0 && Math.abs(Math.abs(dx) - Math.abs(dy)) < 4)
                sideways = direction % 2 == 0;
            next = sideways ? (dx > 0 ? 0 : 2) : (dy > 0 ? 1 : 3);
        }
        int ms = Math.max(42, 185 - (int) (distance * 1.6f));
        if (ms != delay) invalidate();
        delay = ms;
        if (next != direction) {
            direction = next;
            invalidate();
            removeCallbacks(repeat);
            if (next >= 0) {
                send.accept(KEYS[next]);
                postDelayed(repeat, Math.max(145, delay + 80));
            }
        }
        return true;
    }
    @Override
    protected void onDetachedFromWindow() {
        stop();
        super.onDetachedFromWindow();
    }
    @Override
    protected void onDraw(Canvas c) {
        super.onDraw(c);
        c.scale(getWidth() / 76f, getHeight() / 76f);
        ink.setStyle(Paint.Style.FILL);
        ink.setColor(0xf02b2d35);
        c.drawRoundRect(1, 1, 75, 75, 13, 13, ink);
        ink.setStyle(Paint.Style.STROKE);
        ink.setStrokeWidth(1);
        ink.setColor(0xff686972);
        c.drawRoundRect(1, 1, 75, 75, 13, 13, ink);
        ink.setStrokeCap(Paint.Cap.ROUND);
        ink.setStrokeWidth(2.6f);
        for (int i = 0; i < 4; i++) {
            ink.setColor(0xff989ba3);
            c.drawLine(51, 38, 65, 38, ink);
            if (i == direction) {
                ink.setColor(0xff72bcff);
                c.drawLine(51, 38, 51 + 14 * (185 - delay) / 143f, 38, ink);
            }
            ink.setColor(i == direction ? Color.WHITE : 0xff989ba3);
            c.drawLine(60, 33, 65, 38, ink);
            c.drawLine(60, 43, 65, 38, ink);
            c.rotate(90, 38, 38);
        }
    }
}
