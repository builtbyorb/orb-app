package io.github.builtbyorb.orb;

import android.Manifest;
import android.app.Dialog;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.app.NativeActivity;
import android.app.PendingIntent;
import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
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
import android.os.IBinder;
import android.os.Handler;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.Base64;
import android.util.TypedValue;
import android.view.ContentInfo;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputConnectionWrapper;
import android.view.inputmethod.InputContentInfo;
import android.view.inputmethod.InputMethodManager;
import android.view.inputmethod.TextAttribute;
import android.widget.EditText;
import android.webkit.MimeTypeMap;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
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
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import javax.net.ssl.HttpsURLConnection;

public final class OrbActivity extends NativeActivity {
    private static final int INSTALL_PERMISSION = 1;
    private static final int PICK_ATTACHMENTS = 2;
    private static final String[] ATTACHMENT_TYPES = {
        "image/*", "video/*", "audio/*", "application/*", "text/*"
    };
    private static final String INSTALL_RESULT = "io.github.builtbyorb.orb.INSTALL_RESULT";
    private static volatile String status = "idle";
    private static volatile Intent confirmation;
    private Runnable afterPermission;
    private boolean resumed;
    private volatile int visibleWindowBottom;
    private volatile int composerTextHeight;
    private final ConcurrentLinkedQueue<String> attachmentResults = new ConcurrentLinkedQueue<>();
    private final ExecutorService attachmentImports = Executors.newSingleThreadExecutor();
    private String attachmentProject;
    private final AtomicReference<String> composerEdit = new AtomicReference<>();
    private final AtomicReference<String> composerHintAction = new AtomicReference<>();
    private EditText composer;
    private Dialog composerWindow;
    private WindowManager.LayoutParams composerLayout;
    private String composerKey;
    private boolean updatingComposer;
    private String composerHint = "";

    private static final String BACKGROUND_PREFS = "orb-background";
    private static final String BACKGROUND_ENABLED = "enabled";
    private static final int NOTIFICATIONS_PERMISSION = 3;
    private static final int RELEASE_NOTIFICATIONS_PERMISSION = 4;
    private static final String NOTIFICATION_REQUESTED = "notification-requested";
    private static final String COMPLETION_OPT_IN = "completion-opt-in";
    private static volatile boolean activityVisible;
    private static native void appInBackground(boolean background);
    private static native void enableTurnWatch(boolean enabled);
    private static native int checkFinishedTurns();

    private static final int EXPORT_ORB_ATTACHMENT = 6117;
    private java.io.File exportAttachment;

    public void exportOrbAttachment(String path, String kind, String title) {
        runOnUiThread(() -> {
            java.io.File file = new java.io.File(path);
            if (exportAttachment != null) {
                file.delete();
                Toast.makeText(this, "Finish saving the current attachment first.", Toast.LENGTH_LONG).show();
                return;
            }
            String extension = android.webkit.MimeTypeMap.getFileExtensionFromUrl(Uri.encode(title));
            String mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(
                extension.toLowerCase(java.util.Locale.ROOT));
            Intent save = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            save.addCategory(Intent.CATEGORY_OPENABLE);
            save.setType(mime == null ? "application/octet-stream" : mime);
            save.putExtra(Intent.EXTRA_TITLE, title);
            exportAttachment = file;
            try {
                startActivityForResult(save, EXPORT_ORB_ATTACHMENT);
            } catch (RuntimeException error) {
                exportAttachment = null;
                file.delete();
                Toast.makeText(this, "Couldn’t open Android’s save dialog.", Toast.LENGTH_LONG).show();
            }
        });
    }

    public void previewOrbAttachment(String path, String kind, String title) {
        runOnUiThread(() -> {
            java.io.File file = new java.io.File(path);
            Dialog dialog = new Dialog(this, android.R.style.Theme_Material_NoActionBar);
            android.widget.LinearLayout content = new android.widget.LinearLayout(this);
            content.setOrientation(android.widget.LinearLayout.VERTICAL);
            android.widget.Button close = new android.widget.Button(this);
            close.setText("Close · " + title);
            close.setMaxLines(1);
            close.setOnClickListener(view -> dialog.dismiss());
            content.addView(close);
            dialog.setContentView(content);
            if (kind.equals("pdf")) {
                showOrbPdf(dialog, content, file);
                return;
            }
            android.widget.VideoView player = new android.widget.VideoView(this);
            android.widget.MediaController controls = new android.widget.MediaController(this);
            controls.setAnchorView(player);
            player.setMediaController(controls);
            player.setOnErrorListener((media, what, extra) -> {
                Toast.makeText(this, "Orb couldn’t play this attachment.", Toast.LENGTH_LONG).show();
                dialog.dismiss();
                return true;
            });
            content.addView(player, new android.widget.LinearLayout.LayoutParams(-1, 0, 1f));
            dialog.setOnDismissListener(d -> {
                controls.hide();
                player.stopPlayback();
                file.delete();
            });
            player.setVideoPath(path);
            dialog.show();
            player.start();
        });
    }

