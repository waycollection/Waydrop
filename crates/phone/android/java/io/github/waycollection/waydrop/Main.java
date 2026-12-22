package io.github.waycollection.waydrop;

import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ContentResolver;
import android.content.Intent;
import android.database.Cursor;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import io.github.waykit.android.Splash;
import io.github.waykit.android.WaykitActivity;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.List;

/** What Waydrop needs from Android itself. The screens are in Rust. */
public final class Main extends WaykitActivity {
    static { System.loadLibrary("waydrop_phone"); }

    /** Files that were picked here, or shared from another app. Whoever gets the fds closes them. */
    static native void files(String[] names, int[] fds, boolean shared);
    static native void sharedText(String text);
    /** Something couldn't be opened, for the person to read. */
    static native void couldNot(String what);
    static native void back();

    private static final int PICKED = 1;
    private WifiManager.MulticastLock hears;

    /** The connect page if nothing is paired yet, and home otherwise, as src/lib.rs has them. */
    @Override protected Splash.Page splash() {
        boolean isPaired;
        try {
            isPaired = new String(java.nio.file.Files.readAllBytes(new File(getFilesDir(), "paired.json").toPath())).contains("key");
        } catch (IOException error) {
            isPaired = false;
        }
        int raised = 0xff1c1c1e, control = 0xff2c2c2e, label = 0xffffffff, second = 0xb3ebebf5;
        if (!isPaired) {
            return pen -> pen.text("Connect", 16, 52, 40, 32, true, label);
        }
        return pen -> {
            float width = pen.width - 32, third = (width - 20) / 3;
            pen.text("Waydrop", 20, 54, 40, 32, true, label);
            pen.box(pen.width - 64, 52, 44, 44, 22, control);
            pen.box(16, 110, width, 92, 30, raised);
            pen.box(32, 126, 60, 60, 19, 0xff3a3a3c);
            for (int at = 0; at < 3; at++) pen.box(16 + at * (third + 10), 216, third, 100, 28, raised);
            pen.text("Recent", 20, 340, 26, 20, true, label);
        };
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        // Without it, Android drops what other devices call out to everyone.
        hears = getApplicationContext().getSystemService(WifiManager.class).createMulticastLock("waydrop");
        hears.setReferenceCounted(false);
        if (saved == null) take(getIntent());
    }

