package local.streameast;

import android.content.Context;
import android.os.*;
import android.webkit.*;
import org.json.JSONObject;

// One isolated page per concurrent resolution. Only the hash-checked script
// from provider.rs runs here. No mirror HTML is loaded into the WebView.
final class Player {
    private final Context context;
    private final Handler main = new Handler(Looper.getMainLooper());

    Player(Context context) { this.context = context; }

    // Called from the Rust poster route on a worker thread.
    byte[] poster(String label, String title) { return GamePoster.render(label, title); }

    // Mobile can draw a data URI without a separate request for each thumbnail.
    String phoneCard(String sport, String status, String title) {
        if (MainActivity.isTelevision(context)) return null;
        return GamePoster.phoneCard(sport, status, title);
    }

    // Called from Rust workers. The last native owner schedules WebView teardown.
    Session resolve(String library, String config, String origin, String agent, long timeoutMs) {
        Session session = new Session(timeoutMs);
        PlayerCalls.Call initial = session.calls.start();
        main.post(() -> {
            try {
                session.open(library, config, origin, agent);
            } catch (RuntimeException e) {
                session.close();
            }
        });
        session.url = session.calls.await(initial, timeoutMs);
        if (session.url != null && !session.url.isEmpty()) return session;
        session.close();
        return null;
    }

    private final class Session extends WebViewClient {
        private final long timeoutMs;
        private final PlayerCalls calls = new PlayerCalls();
        private WebView view;
        private String program;
        String url;

        Session(long timeoutMs) { this.timeoutMs = timeoutMs; }

        String playlist(String address, boolean master) {
            PlayerCalls.Call call = calls.start();
            if (call == null) return null;
            main.post(() -> {
                if (call.result.isDone()) return;
                view.evaluateJavascript("window.loadPlaylist(" + call.id + ","
                    + JSONObject.quote(address) + "," + master + ")", null);
            });
            String result = calls.await(call, timeoutMs);
            if (call.result.isCancelled()) main.post(() -> {
                if (!calls.isClosed()) view.evaluateJavascript("window.cancelPlaylist(" + call.id + ")", null);
            });
            return result;
        }

        void open(String library, String config, String origin, String agent) {
            if (calls.isClosed()) return;
            view = new WebView(context);
            WebSettings settings = view.getSettings();
            settings.setAllowFileAccess(false);
            settings.setAllowContentAccess(false);
            settings.setUserAgentString(agent);
            settings.setJavaScriptEnabled(true);
            view.setWebViewClient(this);
            view.addJavascriptInterface(new Object() {
                @JavascriptInterface public void finish(long id, String data) {
                    calls.finish(id, data);
                }
            }, "StreamEastResult");
            program = library + "\n;window.openFeed(JSON.parse(" + JSONObject.quote(config) + "));";
            view.loadDataWithBaseURL(origin + "/", """
                <meta http-equiv="Content-Security-Policy"
                  content="default-src 'none'; connect-src https://hs.embedse.com">
                """, "text/html", "UTF-8", null);
        }

        @Override public boolean shouldOverrideUrlLoading(WebView browser, WebResourceRequest request) {
            return true;
        }

        @Override public void onPageFinished(WebView browser, String url) {
            if (program != null && !calls.isClosed()) {
                browser.evaluateJavascript(program, null);
                program = null;
            }
        }

        @Override public boolean onRenderProcessGone(WebView browser, RenderProcessGoneDetail detail) {
            close();
            return true;
        }

        void close() {
            if (!calls.close()) return;
            main.post(() -> {
                if (view != null) view.destroy();
                view = null;
            });
        }
    }
}
