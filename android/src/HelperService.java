package local.streameast;

import android.app.*;
import android.content.*;
import android.os.*;
import java.io.IOException;
import java.util.HashSet;
import java.util.concurrent.Executor;
import java.util.concurrent.Executors;

public final class HelperService extends Service {
    static { System.loadLibrary("streameast"); }

    static final int DEFAULT_PORT = 7000;
    private static final String CHANNEL = "helper";
    private static final String STOP = "local.streameast.STOP";
    private static final Executor WORKER = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());
    private volatile boolean destroyed;
    private boolean started;

    enum State { STOPPED, STARTING, READY, START_FAILED, INTERRUPTED }
    static State state = State.STOPPED;
    // Registration, removal and updates all run on the main thread.
    static final HashSet<Runnable> listeners = new HashSet<>();

    private native void runServer(Player player, int port) throws IOException;
    private native void stopServer();

    private static void publish(State next) {
        state = next;
        for (Runnable listener : listeners) listener.run();
    }

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences("helper", MODE_PRIVATE);
    }

    // Reuse the last working port to preserve the URL installed in Stremio.
    static int port(Context context) {
        return preferences(context).getInt("port", DEFAULT_PORT);
    }

    // Called from Rust after binding, before the blocking HTTP loop.
    private boolean ready(int port) {
        main.post(() -> {
            if (destroyed) return;
            preferences(this).edit().putInt("port", port).apply();
            publish(State.READY);
        });
        return !destroyed;
    }

    @SuppressWarnings("deprecation") // Fire OS 6 predates notification channels.
    private Notification.Builder notification() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return new Notification.Builder(this);
        getSystemService(NotificationManager.class).createNotificationChannel(
            new NotificationChannel(CHANNEL, "Local helper", NotificationManager.IMPORTANCE_LOW));
        return new Notification.Builder(this, CHANNEL);
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && STOP.equals(intent.getAction())) {
            stopSelf();
            return START_NOT_STICKY;
        }
        PendingIntent open = PendingIntent.getActivity(this, 0,
            new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stop = PendingIntent.getService(this, 0,
            new Intent(this, HelperService.class).setAction(STOP), PendingIntent.FLAG_IMMUTABLE);
        startForeground(1, notification()
            .setSmallIcon(R.drawable.notification).setContentTitle("StreamEast")
            .setContentText("Local Stremio helper is running").setContentIntent(open)
            .setOngoing(true).addAction(new Notification.Action.Builder(null, "Stop", stop).build())
            .build());
        // A grant can arrive after Android discarded the first notification. Repost it once the user allows it.
        if (started) return START_NOT_STICKY;
        started = true;
        publish(State.STARTING);
        WORKER.execute(() -> {
            try {
                runServer(new Player(getApplicationContext()), port(this));
            } catch (IOException e) {
                android.util.Log.e("StreamEast", "Local server failed", e);
            }
            main.post(() -> {
                if (!destroyed) {
                    publish(state == State.READY ? State.INTERRUPTED : State.START_FAILED);
                    stopSelf();
                }
            });
        });
        return START_NOT_STICKY;
    }

    @Override public void onDestroy() {
        destroyed = true;
        stopServer();
        if (state == State.STARTING || state == State.READY) publish(State.STOPPED);
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent intent) { return null; }
}
