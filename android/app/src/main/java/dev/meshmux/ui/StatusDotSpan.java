package dev.meshmux.ui;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Rect;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.ReplacementSpan;

import androidx.annotation.ColorInt;
import androidx.annotation.NonNull;
import androidx.annotation.Nullable;

/**
 * Circular status dot aligned to the label's text baseline with diameter equal
 * to the font's exact x-height.
 */
final class StatusDotSpan extends ReplacementSpan {
    static final int COLOR_ONLINE = 0xFF2E9A57;
    static final int COLOR_FAILED = 0xFFD93025;
    static final int COLOR_OFFLINE = 0xFF8A9199;

    private final int color;
    private final boolean filled;
    private final int leadingPx;
    private final int trailingPx;
    private final Rect bounds = new Rect();

    StatusDotSpan(@ColorInt int color, boolean filled, int leadingPx, int trailingPx) {
        this.color = color;
        this.filled = filled;
        this.leadingPx = leadingPx;
        this.trailingPx = trailingPx;
    }

    private float xHeight(Paint paint) {
        paint.getTextBounds("x", 0, 1, bounds);
        int h = bounds.height();
        return h > 0 ? h : paint.getTextSize() * 0.5f;
    }

    @Override
    public int getSize(@NonNull Paint paint, CharSequence text, int start, int end, @Nullable Paint.FontMetricsInt fm) {
        return Math.round(leadingPx + xHeight(paint) + trailingPx);
    }

    @Override
    public void draw(@NonNull Canvas canvas, CharSequence text, int start, int end,
            float x, int top, int y, int bottom, @NonNull Paint paint) {
        float diameter = xHeight(paint);
        float radius = diameter / 2f;
        float cx = x + leadingPx + radius;
        // y is the exact text baseline; placing cy at y - radius aligns the
        // circle's bottom edge to the baseline and its top edge to the x-height.
        float cy = y - radius;

        int oldColor = paint.getColor();
        Paint.Style oldStyle = paint.getStyle();
        float oldStroke = paint.getStrokeWidth();
        boolean oldAa = paint.isAntiAlias();

        paint.setAntiAlias(true);
        paint.setColor(color);
        if (filled) {
            paint.setStyle(Paint.Style.FILL);
            canvas.drawCircle(cx, cy, radius, paint);
        } else {
            float stroke = Math.max(1.5f, diameter * 0.22f);
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(stroke);
            canvas.drawCircle(cx, cy, Math.max(0.5f, radius - stroke / 2f), paint);
        }

        paint.setColor(oldColor);
        paint.setStyle(oldStyle);
        paint.setStrokeWidth(oldStroke);
        paint.setAntiAlias(oldAa);
    }

    static CharSequence afterLabel(CharSequence label, @ColorInt int color, boolean filled, int gapPx) {
        SpannableStringBuilder sb = new SpannableStringBuilder(label);
        int start = sb.length();
        sb.append('\u200B');
        sb.setSpan(new StatusDotSpan(color, filled, gapPx, 0), start, start + 1, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        return sb;
    }

    static CharSequence beforeLabel(CharSequence label, @ColorInt int color, boolean filled, int gapPx) {
        SpannableStringBuilder sb = new SpannableStringBuilder("\u200B");
        sb.setSpan(new StatusDotSpan(color, filled, 0, gapPx), 0, 1, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        sb.append(label);
        return sb;
    }
}
