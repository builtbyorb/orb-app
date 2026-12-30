package io.github.builtbyorb.orb;

import android.app.Dialog;
import android.app.NativeActivity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.database.Cursor;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.graphics.Rect;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.URL;
import java.security.MessageDigest;
import java.util.LinkedHashSet;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import javax.net.ssl.HttpsURLConnection;

public final class OrbActivity extends NativeActivity {
    private static final int INSTALL_PERMISSION = 1;
    private static final int PICK_ATTACHMENTS = 2;
    private static final String INSTALL_RESULT = "io.github.builtbyorb.orb.INSTALL_RESULT";
    private static volatile String status = "idle";
    private static volatile Intent confirmation;
    private Runnable afterPermission;
    private boolean resumed;
    private volatile int visibleWindowBottom;
    private volatile int composerTextHeight;
    private final AtomicReference<String> attachmentResult = new AtomicReference<>();
    private String attachmentProject;
    private boolean importingAttachments;
    private final AtomicReference<String> composerEdit = new AtomicReference<>();
    private EditText composer;
    private Dialog composerWindow;
    private WindowManager.LayoutParams composerLayout;
    private String composerKey;
    private boolean updatingComposer;

    private static native void composerChanged();
    private static native void defaultLink(String info);
    private static ConnectivityManager.NetworkCallback tailnetNetwork;

