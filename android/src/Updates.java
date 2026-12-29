package local.streameast;

import android.app.*;
import android.content.*;
import android.content.pm.*;
import android.net.Uri;
import android.os.*;
import android.provider.Settings;
import android.view.View;
import android.widget.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.*;
import java.util.stream.Collectors;
import org.json.*;

// Package replacement stops the helper. Only the viewer can initiate it.
public final class Updates extends BroadcastReceiver {
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final Executor WORKER = Executors.newSingleThreadExecutor();
    // Main thread only. The installer can reply after the viewer has left for Stremio.
    private static Activity visible;
    private static boolean checking, installing;
    private static Release offer;
    private static Intent confirmation;

    @SuppressWarnings("deprecation") // Fire OS 6 predates long version codes.
    private static long code(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
    }

    static void resume(Activity activity) {
        visible = activity;
        if (installing || checking) {
            render();
            return;
        }
        final long installed;
        try {
            installed = code(activity.getPackageManager().getPackageInfo(activity.getPackageName(), 0));
        } catch (PackageManager.NameNotFoundException e) { return; }
        if (installed <= 1) return; // Debug APKs use another signing key.
        offer = null;
        render();
        checking = true;
        WORKER.execute(() -> {
            Release latest = check(installed);
            MAIN.post(() -> {
                checking = false;
                offer = latest;
                render();
            });
        });
    }

    static void pause(Activity activity) {
        if (visible == activity) visible = null;
    }

    private static Release check(long installed) {
        try (InputStream in = Release.connection(Release.BASE + "latest/download/StreamEast-updates.json").getInputStream();
             BufferedReader reader = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8))) {
            JSONObject feed = new JSONObject(reader.lines().collect(Collectors.joining("\n")));
            JSONObject apk = feed.getJSONObject("files").getJSONObject(Release.APK);
            return Release.newer(installed, feed.getString("version"), feed.getLong("versionCode"),
                    apk.getLong("size"), apk.getString("sha256"));
        } catch (IOException | JSONException | RuntimeException e) {
            return null; // Offline or malformed feed. Retry on the next visit.
        }
    }

    private static void render() {
        if (visible == null) return;
        Button button = visible.findViewById(R.id.update);
        button.setVisibility(offer == null && confirmation == null ? View.GONE : View.VISIBLE);
        if (confirmation != null) {
            button.setEnabled(true);
            button.setText("Continue update");
            button.setOnClickListener(v -> confirm());
        } else if (offer != null) {
            button.setEnabled(!installing);
            button.setText(installing ? "Updating…" : "Update to " + offer.version);
            Release release = offer;
            button.setOnClickListener(v -> request(visible, release));
        }
    }

    private static void request(Activity activity, Release release) {
        // API 25 can send the viewer to Security without ever completing
        // the installer session. Check before disabling the Update button.
        boolean perApp = Build.VERSION.SDK_INT >= 26;
        @SuppressWarnings("deprecation") // The global switch is the only setting on API 25.
        boolean allowed = perApp ? activity.getPackageManager().canRequestPackageInstalls()
                : Settings.Secure.getInt(activity.getContentResolver(),
                        Settings.Secure.INSTALL_NON_MARKET_APPS, 0) != 0;
        if (!allowed) {
            String message = perApp ? "Allow installs from StreamEast, then select Update again."
                    : "To update, allow Unknown sources in Security, then select Update again.";
            Toast.makeText(activity, message, Toast.LENGTH_LONG).show();
            try {
                activity.startActivity(perApp ? new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + activity.getPackageName()))
                        : new Intent(Settings.ACTION_SECURITY_SETTINGS));
            } catch (ActivityNotFoundException | SecurityException e) {
                Toast.makeText(activity, "Check installation permissions in device settings.", Toast.LENGTH_LONG).show();
            }
            return;
        }
        new AlertDialog.Builder(activity).setTitle("Update to " + release.version + "?")
                .setMessage("Installing stops any game playing through StreamEast. Reopen StreamEast after updating.")
                .setNegativeButton("Later", null)
                .setPositiveButton("Update", (dialog, which) -> {
                    installing = true;
                    render();
                    Context app = activity.getApplicationContext();
                    WORKER.execute(() -> {
                        try {
                            install(app, release);
                        } catch (Exception e) {
                            MAIN.post(() -> finish(false));
                        }
                    });
                }).show();
    }

    private static void install(Context app, Release release) throws Exception {
        File apk = new File(app.getCacheDir(), Release.APK);
        try {
            try (InputStream in = Release.connection(release.url()).getInputStream();
                 OutputStream out = new FileOutputStream(apk)) {
                release.download(in, out);
            }
            PackageManager pm = app.getPackageManager();
            PackageInfo info = pm.getPackageArchiveInfo(apk.getPath(), 0);
            if (info == null || !release.matches(app.getPackageName(), info.packageName, code(info), info.versionName))
                throw new IOException("Unexpected package or version");
            PackageInstaller installer = pm.getPackageInstaller();
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(
                    PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(app.getPackageName());
            int id = installer.createSession(params);
            try (PackageInstaller.Session session = installer.openSession(id)) {
                try (InputStream in = new FileInputStream(apk);
                     OutputStream out = session.openWrite("base.apk", 0, release.size)) {
                    release.download(in, out);
                    session.fsync(out);
                }
                // Android fills in the result extras. Only the private receiver may handle them.
                int flags = Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0;
                PendingIntent reply = PendingIntent.getBroadcast(app, id, new Intent(app, Updates.class), flags);
                session.commit(reply.getIntentSender());
            } catch (Exception e) {
                installer.abandonSession(id);
                throw e;
            }
        } finally {
            apk.delete();
        }
    }

    @SuppressWarnings("deprecation") // Typed getParcelableExtra requires API 33.
    @Override public void onReceive(Context context, Intent intent) {
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            confirmation = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (confirmation != null) {
                installing = true;
                if (visible != null) confirm();
                return;
            }
        }
        finish(status == PackageInstaller.STATUS_SUCCESS || status == PackageInstaller.STATUS_FAILURE_ABORTED);
    }

    private static void confirm() {
        try {
            visible.startActivity(confirmation);
            confirmation = null;
            render();
        } catch (ActivityNotFoundException | SecurityException e) {
            finish(false);
        }
    }

    private static void finish(boolean quiet) {
        confirmation = null;
        installing = false;
        render();
        if (!quiet && visible != null)
            Toast.makeText(visible, "Couldn’t update. Try again or install the latest APK.", Toast.LENGTH_LONG).show();
    }
}
