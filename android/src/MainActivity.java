package local.streameast;

import android.app.Activity;
import android.content.*;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.widget.*;

public final class MainActivity extends Activity {
    private static final String URL = "http://127.0.0.1:7000/manifest.json";
    private static final int REQUEST_NOTIFICATIONS = 0;
    private Button open, browse, toggle;
    private TextView status;
    private Intent helper;
    private final Runnable listener = this::render;

    static boolean isTelevision(Context context) {
        return (context.getResources().getConfiguration().uiMode & Configuration.UI_MODE_TYPE_MASK)
                == Configuration.UI_MODE_TYPE_TELEVISION
                || context.getPackageManager().hasSystemFeature("amazon.hardware.fire_tv");
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        setContentView(R.layout.main);
        helper = new Intent(this, HelperService.class);
        status = findViewById(R.id.status);
        toggle = findViewById(R.id.toggle);
        open = findViewById(R.id.open);
        browse = findViewById(R.id.browse);
        ((TextView) findViewById(R.id.url)).setText(URL);
        boolean tv = isTelevision(this);
        String manifest = Uri.encode(URL);
        String base = tv ? "stremio:///" : "https://web.stremio.com/#/";
        String missing = tv ? "Install Stremio for Android TV" : "Install a browser to open Stremio Web";
        // A stremio://host/manifest.json link forces HTTPS on both Android clients.
        // TV's Add addon field accepts HTTP. Its Addons route needs the trailing slash.
        if (tv) {
            findViewById(R.id.copy).setVisibility(android.view.View.GONE);
            open.setOnClickListener(v -> {
                copyUrl();
                launch(base + "addons/", missing);
            });
        } else {
            open.setText("Open in Stremio Web");
            open.setOnClickListener(v -> launch(base + "addons?addon=" + manifest, missing));
            findViewById(R.id.copy).setOnClickListener(v -> copyUrl());
            ((TextView) findViewById(R.id.instructions)).setText(
                    "Use the same Stremio account in your browser and the app.");
        }
        browse.setOnClickListener(v -> launch(base + "discover/" + manifest + "/tv/sports", missing));
        toggle.setOnClickListener(v -> {
            if (HelperService.state == HelperService.State.READY) stopService(helper);
            else startHelper();
        });
        if (saved == null) {
            startHelper();
            if (Build.VERSION.SDK_INT >= 33
                    && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
                    && !getPreferences(MODE_PRIVATE).getBoolean("askedNotifications", false)) {
                getPreferences(MODE_PRIVATE).edit().putBoolean("askedNotifications", true).apply();
                requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS}, REQUEST_NOTIFICATIONS);
            }
        }
    }

    @Override public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQUEST_NOTIFICATIONS && grantResults.length > 0
                && grantResults[0] == PackageManager.PERMISSION_GRANTED
                && (HelperService.state == HelperService.State.STARTING || HelperService.state == HelperService.State.READY)) {
            startHelper();
        }
    }

    private void startHelper() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) startForegroundService(helper);
        else startService(helper);
    }

    private void copyUrl() {
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        if (clipboard != null) {
            clipboard.setPrimaryClip(ClipData.newPlainText("StreamEast", URL));
            Toast.makeText(this, "Add-on URL copied", Toast.LENGTH_SHORT).show();
        }
    }

    private void launch(String url, String missing) {
        try {
            // Keep the browser out of the helper's task when reopening from the launcher.
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } catch (ActivityNotFoundException e) {
            Toast.makeText(this, missing, Toast.LENGTH_LONG).show();
        }
    }

    @Override protected void onStart() {
        super.onStart();
        HelperService.listeners.add(listener);
        render();
    }

    @Override protected void onStop() {
        HelperService.listeners.remove(listener);
        super.onStop();
    }

    @Override protected void onResume() {
        super.onResume();
        Updates.resume(this);
    }

    @Override protected void onPause() {
        Updates.pause(this);
        super.onPause();
    }

    private void render() {
        HelperService.State state = HelperService.state;
        status.setText(switch (state) {
            case READY -> "Ready on this device";
            case STARTING -> "Starting helper…";
            case START_FAILED -> "Couldn’t start the helper on port 7000";
            case INTERRUPTED -> "The helper stopped unexpectedly. Start it again to reconnect.";
            case STOPPED -> "Helper stopped";
        });
        open.setEnabled(state == HelperService.State.READY);
        browse.setEnabled(open.isEnabled());
        toggle.setEnabled(state != HelperService.State.STARTING);
        toggle.setText(open.isEnabled() ? "Stop helper" : "Start helper");
        if (open.isEnabled()) open.requestFocus();
    }
}