    private void showOrbPdf(Dialog dialog, android.widget.LinearLayout content, java.io.File file) {
        final android.graphics.pdf.PdfRenderer renderer;
        try {
            android.os.ParcelFileDescriptor descriptor = android.os.ParcelFileDescriptor.open(
                file, android.os.ParcelFileDescriptor.MODE_READ_ONLY);
            try {
                renderer = new android.graphics.pdf.PdfRenderer(descriptor);
            } catch (Exception error) {
                descriptor.close();
                throw error;
            }
        } catch (Exception error) {
            file.delete();
            Toast.makeText(this, "Orb couldn’t open this PDF.", Toast.LENGTH_LONG).show();
            return;
        }
        android.widget.LinearLayout controls = new android.widget.LinearLayout(this);
        android.widget.Button previous = new android.widget.Button(this);
        android.widget.Button next = new android.widget.Button(this);
        android.widget.TextView status = new android.widget.TextView(this);
        previous.setText("Previous");
        next.setText("Next");
        controls.addView(previous);
        controls.addView(next);
        controls.addView(status);
        content.addView(controls);
        android.widget.ImageView image = new android.widget.ImageView(this);
        image.setAdjustViewBounds(true);
        image.setScaleType(android.widget.ImageView.ScaleType.FIT_CENTER);
        android.widget.ScrollView scroll = new android.widget.ScrollView(this);
        scroll.addView(image, new android.widget.ScrollView.LayoutParams(-1, -2));
        content.addView(scroll, new android.widget.LinearLayout.LayoutParams(-1, 0, 1f));

        int[] page = {0};
        int count = renderer.getPageCount();
        java.util.concurrent.ExecutorService worker = java.util.concurrent.Executors.newSingleThreadExecutor();
        Runnable load = () -> {
            previous.setEnabled(false);
            next.setEnabled(false);
            int index = page[0];
            status.setText("Loading page " + (index + 1) + "…");
            worker.execute(() -> {
                Bitmap bitmap;
                try (android.graphics.pdf.PdfRenderer.Page current = renderer.openPage(index)) {
                    float scale = 1600f / Math.max(current.getWidth(), current.getHeight());
                    bitmap = Bitmap.createBitmap(Math.max(1, Math.round(current.getWidth() * scale)),
                        Math.max(1, Math.round(current.getHeight() * scale)), Bitmap.Config.ARGB_8888);
                    bitmap.eraseColor(Color.WHITE);
                    current.render(bitmap, null, null, android.graphics.pdf.PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY);
                } catch (Exception error) {
                    runOnUiThread(() -> status.setText("Page unavailable"));
                    return;
                }
                runOnUiThread(() -> {
                    if (!dialog.isShowing()) {
                        bitmap.recycle();
                        return;
                    }
                    image.setImageBitmap(bitmap);
                    scroll.scrollTo(0, 0);
                    status.setText((index + 1) + " / " + count);
                    previous.setEnabled(index > 0);
                    next.setEnabled(index + 1 < count);
                });
            });
        };
        previous.setOnClickListener(view -> { page[0]--; load.run(); });
        next.setOnClickListener(view -> { page[0]++; load.run(); });
        dialog.setOnDismissListener(d -> {
            image.setImageDrawable(null);
            worker.execute(() -> {
                renderer.close();
                file.delete();
            });
            worker.shutdown();
        });
        dialog.show();
        load.run();
    }

