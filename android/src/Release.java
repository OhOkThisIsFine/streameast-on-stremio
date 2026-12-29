package local.streameast;

import java.io.*;
import java.math.BigInteger;
import java.net.URL;
import java.net.URLConnection;
import java.security.*;

// Android's integer version code controls upgrades. The tag only names the download.
final class Release {
    static final String BASE = "https://github.com/OhOkThisIsFine/streameast-on-stremio/releases/";
    static final String APK = "StreamEast-Android.apk";
    final String version;
    final long size;
    private final long code;
    private final BigInteger digest;

    private Release(String version, long code, long size, String sha256) {
        this.version = version;
        this.code = code;
        this.size = size;
        this.digest = new BigInteger(sha256, 16);
    }

    static Release newer(long installed, String version, long code, long size, String sha256) {
        if (installed <= 1 || code <= installed || size <= 0 || !sha256.matches("[a-f0-9]{64}")
                || !version.matches("[0-9]+\\.[0-9]+\\.[0-9]+")) return null;
        return new Release(version, code, size, sha256);
    }

    static URLConnection connection(String url) throws IOException {
        // Match reqwest 0.12's blocking client default on desktop. Bound each
        // idle read, not the time to download the whole APK.
        int timeoutMs = 30_000;
        URLConnection request = new URL(url).openConnection();
        request.setConnectTimeout(timeoutMs);
        request.setReadTimeout(timeoutMs);
        return request;
    }

    String url() {
        return BASE + "download/v" + version + "/" + APK;
    }

    boolean matches(String app, String packageName, long apkCode, String apkVersion) {
        return app.equals(packageName) && code == apkCode && version.equals(apkVersion);
    }

    void download(InputStream in, OutputStream out) throws IOException, NoSuchAlgorithmException {
        MessageDigest hash = MessageDigest.getInstance("SHA-256");
        byte[] buffer = new byte[8192];
        long remaining = size;
        for (int n; (n = in.read(buffer)) != -1;) {
            remaining -= n;
            if (remaining < 0) throw new IOException("APK larger than advertised");
            hash.update(buffer, 0, n);
            out.write(buffer, 0, n);
        }
        if (remaining != 0 || !digest.equals(new BigInteger(1, hash.digest())))
            throw new IOException("APK verification failed");
    }
}
