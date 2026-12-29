package io.github.builtbyorb.orb;

import android.app.NativeActivity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.graphics.Rect;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.Settings;
import android.view.WindowInsets;
import android.widget.Toast;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.URL;
import java.security.MessageDigest;
import javax.net.ssl.HttpsURLConnection;

public final class OrbActivity extends NativeActivity {
    private static final int INSTALL_PERMISSION = 1;
    private static final String INSTALL_RESULT = "io.github.builtbyorb.orb.INSTALL_RESULT";
    private static volatile String status = "idle";
    private static volatile Intent confirmation;
    private Runnable afterPermission;
    private boolean resumed;
    private volatile int visibleWindowBottom;

    private static native void defaultLink(String info);
    private static ConnectivityManager.NetworkCallback tailnetNetwork;

    @Override
    protected void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        Rect visibleFrame = new Rect();
        getWindow().getDecorView().getViewTreeObserver().addOnGlobalLayoutListener(() -> {
            getWindow().getDecorView().getWindowVisibleDisplayFrame(visibleFrame);
            visibleWindowBottom = visibleFrame.bottom;
        });
        if (tailnetNetwork != null) {
            return;
        }
        System.loadLibrary("orbts");
        ConnectivityManager manager = getApplicationContext().getSystemService(ConnectivityManager.class);
        tailnetNetwork = new ConnectivityManager.NetworkCallback() {
            private Network current;

            @Override
            public void onAvailable(Network network) {
                current = network;
            }

            @Override
            public void onLinkPropertiesChanged(Network network, LinkProperties properties) {
                if (!network.equals(current)) {
                    return;
                }
                String name = properties.getInterfaceName();
                if (name == null) {
                    defaultLink("");
                    return;
                }
                StringBuilder link = new StringBuilder(name);
                for (LinkAddress address : properties.getLinkAddresses()) {
                    link.append(' ').append(address);
                }
                defaultLink(link.toString());
            }

            @Override
            public void onLost(Network network) {
                if (network.equals(current)) {
                    current = null;
                    defaultLink("");
                }
            }
        };
        manager.registerDefaultNetworkCallback(tailnetNetwork);
    }

    public boolean openTailnetLogin(String url) {
        Uri uri = Uri.parse(url);
        if (!"https".equals(uri.getScheme()) || !"login.tailscale.com".equals(uri.getAuthority())) {
            return false;
        }
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, uri));
            return true;
        } catch (RuntimeException error) {
            return false;
        }
    }

    public void openOrbLink(String url) {
        runOnUiThread(() -> {
            Uri uri = Uri.parse(url).normalizeScheme();
            String scheme = uri.getScheme();
            String host = uri.getHost();
            if ((!"https".equals(scheme) && !"http".equals(scheme))
                    || host == null || host.isEmpty()) {
                Toast.makeText(this, "This link is not a web address.", Toast.LENGTH_SHORT).show();
                return;
            }
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE));
            } catch (RuntimeException error) {
                Toast.makeText(this, "Android couldn’t open this link.", Toast.LENGTH_SHORT).show();
            }
        });
    }

    @SuppressWarnings("deprecation")
    public long systemBarInsets() {
        WindowInsets insets = getWindow().getDecorView().getRootWindowInsets();
        if (insets == null) {
            return 0;
        }
        int top = insets.getStableInsetTop();
        int bottom = insets.getStableInsetBottom();
        return ((long) top << 32) | (bottom & 0xffffffffL);
    }

    public int visibleWindowBottom() {
        return visibleWindowBottom;
    }

    public boolean copySshPublicKey(String key) {
        return key.startsWith("ssh-ed25519 ") && copyText("Orb SSH public key", key);
    }

    public boolean copyOrbText(String text) {
        return copyText("Orb text", text);
    }

    public String readOrbClipboard() {
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        if (clipboard == null) {
            return null;
        }
        try {
            ClipData clip = clipboard.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return null;
            }
            ClipData.Item item = clip.getItemAt(0);
            CharSequence text = item.getText();
            if (text != null) {
                return text.toString();
            }
            Uri uri = item.getUri();
            if (uri != null && ("https".equalsIgnoreCase(uri.getScheme()) || "http".equalsIgnoreCase(uri.getScheme()))) {
                return uri.toString();
            }
            return null;
        } catch (RuntimeException error) {
            return null;
        }
    }

    private boolean copyText(String label, String text) {
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        if (clipboard == null) {
            return false;
        }
        try {
            clipboard.setPrimaryClip(ClipData.newPlainText(label, text));
            return true;
        } catch (RuntimeException error) {
            return false;
        }
    }

    public void startUpdate(String downloadUrl, String sha256, long size) {
        if (status.startsWith("busy:")) {
            return;
        }
        status = "busy:Preparing update…";
        runOnUiThread(() -> {
            Context app = getApplicationContext();
            Runnable download = () -> {
                status = "busy:Downloading… 0%";
                new Thread(() -> downloadAndInstall(app, downloadUrl, sha256, size), "orb-update").start();
            };
            if (getPackageManager().canRequestPackageInstalls()) {
                download.run();
                return;
            }
            afterPermission = download;
            status = "busy:Allow installs from Orb in Android settings";
            try {
                startActivityForResult(new Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.fromParts("package", getPackageName(), null)), INSTALL_PERMISSION);
            } catch (RuntimeException error) {
                afterPermission = null;
                status = "error:Couldn’t open Android’s install settings.";
            }
        });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == INSTALL_PERMISSION && afterPermission != null) {
            Runnable download = afterPermission;
            afterPermission = null;
            if (getPackageManager().canRequestPackageInstalls()) {
                download.run();
            } else {
                status = "error:Android needs permission to install updates from Orb.";
            }
        }
    }

    public String updateStatus() {
        if (confirmation != null) {
            runOnUiThread(this::showConfirmation);
        }
        return status;
    }

    @Override
    protected void onResume() {
        super.onResume();
        resumed = true;
        showConfirmation();
    }

    @Override
    protected void onPause() {
        resumed = false;
        super.onPause();
    }

    private void showConfirmation() {
        Intent pending = confirmation;
        if (!resumed || pending == null) {
            return;
        }
        confirmation = null;
        try {
            startActivity(pending);
        } catch (RuntimeException error) {
            status = "error:Couldn’t open Android’s update confirmation.";
        }
    }

    private static void downloadAndInstall(Context app, String url, String sha256, long size) {
        PackageInstaller installer = app.getPackageManager().getPackageInstaller();
        int sessionId = -1;
        boolean committed = false;
        try {
            PackageInstaller.SessionParams params =
                    new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(app.getPackageName());
            params.setSize(size);
            if (Build.VERSION.SDK_INT >= 31) {
                params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED);
            }
            sessionId = installer.createSession(params);
            try (PackageInstaller.Session session = installer.openSession(sessionId)) {
                streamApk(url, sha256, size, session);
                Intent result = new Intent(app, InstallResult.class).setAction(INSTALL_RESULT);
                int flags = Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0;
                PendingIntent callback = PendingIntent.getBroadcast(app, sessionId, result, flags);
                status = "busy:Preparing Android installer…";
                session.commit(callback.getIntentSender());
                committed = true;
            }
        } catch (IOException error) {
            status = "error:" + error.getMessage();
        } catch (Exception error) {
            status = "error:Couldn’t prepare the Android update. Try again.";
        } finally {
            if (sessionId >= 0 && !committed) {
                try {
                    installer.abandonSession(sessionId);
                } catch (RuntimeException ignored) {
                    // Android can also discard a failed session itself.
                }
            }
        }
    }

    private static void streamApk(String url, String sha256, long size,
                                  PackageInstaller.Session session) throws Exception {
        HttpsURLConnection connection = connect(new URL(url));
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        long written = 0;
        int lastPercent = 0;
        try (InputStream input = connection.getInputStream();
             OutputStream apk = session.openWrite("base.apk", 0, size)) {
            byte[] buffer = new byte[64 * 1024];
            int count;
            while ((count = input.read(buffer)) != -1) {
                written += count;
                if (written > size) {
                    throw new IOException("The downloaded APK is larger than expected.");
                }
                apk.write(buffer, 0, count);
                digest.update(buffer, 0, count);
                int percent = (int) (100 * written / size);
                if (percent != lastPercent) {
                    lastPercent = percent;
                    status = "busy:Downloading… " + percent + "%";
                }
            }
            if (written != size || !MessageDigest.isEqual(digest.digest(), decodeDigest(sha256))) {
                throw new IOException("The APK failed verification. Try again.");
            }
            session.fsync(apk);
        } finally {
            connection.disconnect();
        }
    }

    private static HttpsURLConnection connect(URL url) throws IOException {
        for (int redirect = 0; redirect <= 5; redirect++) {
            String host = url.getHost();
            if (!"https".equals(url.getProtocol()) ||
                    !(host.equals("github.com") || host.equals("release-assets.githubusercontent.com")
                            || host.equals("objects.githubusercontent.com"))) {
                throw new IOException("GitHub returned an unexpected APK download address.");
            }
            HttpsURLConnection connection = (HttpsURLConnection) url.openConnection();
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(15_000);
            connection.setReadTimeout(20_000);
            int response = connection.getResponseCode();
            if (response == 200) {
                return connection;
            }
            String location = connection.getHeaderField("Location");
            connection.disconnect();
            if (location == null || response < 300 || response >= 400) {
                break;
            }
            url = new URL(url, location);
        }
        throw new IOException("Couldn’t download the APK from GitHub. Try again.");
    }

    private static byte[] decodeDigest(String hex) {
        byte[] result = new byte[32];
        for (int i = 0; i < result.length; i++) {
            result[i] = (byte) Integer.parseInt(hex.substring(i * 2, i * 2 + 2), 16);
        }
        return result;
    }

    public static final class InstallResult extends BroadcastReceiver {
        @Override
        @SuppressWarnings("deprecation")
        public void onReceive(Context context, Intent intent) {
            if (!INSTALL_RESULT.equals(intent.getAction())) {
                return;
            }
            int code = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
            if (code == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                confirmation = intent.getParcelableExtra(Intent.EXTRA_INTENT);
                status = confirmation == null
                        ? "error:Android didn’t provide an update confirmation."
                        : "busy:Confirm the update in Android’s installer";
            } else if (code == PackageInstaller.STATUS_SUCCESS) {
                status = "done";
            } else if (code == PackageInstaller.STATUS_FAILURE_ABORTED) {
                status = "error:Update canceled. Tap Update to try again.";
            } else if (code == PackageInstaller.STATUS_FAILURE_BLOCKED) {
                status = "error:Android blocked the update. Check your install settings.";
            } else {
                status = "error:Android couldn’t install the update.";
            }
        }
    }
}