    @Override
    protected void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        if (savedState != null) attachmentProject = savedState.getString("attachmentProject");
        System.loadLibrary("orb_app");
        Rect visibleFrame = new Rect();
        getWindow().getDecorView().getViewTreeObserver().addOnGlobalLayoutListener(() -> {
            getWindow().getDecorView().getWindowVisibleDisplayFrame(visibleFrame);
            if (visibleWindowBottom != visibleFrame.bottom) {
                visibleWindowBottom = visibleFrame.bottom;
                composerChanged();
            }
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

    private void createComposer() {
        composer = new EditText(this);
        composerWindow = new Dialog(this, android.R.style.Theme_Material_NoActionBar) {
            @Override
            public void onBackPressed() {
                OrbActivity.this.onBackPressed();
            }
        };
        composerWindow.setCanceledOnTouchOutside(false);
        composerWindow.setContentView(composer);
        composerWindow.getWindow().setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
        composer.setId(View.generateViewId());
        composer.setSaveEnabled(false);
        composer.setBackground(null);
        composer.setPadding(0, 0, 0, 0);
        composer.setGravity(Gravity.TOP | Gravity.START);
        composer.setTextColor(0xffe7e4e8);
        composer.setHintTextColor(0xff86838a);
        composer.setHint("Ask Codex…");
        composer.setInputType(InputType.TYPE_CLASS_TEXT
                | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
        composer.setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_ACTION_NONE);
        composer.getViewTreeObserver().addOnPreDrawListener(() -> {
            if (composer != null && composer.getLayout() != null) {
                int height = Math.max(composer.getLayout().getHeight(), composer.getLineHeight() * 2)
                        + composer.getCompoundPaddingTop() + composer.getCompoundPaddingBottom();
                if (composerTextHeight != height) {
                    composerTextHeight = height;
                    composerChanged();
                }
            }
            return true;
        });
        composer.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence text, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence text, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable text) {
                if (!updatingComposer && composerKey != null) {
                    composerEdit.set(composerKey + "\n" + text.toString());
                    composerChanged();
                }
            }
        });
        composer.setOnTouchListener((view, event) -> {
            if (event.getActionMasked() == MotionEvent.ACTION_DOWN
                    && (composerLayout.flags & WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE) != 0) {
                composerLayout.flags &= ~WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE;
                composerWindow.getWindow().setAttributes(composerLayout);
                composer.requestFocus();
            }
            return false;
        });
        composer.getViewTreeObserver().addOnWindowFocusChangeListener(hasFocus -> {
            if (hasFocus && composer.hasFocus()) {
                composer.post(() -> {
                    InputMethodManager ime = getSystemService(InputMethodManager.class);
                    if (composer != null && composer.hasWindowFocus() && composer.hasFocus() && ime != null) {
                        ime.showSoftInput(composer, InputMethodManager.SHOW_IMPLICIT);
                    }
                });
            }
        });
    }

    public String takeOrbComposerEdit() {
        return composerEdit.getAndSet(null);
    }

    public int orbComposerTextHeight() {
        return composerTextHeight;
    }

    public void showOrbComposer(String key, String previous, String text,
                                int x, int y, int width, int height, int fontSize, boolean covered) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) {
                return;
            }
            if (composer == null) {
                createComposer();
            }
            boolean changedProject = !key.equals(composerKey);
            if (changedProject || (previous.contentEquals(composer.getText()) && !text.contentEquals(previous))) {
                updatingComposer = true;
                try {
                    composer.setText(text);
                    composer.setSelection(composer.length());
                } finally {
                    updatingComposer = false;
                }
            }
            composerKey = key;
            if (Math.round(composer.getTextSize()) != fontSize) {
                composer.setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSize);
            }
            // NativeActivity renders egui directly to its surface. A separate application
            // window gives the editor a visible surface and supports Android selection handles.
            composer.setAlpha(covered ? 0f : 1f);
            int touchFlag = WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE;
            if (composerLayout == null) {
                Window window = composerWindow.getWindow();
                composerLayout = window.getAttributes();
                composerLayout.width = width;
                composerLayout.height = height;
                composerLayout.x = x;
                composerLayout.y = y;
                composerLayout.gravity = Gravity.TOP | Gravity.LEFT;
                composerLayout.flags &= ~WindowManager.LayoutParams.FLAG_DIM_BEHIND;
                composerLayout.flags |= WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
                        | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                        | WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                        | (covered ? touchFlag : 0);
                composerLayout.softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING;
                composerLayout.setTitle("Orb composer");
                window.setAttributes(composerLayout);
                composerWindow.show();
            } else if (composerLayout.x != x || composerLayout.y != y
                    || composerLayout.width != width || composerLayout.height != height
                    || ((composerLayout.flags & touchFlag) != 0) != covered) {
                composerLayout.flags = (composerLayout.flags & ~touchFlag) | (covered ? touchFlag : 0);
                composerLayout.x = x;
                composerLayout.y = y;
                composerLayout.width = width;
                composerLayout.height = height;
                composerWindow.getWindow().setAttributes(composerLayout);
            }
        });
    }

    @Override
    protected void onDestroy() {
        hideOrbComposer();
        super.onDestroy();
    }

    public void hideOrbComposer() {
        runOnUiThread(() -> {
            if (composer == null) {
                return;
            }
            if (composer.hasFocus()) {
                InputMethodManager ime = getSystemService(InputMethodManager.class);
                if (ime != null) {
                    ime.hideSoftInputFromWindow(composer.getWindowToken(), 0);
                }
                composer.clearFocus();
            }
            composerWindow.dismiss();
            composerWindow = null;
            composer = null;
            composerLayout = null;
            composerKey = null;
            composerTextHeight = 0;
        });
    }

    public void pickOrbAttachments(String key) {
        runOnUiThread(() -> {
            if (attachmentProject != null || importingAttachments || isFinishing() || isDestroyed()) {
                return;
            }
            attachmentProject = key;
            Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*")
                    .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            try {
                startActivityForResult(picker, PICK_ATTACHMENTS);
            } catch (RuntimeException error) {
                attachmentProject = null;
                Toast.makeText(this, "Android couldn’t open the file picker.", Toast.LENGTH_SHORT).show();
            }
        });
    }

    public String takeOrbAttachments() {
        return attachmentResult.getAndSet(null);
    }

    private void importAttachments(String key, Intent data) {
        Set<Uri> uris = new LinkedHashSet<>();
        ClipData clip = data.getClipData();
        if (clip != null) {
            for (int i = 0; i < clip.getItemCount(); i++) {
                Uri uri = clip.getItemAt(i).getUri();
                if (uri != null) uris.add(uri);
            }
        }
        if (data.getData() != null) uris.add(data.getData());
        if (uris.isEmpty()) return;

        importingAttachments = true;
        Toast.makeText(this, "Adding attachments…", Toast.LENGTH_SHORT).show();
        new Thread(() -> {
            JSONArray files = new JSONArray();
            int failed = 0;
            File directory = new File(getFilesDir(), "chat-attachments");
            byte[] buffer = new byte[64 * 1024];
            for (Uri uri : uris) {
                try {
                    files.put(importAttachment(uri, directory, buffer));
                } catch (IOException | JSONException | RuntimeException error) {
                    failed++;
                }
            }
            final int failedFiles = failed;
            runOnUiThread(() -> {
                importingAttachments = false;
                try {
                    attachmentResult.set(new JSONObject().put("key", key)
                            .put("files", files).put("failed", failedFiles).toString());
                    composerChanged();
                } catch (JSONException impossible) {
                    Toast.makeText(this, "Couldn’t add attachments to the draft.", Toast.LENGTH_SHORT).show();
                }
            });
        }, "orb-attachments").start();
    }

    private JSONObject importAttachment(Uri uri, File directory, byte[] buffer)
            throws IOException, JSONException {
        if (!"content".equals(uri.getScheme())) throw new IOException("Expected a file provider");
        if (!directory.isDirectory() && !directory.mkdirs()) throw new IOException("Couldn’t save files");
        String name = null;
        try (Cursor cursor = getContentResolver().query(uri,
                new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) name = cursor.getString(0);
        }
        if (name == null || name.trim().isEmpty()) name = "Attachment";
        name = name.replace('/', '_').replace('\\', '_').replaceAll("[\\p{Cntrl}]", "_");
        String id = UUID.randomUUID().toString();
        File file = new File(directory, id);
        boolean done = false;
        try {
            long size = 0;
            try (InputStream input = getContentResolver().openInputStream(uri);
                    OutputStream output = new FileOutputStream(file)) {
                if (input == null) throw new IOException("Couldn’t open the selected file");
                int length;
                while ((length = input.read(buffer)) != -1) {
                    output.write(buffer, 0, length);
                    size += length;
                }
            }
            JSONObject result = new JSONObject().put("id", id).put("name", name).put("size", size);
            done = true;
            return result;
        } finally {
            if (!done) file.delete();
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
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putString("attachmentProject", attachmentProject);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == PICK_ATTACHMENTS) {
            String key = attachmentProject;
            attachmentProject = null;
            if (key != null && result == RESULT_OK && data != null) importAttachments(key, data);
            return;
        }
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