    @Override protected void onStart() { super.onStart(); hears.acquire(); }
    @Override protected void onStop() { hears.release(); super.onStop(); }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        take(intent);
    }

    @Override public void onBackPressed() { back(); }

    /** What another app shares. */
    private void take(Intent intent) {
        String action = intent == null ? null : intent.getAction();
        if (!Intent.ACTION_SEND.equals(action) && !Intent.ACTION_SEND_MULTIPLE.equals(action)) return;
        List<Uri> uris = new ArrayList<>();
        if (Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            List<Uri> all = intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            if (all != null) uris.addAll(all);
        } else {
            Uri one = intent.getParcelableExtra(Intent.EXTRA_STREAM);
            if (one != null) uris.add(one);
        }
        if (!uris.isEmpty()) { open(uris, true); return; }
        CharSequence text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT);
        if (text != null && text.length() > 0) sharedText(text.toString());
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICKED || result != RESULT_OK || data == null) return;
        List<Uri> uris = new ArrayList<>();
        ClipData many = data.getClipData();
        if (many != null) for (int at = 0; at < many.getItemCount(); at++) uris.add(many.getItemAt(at).getUri());
        else if (data.getData() != null) uris.add(data.getData());
        if (!uris.isEmpty()) open(uris, false);
    }

    /** Opens them away from the screen: some come from the internet first. */
    private void open(List<Uri> uris, boolean shared) {
        new Thread(() -> {
            List<String> names = new ArrayList<>();
            List<Integer> fds = new ArrayList<>();
            for (Uri uri : uris) {
                try {
                    int fd = open(uri);
                    fds.add(fd);
                    names.add(name(uri));
                } catch (IOException | RuntimeException error) {
                    android.util.Log.w("waydrop", "can't open what was picked", error);
                }
            }
            if (fds.size() < uris.size()) {
                int missing = uris.size() - fds.size();
                couldNot(missing == 1 ? "One file couldn't be opened" : missing + " files couldn't be opened");
            }
            if (!fds.isEmpty()) files(names.toArray(new String[0]), fds.stream().mapToInt(Integer::intValue).toArray(), shared);
        }).start();
    }

    private int open(Uri uri) throws IOException {
        // Only what another app hands out. A "file:" from outside could name this app's own keys.
        if (!ContentResolver.SCHEME_CONTENT.equals(uri.getScheme())) throw new IOException("not handed out by an app");
        ParcelFileDescriptor file = getContentResolver().openFileDescriptor(uri, "r");
        if (file == null) throw new IOException("nothing there");
        try {
            Os.lseek(file.getFileDescriptor(), 0, OsConstants.SEEK_SET);
            if (OsConstants.S_ISREG(Os.fstat(file.getFileDescriptor()).st_mode)) return file.detachFd();
        } catch (ErrnoException error) {
            // A stream, not a file: it has to be all here to know its size.
        }
        file.close();
        File copy = File.createTempFile("shared", null, getCacheDir());
        try (InputStream from = getContentResolver().openInputStream(uri); FileOutputStream to = new FileOutputStream(copy)) {
            if (from == null) throw new IOException("nothing there");
            from.transferTo(to);
            return ParcelFileDescriptor.open(copy, ParcelFileDescriptor.MODE_READ_ONLY).detachFd();
        } finally {
            // Stays readable for as long as it's open.
            copy.delete();
        }
    }

    private String name(Uri uri) {
        try (Cursor about = getContentResolver().query(uri, new String[] { OpenableColumns.DISPLAY_NAME }, null, null, null)) {
            if (about != null && about.moveToFirst() && about.getString(0) != null) return about.getString(0);
        } catch (RuntimeException error) {
            // Some apps don't say.
        }
        String last = uri.getLastPathSegment();
        return last == null ? "file" : last;
    }

    // What follows is called from Rust, on its own thread.

    void pickPhotos() {
        runOnUiThread(() -> {
            Intent pick;
            if (Build.VERSION.SDK_INT >= 33) {
                pick = new Intent(MediaStore.ACTION_PICK_IMAGES).putExtra(MediaStore.EXTRA_PICK_IMAGES_MAX, Math.min(100, MediaStore.getPickImagesMaxLimit()));
            } else {
                pick = documents().putExtra(Intent.EXTRA_MIME_TYPES, new String[] { "image/*", "video/*" });
            }
            start(pick);
        });
    }

    void pickFiles() { runOnUiThread(() -> start(documents())); }

    private Intent documents() {
        return new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
    }

    private void start(Intent pick) {
        try {
            startActivityForResult(pick, PICKED);
        } catch (ActivityNotFoundException error) {
            couldNot("This phone has no app to pick files with");
        }
    }

    void leave() { runOnUiThread(() -> moveTaskToBack(true)); }

    /** Whether animations are turned off in Android's settings. */
    boolean isStill() { return Settings.Global.getFloat(getContentResolver(), Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f; }

    String deviceName() {
        String name = Settings.Global.getString(getContentResolver(), Settings.Global.DEVICE_NAME);
        return name == null || name.isEmpty() ? Build.MODEL : name;
    }

    String downloads() { return Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS).getPath(); }

    /** Has received files show up in the gallery and other apps. */
    void arrived(String[] paths) { MediaScannerConnection.scanFile(this, paths, null, null); }

    void view(String path) {
        MediaScannerConnection.scanFile(this, new String[] { path }, null, (scanned, uri) -> runOnUiThread(() -> {
            try {
                if (uri == null) throw new ActivityNotFoundException();
                startActivity(new Intent(Intent.ACTION_VIEW).setDataAndType(uri, getContentResolver().getType(uri)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION));
            } catch (ActivityNotFoundException error) {
                couldNot("No app on this phone opens that");
            }
        }));
    }
}