    public boolean backgroundConnectionEnabled() {
        return getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE)
                .getBoolean(BACKGROUND_ENABLED, false);
    }

    public void setBackgroundConnection(boolean enabled) {
        runOnUiThread(() -> {
            getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE).edit()
                    .putBoolean(BACKGROUND_ENABLED, enabled).apply();
            Intent service = new Intent(this, BackgroundConnection.class);
            if (enabled) {
                startBackgroundConnection();
            } else {
                stopService(service);
            }
            composerChanged();
        });
    }

    public boolean completionAlertsAllowed() {
        NotificationManager manager = getSystemService(NotificationManager.class);
        NotificationChannel channel = manager.getNotificationChannel(BackgroundConnection.TURN_CHANNEL);
        return getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE).getBoolean(COMPLETION_OPT_IN, false)
                && manager.areNotificationsEnabled()
                && (channel == null || channel.getImportance() != NotificationManager.IMPORTANCE_NONE);
    }

    private static void createCompletionChannel(NotificationManager manager) {
        manager.createNotificationChannel(new NotificationChannel(BackgroundConnection.TURN_CHANNEL,
                "Codex completions", NotificationManager.IMPORTANCE_DEFAULT));
    }

    public void manageCompletionAlerts() {
        runOnUiThread(() -> {
            android.content.SharedPreferences prefs = getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE);
            if (Build.VERSION.SDK_INT >= 33
                    && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
                    && (!prefs.getBoolean(NOTIFICATION_REQUESTED, false)
                        || shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS))) {
                prefs.edit().putBoolean(NOTIFICATION_REQUESTED, true).apply();
                requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, NOTIFICATIONS_PERMISSION);
                return;
            }
            boolean optedIn = prefs.getBoolean(COMPLETION_OPT_IN, false);
            prefs.edit().putBoolean(COMPLETION_OPT_IN, true).apply();
            NotificationManager manager = getSystemService(NotificationManager.class);
            createCompletionChannel(manager);
            if (!optedIn && completionAlertsAllowed()) {
                composerChanged();
                return;
            }
            Intent settings = manager.areNotificationsEnabled()
                    ? new Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                        .putExtra(Settings.EXTRA_CHANNEL_ID, BackgroundConnection.TURN_CHANNEL)
                    : new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS);
            startActivity(settings.putExtra(Settings.EXTRA_APP_PACKAGE, getPackageName()));
        });
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        if (code == RELEASE_NOTIFICATIONS_PERMISSION) {
            ReleaseAlerts.schedule(this);
            composerChanged();
        } else if (code == NOTIFICATIONS_PERMISSION) {
            if (results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED) {
                getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE).edit()
                        .putBoolean(COMPLETION_OPT_IN, true).apply();
            }
            composerChanged();
        }
    }

    private void startBackgroundConnection() {
        try {
            startForegroundService(new Intent(this, BackgroundConnection.class));
        } catch (IllegalStateException | SecurityException error) {
            Toast.makeText(this, "Android couldn’t start the background connection.",
                    Toast.LENGTH_SHORT).show();
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        activityVisible = true;
        appInBackground(false);
        if (backgroundConnectionEnabled()) startBackgroundConnection();
    }

    @Override
    protected void onStop() {
        activityVisible = false;
        appInBackground(true);
        super.onStop();
    }

    public static final class BackgroundConnection extends Service {
        private static final String CONNECTION_CHANNEL = "orb_connection";
        private static final String TURN_CHANNEL = "orb_turns";
        private static final int CONNECTION_NOTIFICATION = 10;
        private static final int TURN_NOTIFICATION = 11;
        private static final String STOP = "io.github.builtbyorb.orb.BACKGROUND_STOP";
        private ScheduledExecutorService worker;
        private volatile boolean active;

        @Override
        public void onCreate() {
            super.onCreate();
            System.loadLibrary("orbts");
            NotificationManager manager = getSystemService(NotificationManager.class);
            NotificationChannel connection = new NotificationChannel(CONNECTION_CHANNEL,
                    "Background connection", NotificationManager.IMPORTANCE_LOW);
            connection.setSound(null, null);
            manager.createNotificationChannel(connection);
            createCompletionChannel(manager);
        }

        private PendingIntent openOrb() {
            return PendingIntent.getActivity(this, 0,
                    new Intent(this, OrbActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK
                            | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP),
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        }

        @Override
        public int onStartCommand(Intent intent, int flags, int startId) {
            if (intent != null && STOP.equals(intent.getAction())) {
                getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE).edit()
                        .putBoolean(BACKGROUND_ENABLED, false).apply();
                stopSelf();
                return START_NOT_STICKY;
            }
            if (worker != null) return START_NOT_STICKY;
            PendingIntent stop = PendingIntent.getService(this, 1,
                    new Intent(this, BackgroundConnection.class).setAction(STOP),
                    PendingIntent.FLAG_IMMUTABLE);
            Notification notification = new Notification.Builder(this, CONNECTION_CHANNEL)
                    .setSmallIcon(R.drawable.ic_orb_notification)
                    .setContentTitle("Orb background connection")
                    .setContentText("Keeping your private connection available")
                    .setContentIntent(openOrb()).setOngoing(true).setOnlyAlertOnce(true)
                    .addAction(new Notification.Action.Builder(null, "Stop background connection", stop).build())
                    .build();
            startForeground(CONNECTION_NOTIFICATION, notification);
            active = true;
            enableTurnWatch(true);
            worker = Executors.newSingleThreadScheduledExecutor();
            worker.scheduleWithFixedDelay(this::checkTurns, 10, 25, TimeUnit.SECONDS);
            return START_NOT_STICKY;
        }

        private void checkTurns() {
            int count = checkFinishedTurns();
            if (!active || count == 0 || activityVisible
                    || !getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE)
                        .getBoolean(COMPLETION_OPT_IN, false)) return;
            if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                    != PackageManager.PERMISSION_GRANTED) return;
            Notification notification = new Notification.Builder(this, TURN_CHANNEL)
                    .setSmallIcon(R.drawable.ic_orb_notification)
                    .setContentTitle(count == 1 ? "Codex turn finished" : "Codex turns finished")
                    .setContentText("Open Orb to see the result.")
                    .setVisibility(Notification.VISIBILITY_PRIVATE)
                    .setContentIntent(openOrb()).setAutoCancel(true).build();
            getSystemService(NotificationManager.class).notify(TURN_NOTIFICATION, notification);
        }

        @Override public IBinder onBind(Intent intent) { return null; }

        @Override
        public void onDestroy() {
            active = false;
            enableTurnWatch(false);
            if (worker != null) worker.shutdownNow();
            stopForeground(STOP_FOREGROUND_REMOVE);
            super.onDestroy();
        }
    }

    public boolean releaseAlertsAllowed() {
        return ReleaseAlerts.allowed(this);
    }

    public void manageReleaseAlerts() {
        runOnUiThread(() -> {
            android.content.SharedPreferences prefs = ReleaseAlerts.preferences(this);
            boolean optedIn = prefs.getBoolean(ReleaseAlerts.ENABLED, false);
            prefs.edit().putBoolean(ReleaseAlerts.ENABLED, true).apply();
            NotificationManager manager = getSystemService(NotificationManager.class);
            manager.createNotificationChannel(new NotificationChannel(ReleaseAlerts.CHANNEL,
                    "Orb releases", NotificationManager.IMPORTANCE_DEFAULT));
            if (Build.VERSION.SDK_INT >= 33
                    && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
                    && (!prefs.getBoolean(NOTIFICATION_REQUESTED, false)
                        || shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS))) {
                prefs.edit().putBoolean(NOTIFICATION_REQUESTED, true).apply();
                requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS},
                        RELEASE_NOTIFICATIONS_PERMISSION);
                return;
            }
            ReleaseAlerts.schedule(this);
            if (optedIn || !ReleaseAlerts.allowed(this)) {
                Intent settings = manager.areNotificationsEnabled()
                        ? new Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                            .putExtra(Settings.EXTRA_CHANNEL_ID, ReleaseAlerts.CHANNEL)
                        : new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS);
                startActivity(settings.putExtra(Settings.EXTRA_APP_PACKAGE, getPackageName()));
            }
            composerChanged();
        });
    }

    public static final class ReleaseAlerts extends JobService {
        private static final String CHANNEL = "orb_releases";
        private static final String ENABLED = "enabled";
        private static final String NOTIFIED_VERSION = "notified-version";
        private static final int JOB = 20;
        private static final int NOTIFICATION = 12;
        private static final int MAX_RELEASE_BYTES = 512 * 1024;
        private static final String RELEASE_API =
                "https://api.github.com/repos/builtbyorb/orb-app/releases/latest";
        private final Handler main = new Handler(Looper.getMainLooper());
        private final ExecutorService worker = Executors.newSingleThreadExecutor();
        private JobParameters running;
        private Future<?> task;

        private static native String releaseToNotify(String response);

        static android.content.SharedPreferences preferences(Context context) {
            return context.getSharedPreferences("orb-release-alerts", MODE_PRIVATE);
        }

        static boolean allowed(Context context) {
            if (!preferences(context).getBoolean(ENABLED, false)) return false;
            NotificationManager manager = context.getSystemService(NotificationManager.class);
            NotificationChannel channel = manager.getNotificationChannel(CHANNEL);
            return manager.areNotificationsEnabled() && channel != null
                    && channel.getImportance() != NotificationManager.IMPORTANCE_NONE;
        }

        static void schedule(Context context) {
            JobScheduler scheduler = context.getSystemService(JobScheduler.class);
            if (!allowed(context)) {
                scheduler.cancel(JOB);
                return;
            }
            if (scheduler.getPendingJob(JOB) == null) {
                JobInfo info = new JobInfo.Builder(JOB, new ComponentName(context, ReleaseAlerts.class))
                        .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                        .setPeriodic(TimeUnit.MINUTES.toMillis(30))
                        .setPersisted(true)
                        .build();
                if (scheduler.schedule(info) == JobScheduler.RESULT_FAILURE) {
                    android.util.Log.w("Orb", "Could not schedule release alerts");
                }
            }
        }

        @Override
        public boolean onStartJob(JobParameters params) {
            if (!allowed(this)) return false;
            running = params;
            task = worker.submit(() -> {
                String version = null;
                try {
                    System.loadLibrary("orb_app");
                    version = releaseToNotify(fetchRelease(params.getNetwork()));
                } catch (IOException | RuntimeException | LinkageError error) {
                    android.util.Log.w("Orb", "Release check failed", error);
                }
                String result = version;
                main.post(() -> complete(params, result));
            });
            return true;
        }

        private static String fetchRelease(Network network) throws IOException {
            if (network == null) throw new IOException("No network available for release check");
            HttpsURLConnection connection = (HttpsURLConnection) network.openConnection(new URL(RELEASE_API));
            try {
                connection.setInstanceFollowRedirects(false);
                connection.setConnectTimeout(10_000);
                connection.setReadTimeout(10_000);
                connection.setRequestProperty("Accept", "application/vnd.github+json");
                connection.setRequestProperty("User-Agent", "Orb release alerts");
                if (connection.getResponseCode() != 200) throw new IOException("GitHub release request failed");
                try (InputStream input = connection.getInputStream();
                     ByteArrayOutputStream bytes = new ByteArrayOutputStream()) {
                    byte[] buffer = new byte[8192];
                    int size;
                    while ((size = input.read(buffer)) != -1) {
                        if (Thread.currentThread().isInterrupted() || bytes.size() + size > MAX_RELEASE_BYTES) {
                            throw new IOException("Release check interrupted or response too large");
                        }
                        bytes.write(buffer, 0, size);
                    }
                    return bytes.toString("UTF-8");
                }
            } finally {
                connection.disconnect();
            }
        }

        private void complete(JobParameters params, String version) {
            if (running != params) return;
            running = null;
            task = null;
            try {
                if (allowed(this) && version != null) notifyRelease(version);
            } catch (SecurityException error) {
                // Notification permission can change while a check is running.
                android.util.Log.w("Orb", "Release notification permission changed", error);
            } finally {
                jobFinished(params, false);
            }
        }

        private void notifyRelease(String version) {
            NotificationManager manager = getSystemService(NotificationManager.class);
            if (version.isEmpty()) {
                manager.cancel(NOTIFICATION);
                return;
            }
            android.content.SharedPreferences prefs = preferences(this);
            if (version.equals(prefs.getString(NOTIFIED_VERSION, ""))) return;
            PendingIntent open = PendingIntent.getActivity(this, NOTIFICATION,
                    new Intent(this, OrbActivity.class),
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            manager.notify(NOTIFICATION, new Notification.Builder(this, CHANNEL)
                    .setSmallIcon(R.drawable.ic_orb_notification)
                    .setContentTitle("Orb " + version + " is available")
                    .setContentText("Open Orb and tap Update in the sidebar.")
                    .setContentIntent(open)
                    .setAutoCancel(true)
                    .build());
            prefs.edit().putString(NOTIFIED_VERSION, version).apply();
        }

        @Override
        public boolean onStopJob(JobParameters params) {
            if (running == params) {
                running = null;
                task.cancel(true);
                task = null;
            }
            return allowed(this);
        }

        @Override
        public void onDestroy() {
            running = null;
            worker.shutdownNow();
            super.onDestroy();
        }
    }

    private static native void composerChanged();
    private static native void defaultLink(String info);
    private static ConnectivityManager.NetworkCallback tailnetNetwork;

    @Override
    protected void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        android.content.SharedPreferences background = getSharedPreferences(BACKGROUND_PREFS, MODE_PRIVATE);
        if (!background.contains(COMPLETION_OPT_IN)) {
            // Keep already granted consent from the release where enabling the
            // service also requested Android's notification permission.
            boolean alreadyAllowed = Build.VERSION.SDK_INT >= 33
                    && background.contains(BACKGROUND_ENABLED)
                    && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED;
            background.edit().putBoolean(COMPLETION_OPT_IN, alreadyAllowed).apply();
        }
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

    public String readSshClipboardText() {
        try {
            ClipboardManager clipboard = getSystemService(ClipboardManager.class);
            ClipData clip = clipboard == null ? null : clipboard.getPrimaryClip();
            CharSequence text = clip == null || clip.getItemCount() == 0
                    ? null : clip.getItemAt(0).getText();
            if (text != null) {
                String value = text.toString();
                int end = value.length();
                while (end > 0 && (value.charAt(end - 1) == '\r' || value.charAt(end - 1) == '\n')) {
                    end--;
                }
                value = value.substring(0, end);
                if (!value.isEmpty() && value.indexOf('\r') < 0
                        && value.indexOf('\n') < 0 && value.indexOf(0) < 0) return value;
            }
        } catch (RuntimeException ignored) {
            // The foreground window can lose clipboard access while switching apps.
        }
        runOnUiThread(() -> Toast.makeText(this, "Copy a single line of text first.",
                Toast.LENGTH_SHORT).show());
        return null;
    }

    public boolean copyOrbText(String text) {
        return copyText("Orb text", text);
    }

    private int composerCommandMode;

    private void publishComposerEdit() {
        if (composer != null && !updatingComposer && composerKey != null) {
            composerEdit.set(composerKey + "\n" + composer.getSelectionStart()
                    + "\n" + composer.getSelectionEnd() + "\n" + composer.getText());
            composerChanged();
        }
    }

    private void createComposer() {
        composer = new EditText(this) {
            private boolean hasSuggestion() {
                return composerKey != null && length() == 0 && !composerHint.isEmpty();
            }

            private boolean acceptSuggestion() {
                if (!hasSuggestion()) return false;
                String accepted = composerHint;
                composerHint = "";
                setHint("Ask Codex…");
                getText().append(accepted);
                setSelection(length());
                return true;
            }

            private void suggestKeyAction(String action) {
                composerHintAction.set(composerKey + "\n" + action);
                composerChanged();
            }

            private boolean swallowingEscape;
            private boolean swallowingSpace;

            @Override
            protected void onSelectionChanged(int start, int end) {
                super.onSelectionChanged(start, end);
                publishComposerEdit();
            }

            @Override
            public boolean onKeyPreIme(int code, KeyEvent event) {
                if (code == KeyEvent.KEYCODE_ESCAPE) {
                    if (event.getAction() == KeyEvent.ACTION_DOWN && (hasSuggestion() || composerCommandMode != 0)
                            && event.hasNoModifiers()) {
                        if (event.getRepeatCount() == 0) {
                            swallowingEscape = true;
                            suggestKeyAction(composerCommandMode != 0 ? "command-dismiss" : "dismiss");
                        }
                        return true;
                    }
                    if (swallowingEscape) {
                        if (event.getAction() == KeyEvent.ACTION_UP) swallowingEscape = false;
                        return true;
                    }
                }
                return super.onKeyPreIme(code, event);
            }

            @Override
            public boolean onKeyDown(int code, KeyEvent event) {
                if (composerCommandMode != 0 && event.hasNoModifiers()) {
                    String action = null;
                    if (code == KeyEvent.KEYCODE_ESCAPE) action = "command-dismiss";
                    if (composerCommandMode == 1) {
                        if (code == KeyEvent.KEYCODE_ENTER || code == KeyEvent.KEYCODE_TAB) action = "command-accept";
                        if (code == KeyEvent.KEYCODE_DPAD_UP) action = "command-up";
                        if (code == KeyEvent.KEYCODE_DPAD_DOWN) action = "command-down";
                    }
                    if (action != null) {
                        suggestKeyAction(action);
                        return true;
                    }
                }
                if (code == KeyEvent.KEYCODE_SPACE && (swallowingSpace
                        || (event.hasNoModifiers() && event.getRepeatCount() == 0 && acceptSuggestion()))) {
                    swallowingSpace = true;
                    return true;
                }
                if (code == KeyEvent.KEYCODE_ESCAPE && event.hasNoModifiers() && hasSuggestion()) {
                    if (event.getRepeatCount() == 0) {
                        suggestKeyAction("dismiss");
                    }
                    return true;
                }
                return super.onKeyDown(code, event);
            }

            @Override
            public boolean onKeyUp(int code, KeyEvent event) {
                if (code == KeyEvent.KEYCODE_SPACE && swallowingSpace) {
                    swallowingSpace = false;
                    return true;
                }
                return super.onKeyUp(code, event);
            }

            @Override
            public InputConnection onCreateInputConnection(EditorInfo info) {
                InputConnection connection = super.onCreateInputConnection(info);
                if (connection == null) return null;
                if (Build.VERSION.SDK_INT < 31) info.contentMimeTypes = ATTACHMENT_TYPES.clone();
                return new InputConnectionWrapper(connection, false) {
                    @Override
                    public boolean commitText(CharSequence text, int newCursorPosition) {
                        return (" ".contentEquals(text) && acceptSuggestion())
                                || super.commitText(text, newCursorPosition);
                    }

                    @Override
                    public boolean commitText(CharSequence text, int newCursorPosition, TextAttribute attributes) {
                        return (" ".contentEquals(text) && acceptSuggestion())
                                || super.commitText(text, newCursorPosition, attributes);
                    }

                    @Override
                    public boolean commitContent(InputContentInfo content, int flags, Bundle options) {
                        if (Build.VERSION.SDK_INT >= 31 || composerKey == null || content == null
                                || !"content".equals(content.getContentUri().getScheme())) {
                            return super.commitContent(content, flags, options);
                        }
                        boolean granted = (flags & InputConnection.INPUT_CONTENT_GRANT_READ_URI_PERMISSION) != 0;
                        if (granted) {
                            try {
                                content.requestPermission();
                            } catch (RuntimeException error) {
                                Toast.makeText(OrbActivity.this, "Couldn’t open the pasted attachment.",
                                        Toast.LENGTH_SHORT).show();
                                return false;
                            }
                        }
                        String mime = content.getDescription().getMimeType(0);
                        importAttachments(composerKey, java.util.Collections.singleton(content.getContentUri()),
                                mime, granted ? content::releasePermission : null);
                        return true;
                    }
                };
            }

            @Override
            public boolean onTextContextMenuItem(int id) {
                if (Build.VERSION.SDK_INT < 31 && id == android.R.id.paste && composerKey != null) {
                    ClipboardManager clipboard = getSystemService(ClipboardManager.class);
                    ClipData clip = clipboard == null ? null : clipboard.getPrimaryClip();
                    Set<Uri> files = new LinkedHashSet<>();
                    if (clip != null) {
                        for (int i = 0; i < clip.getItemCount(); i++) {
                            ClipData.Item item = clip.getItemAt(i);
                            if (isAttachment(item)) files.add(item.getUri());
                        }
                    }
                    if (!files.isEmpty()) {
                        // Retain any text delivered in the same clip.
                        StringBuilder text = new StringBuilder();
                        for (int i = 0; i < clip.getItemCount(); i++) {
                            ClipData.Item item = clip.getItemAt(i);
                            if (!isAttachment(item) && item.getText() != null) {
                                if (text.length() != 0) text.append('\n');
                                text.append(item.getText());
                            }
                        }
                        if (text.length() != 0) {
                            int start = Math.max(0, getSelectionStart());
                            int end = Math.max(0, getSelectionEnd());
                            getText().replace(Math.min(start, end), Math.max(start, end), text);
                        }
                        importAttachments(composerKey, files, clip.getDescription().getMimeType(0), null);
                        return true;
                    }
                }
                return super.onTextContextMenuItem(id);
            }
        };
        if (Build.VERSION.SDK_INT >= 31) {
            composer.setOnReceiveContentListener(ATTACHMENT_TYPES, (view, payload) -> receiveAttachments(payload));
        }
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
                publishComposerEdit();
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

    private static boolean isAttachment(ClipData.Item item) {
        Uri uri = item.getUri();
        return uri != null && "content".equals(uri.getScheme());
    }

    private ContentInfo receiveAttachments(ContentInfo payload) {
        if (composerKey == null || payload.getSource() == ContentInfo.SOURCE_AUTOFILL
                || (payload.getFlags() & ContentInfo.FLAG_CONVERT_TO_PLAIN_TEXT) != 0) {
            return payload;
        }
        ClipData clip = payload.getClip();
        Set<Uri> files = new LinkedHashSet<>();
        ClipData remaining = null;
        for (int i = 0; i < clip.getItemCount(); i++) {
            ClipData.Item item = clip.getItemAt(i);
            if (isAttachment(item)) {
                files.add(item.getUri());
            } else if (remaining == null) {
                remaining = new ClipData(clip.getDescription(), item);
            } else {
                remaining.addItem(item);
            }
        }
        if (files.isEmpty()) return payload;
        importAttachments(composerKey, files, clip.getDescription().getMimeType(0),
                payload::getClip);
        return remaining == null ? null : new ContentInfo.Builder(payload).setClip(remaining).build();
    }

    public String takeOrbComposerEdit() {
        return composerEdit.getAndSet(null);
    }

    public String takeOrbHintAction() {
        return composerHintAction.getAndSet(null);
    }

    public int orbComposerTextHeight() {
        return composerTextHeight;
    }

    public void showOrbComposer(String key, String previous, String text, String hint,
                                int x, int y, int width, int height, int fontSize, boolean covered,
                                int commandMode, int requestedCursor) {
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
                    composer.setSelection(requestedCursor < 0 ? composer.length()
                            : Math.min(requestedCursor, composer.length()));
                } finally {
                    updatingComposer = false;
                }
            }
            composerKey = key;
            composerCommandMode = covered ? 0 : commandMode;
            if (!composerHint.equals(hint) || changedProject) {
                composerHint = hint;
                composer.setHint(hint.isEmpty() ? "Ask Codex…" : hint);
            }
            if (Math.round(composer.getTextSize()) != fontSize) {
                composer.setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSize);
            }
            // NativeActivity renders egui directly to its surface. A separate application
            // window gives the editor a visible surface and supports Android selection handles.
            composer.setCursorVisible(!covered);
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
        attachmentImports.shutdown();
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
            composerHint = "";
            composerTextHeight = 0;
            composerCommandMode = 0;
        });
    }

    public void pickOrbAttachments(String key) {
        runOnUiThread(() -> {
            if (attachmentProject != null || isFinishing() || isDestroyed()) {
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
        return attachmentResults.poll();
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
        importAttachments(key, uris, data.getType(), null);
    }

    private void importAttachments(String key, Set<Uri> uris, String fallbackMime, Runnable release) {
        if (uris.isEmpty()) return;
        Toast.makeText(this, "Adding attachments…", Toast.LENGTH_SHORT).show();
        attachmentImports.execute(() -> {
            JSONArray files = new JSONArray();
            int failed = 0;
            File directory = new File(getFilesDir(), "chat-attachments");
            byte[] buffer = new byte[64 * 1024];
            try {
                for (Uri uri : uris) {
                    try {
                        files.put(importAttachment(uri, directory, buffer, fallbackMime));
                    } catch (IOException | JSONException | RuntimeException error) {
                        failed++;
                    }
                }
                attachmentResults.add(new JSONObject().put("key", key)
                        .put("files", files).put("failed", failed).toString());
                composerChanged();
            } catch (JSONException error) {
                runOnUiThread(() -> Toast.makeText(this, "Couldn’t add attachments to the draft.",
                        Toast.LENGTH_SHORT).show());
            } finally {
                if (release != null) release.run();
            }
        });
    }

    private JSONObject importAttachment(Uri uri, File directory, byte[] buffer, String fallbackMime)
            throws IOException, JSONException {
        if (!"content".equals(uri.getScheme())) throw new IOException("Expected a file provider");
        if (!directory.isDirectory() && !directory.mkdirs()) throw new IOException("Couldn’t save files");
        String mime;
        try {
            mime = getContentResolver().getType(uri);
        } catch (RuntimeException error) {
            mime = null;
        }
        if (mime == null || "application/octet-stream".equals(mime)) mime = fallbackMime;
        String name = null;
        try (Cursor cursor = getContentResolver().query(uri,
                new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) name = cursor.getString(0);
        } catch (RuntimeException ignored) {
            // Clipboard and IME providers may only implement opening the URI.
        }
        if (name == null || name.trim().isEmpty()) {
            String extension = mime == null ? null : MimeTypeMap.getSingleton().getExtensionFromMimeType(mime);
            name = extension == null ? "Attachment" : "Attachment." + extension;
        }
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
            String thumbnail = attachmentThumbnail(file);
            if (thumbnail != null) result.put("thumbnail", thumbnail);
            done = true;
            return result;
        } finally {
            if (!done) file.delete();
        }
    }

    private static String attachmentThumbnail(File file) {
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inJustDecodeBounds = true;
        BitmapFactory.decodeFile(file.getPath(), options);
        if (options.outWidth <= 0 || options.outHeight <= 0) return null;
        int edge = Math.max(options.outWidth, options.outHeight);
        int target = 144;
        options.inJustDecodeBounds = false;
        options.inSampleSize = 1;
        while (edge / options.inSampleSize > target * 2) options.inSampleSize *= 2;
        Bitmap bitmap = BitmapFactory.decodeFile(file.getPath(), options);
        if (bitmap == null) return null;
        Bitmap scaled = bitmap;
        try {
            int width = bitmap.getWidth();
            int height = bitmap.getHeight();
            float scale = (float) target / Math.max(width, height);
            if (scale < 1) {
                scaled = Bitmap.createScaledBitmap(bitmap, Math.max(1, Math.round(width * scale)),
                        Math.max(1, Math.round(height * scale)), true);
            }
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            return scaled.compress(Bitmap.CompressFormat.JPEG, 78, bytes)
                    ? Base64.encodeToString(bytes.toByteArray(), Base64.NO_WRAP) : null;
        } finally {
            if (scaled != bitmap) scaled.recycle();
            bitmap.recycle();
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
        if (request == EXPORT_ORB_ATTACHMENT) {
            java.io.File file = exportAttachment;
            exportAttachment = null;
            if (file == null) return;
            Uri destination = result == RESULT_OK && data != null ? data.getData() : null;
            if (destination == null) {
                file.delete();
                return;
            }
            new Thread(() -> {
                String message;
                try (java.io.InputStream input = new java.io.FileInputStream(file);
                     java.io.OutputStream output = getContentResolver().openOutputStream(destination, "w")) {
                    if (output == null) throw new java.io.IOException("No output stream");
                    byte[] buffer = new byte[65536];
                    for (int count; (count = input.read(buffer)) != -1;) output.write(buffer, 0, count);
                    message = "Attachment saved.";
                } catch (Exception error) {
                    message = "Couldn’t save the attachment.";
                } finally {
                    file.delete();
                }
                String status = message;
                runOnUiThread(() -> Toast.makeText(this, status, Toast.LENGTH_LONG).show());
            }, "orb-attachment-export").start();
            return;
        }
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
        ReleaseAlerts.schedule(this);
        composerChanged();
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
