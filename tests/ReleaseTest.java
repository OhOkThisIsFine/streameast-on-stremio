package local.streameast;

import java.io.*;
import java.nio.charset.StandardCharsets;

public final class ReleaseTest {
    private static final String ABC = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    private static final String APP = "local.streameast";

    public static void main(String[] args) throws Exception {
        var request = Release.connection("http://127.0.0.1/fixture");
        assert request.getConnectTimeout() > 0 && request.getReadTimeout() > 0;
        Release release = Release.newer(99, "2.5.10", 100, 3, ABC);
        assert release.url().equals("https://github.com/OhOkThisIsFine/streameast-on-stremio/"
                + "releases/download/v2.5.10/StreamEast-Android.apk");
        assert Release.newer(1, "2.5.10", 100, 3, ABC) == null;
        assert Release.newer(100, "2.5.10", 100, 3, ABC) == null;
        assert Release.newer(101, "2.5.10", 100, 3, ABC) == null;
        assert Release.newer(99, "2.5.10/../other", 100, 3, ABC) == null;
        assert Release.newer(99, "2.5.10", 100, 0, ABC) == null;
        assert Release.newer(99, "2.5.10", 100, 3, ABC.substring(1)) == null;
        assert release.matches(APP, APP, 100, "2.5.10");
        assert !release.matches(APP, "another.app", 100, "2.5.10");
        assert !release.matches(APP, APP, 99, "2.5.10");
        assert !release.matches(APP, APP, 100, "2.5.9");
        assert "abc".equals(copy(release, "abc"));
        for (String invalid : new String[]{"ab", "abcd", "abd"}) {
            try {
                copy(release, invalid);
                throw new AssertionError("Accepted " + invalid);
            } catch (IOException expected) { }
        }
    }

    private static String copy(Release release, String payload) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        release.download(new ByteArrayInputStream(payload.getBytes(StandardCharsets.UTF_8)), out);
        return out.toString(StandardCharsets.UTF_8);
    }
}
