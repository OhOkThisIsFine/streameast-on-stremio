package local.streameast;

import android.app.Activity;
import android.content.*;
import android.net.Uri;
import android.os.Bundle;
import android.widget.*;

public final class MainActivity extends Activity {
    private static final String URL = "http://127.0.0.1:7000/manifest.json";
    private Button open, toggle;
    private TextView status;
    private Intent helper;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        setContentView(R.layout.main);
        helper = new Intent(this, HelperService.class);
        status = findViewById(R.id.status);
        toggle = findViewById(R.id.toggle);
        open = findViewById(R.id.open);
        ((TextView) findViewById(R.id.url)).setText(URL);
        findViewById(R.id.copy).setOnClickListener(v -> {
            getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("StreamEast", URL));
            Toast.makeText(this, "Add-on URL copied", Toast.LENGTH_SHORT).show();
        });
        open.setOnClickListener(v -> {
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(URL.replace("http:", "stremio:"))));
            } catch (ActivityNotFoundException e) {
                Toast.makeText(this, "Install Stremio or add the URL manually in Add-ons", Toast.LENGTH_LONG).show();
            }
        });
        toggle.setOnClickListener(v -> {
            if (HelperService.state == HelperService.State.READY) stopService(helper);
            else startForegroundService(helper);
        });
        if (saved == null) startForegroundService(helper);
    }

    @Override protected void onStart() {
        super.onStart();
        HelperService.listener = this::render;
        render();
    }

    @Override protected void onStop() {
        HelperService.listener = null;
        super.onStop();
    }

    private void render() {
        HelperService.State state = HelperService.state;
        status.setText(switch (state) {
            case READY -> "Ready on this device";
            case STARTING -> "Starting helper…";
            case FAILED -> "Couldn’t start the helper on port 7000";
            case STOPPED -> "Helper stopped";
        });
        open.setEnabled(state == HelperService.State.READY);
        toggle.setEnabled(state != HelperService.State.STARTING);
        toggle.setText(open.isEnabled() ? "Stop helper" : "Start helper");
        if (open.isEnabled()) open.requestFocus();
    }
}
