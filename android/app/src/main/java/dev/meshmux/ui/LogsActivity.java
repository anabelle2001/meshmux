package dev.meshmux.ui;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.os.Bundle;
import android.widget.ScrollView;
import android.widget.TextView;

import com.google.android.material.appbar.MaterialToolbar;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.util.ArrayDeque;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import dev.meshmux.BuildInfo;
import dev.meshmux.R;

/** What meshmux wrote to Android's log, including crashes. Android shows an app only its own lines. */
public final class LogsActivity extends BaseActivity {
    private static final int MAX_LINES = 1500;
    private static final int MAX_SHARED = 200_000; // larger texts can't be handed to another app

    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private TextView log;
    private ScrollView scroll;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_report);
        MaterialToolbar toolbar = findViewById(R.id.toolbar);
        toolbar.setTitle(R.string.logs);
        toolbar.setNavigationOnClickListener(v -> finish());
        toolbar.getMenu().add(R.string.refresh).setOnMenuItemClickListener(i -> {
            load();
            return true;
        }).setIcon(R.drawable.ic_refresh).setShowAsAction(android.view.MenuItem.SHOW_AS_ACTION_ALWAYS);
        this.<TextView>findViewById(R.id.help).setText(R.string.logs_help);
        log = findViewById(R.id.report);
        log.setTextAppearance(R.style.LogText);
        scroll = findViewById(R.id.scroll);
        findViewById(R.id.copy).setOnClickListener(v -> getSystemService(ClipboardManager.class)
                .setPrimaryClip(ClipData.newPlainText("meshmux", shared())));
        findViewById(R.id.share).setOnClickListener(v -> startActivity(Intent.createChooser(
                new Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, shared()), null)));
        load();
    }

    @Override
    protected void onDestroy() {
        worker.shutdownNow();
        super.onDestroy();
    }

    private void load() {
        worker.execute(() -> {
            String text = read();
            runOnUiThread(() -> {
                log.setText(text.isEmpty() ? getString(R.string.logs_empty) : text);
                scroll.post(() -> scroll.fullScroll(ScrollView.FOCUS_DOWN));
            });
        });
    }

    private String shared() {
        String text = log.getText().toString();
        if (text.length() > MAX_SHARED) text = text.substring(text.length() - MAX_SHARED);
        return "meshmux " + BuildInfo.version(this) + ", Android " + android.os.Build.VERSION.RELEASE + "\n" + text;
    }

    private static String read() {
        ArrayDeque<String> lines = new ArrayDeque<>();
        Process p = null;
        try {
            p = new ProcessBuilder("logcat", "-d", "-v", "time",
                    "meshmux:V", "meshmux-go:V", "AndroidRuntime:E", "libc:F", "DEBUG:F", "*:S")
                    .redirectErrorStream(true).start();
            try (BufferedReader r = new BufferedReader(new InputStreamReader(p.getInputStream()))) {
                for (String line; (line = r.readLine()) != null; ) {
                    if (line.startsWith("--------- ")) continue;
                    lines.add(line);
                    if (lines.size() > MAX_LINES) lines.remove();
                }
            }
        } catch (IOException e) {
            lines.add(e.toString());
        } finally {
            if (p != null) p.destroy();
        }
        return String.join("\n", lines);
    }
}
