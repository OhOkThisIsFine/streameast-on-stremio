package local.streameast;

import java.util.HashMap;
import java.util.concurrent.*;

// Rust may race a refresh against a retry on the same WebView. Registering a
// call and closing the renderer are serialized. Waiting never holds the lock.
final class PlayerCalls {
    static final class Call {
        final long id;
        final CompletableFuture<String> result = new CompletableFuture<>();
        Call(long id) { this.id = id; }
    }

    private final HashMap<Long, Call> pending = new HashMap<>();
    private long next;
    private volatile boolean closed;

    boolean isClosed() { return closed; }

    synchronized Call start() {
        if (closed) return null;
        Call call = new Call(next++);
        pending.put(call.id, call);
        return call;
    }

    synchronized void finish(long id, String data) {
        Call call = pending.remove(id);
        if (call != null) call.result.complete(data);
    }

    synchronized boolean close() {
        if (closed) return false;
        closed = true;
        for (Call call : pending.values()) call.result.complete(null);
        pending.clear();
        return true;
    }

    String await(Call call, long timeoutMs) {
        try {
            return call.result.get(timeoutMs, TimeUnit.MILLISECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return null;
        } catch (ExecutionException | TimeoutException e) {
            return null;
        } finally {
            synchronized (this) {
                if (pending.remove(call.id) != null) call.result.cancel(false);
            }
        }
    }
}
