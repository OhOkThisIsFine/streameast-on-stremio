package local.streameast;

import android.graphics.*;
import android.util.Base64;
import java.io.ByteArrayOutputStream;

final class GamePoster {
    private static final int WIDTH = 480, HEIGHT = 270, INSET = 24;
    private static final String SEPARATOR = "(?i) - | vs\\.? ";

    // Stremio Mobile crops the text on missing landscape thumbnails. Square
    // cards leave room for two lines per team and for the native fallback.
    static String phoneCard(String sport, String status, String title) {
        Bitmap image = Bitmap.createBitmap(WIDTH, WIDTH, Bitmap.Config.ARGB_8888);
        try {
            Canvas canvas = new Canvas(image);
            canvas.drawColor(0xff101b32);
            Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            paint.setTypeface(Typeface.DEFAULT_BOLD);
            paint.setColor(0xff1a2e4f);
            canvas.drawRect(0, 0, WIDTH, 85, paint);
            paint.setColor(0xff61ebc5);
            paint.setTextSize(32);
            float gap = WIDTH - 2 * INSET - paint.measureText(status) - INSET;
            float labelWidth = paint.measureText(sport);
            if (labelWidth > gap && gap > 0) paint.setTextSize(32 * gap / labelWidth);
            canvas.drawText(sport, INSET, 54, paint);
            paint.setTextSize(32);
            paint.setTextAlign(Paint.Align.RIGHT);
            paint.setColor(Color.WHITE);
            canvas.drawText(status, WIDTH - INSET, 54, paint);
            String[] teams = title.split(SEPARATOR, 2);
            paint.setTextAlign(Paint.Align.CENTER);
            if (teams.length == 1) {
                team(canvas, paint, title, 278);
            } else {
                team(canvas, paint, teams[0], 175);
                team(canvas, paint, teams[1], 381);
                paint.setColor(0xff355173);
                canvas.drawRect(INSET, 276, 190, 280, paint);
                canvas.drawRect(290, 276, WIDTH - INSET, 280, paint);
                paint.setColor(0xff61ebc5);
                paint.setTextSize(32);
                canvas.drawText("VS", WIDTH / 2, 289, paint);
            }
            return "data:image/png;base64," + Base64.encodeToString(png(image), Base64.NO_WRAP);
        } finally {
            image.recycle();
        }
    }

    private static void team(Canvas canvas, Paint paint, String text, int center) {
        int available = WIDTH - 2 * INSET;
        paint.setTextSize(54);
        float longest = paint.measureText(text);
        int split = -1;
        if (longest > available) {
            for (int i = text.indexOf(' '); i >= 0; i = text.indexOf(' ', i + 1)) {
                float width = Math.max(paint.measureText(text, 0, i), paint.measureText(text, i + 1, text.length()));
                if (width < longest) {
                    longest = width;
                    split = i;
                }
            }
        }
        if (longest > available) paint.setTextSize(54 * available / longest);
        float baseline = center - (paint.ascent() + paint.descent()) / 2;
        if (split < 0) {
            canvas.drawText(text, WIDTH / 2, baseline, paint);
        } else {
            float offset = paint.getFontSpacing() / 2;
            canvas.drawText(text, 0, split, WIDTH / 2, baseline - offset, paint);
            canvas.drawText(text, split + 1, text.length(), WIDTH / 2, baseline + offset, paint);
        }
    }

    private static byte[] png(Bitmap image) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        if (!image.compress(Bitmap.CompressFormat.PNG, 100, out))
            throw new IllegalStateException("Could not encode poster");
        return out.toByteArray();
    }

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
            String[] teams = title.split(SEPARATOR, 2);
            if (teams.length == 1) {
                draw(canvas, paint, title, 48, 142);
            } else {
                draw(canvas, paint, teams[0], 42, 115);
                draw(canvas, paint, teams[1], 42, 174);
            }
            return png(image);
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
