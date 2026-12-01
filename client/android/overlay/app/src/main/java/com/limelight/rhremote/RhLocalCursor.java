package com.limelight.rhremote;

import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ColorFilter;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.drawable.Drawable;
import android.view.View;
import android.view.ViewGroup;

/** The tip and the transmitted absolute position use the same video-surface pixels. */
final class RhLocalCursor extends Drawable {
    private final View surface;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path arrow = new Path();
    private float u = 0.5f, v = 0.5f;
    private ViewGroup parent;
    private boolean positioned;
    private final Runnable dismiss = this::hide;

    RhLocalCursor(View surface) {
        this.surface = surface;
        arrow.moveTo(0, 0);
        arrow.lineTo(2, 16);
        arrow.lineTo(6, 12);
        arrow.lineTo(10, 18);
        arrow.lineTo(13, 16);
        arrow.lineTo(9, 10);
        arrow.lineTo(15, 9);
        arrow.close();
        paint.setStrokeJoin(Paint.Join.ROUND);
    }

    boolean move(float dx, float dy, float zoom, RhTouchController.TouchSink sink) {
        int w = surface.getWidth(), h = surface.getHeight();
        if (w < 2 || h < 2 || w > Short.MAX_VALUE || h > Short.MAX_VALUE) return false;
        u = clamp(u + dx / (zoom * (w - 1)));
        v = clamp(v + dy / (zoom * (h - 1)));
        positioned = true;
        sendPosition(sink);
        if (!(surface.getParent() instanceof ViewGroup)) return true;
        if (parent == null) {
            parent = (ViewGroup) surface.getParent();
            parent.getOverlay().add(this);
        }
        int x = Math.round(surface.getX() + u * (w - 1) * surface.getScaleX());
        int y = Math.round(surface.getY() + v * (h - 1) * surface.getScaleY());
        int side = (int)Math.ceil(20 * surface.getResources().getDisplayMetrics().density);
        setBounds(x - 2, y - 2, x + side, y + side);
        invalidateSelf();
        surface.removeCallbacks(dismiss);
        surface.postDelayed(dismiss, 450);
        return true;
    }

    void sendPosition(RhTouchController.TouchSink sink) {
        int w = surface.getWidth(), h = surface.getHeight();
        if (positioned && w > 1 && h > 1 && w <= Short.MAX_VALUE && h <= Short.MAX_VALUE) {
            sink.position((short)Math.round(u * (w - 1)), (short)Math.round(v * (h - 1)),
                    (short)w, (short)h);
        }
    }

    void remember(float x, float y, int w, int h) {
        if (w < 2 || h < 2) return;
        u = clamp(x / (w - 1)); v = clamp(y / (h - 1));
        positioned = true;
    }

    private static float clamp(float value) { return Math.max(0, Math.min(1, value)); }

    void hide() {
        surface.removeCallbacks(dismiss);
        if (parent != null) {
            parent.getOverlay().remove(this);
            parent = null;
        }
    }

    @Override public void draw(Canvas canvas) {
        canvas.save();
        canvas.translate(getBounds().left + 2, getBounds().top + 2);
        float size = surface.getResources().getDisplayMetrics().density;
        canvas.scale(size, size);
        paint.setStyle(Paint.Style.FILL); paint.setColor(Color.WHITE);
        canvas.drawPath(arrow, paint);
        paint.setStyle(Paint.Style.STROKE); paint.setColor(Color.BLACK); paint.setStrokeWidth(1.5f);
        canvas.drawPath(arrow, paint);
        canvas.restore();
    }
    @Override public void setAlpha(int alpha) {}
    @Override public void setColorFilter(ColorFilter filter) {}
    @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
}
