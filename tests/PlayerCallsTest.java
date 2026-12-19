package local.streameast;

// Run on the build host. Zero waits make completion checks deterministic.
public final class PlayerCallsTest {
    public static void main(String[] args) {
        PlayerCalls calls = new PlayerCalls();
        PlayerCalls.Call first = calls.start();
        PlayerCalls.Call retry = calls.start();
        calls.finish(retry.id, "playlist");
        assert !first.result.isDone();
        assert "playlist".equals(calls.await(retry, 0));
        assert calls.await(first, 0) == null;
        assert first.result.isCancelled();
        PlayerCalls.Call refresh = calls.start();
        calls.finish(first.id, "late");
        assert !refresh.result.isDone();
        PlayerCalls.Call other = calls.start();
        assert calls.close();
        assert refresh.result.isDone() && other.result.isDone();
        assert calls.await(refresh, 0) == null && calls.await(other, 0) == null;
        assert calls.start() == null;
        assert !calls.close();
    }
}
