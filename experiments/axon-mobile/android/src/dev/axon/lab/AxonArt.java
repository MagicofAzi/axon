package dev.axon.lab;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.view.View;

final class AxonArt {
    private AxonArt() { }

    static final class ChatIconView extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final boolean phone;
        ChatIconView(Context context, boolean phone) {
            super(context);
            this.phone = phone;
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        }
        @Override protected void onDraw(Canvas canvas) {
            float w = getWidth(), h = getHeight(), r = Math.min(w, h) * 0.30f;
            paint.setStyle(Paint.Style.FILL);
            paint.setColor(Color.parseColor("#eef2fc"));
            canvas.drawRoundRect(new RectF(0, 0, w, h), r, r, paint);
            float left = w * 0.25f, top = h * 0.28f, right = w * 0.75f, bottom = h * 0.64f;
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(Math.max(1.5f, w * 0.065f));
            paint.setStrokeJoin(Paint.Join.ROUND);
            paint.setStrokeCap(Paint.Cap.ROUND);
            paint.setColor(Color.parseColor("#214cba"));
            if (phone) {
                canvas.drawRoundRect(new RectF(w * .33f, h * .20f, w * .67f, h * .80f), w * .08f, w * .08f, paint);
                canvas.drawLine(w * .46f, h * .71f, w * .54f, h * .71f, paint);
                return;
            }
            Path bubble = new Path();
            bubble.moveTo(left + r * 0.5f, top);
            bubble.lineTo(right - r * 0.5f, top);
            bubble.quadTo(right, top, right, top + r * 0.5f);
            bubble.lineTo(right, bottom - r * 0.5f);
            bubble.quadTo(right, bottom, right - r * 0.5f, bottom);
            bubble.lineTo(left + (right - left) * 0.36f, bottom);
            bubble.lineTo(left + (right - left) * 0.17f, h * 0.76f);
            bubble.lineTo(left + (right - left) * 0.21f, bottom);
            bubble.lineTo(left + r * 0.5f, bottom);
            bubble.quadTo(left, bottom, left, bottom - r * 0.5f);
            bubble.lineTo(left, top + r * 0.5f);
            bubble.quadTo(left, top, left + r * 0.5f, top);
            bubble.close();
            canvas.drawPath(bubble, paint);
        }
    }
}
