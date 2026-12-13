package local.streameast;

import android.graphics.*;
import java.io.ByteArrayOutputStream;

// Stremio Mobile shows a placeholder for SVG. Use the same 16:9 canvas as the
// desktop posters, with both team names clear of the bottom title overlay.
final class GamePoster {
    private static final int WIDTH = 480, HEIGHT = 270, INSET = 24;

    static byte[] render(String label, String title) {
        Bitmap image = Bitmap.createBitmap(WIDTH, HEIGHT, Bitmap.Config.ARGB_8888);
        try {
            Canvas canvas = new Canvas(image);
            canvas.drawColor(0xff101b32);
            Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            paint.setColor(0xff1a2e4f);
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(48);
            canvas.drawCircle(429, 221, 131, paint);
            paint.setStyle(Paint.Style.FILL);
            paint.setTypeface(Typeface.DEFAULT_BOLD);
            paint.setColor(0xff61ebc5);
            draw(canvas, paint, label, 32, 51);
            paint.setColor(Color.WHITE);
            String[] teams = title.split("(?i) - | vs\\.? ", 2);
            if (teams.length == 1) {
                draw(canvas, paint, title, 48, 142);
            } else {
                draw(canvas, paint, teams[0], 42, 115);
                draw(canvas, paint, teams[1], 42, 174);
            }
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            if (!image.compress(Bitmap.CompressFormat.PNG, 100, out))
                throw new IllegalStateException("Could not encode poster");
            return out.toByteArray();
        } finally {
            image.recycle();
        }
    }

    private static void draw(Canvas canvas, Paint paint, String text, float size, int baseline) {
        paint.setTextSize(size);
        float width = paint.measureText(text);
        int available = WIDTH - 2 * INSET;
        if (width > available) paint.setTextSize(size * available / width);
        canvas.drawText(text, INSET, baseline, paint);
    }
}
