package local.streameast;

import android.content.Context;
import android.os.*;
import android.webkit.*;
import java.util.concurrent.*;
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
        main.post(() -> {
            try {
                session.open(library, config, origin, agent);
            } catch (RuntimeException e) {
                session.fail();
            }
        });
        session.url = session.await(session.pending);
        if (session.url != null && !session.url.isEmpty()) return session;
        session.close();
        return null;
    }

    private static final class Call {
        final long id;
        final CompletableFuture<String> result = new CompletableFuture<>();
        Call(long id) { this.id = id; }
    }

    private final class Session extends WebViewClient {
        private final long timeoutMs;
        private volatile Call pending = new Call(0);
        private volatile boolean closed;
        private WebView view;
        private String program;
        String url;

        Session(long timeoutMs) { this.timeoutMs = timeoutMs; }

        String await(Call call) {
            try {
                return call.result.get(timeoutMs, TimeUnit.MILLISECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                return null;
            } catch (ExecutionException | TimeoutException e) {
                return null;
            } finally {
                call.result.cancel(false);
            }
        }

        // Refreshes share the original loader. A previous callback may arrive
        // after its timeout, so it may only complete its own numbered call.
        synchronized String playlist(String address, boolean master) {
            if (closed) return null;
            Call call = new Call(pending.id + 1);
            pending = call;
            main.post(() -> {
                if (closed || call.result.isDone()) return;
                view.evaluateJavascript("window.loadPlaylist(" + call.id + ","
                    + JSONObject.quote(address) + "," + master + ")", null);
            });
            return await(call);
        }

        void open(String library, String config, String origin, String agent) {
            if (closed) return;
            view = new WebView(context);
            WebSettings settings = view.getSettings();
            settings.setAllowFileAccess(false);
            settings.setAllowContentAccess(false);
            settings.setUserAgentString(agent);
            settings.setJavaScriptEnabled(true);
            view.setWebViewClient(this);
            view.addJavascriptInterface(new Object() {
                @JavascriptInterface public void finish(long id, String data) {
                    Call call = pending;
                    if (id == call.id) call.result.complete(data);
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
            if (program != null && !closed) {
                browser.evaluateJavascript(program, null);
                program = null;
            }
        }

        @Override public boolean onRenderProcessGone(WebView browser, RenderProcessGoneDetail detail) {
            fail();
            return true;
        }

        void fail() {
            pending.result.complete(null);
            close();
        }

        void close() {
            closed = true;
            main.post(() -> {
                if (view != null) view.destroy();
                view = null;
            });
        }
    }
}
