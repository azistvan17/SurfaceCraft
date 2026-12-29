package dev.pawlus.surfacecraft;

import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.provider.OpenableColumns;
import android.window.OnBackInvokedDispatcher;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * The app is Rust (libsurfacecraft_android.so, run by NativeActivity); this
 * adds only what needs Java: the system's document pickers (Storage Access
 * Framework), copying between their content:// documents and local files the
 * engine reads and writes, the Back gesture, and vibration.
 *
 * Rust calls pickOpen/pickCreate and polls picker-result.txt in the app's
 * private folder: "picked\n<path>", "saved", "cancelled", "error\n<message>"
 * or "back". Back never finishes the activity (the Rust event loop cannot
 * restart in the same process); Rust closes what is open or backgrounds us.
 */
public class SurfaceCraftActivity extends NativeActivity {
    private static final int OPEN = 1;
    private static final int CREATE = 2;

    /** Copies run here, off the UI thread. */
    private final ExecutorService io = Executors.newSingleThreadExecutor();
    /** The staged file a CREATE answer copies out. UI thread only. */
    private String stagingPath;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, () -> postResult("back"));
        }
    }

    @Override
    public void onBackPressed() {
        postResult("back");
    }

    /** Opens the document picker; the pick is copied into files/imports/. */
    public void pickOpen() {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            try {
                startActivityForResult(intent, OPEN);
            } catch (Exception e) {
                postResult("error\nNo file picker on this device");
            }
        });
    }

    /** Creates a document named {@code name} and copies {@code staging} into it. */
    public void pickCreate(String name, String staging) {
        runOnUiThread(() -> {
            stagingPath = staging;
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("application/octet-stream");
            intent.putExtra(Intent.EXTRA_TITLE, name);
            try {
                startActivityForResult(intent, CREATE);
            } catch (Exception e) {
                postResult("error\nNo file picker on this device");
            }
        });
    }

    /** Sends the app to the background without finishing it. */
    public void toBackground() {
        runOnUiThread(() -> moveTaskToBack(true));
    }

    /** A short vibration: the touchpad's tactile tick. */
    public void vibrate(long millis) {
        Vibrator vibrator = getSystemService(Vibrator.class);
        if (vibrator == null || !vibrator.hasVibrator()) {
            return;
        }
        if (Build.VERSION.SDK_INT >= 26) {
            vibrator.vibrate(VibrationEffect.createOneShot(millis, VibrationEffect.DEFAULT_AMPLITUDE));
        } else {
            vibrator.vibrate(millis);
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        Uri uri = (data == null) ? null : data.getData();
        if (resultCode != RESULT_OK || uri == null) {
            postResult("cancelled");
            return;
        }
        if (requestCode == OPEN) {
            io.execute(() -> copyIn(uri));
        } else if (requestCode == CREATE) {
            String staging = stagingPath;
            io.execute(() -> copyOut(uri, staging));
        }
    }

    private void copyIn(Uri uri) {
        try {
            String name = displayName(uri);
            File dir = new File(getFilesDir(), "imports");
            if (!dir.exists() && !dir.mkdirs()) {
                throw new IOException("cannot create the imports folder");
            }
            File out = new File(dir, name);
            try (InputStream in = getContentResolver().openInputStream(uri);
                 OutputStream os = new FileOutputStream(out)) {
                if (in == null) {
                    throw new IOException("cannot open the picked document");
                }
                copy(in, os);
            }
            postResult("picked\n" + out.getAbsolutePath());
        } catch (Exception e) {
            postResult("error\n" + e.getMessage());
        }
    }

    private void copyOut(Uri uri, String staging) {
        try (InputStream in = new FileInputStream(new File(staging));
             OutputStream os = getContentResolver().openOutputStream(uri, "wt")) {
            if (os == null) {
                throw new IOException("cannot open the chosen document");
            }
            copy(in, os);
            postResult("saved");
        } catch (Exception e) {
            postResult("error\n" + e.getMessage());
        }
    }

    private String displayName(Uri uri) {
        try (Cursor cursor = getContentResolver().query(uri, null, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                int i = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (i >= 0 && cursor.getString(i) != null) {
                    // A display name is not a path: keep only its last segment.
                    return new File(cursor.getString(i)).getName();
                }
            }
        } catch (Exception ignored) {
            // fall through to the generic name
        }
        return "picked-file";
    }

    private static void copy(InputStream in, OutputStream out) throws IOException {
        byte[] buffer = new byte[64 * 1024];
        int n;
        while ((n = in.read(buffer)) > 0) {
            out.write(buffer, 0, n);
        }
    }

    private void postResult(String result) {
        io.execute(() -> {
            try {
                File tmp = new File(getFilesDir(), "picker-result.txt.tmp");
                try (FileOutputStream os = new FileOutputStream(tmp)) {
                    os.write(result.getBytes(StandardCharsets.UTF_8));
                }
                File dest = new File(getFilesDir(), "picker-result.txt");
                if (!tmp.renameTo(dest)) {
                    throw new IOException("cannot post the picker result");
                }
            } catch (IOException ignored) {
                // Rust polls; a lost result leaves the picker unanswered,
                // which the next pick replaces.
            }
        });
    }
}
