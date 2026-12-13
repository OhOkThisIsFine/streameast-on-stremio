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

    // Called on a Rust provider thread. Never wait on the Android UI thread.
    String resolve(String library, String config, String origin, String agent, long timeoutMs) {
        Request request = new Request();
        main.post(() -> {
            try {
                if (!request.result.isDone()) request.load(library, config, origin, agent);
            } catch (RuntimeException e) {
                request.result.complete(null);
            }
        });
        try {
            return request.result.get(timeoutMs, TimeUnit.MILLISECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return null;
        } catch (ExecutionException | TimeoutException e) {
            return null;
        } finally {
            request.result.cancel(false);
            main.post(request::close);
        }
    }

    private final class Request extends WebViewClient {
        final CompletableFuture<String> result = new CompletableFuture<>();
        private WebView view;
        private String program;

        void load(String library, String config, String origin, String agent) {
            view = new WebView(context);
            WebSettings settings = view.getSettings();
            settings.setAllowFileAccess(false);
            settings.setAllowContentAccess(false);
            settings.setUserAgentString(agent);
            settings.setJavaScriptEnabled(true);
            view.setWebViewClient(this);
            view.addJavascriptInterface(new Object() {
                @JavascriptInterface public void finish(String url) { result.complete(url); }
            }, "StreamEastResult");
            program = """
                (() => {
                  const post = window.fetch.bind(window);
                  window.fetch = (url, options) => {
                    if (url !== 'https://hs.embedse.com/v/hs' || options.method !== 'POST')
                      throw Error('Unexpected player request');
                    return post(url, {method:'POST', body:options.body, redirect:'error',
                      credentials:'omit', headers:{'Content-Type':'text/plain'}});
                  };
                  window.onerror = () => StreamEastResult.finish(null);
                  window.onunhandledrejection = () => StreamEastResult.finish(null);
                })();
                """ + library + "\n;window.seEsMain(JSON.parse(" + JSONObject.quote(config)
                + "), url => StreamEastResult.finish(url || ''));";
            view.loadDataWithBaseURL(origin + "/", """
                <meta http-equiv="Content-Security-Policy"
                  content="default-src 'none'; connect-src https://hs.embedse.com/v/hs">
                """, "text/html", "UTF-8", null);
        }

        @Override public boolean shouldOverrideUrlLoading(WebView browser, WebResourceRequest request) {
            return true;
        }

        @Override public void onPageFinished(WebView browser, String url) {
            if (program != null && !result.isDone()) {
                browser.evaluateJavascript(program, null);
                program = null;
            }
        }

        @Override public boolean onRenderProcessGone(WebView browser, RenderProcessGoneDetail detail) {
            result.complete(null);
            return true;
        }

        void close() {
            if (view != null) view.destroy();
        }
    }
}
